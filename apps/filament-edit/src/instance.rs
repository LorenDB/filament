//! One Edit per session. The first to start owns the app's name on the
//! session bus and serves `org.freedesktop.Application` there; a later
//! `filament-edit notes.md` hands its files to it (`Open`), or with no files
//! asks it to come forward (`Activate`), passing on the activation token it
//! was launched with, and exits. `--new-window` starts a separate instance as
//! before, with its own recovery folder. Without a session bus, every launch
//! runs on its own.
//!
//! In a Flatpak, an app may own its own ID on the bus without any extra
//! permission, and the instances of one app may talk to each other there.
//!
//! Elsewhere (Windows) there is no session bus, and every launch runs on its
//! own.

use futures::channel::mpsc::UnboundedSender;
use md_core::{LinkTarget, classify_target, files::normalize_path};
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use {
    md_core::file_uri,
    std::collections::HashMap,
    zbus::blocking::Connection,
    zbus::fdo::{RequestNameFlags, RequestNameReply},
    zbus::zvariant::{OwnedValue, Value},
};

/// Wayland `app_id`, X11 `WM_CLASS`, bus name and desktop entry name.
pub const APP_ID: &str = "dev.lorendb.FilamentEdit";
#[cfg(target_os = "linux")]
const PATH: &str = "/dev/lorendb/FilamentEdit";
#[cfg(target_os = "linux")]
const INTERFACE: &str = "org.freedesktop.Application";

/// What the command line asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Launch {
    /// `--demo`: a sample document, nothing saved or restored.
    pub demo: bool,
    /// `--new-window` / `--new-instance`: run separately even when Edit is
    /// already running.
    pub new_instance: bool,
    /// The files and folders to open, absolute.
    pub paths: Vec<PathBuf>,
}

impl Launch {
    /// Reads the arguments (without the program name). Paths are made
    /// absolute against `cwd`, so another process can open them; after
    /// `--`, everything is a path.
    pub fn from_args(args: impl IntoIterator<Item = String>, cwd: &Path) -> Self {
        let mut launch = Self::default();
        let mut options = true;
        for arg in args {
            if options {
                match arg.as_str() {
                    "--demo" => {
                        launch.demo = true;
                        continue;
                    }
                    "--new-window" | "--new-instance" => {
                        launch.new_instance = true;
                        continue;
                    }
                    "--" => {
                        options = false;
                        continue;
                    }
                    _ => {}
                }
            }
            if !arg.is_empty() {
                launch.paths.push(absolute(&arg, cwd));
            }
        }
        launch
    }

    /// Whether this launch should go to an Edit that is already running.
    /// The demo runs on its own, as it saves nothing.
    pub fn joins_running(&self) -> bool {
        !self.demo && !self.new_instance
    }
}

/// `arg` as an absolute path: relative to `cwd`, or from a `file://` URI.
fn absolute(arg: &str, cwd: &Path) -> PathBuf {
    if arg.starts_with("file://")
        && let Some(LinkTarget::Path { path, .. }) = classify_target(arg, None)
    {
        return path;
    }
    let path = Path::new(arg);
    if path.is_absolute() {
        normalize_path(path)
    } else {
        normalize_path(&cwd.join(path))
    }
}

/// A later launch's request, for the running Edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// Files and folders to open; none to just come forward.
    pub paths: Vec<PathBuf>,
    /// The token the launch was given, to come forward with.
    pub activation_token: Option<String>,
}

#[cfg(target_os = "linux")]
impl Request {
    fn new(uris: &[String], platform_data: &HashMap<String, OwnedValue>) -> Self {
        let paths = uris
            .iter()
            .filter_map(|uri| match classify_target(uri, None) {
                Some(LinkTarget::Path { path, .. }) => Some(path),
                _ => None,
            })
            .collect();
        let activation_token = platform_data
            .get("activation-token")
            .and_then(|v| v.downcast_ref::<&str>().ok())
            .filter(|t| !t.is_empty())
            .map(str::to_string);
        Self {
            paths,
            activation_token,
        }
    }
}

/// `org.freedesktop.Application`, as the running Edit serves it.
#[cfg(target_os = "linux")]
struct Application {
    requests: UnboundedSender<Request>,
}

#[cfg(target_os = "linux")]
#[zbus::interface(name = "org.freedesktop.Application")]
impl Application {
    /// Comes forward.
    fn activate(&self, platform_data: HashMap<String, OwnedValue>) {
        let _ = self
            .requests
            .unbounded_send(Request::new(&[], &platform_data));
    }

    /// Opens files (`file://` URIs) and comes forward.
    fn open(&self, uris: Vec<String>, platform_data: HashMap<String, OwnedValue>) {
        let _ = self
            .requests
            .unbounded_send(Request::new(&uris, &platform_data));
    }

    /// Edit exports no actions; comes forward.
    fn activate_action(
        &self,
        _action_name: String,
        _parameter: Vec<OwnedValue>,
        platform_data: HashMap<String, OwnedValue>,
    ) {
        let _ = self
            .requests
            .unbounded_send(Request::new(&[], &platform_data));
    }
}

// Off Linux every launch runs on its own.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub enum Claim {
    /// This is the instance. Keep the connection for as long as it runs: it
    /// holds the name and serves the requests.
    First(Bus),
    /// Another instance is running and took over this launch: exit.
    HandedOver,
    /// No session bus: run on its own.
    NoBus,
}

/// The session bus connection that holds the app's name.
#[cfg(target_os = "linux")]
pub type Bus = Connection;
#[cfg(not(target_os = "linux"))]
pub struct Bus;

/// Without a session bus there is no running Edit to hand `launch` to.
#[cfg(not(target_os = "linux"))]
pub fn claim(_requests: UnboundedSender<Request>, _launch: &Launch) -> Claim {
    Claim::NoBus
}

/// Claims the session's instance, or hands `launch` to the one that has it.
/// Requests from later launches arrive on `requests`.
#[cfg(target_os = "linux")]
pub fn claim(requests: UnboundedSender<Request>, launch: &Launch) -> Claim {
    let Ok(conn) = Connection::session() else {
        return Claim::NoBus;
    };
    if conn
        .object_server()
        .at(PATH, Application { requests })
        .is_err()
    {
        return Claim::First(conn);
    }
    match conn.request_name_with_flags(APP_ID, RequestNameFlags::DoNotQueue.into()) {
        Err(zbus::Error::NameTaken) | Ok(RequestNameReply::Exists | RequestNameReply::InQueue) => {
            // An owner that doesn't answer (stuck, or an older Edit without
            // this interface) shouldn't keep this one from starting.
            match hand_over(&conn, launch) {
                Ok(()) => Claim::HandedOver,
                Err(_) => Claim::First(conn),
            }
        }
        _ => Claim::First(conn),
    }
}

#[cfg(target_os = "linux")]
fn hand_over(conn: &Connection, launch: &Launch) -> zbus::Result<()> {
    let mut platform_data: HashMap<&str, Value> = HashMap::new();
    for (var, key) in [
        ("XDG_ACTIVATION_TOKEN", "activation-token"),
        ("DESKTOP_STARTUP_ID", "desktop-startup-id"),
    ] {
        if let Some(value) = std::env::var(var).ok().filter(|v| !v.is_empty()) {
            platform_data.insert(key, Value::from(value));
        }
    }
    if launch.paths.is_empty() {
        conn.call_method(
            Some(APP_ID),
            PATH,
            Some(INTERFACE),
            "Activate",
            &(platform_data,),
        )?;
    } else {
        let uris: Vec<String> = launch.paths.iter().map(|p| file_uri(p)).collect();
        conn.call_method(
            Some(APP_ID),
            PATH,
            Some(INTERFACE),
            "Open",
            &(uris, platform_data),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The absolute path `/`-separated `path` names: on the C: drive on
    /// Windows.
    fn abs(path: &str) -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(format!("C:{}", path.replace('/', "\\")))
        } else {
            PathBuf::from(path)
        }
    }

    fn launch(args: &[&str]) -> Launch {
        Launch::from_args(
            args.iter().map(|a| a.to_string()),
            &abs("/nonexistent-cwd/notes"),
        )
    }

    #[test]
    fn paths_are_made_absolute_against_the_working_folder() {
        let srv = abs("/srv/x.md");
        let uri = if cfg!(windows) {
            "file:///C:/tmp/d%20e.md"
        } else {
            "file:///tmp/d%20e.md"
        };
        let got = launch(&["a.md", "../b c.md", srv.to_str().unwrap(), "./sub/", uri]);
        assert_eq!(
            got.paths,
            [
                abs("/nonexistent-cwd/notes/a.md"),
                abs("/nonexistent-cwd/b c.md"),
                abs("/srv/x.md"),
                abs("/nonexistent-cwd/notes/sub"),
                abs("/tmp/d e.md"),
            ]
        );
        assert!(got.joins_running());
    }

    #[test]
    fn flags_pick_how_edit_runs() {
        assert_eq!(launch(&[]), Launch::default());
        assert!(launch(&[]).joins_running());
        let separate = launch(&["--new-window", "a.md"]);
        assert!(separate.new_instance && !separate.joins_running());
        assert_eq!(separate.paths.len(), 1);
        assert!(launch(&["--new-instance"]).new_instance);
        let demo = launch(&["--demo"]);
        assert!(demo.demo && !demo.joins_running());
        // After `--`, a name that looks like a flag is a file.
        let file = launch(&["--", "--demo"]);
        assert!(!file.demo);
        assert_eq!(file.paths, [abs("/nonexistent-cwd/notes/--demo")]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn requests_carry_paths_and_the_activation_token() {
        let paths = [PathBuf::from("/n/a b#1.md"), PathBuf::from("/n/é.md")];
        let uris: Vec<String> = paths.iter().map(|p| file_uri(p)).collect();
        let mut data = HashMap::new();
        data.insert(
            "activation-token".to_string(),
            OwnedValue::try_from(Value::from("tok-123")).unwrap(),
        );
        let request = Request::new(&uris, &data);
        assert_eq!(request.paths, paths);
        assert_eq!(request.activation_token.as_deref(), Some("tok-123"));
        // Other URIs, and an empty token, are left out.
        let mut data = HashMap::new();
        data.insert(
            "activation-token".to_string(),
            OwnedValue::try_from(Value::from("")).unwrap(),
        );
        let request = Request::new(&["https://example.com/".to_string()], &data);
        assert_eq!(
            request,
            Request {
                paths: vec![],
                activation_token: None
            }
        );
    }
}
