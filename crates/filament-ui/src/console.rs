//! Command-line modes of apps that are Windows GUI programs.
//!
//! On Windows every app is built as a GUI program (`windows_subsystem =
//! "windows"`), so starting one opens no terminal window. A GUI program gets
//! no console, though, and what a command-line mode (`--help`, Wallpapers'
//! `render`) prints would go nowhere when it is run from a terminal.

/// Lets a command-line mode print to the terminal it was started from, if
/// any. Does nothing where its output already goes somewhere (a pipe, a file,
/// an MCP client's stdio) and off Windows.
pub fn attach_parent_console() {
    #[cfg(windows)]
    attach();
}

#[cfg(windows)]
fn attach() {
    use std::os::windows::io::IntoRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE,
        STD_OUTPUT_HANDLE, SetStdHandle,
    };

    // SAFETY: these calls take no pointers.
    let missing = |which: STD_HANDLE| {
        unsafe { GetStdHandle(which) }.map_or(true, |h| h.is_invalid() || h.0.is_null())
    };
    if !missing(STD_OUTPUT_HANDLE) || unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_err() {
        return;
    }
    for which in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        if missing(which)
            && let Ok(console) = std::fs::OpenOptions::new().write(true).open("CONOUT$")
        {
            // SAFETY: the handle is open, and stays open for as long as the
            // process runs (it is never closed).
            let _ = unsafe { SetStdHandle(which, HANDLE(console.into_raw_handle())) };
        }
    }
}
