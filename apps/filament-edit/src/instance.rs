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
//! On Windows the first Edit serves a named pipe instead, named for the user
//! and their logon session (`pipe`). A later launch checks that the pipe's
//! server runs as the same user, lets it take the foreground, writes its paths
//! there, and exits once the running Edit says it took them; if it doesn't
//! answer, or refuses, the launch runs on its own.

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

// Elsewhere every launch runs on its own.
#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
pub enum Claim {
    /// This is the instance. Keep the connection for as long as it runs: it
    /// holds the name and serves the requests.
    First(Bus),
    /// Another instance is running and took over this launch: exit.
    HandedOver,
    /// No session bus (or pipe) to claim or join: run on its own.
    NoBus,
}

/// The session bus connection that holds the app's name.
#[cfg(target_os = "linux")]
pub type Bus = Connection;
/// Nothing: on Windows a thread serves the pipe for as long as Edit runs.
#[cfg(not(target_os = "linux"))]
pub struct Bus;

/// Claims the session's instance, or hands `launch` to the one that has it.
/// Requests from later launches arrive on `requests`.
#[cfg(windows)]
pub fn claim(requests: UnboundedSender<Request>, launch: &Launch) -> Claim {
    pipe::claim(requests, launch)
}

/// Without a session bus there is no running Edit to hand `launch` to.
#[cfg(not(any(target_os = "linux", windows)))]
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

/// The instance on Windows: a named pipe per user and logon session.
///
/// A launch writes one request: its length in bytes (`u32`, little-endian),
/// then UTF-16LE text, which is `MAGIC` and each path, every
/// one followed by a NUL. The running Edit answers with one byte, `1` if it
/// took the request, and waits for the launch to hang up.
#[cfg(windows)]
mod pipe {
    use super::{APP_ID, Bus, Claim, Launch, Request};
    use futures::channel::mpsc::UnboundedSender;
    use std::ffi::OsString;
    use std::fs::{File, OpenOptions};
    use std::io::{self, Read, Write};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::Duration;
    use windows::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE,
        WIN32_ERROR,
    };
    use windows::Win32::Security::{
        GetLengthSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenSessionId, TokenUser,
    };
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_ANONYMOUS,
    };
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId,
        PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
        PIPE_WAIT, WaitNamedPipeW,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
    use windows::core::{HRESULT, PCWSTR};

    /// What a request starts with, so that an Edit speaking another version of
    /// this refuses a request rather than misreading it.
    pub(super) const MAGIC: &str = "dev.lorendb.FilamentEdit/open/1";
    /// The longest request read, in bytes: far more than a command line holds.
    const MAX_REQUEST: u32 = 1 << 20;
    /// The running Edit's answer when it took a request.
    const TAKEN: u8 = 1;
    /// How long a launch waits for the running Edit to answer.
    const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
    /// How long a launch waits, each time, while every instance of the pipe is
    /// busy answering other launches.
    const BUSY_WAIT_MS: u32 = 2000;

    pub fn claim(requests: UnboundedSender<Request>, launch: &Launch) -> Claim {
        let Ok((user, session)) = current_user() else {
            return Claim::NoBus;
        };
        let Some(sid) = sid_string(&user) else {
            return Claim::NoBus;
        };
        let name = format!(r"\\.\pipe\{APP_ID}-{sid}-{session}");
        claim_name(&name, &user, requests, launch)
    }

    /// Claims the pipe `name`, or hands `launch` to the Edit of `user` that
    /// has it.
    pub(super) fn claim_name(
        name: &str,
        user: &[u8],
        requests: UnboundedSender<Request>,
        launch: &Launch,
    ) -> Claim {
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // Twice, for an Edit that quits between claiming and connecting.
        for _ in 0..2 {
            match create_instance(&wide, true) {
                Ok(pipe) => {
                    let serving = std::thread::Builder::new()
                        .name("instance".into())
                        .spawn(move || serve(wide, pipe, requests));
                    return match serving {
                        Ok(_) => Claim::First(Bus),
                        Err(_) => Claim::NoBus,
                    };
                }
                // Another Edit has the name.
                Err(e) if is(&e, ERROR_ACCESS_DENIED) => {}
                Err(_) => return Claim::NoBus,
            }
            match connect(name, &wide) {
                Ok(pipe) => {
                    return match hand_over(pipe, user, launch) {
                        Ok(true) => Claim::HandedOver,
                        // Another user's pipe, or an Edit that is stuck,
                        // quitting or of another version: it keeps the name,
                        // and this one runs on its own.
                        _ => Claim::NoBus,
                    };
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return Claim::NoBus,
            }
        }
        Claim::NoBus
    }

    fn is(error: &io::Error, code: WIN32_ERROR) -> bool {
        error.raw_os_error() == Some(code.0 as i32)
    }

    /// A new instance of the pipe `name` (NUL-terminated); when `first`, only
    /// if no other instance exists. The default security lets only this user,
    /// administrators and the system write to it.
    fn create_instance(name: &[u16], first: bool) -> io::Result<File> {
        let open_mode = if first {
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            PIPE_ACCESS_DUPLEX
        };
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                open_mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                64,
                64 * 1024,
                0,
                None,
            )
        };
        if handle.is_invalid() {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_handle(handle.0) })
    }

    /// Answers launches for as long as Edit runs. An instance of the pipe is
    /// always open, so that the name stays this Edit's: the next one is
    /// created before a launch is answered.
    fn serve(name: Vec<u16>, mut listening: File, requests: UnboundedSender<Request>) {
        loop {
            let handle = HANDLE(listening.as_raw_handle());
            match unsafe { ConnectNamedPipe(handle, None) } {
                Ok(()) => {}
                Err(e) if e.code() == HRESULT::from_win32(ERROR_PIPE_CONNECTED.0) => {}
                // The launch hung up before it was answered.
                Err(e) if e.code() == HRESULT::from_win32(ERROR_NO_DATA.0) => {
                    let _ = unsafe { DisconnectNamedPipe(handle) };
                    continue;
                }
                Err(_) => return,
            }
            if requests.is_closed() {
                // Edit is quitting: give up the name, so that the next launch
                // runs on its own.
                return;
            }
            match create_instance(&name, false) {
                Ok(next) => {
                    // A launch that never writes holds up only its own thread.
                    let mut pipe = std::mem::replace(&mut listening, next);
                    let requests = requests.clone();
                    let _ = std::thread::Builder::new()
                        .name("instance request".into())
                        .spawn(move || answer(&mut pipe, &requests));
                }
                Err(_) => {
                    answer(&mut listening, &requests);
                    let _ = unsafe { DisconnectNamedPipe(handle) };
                }
            }
        }
    }

    /// Reads a launch's request, passes it on, and answers whether it was
    /// taken.
    fn answer(pipe: &mut File, requests: &UnboundedSender<Request>) {
        let taken = read_request(pipe).is_ok_and(|paths| {
            requests
                .unbounded_send(Request {
                    paths,
                    activation_token: None,
                })
                .is_ok()
        });
        if pipe.write_all(&[u8::from(taken)]).is_ok() {
            // Wait for the launch to read the answer and hang up.
            let _ = io::copy(
                &mut Read::take(&mut *pipe, u64::from(MAX_REQUEST)),
                &mut io::sink(),
            );
        }
    }

    /// Opens the running Edit's pipe, waiting while it answers other
    /// launches.
    fn connect(name: &str, wide: &[u16]) -> io::Result<File> {
        for _ in 0..5 {
            let opened = OpenOptions::new()
                .read(true)
                .write(true)
                // The running Edit needn't act as this user.
                .security_qos_flags(SECURITY_ANONYMOUS.0)
                .open(name);
            match opened {
                Err(e) if is(&e, ERROR_PIPE_BUSY) => {
                    let _ = unsafe { WaitNamedPipeW(PCWSTR(wide.as_ptr()), BUSY_WAIT_MS) };
                }
                opened => return opened,
            }
        }
        Err(io::ErrorKind::TimedOut.into())
    }

    /// Hands `launch` to the Edit serving `pipe`, if it runs as `user`.
    /// Whether it took it.
    fn hand_over(mut pipe: File, user: &[u8], launch: &Launch) -> io::Result<bool> {
        let mut server = 0;
        unsafe { GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut server) }?;
        // Anyone may create a pipe of any name: only this user's own Edit
        // hears what is being opened.
        if process_user(server)? != user {
            return Ok(false);
        }
        // Windows lets the program the person just launched take the
        // foreground; pass that on, so that the running Edit can come forward.
        let _ = unsafe { AllowSetForegroundWindow(server) };
        let request = encode_request(&launch.paths);
        let (answered, answer) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reply = [0];
            let sent = pipe
                .write_all(&request)
                .and_then(|()| pipe.read_exact(&mut reply));
            // Hang up first: the running Edit waits for it.
            drop(pipe);
            let _ = answered.send(sent.is_ok() && reply[0] == TAKEN);
        });
        // A running Edit that doesn't answer (stuck) shouldn't keep this one
        // from starting.
        Ok(answer.recv_timeout(ANSWER_TIMEOUT).unwrap_or(false))
    }

    /// `paths` as a request, its length first.
    pub(super) fn encode_request(paths: &[PathBuf]) -> Vec<u8> {
        let mut text: Vec<u16> = MAGIC.encode_utf16().collect();
        text.push(0);
        for path in paths {
            text.extend(path.as_os_str().encode_wide());
            text.push(0);
        }
        let len = u32::try_from(text.len() * 2).unwrap_or(u32::MAX);
        let mut bytes = len.to_le_bytes().to_vec();
        bytes.extend(text.iter().flat_map(|unit| unit.to_le_bytes()));
        bytes
    }

    /// The paths of a request, the absolute ones. Fails on anything that isn't
    /// a request of this version.
    pub(super) fn read_request(from: &mut impl Read) -> io::Result<Vec<PathBuf>> {
        let invalid = || io::Error::from(io::ErrorKind::InvalidData);
        let mut len = [0; 4];
        from.read_exact(&mut len)?;
        let len = u32::from_le_bytes(len);
        if len > MAX_REQUEST || len % 2 != 0 {
            return Err(invalid());
        }
        let mut bytes = vec![0; len as usize];
        from.read_exact(&mut bytes)?;
        let text: Vec<u16> = bytes
            .as_chunks()
            .0
            .iter()
            .map(|&unit| u16::from_le_bytes(unit))
            .collect();
        let Some((0, text)) = text.split_last() else {
            return Err(invalid());
        };
        let mut fields = text.split(|&unit| unit == 0);
        let magic: Vec<u16> = MAGIC.encode_utf16().collect();
        if fields.next() != Some(&magic[..]) {
            return Err(invalid());
        }
        Ok(fields
            .map(|path| PathBuf::from(OsString::from_wide(path)))
            .filter(|path| path.is_absolute())
            .collect())
    }

    /// This process's user (their SID) and logon session.
    pub(super) fn current_user() -> io::Result<(Vec<u8>, u32)> {
        let token = process_token(unsafe { GetCurrentProcess() })?;
        let token = HANDLE(token.as_raw_handle());
        let mut session = 0u32;
        let mut len = 0;
        unsafe {
            GetTokenInformation(
                token,
                TokenSessionId,
                Some((&raw mut session).cast()),
                size_of::<u32>() as u32,
                &mut len,
            )
        }?;
        Ok((token_user(token)?, session))
    }

    /// The SID of the user process `pid` runs as.
    fn process_user(pid: u32) -> io::Result<Vec<u8>> {
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }?;
        let process = unsafe { OwnedHandle::from_raw_handle(process.0) };
        let token = process_token(HANDLE(process.as_raw_handle()))?;
        token_user(HANDLE(token.as_raw_handle()))
    }

    fn process_token(process: HANDLE) -> io::Result<OwnedHandle> {
        let mut token = HANDLE::default();
        unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }?;
        Ok(unsafe { OwnedHandle::from_raw_handle(token.0) })
    }

    /// The SID of `token`'s user.
    fn token_user(token: HANDLE) -> io::Result<Vec<u8>> {
        let mut len = 0;
        // Fails, saying how much room it needs.
        let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut len) };
        // Of u64s, to align the `TOKEN_USER`, which starts with a pointer.
        let mut info = vec![0u64; (len as usize).div_ceil(8)];
        unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                Some(info.as_mut_ptr().cast()),
                len,
                &mut len,
            )
        }?;
        let sid = unsafe { (*info.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        let sid_len = unsafe { GetLengthSid(sid) } as usize;
        Ok(unsafe { std::slice::from_raw_parts(sid.0.cast::<u8>(), sid_len) }.to_vec())
    }

    /// A SID in its usual text form, `S-1-5-21-…`.
    pub(super) fn sid_string(sid: &[u8]) -> Option<String> {
        let (&revision, rest) = sid.split_first()?;
        let (&count, rest) = rest.split_first()?;
        let (authority, subs) = rest.split_at_checked(6)?;
        if subs.len() != usize::from(count) * 4 {
            return None;
        }
        let authority = authority
            .iter()
            .fold(0u64, |sum, &byte| sum << 8 | u64::from(byte));
        let mut text = format!("S-{revision}-{authority}");
        for &sub in subs.as_chunks().0 {
            text.push_str(&format!("-{}", u32::from_le_bytes(sub)));
        }
        Some(text)
    }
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

    #[cfg(windows)]
    #[test]
    fn pipe_requests_carry_any_path() {
        use std::ffi::OsString;
        use std::io::Cursor;
        use std::os::windows::ffi::OsStringExt;
        let mut odd: Vec<u16> = r"C:\n\".encode_utf16().collect();
        // A lone surrogate is a valid Windows file name, but not Unicode.
        odd.extend([0xD800, u16::from(b'x')]);
        let paths = vec![
            abs("/n/a b#1.md"),
            abs("/n/é 😀.md"),
            PathBuf::from(OsString::from_wide(&odd)),
            PathBuf::from(r"\\server\share\c.md"),
        ];
        let bytes = pipe::encode_request(&paths);
        assert_eq!(
            u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize,
            bytes.len() - 4
        );
        assert_eq!(pipe::read_request(&mut Cursor::new(&bytes)).unwrap(), paths);
        // No paths: just come forward.
        let bytes = pipe::encode_request(&[]);
        assert_eq!(
            pipe::read_request(&mut Cursor::new(&bytes)).unwrap(),
            Vec::<PathBuf>::new()
        );
    }

    #[cfg(windows)]
    #[test]
    fn pipe_requests_of_another_kind_are_refused() {
        use std::io::Cursor;
        let read = |bytes: &[u8]| pipe::read_request(&mut Cursor::new(bytes));
        let frame = |text: &str| {
            let units: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let mut bytes = (units.len() as u32).to_le_bytes().to_vec();
            bytes.extend(units);
            bytes
        };
        // Another version, no terminating NUL, an odd length, too long, cut
        // short.
        assert!(read(&frame("dev.lorendb.FilamentEdit/open/2\0C:\\a.md\0")).is_err());
        assert!(read(&frame(&format!("{}\0C:\\a.md", pipe::MAGIC))).is_err());
        assert!(read(&[3, 0, 0, 0, 1, 2, 3]).is_err());
        assert!(read(&(u32::MAX - 1).to_le_bytes()).is_err());
        let whole = pipe::encode_request(&[abs("/a.md")]);
        assert!(read(&whole[..whole.len() - 1]).is_err());
        // Relative paths, which would open against the wrong folder, are
        // left out.
        let got = read(&frame(&format!("{}\0a.md\0C:\\b.md\0\0", pipe::MAGIC))).unwrap();
        assert_eq!(got, [PathBuf::from(r"C:\b.md")]);
    }

    #[cfg(windows)]
    #[test]
    fn sids_read_as_text() {
        let mut sid = vec![1, 4, 0, 0, 0, 0, 0, 5];
        for sub in [21u32, 1_234_567_890, 42, 1001] {
            sid.extend(sub.to_le_bytes());
        }
        assert_eq!(
            pipe::sid_string(&sid).as_deref(),
            Some("S-1-5-21-1234567890-42-1001")
        );
        assert_eq!(pipe::sid_string(&sid[..sid.len() - 1]), None);
        assert_eq!(pipe::sid_string(&[1]), None);
        let (user, _) = pipe::current_user().unwrap();
        assert!(pipe::sid_string(&user).unwrap().starts_with("S-1-"));
    }

    /// A pipe name of this test's own.
    #[cfg(windows)]
    fn test_pipe(test: &str) -> String {
        format!(r"\\.\pipe\{APP_ID}-test-{}-{test}", std::process::id())
    }

    #[cfg(windows)]
    #[test]
    fn a_later_launch_hands_its_paths_to_the_first() {
        use futures::{StreamExt, channel::mpsc::unbounded, executor::block_on};
        let name = test_pipe("hand-over");
        let (user, _) = pipe::current_user().unwrap();
        let (tx, mut requests) = unbounded();
        assert!(matches!(
            pipe::claim_name(&name, &user, tx, &Launch::default()),
            Claim::First(_)
        ));
        for paths in [vec![abs("/n/a.md"), abs("/n/b c")], vec![]] {
            let later = Launch {
                paths: paths.clone(),
                ..Launch::default()
            };
            let (tx, _) = unbounded();
            assert!(matches!(
                pipe::claim_name(&name, &user, tx, &later),
                Claim::HandedOver
            ));
            assert_eq!(
                block_on(requests.next()),
                Some(Request {
                    paths,
                    activation_token: None
                })
            );
        }
        // A pipe of that name served by someone else isn't told anything.
        let mut stranger = vec![1, 1, 0, 0, 0, 0, 0, 1];
        stranger.extend(0u32.to_le_bytes());
        let (tx, _) = unbounded();
        assert!(matches!(
            pipe::claim_name(&name, &stranger, tx, &Launch::default()),
            Claim::NoBus
        ));
        assert!(requests.try_recv().is_err(), "nothing more arrived");
    }

    #[cfg(windows)]
    #[test]
    fn a_quitting_edit_refuses_launches_and_frees_the_name() {
        use futures::channel::mpsc::unbounded;
        let name = test_pipe("quitting");
        let (user, _) = pipe::current_user().unwrap();
        let (tx, requests) = unbounded();
        assert!(matches!(
            pipe::claim_name(&name, &user, tx, &Launch::default()),
            Claim::First(_)
        ));
        drop(requests);
        let launch = Launch {
            paths: vec![abs("/n/a.md")],
            ..Launch::default()
        };
        let (tx, _) = unbounded();
        assert!(matches!(
            pipe::claim_name(&name, &user, tx, &launch),
            Claim::NoBus
        ));
        let (tx, _later) = unbounded();
        assert!(matches!(
            pipe::claim_name(&name, &user, tx, &launch),
            Claim::First(_)
        ));
    }
}
