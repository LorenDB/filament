# Filament

Fast, native apps for Linux (and Windows) written in Rust with [GPUI](https://www.gpui.rs), sharing one design system, one patched GPUI, and one release pipeline.

| App | |
|---|---|
| [**Filament Mail**](apps/filament-mail/README.md) | An email client. Syncs over IMAP, sends over SMTP, keeps a local SQLite copy for search, and renders HTML mail natively without embedding a browser engine. Also runs on Android. |
| [**Filament Edit**](apps/filament-edit/README.md) | A keyboard-first Markdown editor that styles Markdown as you type while keeping every syntax character visible and editable. |
| [**Filament MCP**](apps/filament-mcp/README.md) | Lets AI agents such as Claude Code read your mail and Markdown documents through the Model Context Protocol, with a switch and settings per app. |
| [**Filament Wallpapers**](apps/filament-wallpapers/README.md) | Makes wallpapers in Filament's Braille dot style: mix foreground and background effects, palettes and dot sizes, then set the result as your wallpaper or save it at any size. |

![Filament Mail running in demo mode with a sample inbox](assets/screenshot.png)

## Installing

Filament targets **Linux** on **Wayland** and **X11** with **Vulkan**. The desktop apps also run on **Windows**, built from source (there are no Windows packages yet).

### Flatpak

Every commit to `master` is built and published to the Flatpak repository at <https://lorendb.github.io/filament/>. Install any app, and `flatpak update` keeps it on the latest build:

```bash
flatpak install --user https://lorendb.github.io/filament/dev.lorendb.FilamentMail.flatpakref
flatpak install --user https://lorendb.github.io/filament/dev.lorendb.FilamentEdit.flatpakref
flatpak install --user https://lorendb.github.io/filament/dev.lorendb.FilamentMCP.flatpakref
flatpak install --user https://lorendb.github.io/filament/dev.lorendb.FilamentWallpapers.flatpakref
```

Occasional tagged versions also appear on the [Releases](https://github.com/LorenDB/filament/releases) page, but they come from the same repository: an installed app always follows `master`.

**Moving from the old Filament Mail repository:** Filament Mail used to be published at `lorendb.github.io/filamentmail`, which no longer updates. Point the existing remote at the new repository (it is signed with the same key) and update; your mail, settings, and accounts stay as they are:

```bash
flatpak remote-modify --user --url=https://lorendb.github.io/filament/repo/ filamentmail
flatpak update --user dev.lorendb.FilamentMail
```

To build a Flatpak locally against the Freedesktop 26.08 SDK, see [packaging/flatpak/README.md](packaging/flatpak/README.md).

### Android (F-Droid)

Filament Mail also runs on Android 9 or newer with Vulkan 1.1. Every commit to `master` is published to an F-Droid repository on the same site: on your phone, open <https://lorendb.github.io/filament/> and tap **Add to F-Droid**, then install Filament Mail from it in F-Droid (or Droid-ify or Neo Store), which keeps it up to date. How the repository is built and signed is in [packaging/fdroid/README.md](packaging/fdroid/README.md).

### Building from source

You need **Rust 1.98 or newer** and the native development libraries for Vulkan, Wayland/X11, Fontconfig, FreeType, and OpenSSL.

#### openSUSE Tumbleweed (`zypper`)
```bash
sudo zypper install \
  gcc pkg-config \
  wayland-devel libxkbcommon-devel \
  vulkan-devel Mesa-vulkan-device-select \
  fontconfig-devel freetype2-devel \
  libxcb-devel openssl-devel
```

#### Fedora (`dnf`)
```bash
sudo dnf install \
  gcc pkg-config \
  wayland-devel libxkbcommon-devel \
  vulkan-loader-devel vulkan-tools \
  fontconfig-devel freetype-devel \
  libxcb-devel openssl-devel
```

#### Arch Linux (`pacman`)
```bash
sudo pacman -S base-devel pkg-config wayland libxkbcommon vulkan-icd-loader fontconfig freetype2 libxcb openssl
```

#### Ubuntu / Debian (`apt`)
```bash
sudo apt install \
  build-essential pkg-config \
  libwayland-dev libxkbcommon-dev \
  libvulkan1 mesa-vulkan-drivers \
  libfontconfig1-dev libfreetype6-dev \
  libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libssl-dev
```

#### Windows

Install [Rust](https://rustup.rs) with its default MSVC toolchain and, when rustup asks, Visual Studio's C++ build tools (the **Desktop development with C++** workload). Nothing else is needed: the apps draw with DirectX, and TLS, the keyring and fonts come from Windows or are built in.

```powershell
winget install Rustlang.Rustup
```

On Windows, settings live in `%APPDATA%` and mail, recovery copies and caches in `%LOCALAPPDATA%` (each app's folder, such as `filamentmail`), passwords in the Credential Manager, and Edit's spelling dictionaries (Hunspell `.aff` and `.dic` files) in `%LOCALAPPDATA%\hunspell`. Printing opens a PDF to print from your PDF app. Mail's background mode works there too: an icon in the notification area, toasts with Mark as read and Archive, the unread count on the taskbar button, and starting at login (listed in Task Manager's Startup apps).

The apps are GUI programs there, so they open no console window. Their command-line modes (`filament-mcp serve`, `filament-wallpapers render`) still print to the terminal they're started from, but PowerShell doesn't wait for a GUI program or capture its output with `>`: pipe it instead, as in `filament-wallpapers presets | Out-Host`.

Build and run an app:

```bash
cargo run --release -p filament-mail             # add -- --demo for a sample inbox
cargo run --release -p filament-edit -- notes.md
cargo run --release -p filament-mcp              # settings; `-- serve mail` runs a server
cargo run --release -p filament-wallpapers       # `-- render` renders without a window
```

Bundled fonts: **Geist** and **Geist Mono** (SIL Open Font License 1.1) are embedded in the binaries — no separate font installation is required.

## Workspace

- `crates/filament-dirs` — where each app keeps its settings and data (XDG folders on Linux, `%APPDATA%` and `%LOCALAPPDATA%` on Windows).
- `crates/filament-ui` — the shared GPUI design system: `FilamentTheme` tokens, `fl_*` widgets, `TextBuffer` text editing, the live Markdown editor both apps write in, menus, scrollbars, the Braille field, and the bundled fonts.
- `crates/mail-core` — Filament Mail's UI-free protocol and storage layer (IMAP/SMTP, OAuth, MIME, SQLite cache).
- `crates/md-core` — UI-free Markdown analysis, editing transforms, spell checking, folder scanning, and Edit's config, plus the HTML Filament Mail sends for Markdown messages.
- `crates/wallpaper-core` — Filament Wallpapers' UI-free renderer: the Braille dot field, the effects, palettes, and recipes.
- `crates/filament-winres` — builds each app's Windows icon and version information into its `.exe`.
- `apps/filament-mail` — the Filament Mail app (desktop binary and Android library).
- `apps/filament-edit` — the Filament Edit app.
- `apps/filament-mcp` — Filament MCP: the settings window and the read-only MCP servers for Mail and Edit.
- `apps/filament-wallpapers` — the Filament Wallpapers app and its `render` command.
- `patches/` — vendored crates patched through `[patch.crates-io]`, GPUI among them; every app builds against them.
- `packaging/flatpak/` — Flatpak manifests and the scripts that build and publish the repository.
- `packaging/fdroid/` — the F-Droid repository for Filament Mail's Android build: its metadata and the script that builds it.
- `android/` — the Android project for Filament Mail.

```bash
cargo test --workspace
```

## License

MIT — see [LICENSE](LICENSE).

Filament is an independent project and is not affiliated with FilamentPHP or Google's Filament rendering engine.
