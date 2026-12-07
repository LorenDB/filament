//! Where the other Filament apps keep their files.
//!
//! An app installed on the host uses the XDG folders (`~/.config/<dir>`,
//! `~/.local/share/<dir>`, `~/.local/state/<dir>`). A Flatpak install keeps
//! its own under `~/.var/app/<app ID>`. Inside Filament MCP's Flatpak the XDG
//! variables point into Filament MCP's sandbox, so the host folders come from
//! the `HOST_XDG_*` variables Flatpak passes on, or from `$HOME`. On Windows
//! the apps use AppData (`filament_dirs`).

use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallKind {
    Host,
    Flatpak,
}

impl InstallKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Host => "installed on this system",
            Self::Flatpak => "Flatpak",
        }
    }
}

/// One install's folders for an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDirs {
    pub kind: InstallKind,
    pub config: PathBuf,
    pub data: PathBuf,
    pub state: PathBuf,
}

/// The parts of the environment the search depends on.
#[derive(Debug, Clone, Default)]
pub struct Env {
    pub home: Option<PathBuf>,
    pub config_home: Option<PathBuf>,
    pub data_home: Option<PathBuf>,
    pub state_home: Option<PathBuf>,
}

fn var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Whether this process runs inside a Flatpak sandbox.
pub fn sandboxed() -> bool {
    std::env::var_os("FLATPAK_ID").is_some() || Path::new("/.flatpak-info").exists()
}

impl Env {
    pub fn current() -> Self {
        if sandboxed() {
            return Self {
                home: var("HOME"),
                config_home: var("HOST_XDG_CONFIG_HOME"),
                data_home: var("HOST_XDG_DATA_HOME"),
                state_home: var("HOST_XDG_STATE_HOME"),
            };
        }
        // The folders the apps themselves use (Windows' AppData too).
        Self {
            home: filament_dirs::home(),
            config_home: filament_dirs::config_home(),
            data_home: filament_dirs::data_home(),
            state_home: filament_dirs::state_home(),
        }
    }

    /// `dir_name`'s folders in a host install and in a Flatpak install of
    /// `app_id`, host first.
    pub fn installs(&self, app_id: &str, dir_name: &str) -> Vec<AppDirs> {
        let mut out = Vec::new();
        let home = self.home.as_deref();
        let host = |set: &Option<PathBuf>, fallback: &str| {
            set.clone().or_else(|| home.map(|h| h.join(fallback)))
        };
        if let (Some(config), Some(data), Some(state)) = (
            host(&self.config_home, ".config"),
            host(&self.data_home, ".local/share"),
            host(&self.state_home, ".local/state"),
        ) {
            out.push(AppDirs {
                kind: InstallKind::Host,
                config: config.join(dir_name),
                data: data.join(dir_name),
                state: state.join(dir_name),
            });
        }
        if let Some(home) = home {
            let root = home.join(".var/app").join(app_id);
            out.push(AppDirs {
                kind: InstallKind::Flatpak,
                config: root.join("config").join(dir_name),
                data: root.join("data").join(dir_name),
                state: root.join(".local/state").join(dir_name),
            });
        }
        out
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Of the installs where `marker` names an existing file, the one whose
/// marker (or a sibling with one of `suffixes` appended) changed last: the
/// install the user actually uses when both exist.
pub fn newest(
    installs: Vec<AppDirs>,
    marker: impl Fn(&AppDirs) -> PathBuf,
    suffixes: &[&str],
) -> Option<AppDirs> {
    installs
        .into_iter()
        .filter_map(|dirs| {
            let path = marker(&dirs);
            let base = modified(&path)?;
            let latest = suffixes
                .iter()
                .filter_map(|s| {
                    let mut p = path.clone().into_os_string();
                    p.push(s);
                    modified(Path::new(&p))
                })
                .fold(base, SystemTime::max);
            Some((latest, dirs))
        })
        // max_by_key keeps the last of equals; prefer the first (host).
        .fold(
            None,
            |best: Option<(SystemTime, AppDirs)>, (time, dirs)| match best {
                Some((t, d)) if t >= time => Some((t, d)),
                _ => Some((time, dirs)),
            },
        )
        .map(|(_, dirs)| dirs)
}

pub const MAIL_APP_ID: &str = "dev.lorendb.FilamentMail";
pub const EDIT_APP_ID: &str = "dev.lorendb.FilamentEdit";
/// Filament MCP itself, whose Flatpak keeps the activity log of its servers.
pub const MCP_APP_ID: &str = "dev.lorendb.FilamentMCP";

/// The Filament Mail install whose cache changed last.
pub fn mail_install(env: &Env) -> Option<AppDirs> {
    newest(
        env.installs(MAIL_APP_ID, "filamentmail"),
        |d| d.data.join("mail.db"),
        &["-wal"],
    )
}

/// The Filament Edit install whose settings changed last.
pub fn edit_install(env: &Env) -> Option<AppDirs> {
    newest(
        env.installs(EDIT_APP_ID, "filamentedit"),
        |d| d.config.join("config.toml"),
        &[],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn touch(path: &Path, age_secs: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
        let time = SystemTime::now() - Duration::from_secs(age_secs);
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    #[test]
    fn host_and_flatpak_folders() {
        let env = Env {
            home: Some("/home/u".into()),
            config_home: None,
            data_home: Some("/xdg/data".into()),
            state_home: None,
        };
        let installs = env.installs(MAIL_APP_ID, "filamentmail");
        assert_eq!(
            installs,
            vec![
                AppDirs {
                    kind: InstallKind::Host,
                    config: "/home/u/.config/filamentmail".into(),
                    data: "/xdg/data/filamentmail".into(),
                    state: "/home/u/.local/state/filamentmail".into(),
                },
                AppDirs {
                    kind: InstallKind::Flatpak,
                    config: "/home/u/.var/app/dev.lorendb.FilamentMail/config/filamentmail".into(),
                    data: "/home/u/.var/app/dev.lorendb.FilamentMail/data/filamentmail".into(),
                    state: "/home/u/.var/app/dev.lorendb.FilamentMail/.local/state/filamentmail"
                        .into(),
                },
            ]
        );
    }

    #[test]
    fn picks_the_install_used_last() {
        let home = std::env::temp_dir().join(format!("filament-mcp-locate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let env = Env {
            home: Some(home.clone()),
            ..Env::default()
        };
        assert_eq!(mail_install(&env), None);

        let host_db = home.join(".local/share/filamentmail/mail.db");
        let flatpak_db = home.join(".var/app/dev.lorendb.FilamentMail/data/filamentmail/mail.db");
        touch(&host_db, 100);
        assert_eq!(mail_install(&env).unwrap().kind, InstallKind::Host);
        touch(&flatpak_db, 50);
        assert_eq!(mail_install(&env).unwrap().kind, InstallKind::Flatpak);
        // A running app writes to its WAL, not the main file.
        let mut wal = host_db.clone().into_os_string();
        wal.push("-wal");
        touch(Path::new(&wal), 10);
        assert_eq!(mail_install(&env).unwrap().kind, InstallKind::Host);

        touch(
            &home.join(".var/app/dev.lorendb.FilamentEdit/config/filamentedit/config.toml"),
            5,
        );
        let edit = edit_install(&env).unwrap();
        assert_eq!(edit.kind, InstallKind::Flatpak);
        let _ = std::fs::remove_dir_all(&home);
    }
}
