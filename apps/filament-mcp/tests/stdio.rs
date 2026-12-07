//! Runs the real binary over stdio against scratch data, the way an MCP
//! client does.

use mail_core::mime::parse_rfc822;
use mail_core::{FolderRole, MailDb};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

const RAW: &str = "Message-ID: <e2e@example.test>\r\nFrom: Bo <bo@example.com>\r\n\
    To: me@example.com\r\nSubject: Broken newsletter\r\nDate: Wed, 4 Mar 2026 08:00:00 +0000\r\n\r\n\
    Body text\r\n";

/// A server process with its own scratch home, so it never sees the user's
/// settings or apps.
struct Session {
    dir: PathBuf,
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
}

impl Session {
    fn start(tag: &str, args: &[&str]) -> Self {
        let dir =
            std::env::temp_dir().join(format!("filament-mcp-e2e-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self::start_in(dir, args)
    }

    fn start_in(dir: PathBuf, args: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_filament-mcp"))
            .args(args)
            .env("HOME", &dir)
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env("XDG_DATA_HOME", dir.join("data"))
            .env("XDG_STATE_HOME", dir.join("state"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            dir,
            child,
            stdin,
            lines,
        }
    }

    fn settings(&self) -> PathBuf {
        self.dir.join("config/filamentmcp/config.toml")
    }

    fn send(&mut self, message: Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    }

    fn receive(&self) -> Value {
        let line = match self.lines.recv_timeout(Duration::from_secs(10)) {
            Ok(line) => line,
            Err(RecvTimeoutError::Timeout) => panic!("no message from the server in 10 s"),
            Err(RecvTimeoutError::Disconnected) => panic!("the server exited"),
        };
        serde_json::from_str(&line).unwrap()
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let reply = self.receive();
        assert_eq!(reply["id"], id, "{reply}");
        reply
    }

    fn initialize(&mut self) -> Value {
        let reply = self.request(
            1,
            "initialize",
            json!({
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "test", "version": "0"}}),
        );
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        reply
    }

    fn tool_text(&mut self, id: u64, name: &str, args: Value) -> (String, bool) {
        let reply = self.request(id, "tools/call", json!({"name": name, "arguments": args}));
        let result = &reply["result"];
        (
            result["content"][0]["text"].as_str().unwrap().to_string(),
            result["isError"].as_bool().unwrap(),
        )
    }

    fn finish(mut self) {
        drop(self.stdin.take());
        assert!(
            self.child.wait().unwrap().success(),
            "exits cleanly at end of input"
        );
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn serves_mail_and_follows_the_switch() {
    let dir = std::env::temp_dir().join(format!("filament-mcp-e2e-mail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("mail.db");
    {
        let mut db = MailDb::open(&db_path).unwrap();
        let parsed = parse_rfc822(
            RAW.as_bytes(),
            "acc",
            FolderRole::Inbox,
            "INBOX",
            5,
            false,
            false,
        );
        db.upsert_parsed_email(&parsed).unwrap();
    }
    let db = db_path.display().to_string();
    let config = dir.join("mail-config.toml").display().to_string();
    let reports = dir.join("reports").display().to_string();
    let args = [
        "serve",
        "mail",
        "--db",
        &db,
        "--config",
        &config,
        "--reports-dir",
        &reports,
        "--offline",
    ];
    let mut s = Session::start_in(dir.clone(), &args);

    let init = s.initialize();
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "filament-mail");

    let (text, is_error) = s.tool_text(2, "search_messages", json!({"query": "newsletter"}));
    assert!(!is_error, "{text}");
    let found: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(found["messages"][0]["row_id"], "acc:INBOX:5");

    let (text, is_error) = s.tool_text(3, "export_message", json!({"row_id": "acc:INBOX:5"}));
    assert!(!is_error, "{text}");
    assert!(text.contains(&reports), "{text}");

    // Turning Mail off in the settings window withdraws its tools at once.
    write(&s.settings(), "[mail]\nenabled = false\n");
    let note = s.receive();
    assert_eq!(note["method"], "notifications/tools/list_changed", "{note}");
    let tools = s.request(4, "tools/list", json!({}));
    assert_eq!(tools["result"]["tools"], json!([]));
    let (text, is_error) = s.tool_text(5, "search_messages", json!({"query": "newsletter"}));
    assert!(
        is_error && text.contains("turned off in Filament MCP"),
        "{text}"
    );

    write(&s.settings(), "[mail]\nenabled = true\n");
    assert_eq!(s.receive()["method"], "notifications/tools/list_changed");
    let tools = s.request(6, "tools/list", json!({}));
    assert_eq!(
        tools["result"]["tools"].as_array().unwrap().len(),
        6,
        "offline: no source fetch"
    );
    s.finish();
}

#[test]
fn serves_shared_documents() {
    let mut s = Session::start("edit", &["serve", "edit"]);
    let notes = s.dir.join("notes");
    write(&notes.join("plan.md"), "# Plan\n\nShip it.\n");
    write(&s.dir.join("elsewhere/private.md"), "no\n");
    write(
        &s.settings(),
        &format!("[edit]\nfolders = [{:?}]\n", notes.display().to_string()),
    );

    let init = s.initialize();
    assert_eq!(init["result"]["serverInfo"]["name"], "filament-edit");
    let (text, is_error) = s.tool_text(2, "list_documents", json!({}));
    assert!(!is_error, "{text}");
    let list: Value = serde_json::from_str(&text).unwrap();
    // Listed as the folder really is named (on Windows, the temp folder may
    // be given by its short 8.3 name).
    let plan = md_core::files::canonicalize(&notes)
        .unwrap()
        .join("plan.md")
        .display()
        .to_string();
    assert_eq!(list["documents"][0]["path"], plan);
    assert_eq!(list["count"], 1);

    let (text, is_error) = s.tool_text(3, "read_document", json!({"path": plan}));
    assert!(
        !is_error && text.ends_with("# Plan\n\nShip it.\n"),
        "{text}"
    );
    let private = s.dir.join("elsewhere/private.md").display().to_string();
    let (text, is_error) = s.tool_text(4, "read_document", json!({"path": private}));
    assert!(is_error && text.contains("not shared"), "{text}");
    s.finish();
}

#[test]
fn rejects_unknown_apps_and_options() {
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_filament-mcp"))
            .args(args)
            .output()
            .unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let (code, err) = run(&["serve", "calendar"]);
    assert_eq!(code, Some(2));
    assert!(err.contains("Filament MCP serves mail, edit"), "{err}");
    let (code, err) = run(&["serve", "edit", "--offline"]);
    assert_eq!(code, Some(2));
    assert!(err.contains("has no option"), "{err}");
    let (code, _) = run(&["--version"]);
    assert_eq!(code, Some(0));
}
