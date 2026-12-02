//! Starting at login: an XDG autostart entry, or in a Flatpak sandbox (which can't
//! write one) the Background portal.

use super::APP_ID;
use std::path::PathBuf;

const REASON: &str = "Check for new mail and show notifications while the window is closed";

pub fn in_flatpak() -> bool {
    std::path::Path::new("/.flatpak-info").exists()
}

/// Turns starting at login on or off. In a sandbox the portal request also asks to
/// keep running with no window open, so it is made when closing to the tray is
/// turned on too. Blocks (the portal may ask the user): call it off the UI thread.
pub fn set(enabled: bool) -> Result<(), String> {
    if in_flatpak() {
        portal_request(enabled)
    } else if enabled {
        write_entry()
    } else {
        remove_entry()
    }
}

/// Rewrites the autostart entry so it starts the binary that is running now (it may
/// have moved since the entry was written). Flatpak entries are the portal's.
pub fn refresh() -> Result<(), String> {
    if in_flatpak() { Ok(()) } else { write_entry() }
}

fn portal_request(auto_start: bool) -> Result<(), String> {
    use ashpd::desktop::background::Background;
    let response = futures::executor::block_on(async {
        Background::request()
            .reason(REASON)
            .auto_start(auto_start)
            .command(&["filament-mail"])
            .dbus_activatable(false)
            .send()
            .await?
            .response()
    })
    .map_err(|e| e.to_string())?;
    if auto_start && !response.auto_start() {
        return Err("starting at login was not allowed".into());
    }
    Ok(())
}

fn entry_path() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(config.join("autostart").join(format!("{APP_ID}.desktop")))
}

fn write_entry() -> Result<(), String> {
    let path = entry_path().ok_or("no home directory")?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let contents = entry(&exe.to_string_lossy());
    if std::fs::read_to_string(&path).is_ok_and(|old| old == contents) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, contents).map_err(|e| e.to_string())
}

fn remove_entry() -> Result<(), String> {
    let Some(path) = entry_path() else { return Ok(()) };
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

fn entry(exe: &str) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Filament Mail\n\
         Comment={REASON}\n\
         Exec={}\n\
         Icon={APP_ID}\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n",
        exec_arg(exe)
    )
}

/// Quotes an `Exec` argument as the Desktop Entry spec asks.
fn exec_arg(arg: &str) -> String {
    if arg.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c)) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    for c in arg.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        if c == '%' {
            out.push('%');
        }
        out.push(c);
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_paths_are_quoted_when_needed() {
        assert_eq!(exec_arg("/usr/bin/filament-mail"), "/usr/bin/filament-mail");
        assert_eq!(
            exec_arg("/home/me/My Apps/filament-mail"),
            "\"/home/me/My Apps/filament-mail\""
        );
        assert_eq!(exec_arg("/opt/a$b/100%"), "\"/opt/a\\$b/100%%\"");
        assert!(entry("/usr/bin/filament-mail").contains("\nExec=/usr/bin/filament-mail\n"));
    }
}
