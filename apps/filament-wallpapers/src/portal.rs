//! Setting the desktop background through the XDG desktop portal
//! (`org.freedesktop.portal.Wallpaper`), which works the same inside a
//! Flatpak and on the host. The desktop may show its own preview and ask
//! first. On Windows it is set directly (`SystemParametersInfoW`).
//!
//! The image is kept in Filament Wallpapers' data folder, because some
//! desktops keep pointing at the file they were given.

use std::path::{Path, PathBuf};

/// How many wallpapers set this way are kept; older ones are removed.
const KEEP: usize = 3;

#[derive(Debug)]
pub enum SetError {
    /// The desktop has no wallpaper portal.
    #[cfg_attr(windows, allow(dead_code))]
    NoPortal,
    /// The portal's dialog was cancelled.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Cancelled,
    Failed(String),
}

impl std::fmt::Display for SetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoPortal => {
                f.write_str("this desktop has no wallpaper service (xdg-desktop-portal)")
            }
            Self::Cancelled => f.write_str("cancelled"),
            Self::Failed(err) => f.write_str(err),
        }
    }
}

/// Where a wallpaper to set is written: a new name each time, so a desktop
/// that caches by path still sees the change.
pub fn next_path(dir: &Path, stem: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    dir.join(format!("{stem}-{stamp}.png"))
}

/// Removes all but the newest [`KEEP`] PNGs in `dir`, other than `keep`.
pub fn prune(dir: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "png") && p != keep)
        .filter_map(|p| Some((p.metadata().ok()?.modified().ok()?, p)))
        .collect();
    files.sort();
    let excess = (files.len() + 1).saturating_sub(KEEP);
    for (_, path) in files.into_iter().take(excess) {
        let _ = std::fs::remove_file(path);
    }
}

/// Asks the desktop to use the PNG at `path` as its background. Blocks
/// while the desktop's dialog, if it shows one, is open.
#[cfg(target_os = "linux")]
pub fn set_background(path: &Path) -> Result<(), SetError> {
    use ashpd::desktop::ResponseError;
    use ashpd::desktop::wallpaper::{SetOn, WallpaperRequest};
    use std::os::fd::AsFd;

    let file = std::fs::File::open(path).map_err(|e| SetError::Failed(e.to_string()))?;
    let result = futures::executor::block_on(async {
        WallpaperRequest::default()
            .set_on(SetOn::Background)
            .show_preview(true)
            .build_file(&file.as_fd())
            .await?
            .response()
    });
    result.map_err(|err| match err {
        ashpd::Error::Response(ResponseError::Cancelled) => SetError::Cancelled,
        ashpd::Error::PortalNotFound(_) => SetError::NoPortal,
        ashpd::Error::Zbus(ashpd::zbus::Error::MethodError(name, _, _))
            if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown"
                || name.as_str() == "org.freedesktop.DBus.Error.UnknownMethod" =>
        {
            SetError::NoPortal
        }
        err => SetError::Failed(err.to_string()),
    })
}

/// Makes the PNG at `path` the desktop background on every screen, at once.
#[cfg(windows)]
pub fn set_background(path: &Path) -> Result<(), SetError> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_SETDESKWALLPAPER, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SystemParametersInfoW,
    };

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `wide` is a NUL-terminated path that outlives the call, which
    // only reads it.
    unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            Some(wide.as_mut_ptr().cast()),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
    }
    .map_err(|err| SetError::Failed(err.message()))
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn set_background(_path: &Path) -> Result<(), SetError> {
    Err(SetError::NoPortal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pruning_keeps_the_newest() {
        let dir =
            std::env::temp_dir().join(format!("filamentwallpapers-prune-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut paths = Vec::new();
        for i in 0..6 {
            let p = dir.join(format!("w{i}.png"));
            std::fs::write(&p, b"png").unwrap();
            let t = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1000 + i);
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(t)
                .unwrap();
            paths.push(p);
        }
        std::fs::write(dir.join("notes.txt"), b"keep me").unwrap();
        let newest = dir.join("w9.png");
        std::fs::write(&newest, b"png").unwrap();
        prune(&dir, &newest);
        let left: Vec<bool> = paths.iter().map(|p| p.exists()).collect();
        assert_eq!(left, [false, false, false, false, true, true]);
        assert!(newest.exists() && dir.join("notes.txt").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
