//! Gives the Windows `.exe` its icon and version information.

fn main() {
    filament_winres::embed(&filament_winres::AppInfo {
        icon: "../../assets/icons/filamentwallpapers.ico",
        name: "Filament Wallpapers",
        file_name: "filament-wallpapers.exe",
    });
}
