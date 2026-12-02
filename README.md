# Filament Mail

A fast, native email client for Linux written in Rust with GPUI. It syncs over IMAP, sends over SMTP, keeps a local SQLite copy for search, and renders HTML mail natively without embedding a browser engine.

![Filament Mail running in demo mode with a sample inbox](assets/screenshot.png)

*Shown in demo mode (`filament-mail --demo`), which loads a local sample inbox without touching your mail or requiring an account.*

## Features

- **Native HTML rendering, no WebKit or Chromium.** HTML emails are laid out and rasterized off the UI thread using [Blitz](https://github.com/DioxusLabs/blitz). Remote images are blocked by default until you allow them on a message; inline `cid:` and `data:` images still display.
- **Dark-mode adaptation for light emails.** Light-background HTML templates are automatically adapted to the dark reading pane while preserving contrast, with a one-click toggle to view original colors or switch to plain text.
- **IMAP, SMTP, and push updates.** Works with standard IMAP/SMTP servers as well as personal Gmail and Outlook (OAuth2). Each account keeps an IMAP `IDLE` connection on `INBOX` so new mail arrives without manual polling, and scrolling past cached threads loads older mail from the server.
- **Local and server search.** Messages are indexed locally in SQLite with FTS5 for instant filtering; queries also search the IMAP server for older mail that isn't cached yet.
- **Keyboard shortcuts and command palette.** Standard shortcuts (`Ctrl+N`, `Ctrl+R`, `Ctrl+Shift+R`, `Ctrl+F`, `F5`, `Delete`) and a command palette (`Ctrl+K`) are built in. Every shortcut except `Esc` and `Ctrl+Enter` can be rebound or cleared in Settings, including optional single-key triage shortcuts.
- **System keyring storage.** Account passwords and OAuth2 refresh tokens are stored in your desktop keyring (Secret Service / KWallet), never in plaintext config files.
- **Thread view and composer.** Groups replies by standard `Message-ID` / `In-Reply-To` / `References` headers, collapses read messages in a thread, and supports inline quick reply, reply all, forward, forward as attachment, file attachments, and plain-text or Markdown-to-HTML composition.
- **Themes and layout.** Follows your system light/dark setting by default (with explicit Light and Dark overrides in Settings), includes adjustable UI and message text zoom, comfortable or compact thread-list density, right-click context menus, and saved window geometry.
- **Background mode (Linux desktop).** New-mail notifications (click one to open the conversation), plus optional **Close to tray**, **Start in tray**, and **Start at login** in **Settings → Sync**. With the window closed, the app keeps its `IDLE` connections and keeps notifying; launching it again, or clicking the tray icon, reopens the window. The tray icon uses StatusNotifierItem (KDE Plasma; GNOME needs the AppIndicator extension), and inside Flatpak, starting at login goes through the Background portal.

## Installing and Running

Filament Mail targets **Linux** on **Wayland** and **X11** with **Vulkan**.

### Trying Demo Mode

If you want to look around before connecting a real mailbox, launch with `--demo`:

```bash
cargo run --release -p filament-mail -- --demo
```

Demo mode uses an in-memory sample inbox and leaves your real configuration and local mail cache untouched.

### Building from Source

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

Build and run:

```bash
cargo run --release -p filament-mail
```

Bundled fonts: **Geist** and **Geist Mono** (SIL Open Font License 1.1) are embedded in the binary — no separate font installation is required.

### Flatpak

Download `dev.lorendb.FilamentMail.flatpakref` from the latest [GitHub Release](https://github.com/LorenDB/filamentmail/releases) and open it in GNOME Software / KDE Discover, or install from the terminal:

```bash
flatpak install --user https://github.com/LorenDB/filamentmail/releases/latest/download/dev.lorendb.FilamentMail.flatpakref
flatpak run dev.lorendb.FilamentMail
```

Once installed, `flatpak update` pulls future releases automatically from the Flatpak repository hosted on GitHub Pages.

To build and install a sandboxed Flatpak locally against the Freedesktop 26.08 SDK, see [packaging/flatpak/README.md](packaging/flatpak/README.md):

```bash
packaging/flatpak/build.sh --install
flatpak run dev.lorendb.FilamentMail
```

### Android

Filament Mail also builds and runs on **Android** (API 28+, Vulkan 1.1+ / 1.3) using the same GPUI + Blitz + `mail-core` stack, with a responsive single-pane mobile layout, slide-over mailbox/account drawer, touch/fling scrolling, Android KeyStore credential storage, and soft-keyboard / safe-area inset handling.

Prerequisites: Android SDK (platform 35), Android NDK, Java 17+, and the Rust Android targets (`rustup target add aarch64-linux-android x86_64-linux-android`).

```bash
# Build for physical Android phones (arm64-v8a):
android/build.sh --abi arm64-v8a

# Build, install, and launch in demo mode on a connected device or x86_64 emulator:
android/build.sh --abi x86_64 --run --demo

# Build a universal debug/release APK (arm64-v8a + x86_64):
android/build.sh --abi all --release
```

On first launch without configured accounts, tap **Try Sample Inbox** on the welcome screen to explore the demo inbox, or connect an IMAP/SMTP, Gmail, or Outlook account.

## Connecting an Account

On first launch (or anytime from **Settings → Accounts**), choose your account type:

### IMAP / SMTP

For any provider that uses a password or app password:

1. Choose **IMAP / SMTP**, enter your email address, and select **Look up servers**.
2. Filament checks your domain's autoconfig XML (`autoconfig.<domain>` and `/.well-known/autoconfig/`), Thunderbird's ISP database, and DNS SRV records. If the domain publishes none of those, it follows DNS MX records to check the hosting provider's domain before falling back to `imap.<domain>:993` and `smtp.<domain>:465`.
3. Adjust hosts or ports if needed (`993` uses implicit TLS for IMAP, `465` uses implicit TLS for SMTP, other ports use STARTTLS). If your provider has 2FA enabled, use an app password.

### Personal Gmail (OAuth2)

Gmail signs in through your browser via OAuth2 (`XOAUTH2`) rather than a mailbox password:

1. Enable IMAP in your Gmail settings.
2. Choose **Gmail (OAuth2)**, leave the client ID blank, and approve access in the browser window that opens.

Until Filament Mail registers its own OAuth application, it temporarily borrows the desktop client ID that KMail publishes in `libkgapi` (`554041944266.apps.googleusercontent.com`). If you prefer to use your own Google desktop OAuth client ID, paste it into the client ID field.

### Personal Outlook & Microsoft 365 (OAuth2)

Personal Outlook (`outlook.com`, `hotmail.com`, `live.com`) and Microsoft 365 accounts on `outlook.office365.com` also sign in via browser OAuth2:

1. Enable IMAP in your Outlook settings.
2. Choose **Outlook (OAuth2)**, leave the client ID blank, and approve access in the browser.

By default this temporarily borrows KMail's public PKCE client ID (`18da2bc3-146a-4581-8c92-27dc7b9954a0`), which you can override with your own public client ID.

### Where Files Are Stored

Outside of Flatpak, Filament Mail follows XDG directories:

- **Config:** `~/.config/filamentmail/config.toml`
- **Local mail cache & search index:** `~/.local/share/filamentmail/mail.db`
- **Window state & bug-report exports:** `~/.local/state/filamentmail/`
- **Passwords & OAuth tokens:** Desktop keyring (`org.freedesktop.secrets` / KWallet)

Inside Flatpak, config, cache, state, and downloaded attachments stay inside `~/.var/app/dev.lorendb.FilamentMail/`, while credentials still live in the host keyring.

## Keyboard Shortcuts

| Key | Action |
|---|---|
| `Down` / `Up` | Next / previous conversation |
| `Ctrl+N` | Compose new message |
| `Ctrl+R` | Focus quick reply |
| `Ctrl+Shift+R` | Reply all |
| `Delete` | Move to Trash (asks before permanently deleting from Trash) |
| `Ctrl+F` | Focus search |
| `F5` | Sync all accounts |
| `Ctrl+K` | Open command palette |
| `Ctrl+,` | Open settings |
| `Ctrl+W` | Close dialog or conversation |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Increase, decrease, or reset text size |
| `Ctrl+Q` | Quit (also when closing to the tray) |
| `Ctrl+Enter` | Send active reply or compose draft |
| `Esc` | Close overlay, leave input, or deselect conversation (asks before discarding an edited draft) |

Every shortcut except `Esc` and `Ctrl+Enter` can be rebound, added, or cleared in **Settings → Shortcuts** (including optional single-key shortcuts such as `j`/`k`, `e` to archive, `s` to flag, or `u` to toggle unread). List shortcuts only trigger when no dialog is open and no text field is focused. If you add bare-key bindings and later want to disable them without clearing them, turn off **Single-key shortcuts** in Settings — `Ctrl` combinations, function keys, arrow keys, and `Delete` keep working.

Shortcut overrides are saved in `config.toml`:

```toml
single_key_shortcuts = true

[shortcuts]
archive = ["e", "y"]   # binds keys for an unbound action
delete = []            # disables a default shortcut
```

## Bug Reports and Debugging

If a message renders poorly or threads incorrectly, right-click it in the reading pane and choose **Export for bug report** (also available from `Ctrl+K` or bindable as `export_bug_report`). Filament writes a private folder under `~/.local/state/filamentmail/reports/` and copies its path to your clipboard:

| File | Contents |
|---|---|
| `README.md` | Account, mailbox, UID, Message-ID, thread info, and whether the cache matches the current parser |
| `message.eml` | Raw message source fetched read-only from IMAP (leaves the message unread) |
| `structure.txt` | MIME tree and the role assigned to each part |
| `cache.json` / `cache.html` | Cached database row, attachment metadata, thread info, and mailbox sync state |
| `reparsed.json` | `message.eml` reparsed by the current build |

Exports contain the email itself, never passwords or tokens. If the server is unreachable, the cached data is still exported.

### Read-Only MCP Server (`filament-mcp`)

The workspace also includes `filament-mcp`, a read-only [Model Context Protocol](https://modelcontextprotocol.io) server (stdio) over the local SQLite cache for debugging message parsing and rendering issues with an agent:

```bash
cargo build --release -p filament-mcp
claude mcp add filament-mail -- "$PWD/target/release/filament-mcp"
```

It opens the database read-only, never runs migrations, and exposes no write actions (no sending, moving, deleting, or flagging). Pass `--offline` to prevent IMAP source fetches (`EXAMINE` + `BODY.PEEK[]`), or `--db`, `--config`, and `--reports-dir` to override paths.

## License

MIT — see [LICENSE](LICENSE).

Filament Mail is an independent project and is not affiliated with FilamentPHP or Google's Filament rendering engine.
