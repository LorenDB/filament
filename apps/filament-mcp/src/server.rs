//! The Model Context Protocol side: JSON-RPC 2.0 over stdio, one message per
//! line, serving one app's tools while Filament MCP's settings have that app
//! turned on.
//!
//! The settings are read again whenever the file changes, checked before
//! each request and once a second in between. Turning an app off withdraws
//! its tools from the next request on; a client that has initialized also
//! gets `notifications/tools/list_changed`, so it notices without asking.

use crate::activity::{self, Entry};
use crate::apps::{AppKind, Options};
use crate::config::McpConfig;
use crate::tools::{Args, ToolResult};
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Protocol revisions this server speaks, newest first. It uses nothing that
/// differs between them.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// How often the settings file is checked while no request arrives.
const SETTINGS_POLL: Duration = Duration::from_secs(1);

/// One app's tools.
pub trait Provider {
    /// The `tools/list` entries.
    fn tools(&self) -> Vec<Value>;
    /// Runs tool `name`, or `None` when the app has no such tool.
    fn call(&self, name: &str, args: &Args) -> Option<ToolResult>;
    /// What agents can reach right now, for the settings window. May block
    /// on disk I/O.
    fn health(&self) -> Health;
}

/// A line of status for the settings window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Health {
    /// False when the tools cannot work yet (no data found, nothing shared).
    pub ok: bool,
    pub summary: String,
    pub detail: String,
}

/// A JSON-RPC error: code and message.
type RpcError = (i64, String);

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

enum State {
    On(Box<dyn Provider>),
    Off,
    /// The settings file exists but could not be read. The app stays off
    /// until it is fixed: these switches guard private data.
    Unreadable(String),
}

/// Identifies one version of the settings file.
pub type Stamp = Option<(SystemTime, u64, u64)>;

/// The identity of the file at `path` (modification time, size, inode), or
/// `None` when there is none. Changes when the file is written or replaced.
/// Windows has no inode in `std`; there the file's creation time stands in.
pub fn stamp(path: &std::path::Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    let id = std::os::unix::fs::MetadataExt::ino(&meta);
    #[cfg(windows)]
    let id = std::os::windows::fs::MetadataExt::creation_time(&meta);
    Some((meta.modified().ok()?, meta.len(), id))
}

pub struct Server {
    app: AppKind,
    options: Options,
    settings_path: PathBuf,
    stamp: Stamp,
    state: State,
    /// The tool list as last offered, to tell when it changes.
    tools: Vec<Value>,
    /// The client sent `notifications/initialized`, so it may be sent
    /// notifications.
    initialized: bool,
    /// Where tool calls are logged; `None` keeps no log.
    activity_path: Option<PathBuf>,
    /// The settings' switch for the log. On while they cannot be read.
    log_enabled: bool,
    /// The client's name and version, from `initialize`.
    client: (String, String),
}

impl Server {
    pub fn new(app: AppKind, options: Options, settings_path: PathBuf) -> Self {
        let mut server = Self {
            app,
            options,
            settings_path,
            stamp: None,
            state: State::Off,
            tools: Vec::new(),
            initialized: false,
            activity_path: None,
            log_enabled: true,
            client: Default::default(),
        };
        server.reload();
        server
    }

    /// Logs every tool call to the activity log at `path` while the
    /// settings keep it on.
    pub fn with_activity_log(mut self, path: PathBuf) -> Self {
        self.activity_path = Some(path);
        self
    }

    /// Reads the settings again if the file changed since the last read.
    /// Returns whether the tool list changed.
    pub fn refresh(&mut self) -> bool {
        if stamp(&self.settings_path) == self.stamp {
            return false;
        }
        self.reload()
    }

    fn reload(&mut self) -> bool {
        self.stamp = stamp(&self.settings_path);
        let loaded = McpConfig::load_from(&self.settings_path);
        self.log_enabled = loaded.as_ref().map_or(true, |c| c.activity_log);
        self.state = match loaded {
            Ok(config) if self.app.enabled(&config) => {
                State::On(self.app.provider(&config, &self.options))
            }
            Ok(_) => State::Off,
            Err(err) => State::Unreadable(format!("{err:#}")),
        };
        let tools = match &self.state {
            State::On(provider) => provider.tools(),
            _ => Vec::new(),
        };
        let changed = tools != self.tools;
        self.tools = tools;
        changed
    }

    pub fn is_on(&self) -> bool {
        matches!(self.state, State::On(_))
    }

    /// The reply to one line of input, if it needs one.
    pub fn handle_line(&mut self, line: &str) -> Option<Value> {
        match serde_json::from_str::<Value>(line) {
            Ok(Value::Array(batch)) => {
                let replies: Vec<Value> = batch.iter().filter_map(|m| self.handle(m)).collect();
                (!replies.is_empty()).then_some(Value::Array(replies))
            }
            Ok(message) => self.handle(&message),
            Err(err) => Some(rpc_error(
                Value::Null,
                -32700,
                &format!("parse error: {err}"),
            )),
        }
    }

    /// The reply to one JSON-RPC message. Notifications (no `id`) and
    /// responses (no `method`) get none.
    pub fn handle(&mut self, message: &Value) -> Option<Value> {
        let method = message.get("method")?;
        if method == "notifications/initialized" {
            self.initialized = true;
        }
        let id = message.get("id")?.clone();
        let Some(method) = method.as_str() else {
            return Some(rpc_error(id, -32600, "`method` must be a string"));
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": self.tools })),
            "tools/call" => {
                let started = Instant::now();
                let result = self.call(&params);
                self.record(&params, &result, started.elapsed());
                result
            }
            other => Err((-32601, format!("method not found: {other}"))),
        };
        Some(match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err((code, msg)) => rpc_error(id, code, &msg),
        })
    }

    fn initialize(&mut self, params: &Value) -> Value {
        let info = |key: &str| {
            params["clientInfo"][key]
                .as_str()
                .map(activity::client_field)
                .unwrap_or_default()
        };
        self.client = (info("name"), info("version"));
        let version = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .filter(|v| PROTOCOL_VERSIONS.contains(v))
            .unwrap_or(PROTOCOL_VERSIONS[0]);
        // The app's rules go out even while it is off: they are only sent
        // now, and its tools may appear later in the session.
        let mut instructions = self.app.instructions().to_string();
        if !self.is_on() {
            instructions.push_str(&format!("\n\n{}", self.off_message()));
        }
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": { "listChanged": true } },
            "serverInfo": {
                "name": self.app.server_name(),
                "title": self.app.title(),
                "version": env!("CARGO_PKG_VERSION"),
            },
            "instructions": instructions,
        })
    }

    /// Why there are no tools right now.
    fn off_message(&self) -> String {
        let title = self.app.title();
        match &self.state {
            State::Unreadable(err) => format!(
                "Filament MCP's settings could not be read ({err}), so {title}'s tools are off \
                 until the file is fixed. Tell the user; they can fix it by opening the Filament \
                 MCP app."
            ),
            _ => format!(
                "{title} is turned off in Filament MCP, so its tools are unavailable. If the user \
                 wants you to use {title}, ask them to turn it on in the Filament MCP app; its \
                 tools then appear here."
            ),
        }
    }

    /// Adds a tool call to the activity log: what was asked and how it went,
    /// never what came back.
    fn record(&self, params: &Value, result: &Result<Value, RpcError>, took: Duration) {
        let Some(path) = self.activity_path.as_deref().filter(|_| self.log_enabled) else {
            return;
        };
        let mut entry = Entry {
            t: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64),
            app: self.app.id().to_string(),
            tool: params
                .get("name")
                .and_then(Value::as_str)
                .map(|n| activity::one_line(n, 80))
                .unwrap_or_default(),
            client: self.client.0.clone(),
            client_version: self.client.1.clone(),
            args: params
                .get("arguments")
                .and_then(Value::as_object)
                .map(activity::summarize_args)
                .unwrap_or_default(),
            ms: took.as_millis() as u64,
            ..Entry::default()
        };
        if entry.tool.is_empty() {
            entry.tool = "(no tool name)".to_string();
        }
        match result {
            Ok(result) => {
                let text = result["content"][0]["text"].as_str().unwrap_or("");
                entry.ok = result["isError"] != true;
                if entry.ok {
                    entry.chars = text.chars().count() as u64;
                    entry.count = activity::result_count(text);
                } else {
                    entry.error = activity::error_line(text);
                }
            }
            Err((_, message)) => {
                entry.ok = false;
                entry.error = activity::error_line(message);
            }
        }
        activity::append(path, &entry);
    }

    fn call(&self, params: &Value) -> Result<Value, RpcError> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or((-32602, "tools/call needs a tool `name`".to_string()))?;
        let empty = Args::new();
        let args = match params.get("arguments") {
            None | Some(Value::Null) => &empty,
            Some(Value::Object(map)) => map,
            Some(_) => return Err((-32602, "`arguments` must be an object".to_string())),
        };
        let outcome = match &self.state {
            State::On(provider) => provider
                .call(name, args)
                .ok_or_else(|| (-32602, format!("unknown tool: {name}")))?,
            State::Off | State::Unreadable(_) => Err(self.off_message()),
        };
        let (text, is_error) = match outcome {
            Ok(text) => (text, false),
            Err(err) => (err, true),
        };
        Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": is_error }))
    }
}

/// Serves MCP on stdin and stdout until stdin closes.
pub fn run_stdio(mut server: Server) -> anyhow::Result<()> {
    let (lines_tx, lines) = mpsc::channel::<std::io::Result<String>>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let failed = line.is_err();
            if lines_tx.send(line).is_err() || failed {
                break;
            }
        }
    });
    let mut stdout = std::io::stdout().lock();
    let mut send = |message: &Value| -> std::io::Result<()> {
        serde_json::to_writer(&mut stdout, message)?;
        stdout.write_all(b"\n")?;
        stdout.flush()
    };
    loop {
        let line = match lines.recv_timeout(SETTINGS_POLL) {
            Ok(line) => Some(line?),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        let changed = server.refresh();
        if let Some(line) = line.filter(|l| !l.trim().is_empty())
            && let Some(reply) = server.handle_line(&line)
        {
            send(&reply)?;
        }
        if changed && server.initialized {
            send(&json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}))?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::MailOptions;
    use mail_core::MailDb;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture {
        dir: PathBuf,
        settings: PathBuf,
        server: Server,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A Mail server over an empty scratch cache, with its settings file at
    /// `fixture.settings` (absent at first: the defaults).
    fn fixture() -> Fixture {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "filament-mcp-server-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        MailDb::open(&dir.join("mail.db")).unwrap();
        let options = Options {
            mail: MailOptions {
                db: Some(dir.join("mail.db")),
                config: Some(dir.join("config.toml")),
                reports_dir: Some(dir.join("reports")),
                offline: false,
            },
        };
        let settings = dir.join("filamentmcp/config.toml");
        let server = Server::new(AppKind::Mail, options, settings.clone());
        Fixture {
            dir,
            settings,
            server,
        }
    }

    fn request(server: &mut Server, method: &str, params: Value) -> Value {
        let line =
            json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}).to_string();
        let reply = server.handle_line(&line).expect("a request gets a reply");
        assert_eq!(reply["id"], 7);
        reply
    }

    fn tool_names(server: &mut Server) -> Vec<String> {
        request(server, "tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn initialize_negotiates_the_protocol_version() {
        let mut f = fixture();
        let s = &mut f.server;
        let reply = request(
            s,
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}}),
        );
        assert_eq!(reply["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(reply["result"]["serverInfo"]["name"], "filament-mail");
        assert_eq!(
            reply["result"]["capabilities"]["tools"]["listChanged"],
            true
        );
        let reply = request(s, "initialize", json!({"protocolVersion": "1999-01-01"}));
        assert_eq!(reply["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
    }

    #[test]
    fn notifications_responses_and_bad_input() {
        let mut f = fixture();
        let s = &mut f.server;
        assert!(!s.initialized);
        assert!(
            s.handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .is_none()
        );
        assert!(s.initialized);
        assert!(
            s.handle_line(r#"{"jsonrpc":"2.0","id":3,"result":{}}"#)
                .is_none()
        );
        assert_eq!(s.handle_line("{nope").unwrap()["error"]["code"], -32700);
        assert_eq!(
            request(s, "resources/list", json!({}))["error"]["code"],
            -32601
        );
        assert_eq!(request(s, "ping", Value::Null)["result"], json!({}));
        let unknown = request(
            s,
            "tools/call",
            json!({"name": "send_mail", "arguments": {}}),
        );
        assert_eq!(unknown["error"]["code"], -32602);
        let batch = s
            .handle_line(
                r#"[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","method":"x"}]"#,
            )
            .unwrap();
        assert_eq!(batch.as_array().unwrap().len(), 1);
    }

    #[test]
    fn the_switch_in_the_settings_takes_effect_at_once() {
        let mut f = fixture();
        assert!(f.server.is_on(), "apps are on by default");
        assert_eq!(tool_names(&mut f.server).len(), 7);
        assert!(!f.server.refresh(), "nothing changed");

        let mut config = McpConfig::default();
        config.mail.fetch_from_server = false;
        config.save_to(&f.settings).unwrap();
        assert!(f.server.refresh(), "fewer tools without the server fetch");
        assert!(!tool_names(&mut f.server).contains(&"get_message_source".to_string()));

        config.mail.enabled = false;
        config.save_to(&f.settings).unwrap();
        assert!(f.server.refresh());
        assert!(tool_names(&mut f.server).is_empty());
        let reply = request(
            &mut f.server,
            "tools/call",
            json!({"name": "list_accounts", "arguments": {}}),
        );
        assert_eq!(reply["result"]["isError"], true);
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("turned off in Filament MCP"), "{text}");
        // The app's rules still reach the agent, for when it is turned on.
        let init = request(&mut f.server, "initialize", json!({}));
        let instructions = init["result"]["instructions"].as_str().unwrap();
        assert!(instructions.contains("PRIVACY RULE"), "{instructions}");
        assert!(instructions.contains("turned off"), "{instructions}");

        // A broken settings file keeps the app off.
        config.mail.enabled = true;
        config.save_to(&f.settings).unwrap();
        assert!(f.server.refresh());
        assert!(f.server.is_on());
        std::fs::write(&f.settings, "[mail\nenabled = true\n").unwrap();
        assert!(f.server.refresh());
        assert!(!f.server.is_on());
        let reply = request(
            &mut f.server,
            "tools/call",
            json!({"name": "list_accounts", "arguments": {}}),
        );
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("could not be read"), "{text}");
    }

    fn logged(f: &Fixture) -> Vec<Value> {
        std::fs::read_to_string(f.dir.join("state/activity.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).expect("every line is JSON"))
            .collect()
    }

    fn call_tool(server: &mut Server, name: &str, args: Value) -> Value {
        request(
            server,
            "tools/call",
            json!({"name": name, "arguments": args}),
        )
    }

    /// A fixture whose server logs into its own scratch folder.
    fn logging_fixture() -> Fixture {
        let mut f = fixture();
        let path = f.dir.join("state/activity.jsonl");
        f.server.activity_path = Some(path);
        f
    }

    #[test]
    fn a_tool_call_logs_one_line_without_the_result() {
        let mut f = logging_fixture();
        request(
            &mut f.server,
            "initialize",
            json!({"clientInfo": {"name": "Test Agent", "version": "1.2"}}),
        );
        request(&mut f.server, "tools/list", json!({}));
        assert!(logged(&f).is_empty(), "only tool calls are logged");

        let reply = call_tool(
            &mut f.server,
            "search_messages",
            json!({"query": "line one\nline two", "limit": 3}),
        );
        let result_text = reply["result"]["content"][0]["text"].as_str().unwrap();
        let lines = logged(&f);
        assert_eq!(lines.len(), 1);
        let line = &lines[0];
        assert_eq!(line["app"], "mail");
        assert_eq!(line["tool"], "search_messages");
        assert_eq!(line["client"], "Test Agent");
        assert_eq!(line["client_version"], "1.2");
        assert_eq!(line["args"], "query=line one line two, limit=3");
        assert_eq!(line["ok"], true);
        assert_eq!(line["count"], 0);
        assert_eq!(line["chars"], result_text.chars().count());
        assert!(line["t"].as_i64().unwrap() > 1_700_000_000);
        assert!(line["ms"].is_u64());
        let raw = std::fs::read_to_string(f.dir.join("state/activity.jsonl")).unwrap();
        assert!(
            !raw.contains("limit_reached") && !raw.contains("\"messages\""),
            "{raw}"
        );
    }

    #[test]
    fn errors_and_the_off_state_are_logged() {
        let mut f = logging_fixture();
        call_tool(
            &mut f.server,
            "get_message",
            json!({"row_id": "acc:INBOX:1"}),
        );
        call_tool(&mut f.server, "send_mail", json!({}));
        request(&mut f.server, "tools/call", json!({"arguments": {}}));
        let lines = logged(&f);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["ok"], false);
        assert!(!lines[0]["error"].as_str().unwrap().is_empty());
        assert_eq!(lines[0]["chars"], 0);
        assert_eq!(lines[1]["error"], "unknown tool: send_mail");
        assert_eq!(lines[2]["tool"], "(no tool name)");
        assert_eq!(lines[2]["ok"], false);

        let mut config = McpConfig::default();
        config.mail.enabled = false;
        config.save_to(&f.settings).unwrap();
        assert!(f.server.refresh());
        call_tool(&mut f.server, "list_accounts", json!({}));
        let lines = logged(&f);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[3]["ok"], false);
        assert!(lines[3]["error"].as_str().unwrap().contains("turned off"));

        // Settings that cannot be read leave the log on.
        std::fs::write(&f.settings, "[mail\n").unwrap();
        f.server.refresh();
        assert!(!f.server.is_on());
        call_tool(&mut f.server, "list_accounts", json!({}));
        assert_eq!(logged(&f).len(), 5);
    }

    #[test]
    fn the_switch_stops_the_log_and_keeps_what_is_there() {
        let mut f = logging_fixture();
        call_tool(&mut f.server, "list_accounts", json!({}));
        assert_eq!(logged(&f).len(), 1);

        let mut config = McpConfig {
            activity_log: false,
            ..McpConfig::default()
        };
        config.save_to(&f.settings).unwrap();
        f.server.refresh();
        call_tool(&mut f.server, "list_accounts", json!({}));
        call_tool(&mut f.server, "nonsense", json!({}));
        assert_eq!(logged(&f).len(), 1, "nothing new, nothing deleted");

        config.activity_log = true;
        config.save_to(&f.settings).unwrap();
        f.server.refresh();
        call_tool(&mut f.server, "list_accounts", json!({}));
        assert_eq!(logged(&f).len(), 2);
    }

    #[test]
    fn a_server_without_a_log_path_writes_nothing() {
        let mut f = fixture();
        call_tool(&mut f.server, "list_accounts", json!({}));
        assert!(logged(&f).is_empty());
        assert!(!f.dir.join("state").exists());
    }
}
