//! Gives the Windows `.exe` its icon and version information.

fn main() {
    filament_winres::embed(&filament_winres::AppInfo {
        icon: "../../assets/icons/filamentmail.ico",
        name: "Filament Mail",
        file_name: "filament-mail.exe",
    });
}
