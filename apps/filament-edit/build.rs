//! Gives the Windows `.exe` its icon and version information.

fn main() {
    filament_winres::embed(&filament_winres::AppInfo {
        icon: "../../assets/icons/filamentedit.ico",
        name: "Filament Edit",
        file_name: "filament-edit.exe",
    });
}
