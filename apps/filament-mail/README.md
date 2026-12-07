# Filament Mail

A fast, native email client for Linux written in Rust with GPUI. It syncs over IMAP, sends over SMTP, keeps a local SQLite copy for search, and renders HTML mail natively without embedding a browser engine. It is part of the [Filament](../../README.md) suite.

![Filament Mail running in demo mode with a sample inbox](../../assets/screenshot.png)

*Shown in demo mode (`filament-mail --demo`), which loads a local sample inbox without touching your mail or requiring an account.*

## Features

- **Native HTML rendering, no WebKit or Chromium.** HTML emails are laid out and rasterized off the UI thread using [Blitz](https://github.com/DioxusLabs/blitz). Remote images are blocked by default until you allow them on a message; inline `cid:` and `data:` images still display.
- **Dark-mode adaptation for light emails.** Light-background HTML templates are automatically adapted to the dark reading pane while preserving contrast, with a one-click toggle to view original colors or switch to plain text.
- **IMAP, SMTP, and push updates.** Works with standard IMAP/SMTP servers as well as personal Gmail and Outlook (OAuth2). Each account keeps an IMAP `IDLE` connection on `INBOX` so new mail arrives without manual polling, and scrolling past cached threads loads older mail from the server.
- **Local and server search.** Messages are indexed locally in SQLite with FTS5 for instant filtering; queries also search the IMAP server for older mail that isn't cached yet.
- **Keyboard shortcuts and command palette.** Standard shortcuts (`Ctrl+N`, `Ctrl+R`, `Ctrl+Shift+R`, `Ctrl+F`, `F5`, `Delete`), single-key triage and reading keys (`e` archive, `s` flag, `u` unread, `v` move, `!` spam, `Space` to page down, `n`/`p` between messages, `Ctrl+Z` undo) and a command palette (`Ctrl+K`) are built in. Every shortcut except `Esc` and `Ctrl+Enter` can be rebound or cleared in Settings, and the single-key ones switched off.
- **System keyring storage.** Account passwords and OAuth2 refresh tokens are stored in your desktop keyring (Secret Service / KWallet), never in plaintext config files.
- **Thread view and composer.** Groups replies by standard `Message-ID` / `In-Reply-To` / `References` headers, collapses read messages in a thread, and supports inline quick reply, reply all, forward, forward as attachment, file attachments (picked or dropped, including into the Flatpak), and plain-text or Markdown composition. The composer is Filament Edit's live Markdown editor: formatting toolbar and shortcuts, smart lists, spell checking with suggestions, and HTML that matches what you wrote.
- **Printing and PDF (Linux desktop).** Print a conversation (`Ctrl+P`) or one message (its `⋯` menu or right-click) through the desktop's print dialog, or save it as a PDF. Messages print as they read: the HTML with its inline images (remote images only if the reader would load them), or the plain text, under each message's sender, recipients, date, and attachments.
- **Themes and layout.** Follows your system light/dark setting by default (with explicit Light and Dark overrides in Settings), includes adjustable UI and message text zoom, comfortable or compact thread-list density, right-click context menus, and saved window geometry.
- **Touchscreens.** Tap to open and click, drag or flick to scroll with momentum, long-press for context menus, and (on Wayland) drag the title bar to move the window.
- **Background mode (Linux and Windows desktops).** New-mail notifications (click one to open the conversation, or mark it read or archive it from its buttons), the Inbox's unread count on the app's icon, plus optional **Close to tray**, **Start in tray**, and **Start at login** in **Settings → Desktop**. With the window closed, the app keeps its `IDLE` connections and keeps notifying; launching it again, or clicking the tray icon, reopens the window. On Linux the tray icon uses StatusNotifierItem (KDE Plasma; GNOME needs the AppIndicator extension), and inside Flatpak, starting at login goes through the Background portal. On Windows the icon sits in the notification area, notifications are toasts, the count shows on the taskbar button, and starting at login is listed in Task Manager's Startup apps.

## Installing and Running

Install the Flatpak, or build from source, as described in the [top-level README](../../README.md#installing). Filament Mail targets **Linux** on **Wayland** and **X11** with **Vulkan**.

### Trying Demo Mode

If you want to look around before connecting a real mailbox, launch with `--demo`:

```bash
cargo run --release -p filament-mail -- --demo
```

Demo mode uses an in-memory sample inbox and leaves your real configuration and local mail cache untouched.

To build and install the sandboxed Flatpak locally, see [packaging/flatpak/README.md](../../packaging/flatpak/README.md):

```bash
packaging/flatpak/build.sh mail --install
flatpak run dev.lorendb.FilamentMail
```

### Android

Filament Mail also builds and runs on **Android** (API 28+, Vulkan 1.1+ / 1.3) using the same GPUI + Blitz + `mail-core` stack, with a responsive single-pane mobile layout, slide-over mailbox/account drawer, touch/fling scrolling, Android KeyStore credential storage, and soft-keyboard / safe-area inset handling.

To install it, add the F-Droid repository described in the [top-level README](../../README.md#android-f-droid); it is built from every commit to `master`.

To build it yourself you need the Android SDK (platform 35), the Android NDK, Java 17 to 24 (Gradle 8.14 does not run on newer Java), and the Rust Android targets (`rustup target add aarch64-linux-android x86_64-linux-android`). `versionCode` is the number of commits, so a build of a later commit installs over an earlier one; a release build is signed with the key in `ANDROID_KEYSTORE_PATH`, or the debug key without it (see [packaging/fdroid/README.md](../../packaging/fdroid/README.md)).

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
| `Down` / `Up` (or `j` / `k`) | Next / previous conversation |
| `Space` / `Shift+Space`, `PgDn` / `PgUp` | Scroll the open conversation a page; `Space` at the end goes on to the next unread conversation |
| `Home` / `End` | Top / bottom of the open conversation |
| `n` / `p` (or `Alt+Down` / `Alt+Up`) | Next / previous message in the conversation (opens it if folded) |
| `Ctrl+N` | Compose new message |
| `r` / `Ctrl+R` | Reply (quick reply box) |
| `Shift+R` / `Ctrl+Shift+R` | Reply all |
| `f` | Forward |
| `e` / `a` / `Ctrl+E` | Archive |
| `Delete` / `Backspace` / `#` | Move to Trash (asks before permanently deleting from Trash) |
| `s` | Flag / unflag |
| `u` | Mark read / unread |
| `v` | Move to folder (type to filter, `Up` / `Down`, `Enter`) |
| `!` / `Shift+J` | Report spam (move to Junk); in a Junk folder, Not spam (back to the Inbox) |
| `Ctrl+Z` / `z` | Undo the last action that offered Undo |
| `Ctrl+F` | Focus search |
| `F5` | Sync all accounts |
| `Ctrl+P` | Print the open conversation |
| `Ctrl+K` | Open command palette |
| `Ctrl+,` | Open settings |
| `Ctrl+W` | Close dialog or conversation |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Increase, decrease, or reset text size |
| `Ctrl+Q` | Quit (also when closing to the tray) |
| `Ctrl+Enter` | Send active reply or compose draft |
| `Esc` | Close overlay, leave input, or deselect conversation (asks before discarding an edited draft) |

Every shortcut except `Esc` and `Ctrl+Enter` can be rebound, added, or cleared in **Settings → Shortcuts** (the letter keys above are the defaults). List shortcuts only trigger when no dialog is open and no text field is focused, so typing never triggers them. To turn all bare-key bindings off without clearing them, switch off **Single-key shortcuts** in Settings — `Ctrl` and `Alt` combinations, function keys, arrow keys, `Page Up`/`Page Down`, `Home`, `End`, and `Delete` keep working.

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

### Read-Only MCP Server

[Filament MCP](../filament-mcp/README.md) gives agents read-only [Model Context Protocol](https://modelcontextprotocol.io) access to the local cache, for debugging message parsing and rendering issues with an agent. Turn Mail on in its settings window and register the server it shows, for example:

```bash
cargo build --release -p filament-mcp
claude mcp add --scope user filament-mail -- "$PWD/target/release/filament-mcp" serve mail
```

It opens the database read-only, never runs migrations, and exposes no write actions (no sending, moving, deleting, or flagging). Turn off *Fetch from the mail server* in the settings window, or pass `--offline`, to prevent IMAP source fetches (`EXAMINE` + `BODY.PEEK[]`); `--db`, `--config`, and `--reports-dir` override paths. A server registered before Filament MCP existed ran `filament-mcp` with no arguments; register it again with `serve mail`.
