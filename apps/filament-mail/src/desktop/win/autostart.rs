//! Starting at login: a value under the user's `Run` key, as Task Manager's
//! Startup apps page lists it.

use windows_registry::{CURRENT_USER, Key};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Where Task Manager records an entry the user turned off there.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

/// The entry's name, as Task Manager shows it.
const NAME: &str = "Filament Mail";

/// Turns starting at login on or off. Turning it on also lifts a "Disabled" that
/// Task Manager set, since the user has just asked for it here.
pub fn set(enabled: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    set_in(
        CURRENT_USER,
        RUN,
        APPROVED,
        enabled,
        &command(&exe.to_string_lossy()),
    )
}

/// Rewrites the entry so it starts the binary that is running now (it may have
/// moved since the entry was written), leaving Task Manager's choice alone.
pub fn refresh() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    write_entry(CURRENT_USER, RUN, &command(&exe.to_string_lossy()))
}

fn set_in(
    root: &Key,
    run: &str,
    approved: &str,
    enabled: bool,
    command: &str,
) -> Result<(), String> {
    if enabled {
        write_entry(root, run, command)?;
    } else {
        remove_value(root, run)?;
    }
    remove_value(root, approved)
}

fn write_entry(root: &Key, run: &str, command: &str) -> Result<(), String> {
    let key = root.create(run).map_err(|e| e.message())?;
    if key.get_string(NAME).is_ok_and(|old| old == command) {
        return Ok(());
    }
    key.set_string(NAME, command).map_err(|e| e.message())
}

fn remove_value(root: &Key, path: &str) -> Result<(), String> {
    let Ok(key) = root.options().read().write().open(path) else {
        return Ok(());
    };
    match key.remove_value(NAME) {
        Err(e) if e.code() != windows::Win32::Foundation::ERROR_FILE_NOT_FOUND.to_hresult() => {
            Err(e.message())
        }
        _ => Ok(()),
    }
}

/// The command line: the path in quotes, as a path with spaces needs.
fn command(exe: &str) -> String {
    format!("\"{exe}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_quotes_the_path() {
        assert_eq!(
            command(r"C:\Program Files\Filament\filament-mail.exe"),
            r#""C:\Program Files\Filament\filament-mail.exe""#
        );
    }

    /// Against a scratch key of the test's own, never the real `Run` key.
    #[test]
    fn turning_it_on_and_off_writes_and_removes_the_entry() {
        let scratch = format!(r"Software\FilamentMailTest-{}", std::process::id());
        let run = format!(r"{scratch}\Run");
        let approved = format!(r"{scratch}\Approved");
        let root = CURRENT_USER;
        let entry = || root.open(&run).and_then(|k| k.get_string(NAME)).ok();

        // Task Manager turned it off earlier.
        root.create(&approved)
            .unwrap()
            .set_bytes(
                NAME,
                windows_registry::Type::Bytes,
                &[3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            )
            .unwrap();
        set_in(root, &run, &approved, true, r#""C:\a b\mail.exe""#).unwrap();
        assert_eq!(entry().as_deref(), Some(r#""C:\a b\mail.exe""#));
        assert!(
            root.open(&approved).unwrap().get_value(NAME).is_err(),
            "lifted"
        );

        // The binary moved.
        write_entry(root, &run, r#""C:\c\mail.exe""#).unwrap();
        assert_eq!(entry().as_deref(), Some(r#""C:\c\mail.exe""#));

        set_in(root, &run, &approved, false, "").unwrap();
        assert_eq!(entry(), None);
        // Off again, with nothing there, is fine.
        set_in(root, &run, &approved, false, "").unwrap();

        root.remove_tree(&scratch).unwrap();
    }
}
