//! Gives the Windows `.exe` its icon and version information.

fn main() {
    filament_winres::embed(&filament_winres::AppInfo {
        icon: "../../assets/icons/filamentmcp.ico",
        name: "Filament MCP",
        file_name: "filament-mcp.exe",
    });
}
