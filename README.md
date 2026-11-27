# Filament Mail

A lightweight, keyboard-first desktop mail client built in **Rust + GPUI**, wearing the **Filament** design system (graphitic 1px rules, 90° corners, bone ink, single vermilion attention signals, and an interactive Bayer-dithered Braille dot field).

## Workspace Architecture

```text
filamentmail/
└── crates/
    ├── mail-core/      # Provider-agnostic mail models, config, HTML preview sanitizer, MailProvider trait
    ├── filament-ui/    # Filament tokens (dark/light), BrailleField & instruments, GPUI components
    └── filament-app/   # 3-pane mail client shell, triage keybindings, CommandPalette, Compose modal
```

- **Phase 1 (Current):** Complete Filament GPUI shell with mock accounts (Purelymail, Gmail, Outlook), 30fps `BrailleField` empty state with pointer glow, crop-mark corner bracket panels, virtualized thread list, instant search, quick reply & compose modal, `Ctrl+K` command palette, customizable keyboard shortcuts, and dark/light theme switching.
- **Phase 2–3 (Next):** Wire `mail-core::MailProvider` to SQLite + FTS5 local cache, OS keyring (`keyring`), and `async-imap` + `lettre`. Gmail and Outlook sign in with OAuth2 PKCE only (`XOAUTH2` in the browser; no mailbox password).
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

`packaging/flatpak/` compiles a binary inside the Freedesktop 26.08 SDK and packs `dist/filamentmail-<version>-linux-x86_64.tar.gz`. That tarball is the official Linux download. A binary built with host `cargo` links this machine's OpenSSL and will not run in the sandbox.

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
| `#` / `Delete` | Move to Trash (or delete if in Trash) |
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
| `Esc` | Close overlay / exit input / deselect conversation |

Every shortcut except `Esc` and `Ctrl+Enter` can be rebound or removed in **Settings → Shortcuts**. List shortcuts only fire with no dialog open and no text field focused. Turning off **Single-key shortcuts** stops letter, digit and symbol keys from doing anything; `Ctrl` combinations, arrows and `Delete` keep working. The changes are saved in `config.toml`:

```toml
single_key_shortcuts = true

[shortcuts]
archive = ["e", "y"]   # replaces the default keys
delete = []            # no shortcut
```

The window's size and maximized state are restored on the next launch (`~/.local/state/filamentmail/window.toml`).

---

## Account Configuration (`~/.config/filamentmail/config.toml`)

Credentials and OAuth2 refresh tokens will be stored in your OS keyring (Secret Service / KWallet), never in plaintext config files.

### 1. Purelymail (IMAP + SMTP)
Purelymail uses standard password / App Password authentication (no OAuth2):
- **IMAP:** `imap.purelymail.com:993` (TLS)
- **SMTP:** `smtp.purelymail.com:465` (TLS) or `587` (STARTTLS)
- If 2FA is enabled on Purelymail, create an **App Password** in the Purelymail panel.

### 2. Personal Gmail (OAuth2 PKCE only)
Gmail does not use a mailbox password. In Google Cloud Console:
1. Create a project and configure the **OAuth consent screen** (External, **Testing** status, add your Gmail address as a Test User).
2. Create an **OAuth Client ID** of type **Desktop app** (loopback `http://127.0.0.1` redirects are enabled automatically). A client secret is not required.
3. In Filament, choose **Gmail (OAuth2)**, paste that client ID, and approve access in the browser. The app requests the `https://mail.google.com/` scope and stores the refresh token in the OS keyring.
4. Turn on IMAP in Gmail settings.

### 3. Personal Outlook (OAuth2 PKCE only)
Personal Outlook (`outlook.com` / `hotmail.com` / `live.com`) and Microsoft 365 mailboxes on `outlook.office365.com` also sign in with OAuth2 only:
1. In Microsoft Entra ID, register an app for **Personal Microsoft accounts only** (or Accounts in any org + personal).
2. Under **Authentication → Add a platform → Mobile and desktop applications**, add `http://localhost` as a redirect URI. Leave the app a public client (no secret).
3. In Filament, choose **Outlook (OAuth2)**, paste the Application (client) ID, and approve access in the browser. The requested scopes are IMAP, SMTP, and offline access.
4. Turn on IMAP in Outlook settings.

Example `~/.config/filamentmail/config.toml`:
```toml
theme = "dark"

[[accounts]]
id = "purelymail"
label = "Purelymail"
email = "you@yourdomain.com"
provider = "purelymail"
imap_host = "imap.purelymail.com"
imap_port = 993
smtp_host = "smtp.purelymail.com"
smtp_port = 465
auth = { method = "password", username = "you@yourdomain.com" }

[[accounts]]
id = "gmail"
label = "Gmail"
email = "you@gmail.com"
provider = "gmail"
imap_host = "imap.gmail.com"
imap_port = 993
smtp_host = "smtp.gmail.com"
smtp_port = 465
auth = { method = "o_auth2_pkce", client_id = "YOUR_GOOGLE_DESKTOP_CLIENT_ID" }

[[accounts]]
id = "outlook"
label = "Outlook"
email = "you@outlook.com"
provider = "outlook"
imap_host = "outlook.office365.com"
imap_port = 993
smtp_host = "smtp-mail.outlook.com"
smtp_port = 587
auth = { method = "o_auth2_pkce", client_id = "YOUR_MICROSOFT_CLIENT_ID" }
```
