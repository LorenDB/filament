//! Where the Filament apps keep their files, before each adds its own folder
//! name (`filamentmail`, `filamentedit`, …).
//!
//! On Linux these are the XDG base directories: `$XDG_CONFIG_HOME`, else
//! `~/.config`, and so on. On Windows a set `XDG_*_HOME` still wins (the
//! tests set them), and otherwise settings go to the roaming `%APPDATA%` and
//! everything else to the local `%LOCALAPPDATA%`, as Windows apps keep them.
//!
//! Each is `None` when the environment names no such folder.

use std::ffi::OsString;
use std::path::PathBuf;

/// The user's home folder: `$HOME`, or on Windows `%USERPROFILE%`.
pub fn home() -> Option<PathBuf> {
    if cfg!(windows) {
        var("USERPROFILE").or_else(|| var("HOME"))
    } else {
        var("HOME")
    }
}

/// Settings: `$XDG_CONFIG_HOME`, `~/.config`, or `%APPDATA%`.
pub fn config_home() -> Option<PathBuf> {
    base("XDG_CONFIG_HOME", ".config", Windows::Roaming)
}

/// Data kept for good, such as Mail's cache: `$XDG_DATA_HOME`,
/// `~/.local/share`, or `%LOCALAPPDATA%`.
pub fn data_home() -> Option<PathBuf> {
    base("XDG_DATA_HOME", ".local/share", Windows::Local)
}

/// State that outlives a run but is no setting (window sizes, sessions,
/// logs): `$XDG_STATE_HOME`, `~/.local/state`, or `%LOCALAPPDATA%`.
pub fn state_home() -> Option<PathBuf> {
    base("XDG_STATE_HOME", ".local/state", Windows::Local)
}

/// Files that can be made again: `$XDG_CACHE_HOME`, `~/.cache`, or
/// `%LOCALAPPDATA%`.
pub fn cache_home() -> Option<PathBuf> {
    base("XDG_CACHE_HOME", ".cache", Windows::Local)
}

#[derive(Clone, Copy)]
enum Windows {
    Roaming,
    Local,
}

fn base(xdg: &str, under_home: &str, windows: Windows) -> Option<PathBuf> {
    resolve(
        var(xdg),
        windows_folder(windows),
        home(),
        under_home,
        windows,
    )
}

/// `%APPDATA%` or `%LOCALAPPDATA%`; `None` off Windows.
fn windows_folder(folder: Windows) -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    var(match folder {
        Windows::Roaming => "APPDATA",
        Windows::Local => "LOCALAPPDATA",
    })
}

fn resolve(
    xdg: Option<PathBuf>,
    windows_folder: Option<PathBuf>,
    home: Option<PathBuf>,
    under_home: &str,
    windows: Windows,
) -> Option<PathBuf> {
    xdg.or(windows_folder).or_else(|| {
        let home = home?;
        Some(if cfg!(windows) {
            home.join("AppData").join(match windows {
                Windows::Roaming => "Roaming",
                Windows::Local => "Local",
            })
        } else {
            home.join(under_home)
        })
    })
}

fn var(name: &str) -> Option<PathBuf> {
    non_empty(std::env::var_os(name))
}

fn non_empty(value: Option<OsString>) -> Option<PathBuf> {
    value.filter(|v| !v.is_empty()).map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_xdg_folder_wins() {
        let got = resolve(
            Some("/x/config".into()),
            Some("/win/roaming".into()),
            Some("/home/u".into()),
            ".config",
            Windows::Roaming,
        );
        assert_eq!(got, Some(PathBuf::from("/x/config")));
    }

    #[test]
    fn otherwise_the_platform_folder() {
        let got = resolve(
            None,
            Some("/win/local".into()),
            Some("/home/u".into()),
            ".local/state",
            Windows::Local,
        );
        assert_eq!(got, Some(PathBuf::from("/win/local")));
        let from_home = resolve(
            None,
            None,
            Some("/home/u".into()),
            ".local/state",
            Windows::Local,
        );
        let expected = if cfg!(windows) {
            PathBuf::from("/home/u").join("AppData").join("Local")
        } else {
            PathBuf::from("/home/u/.local/state")
        };
        assert_eq!(from_home, Some(expected));
        assert_eq!(resolve(None, None, None, ".cache", Windows::Local), None);
    }

    #[test]
    fn empty_variables_are_unset() {
        assert_eq!(non_empty(Some(OsString::new())), None);
        assert_eq!(non_empty(Some("x".into())), Some(PathBuf::from("x")));
    }
}
