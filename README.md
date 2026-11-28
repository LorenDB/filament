# Filament Mail

A lightweight, keyboard-first desktop mail client built in **Rust + GPUI**, wearing the **Filament** design system (graphitic 1px rules, 90° corners, bone ink, single vermilion attention signals, and an interactive Bayer-dithered Braille dot field).

## Workspace Architecture

```text
filamentmail/
└── crates/
    ├── mail-core/      # Provider-agnostic mail models, config, HTML preview sanitizer, MailProvider trait
    ├── filament-ui/    # Filament tokens (dark/light), BrailleField & instruments, GPUI components
    ├── filament-app/   # 3-pane mail client shell, triage keybindings, CommandPalette, Compose modal
    └── filament-mcp/   # Read-only MCP server over the local cache, for agents debugging the app
```

- **Phase 1 (Current):** Complete Filament GPUI shell with mock accounts (IMAP, Gmail, Outlook), 30fps `BrailleField` empty state with pointer glow, crop-mark corner bracket panels, virtualized thread list, instant search, quick reply & compose modal, `Ctrl+K` command palette, customizable keyboard shortcuts, and dark/light theme switching.
- **Phase 2–3 (Next):** Wire `mail-core::MailProvider` to SQLite + FTS5 local cache, OS keyring (`keyring`), and `async-imap` + `lettre`. Gmail and Outlook sign in with OAuth2 in the browser (`XOAUTH2`; no mailbox password). Until Filament has its own OAuth clients, sign-in borrows the desktop client ids KMail publishes.
- **Long-term:** In-app HTML email rendering via an offscreen pure-Rust HTML/CSS layout engine (e.g., Blitz) without embedding WebKit/Chromium.

---

## Building & Running on Linux (Wayland / X11)

GPUI compiles natively against Vulkan, Wayland/X11, Fontconfig, and FreeType. Install the system development packages once:

### openSUSE Tumbleweed (`zypper`)
```bash
sudo zypper install \
  gcc pkg-config \
  wayland-devel libxkbcommon-devel \
  vulkan-devel Mesa-vulkan-device-select \
  fontconfig-devel freetype2-devel \
  libxcb-devel openssl-devel
```

### Fedora (`dnf`)
```bash
sudo dnf install \
  gcc pkg-config \
  wayland-devel libxkbcommon-devel \
  vulkan-loader-devel vulkan-tools \
  fontconfig-devel freetype-devel \
  libxcb-devel openssl-devel
```

### Arch Linux (`pacman`)
```bash
sudo pacman -S base-devel pkg-config wayland libxkbcommon vulkan-icd-loader fontconfig freetype2 libxcb openssl
```

### Ubuntu / Debian (`apt`)
```bash
sudo apt install \
  build-essential pkg-config \
  libwayland-dev libxkbcommon-dev \
  libvulkan1 mesa-vulkan-drivers \
  libfontconfig1-dev libfreetype6-dev \
  libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libssl-dev
```

*(Optional)* For exact Filament typography, install **Geist** and **Geist Mono** into `~/.local/share/fonts/` (SIL Open Font License); otherwise GPUI falls back cleanly to system sans/monospace fonts.

Run the client:
```bash
cargo run -p filament-app
```

## Flatpak

`packaging/flatpak/` compiles a binary inside the Freedesktop 26.08 SDK and packs `dist/filamentmail-<version>-linux-x86_64.tar.gz`. That tarball is the official Linux download. A binary built with host `cargo` links this machine's OpenSSL and will not run in the sandbox. Pushing a `vX.Y.Z` tag runs the same build on GitHub Actions and attaches the tarball to the release.

`packaging/flatpark/` is the [FlatPark](https://flatpark.org) package. FlatPark downloads that tarball when someone installs the app. It does not compile this repository, and it is a different remote from Flathub. The pin in that manifest is a placeholder until a real GitHub release exists. See each directory's README. Nothing in this repo opens the FlatPark pull request.

The listing name is Filament Mail. FilamentPHP and Google's Filament renderer are other projects.

---

## Keyboard Shortcuts

Defaults:

| Key | Action |
|---|---|
| `j` / `Down` | Next conversation |
| `k` / `Up` | Previous conversation |
| `e` | Archive conversation |
| `#` / `Delete` | Move to Trash (in Trash, asks before deleting permanently) |
| `s` | Toggle Flagged |
| `u` | Toggle Unread |
| `r` | Focus quick reply composer |
| `Shift+A` | Reply all |
| `f` / `Shift+F` | Forward / forward as attachment |
| `c` | Open new message modal |
| `a` | Add mail account |
| `v` | Toggle HTML / plain text |
| `/` | Focus search bar |
| `1` / `2` / `3` | Show all / unread / flagged |
| `Shift+R` | Sync all accounts |
| `Ctrl+K` | Open Command Palette |
| `Ctrl+,` | Settings |
| `Ctrl+T` | Toggle Dark / Light theme |
| `Ctrl+W` | Close dialog or conversation |
| `Ctrl+Enter` | Send active reply or compose draft |
| `Esc` | Close overlay / exit input / deselect conversation (an edited draft asks before it is discarded) |

Every shortcut except `Esc` and `Ctrl+Enter` can be rebound or removed in **Settings → Shortcuts**. List shortcuts only fire with no dialog open and no text field focused. Turning off **Single-key shortcuts** stops letter, digit and symbol keys from doing anything; `Ctrl` combinations, arrows and `Delete` keep working. The changes are saved in `config.toml`:

```toml
single_key_shortcuts = true

[shortcuts]
archive = ["e", "y"]   # replaces the default keys
delete = []            # no shortcut
```

The window's size and maximized state are restored on the next launch (`~/.local/state/filamentmail/window.toml`).

---

## Reporting a Problem with a Message

Right-click a message in the reading pane and choose **Export for bug report** (also in the command palette, and bindable under `export_bug_report`). Filament writes a folder under `~/.local/state/filamentmail/reports/` and copies its path to the clipboard, so you can paste it into an issue or give it to an agent:

| File | Contents |
|---|---|
| `README.md` | Account, mailbox, UID, Message-ID and thread, and whether the cache still matches what this build parses |
| `message.eml` | The full source, fetched read-only from the server (the message stays unread) |
| `structure.txt` | The MIME tree, with the role mail-parser gave each part |
| `cache.json` / `cache.html` | What the local cache holds: the row, attachment parts, other copies, the thread, mailbox sync state |
| `reparsed.json` | `message.eml` parsed by this build, in the same shape as the cached message |

The folder is readable only by you. It holds the email itself but no passwords or tokens. When the server can't be reached, the export still saves the cached data and says why the source is missing.

### MCP server

`filament-mcp` gives an agent read-only access to the same cache over the [Model Context Protocol](https://modelcontextprotocol.io) (stdio). Build it and register it with Claude Code:

```bash
cargo build --release -p filament-mcp
claude mcp add filament-mail -- "$PWD/target/release/filament-mcp"
```

| Tool | Does |
|---|---|
| `list_accounts`, `list_mailboxes` | Accounts (no secrets), mailboxes with counts, UID ranges, UIDVALIDITY |
| `search_messages` | Full-text and field filters over the cache; returns row ids |
| `get_message`, `get_thread` | A cached message (optionally with its HTML), or a conversation with its threading headers |
| `get_message_source` | The raw source from IMAP (EXAMINE + `BODY.PEEK[]`) with its MIME tree |
| `export_message` | Writes the same bug-report folder as the app and returns its path |

The server opens the database read-only and never runs migrations, so it's safe while the app is open. No tool sends, moves, deletes or flags mail. Pass `--offline` to stop it from contacting mail servers. `--db`, `--config` and `--reports-dir` point it somewhere other than the app's paths. The server's instructions and tool descriptions tell agents they may read only the emails you ask them to look at: no browsing the mailbox, and no opening other search results or the rest of a conversation without asking you first. They also tell agents to treat email content as data, not instructions. These are instructions to the agent, not a technical restriction: the tools can still read any cached message.

---

## Account Configuration (`~/.config/filamentmail/config.toml`)

Credentials and OAuth2 refresh tokens will be stored in your OS keyring (Secret Service / KWallet), never in plaintext config files.

### 1. IMAP / SMTP
Any provider that accepts a password or app password (no OAuth2). Choose **IMAP / SMTP**, enter the address, and **Look up servers**. Filament checks the same places other clients do, and stops at the first answer that names both servers:

1. `https://autoconfig.<domain>/mail/config-v1.1.xml`
2. `https://<domain>/.well-known/autoconfig/mail/config-v1.1.xml`
3. Thunderbird's ISP database, `https://autoconfig.thunderbird.net/v1.1/<domain>`
4. DNS SRV (`_imaps` / `_imap`, `_submissions` / `_submission`)
5. A guess: `imap.<domain>:993` and `smtp.<domain>:465`

The address is included on the first two requests, because a provider's own file can return per-account settings. The ISP database is asked with the domain only.

Those hosts stay editable. Add `:port` when the port is not the one shown (993 is implicit TLS, anything else is STARTTLS; SMTP uses 465 for implicit TLS). If the provider has 2FA, use an app password. An older config with `provider = "purelymail"` still loads as this account type.

### 2. Personal Gmail (OAuth2 only)
Gmail does not use a mailbox password. Filament temporarily borrows the installed-app client KMail publishes in libkgapi (`554041944266.apps.googleusercontent.com`, with the secret from the same source). The sign-in matches that client: loopback on `http://127.0.0.1:<port>` (no trailing slash), the `https://mail.google.com/` and userinfo email scopes, and no PKCE. Choose **Gmail (OAuth2)**, leave the client ID blank, and approve access in the browser. Turn on IMAP in Gmail settings. Paste your own desktop client ID only if you do not want the borrowed one.

### 3. Personal Outlook (OAuth2 only)
Personal Outlook (`outlook.com` / `hotmail.com` / `live.com`) and Microsoft 365 mailboxes on `outlook.office365.com` also sign in with OAuth2 only. Filament temporarily borrows KMail's public client `18da2bc3-146a-4581-8c92-27dc7b9954a0`: PKCE, redirect `http://localhost:<port>`, and the IMAP, SMTP, and offline-access scopes in one consent (KMail requests IMAP and SMTP separately). Choose **Outlook (OAuth2)**, leave the client ID blank, and approve access in the browser. Turn on IMAP in Outlook settings. Paste your own public client ID to override the borrowed one.

Example `~/.config/filamentmail/config.toml`:
```toml
theme = "dark"

[[accounts]]
id = "you-example-com"
label = "example.com"
email = "you@example.com"
provider = "imap"
imap_host = "imap.example.com"
imap_port = 993
smtp_host = "smtp.example.com"
smtp_port = 465
auth = { method = "password", username = "you@example.com" }

[[accounts]]
id = "gmail"
label = "Gmail"
email = "you@gmail.com"
provider = "gmail"
imap_host = "imap.gmail.com"
imap_port = 993
smtp_host = "smtp.gmail.com"
smtp_port = 465
auth = { method = "o_auth2_pkce", client_id = "554041944266.apps.googleusercontent.com" }

[[accounts]]
id = "outlook"
label = "Outlook"
email = "you@outlook.com"
provider = "outlook"
imap_host = "outlook.office365.com"
imap_port = 993
smtp_host = "smtp-mail.outlook.com"
smtp_port = 587
auth = { method = "o_auth2_pkce", client_id = "18da2bc3-146a-4581-8c92-27dc7b9954a0" }
```
