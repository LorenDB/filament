# AGENTS.md

Filament is a suite of keyboard-first Linux apps (Rust 1.98+, edition 2024) built with GPUI, in one Cargo workspace:

- **Filament Mail** — an email client. It speaks IMAP/SMTP, caches mail in SQLite, and renders HTML natively with Blitz — there is no WebKit/Chromium. It also builds for Android.
- **Filament Edit** — a Markdown editor that styles Markdown live while keeping every syntax character visible and editable.
- **Filament MCP** — a settings window plus read-only MCP servers that let AI agents use Mail's cache and the Markdown documents shared from Edit, with a switch per app.
- **Filament Wallpapers** — a wallpaper maker: foreground and background effects, palettes and dot sizes mixed in a Braille dot field, set through the wallpaper portal or saved as PNGs and TOML recipes.

The shipped target is Linux (Wayland/X11, Vulkan). The desktop apps also build and run on Windows (`x86_64-pc-windows-msvc`), unpackaged; CI checks and tests them there but releases nothing for Windows (see Windows below). The apps share one `Cargo.lock`, the `filament-ui` design system, the patched crates in `patches/`, and one Flatpak repository.

## Workspace

- `crates/filament-ui` — the shared GPUI design system: `FilamentTheme` tokens, `fl_*` widgets, `TextBuffer` (undo, IME marked text, word/line selection, text moves), `MarkdownEditor` (the live Markdown editor in `markdown_editor.rs`, used by Edit and Mail's composer), menus, scrollbars, the Braille field, the client-side window chrome (`window.rs`: title-bar buttons, resize handles), bundled fonts, and `attach_parent_console` (`console.rs`, for command-line modes on Windows). No app logic.
- `crates/filament-dirs` — where the apps keep config, data, state and cache: the XDG folders (an `XDG_*` variable wins on every platform, which tests rely on), and on Windows `%APPDATA%` for config and `%LOCALAPPDATA%` for the rest. Use it rather than reading `HOME` or `XDG_*`.
- `crates/mail-core` — Mail's UI-free protocol and storage layer: IMAP/SMTP, OAuth, MIME parsing, SQLite cache, sync state, bug-report bundles. Most of Mail's tests live here.
- `crates/md-core` — the UI-free Markdown layer: syntax analysis, outline, stats, search, smart-editing transforms, frontmatter and Hugo detection, spell checking, folder scanning (`files.rs`, shared by Edit's sidebar and Filament MCP), Go to file's fuzzy matching (`fuzzy.rs`), find in files (`find_in_files.rs`), no-clobber file creation and renames (`file_ops.rs`), Edit's config, `email_html` (the HTML Mail sends for a Markdown message) and `document_html` (what Edit prints).
- `crates/wallpaper-core` — Wallpapers' UI-free renderer: the Braille dot field and its dithering (`field.rs`), foreground and background effects, palettes, `Recipe` (every choice, saved as TOML), `render`, and `downscale` (linear-light, for previews).
- `crates/filament-print` — printing for Mail and Edit, without GPUI: lays out HTML sections with Blitz on pages (`layout.rs`), paints them into a vector PDF with krilla (`pdf.rs`, an anyrender `PaintScene`), and prints through the XDG print portal (`portal.rs`).
- `crates/filament-winres` — a build dependency, without dependencies of its own: each app's `build.rs` uses it to give the Windows `.exe` its icon (`assets/icons/<app>.ico`) and version information, written as a `.res` file for the linker. It does nothing for other targets.
- `apps/filament-mail` — Mail's desktop binary and Android library. `app.rs` holds most app state and rendering; `app/{composer,shortcuts,context_menu,links}`, `html_view/{worker,tiles,net,cache,bench}`, `html_dark.rs`, `shell.rs`, `background.rs`.
- `apps/filament-edit` — Edit's binary. `app.rs` holds app state and rendering; `document.rs` tracks each open document against the file on disk; `workspace.rs` scans folders; `watcher.rs` reports file changes.
- `apps/filament-mcp` — Filament MCP's binary: with no arguments the settings window (`ui.rs`), with `serve <app>` that app's stdio MCP server (`server.rs`). `apps.rs` lists the apps; `mail.rs` and `edit.rs` are their tools; `locate.rs` finds each app's data on the host or in its Flatpak; `config.rs` is the settings file; `activity.rs` is the activity log.
- `apps/filament-wallpapers` — Wallpapers' binary: with no arguments the window, with `render` a CLI that writes PNGs. `app.rs` holds state and actions, `ui.rs` renders, `controls.rs` lists the panel's controls, `preview.rs` plans preview and thumbnail renders, `portal.rs` sets the wallpaper, `cli.rs` is `render`/`presets`.

Keep `mail-core`, `md-core`, `wallpaper-core` and `filament-print` free of GPUI, and `filament-ui` free of app logic. `filament-ui` changes reach every app: build the whole workspace (`cargo build --workspace`), not just the app you are working on.

## Build and run

- `cargo run --release -p filament-mail -- --demo` — sample inbox; no account or network needed. Use this for Mail UI work.
- `cargo run -p filament-edit -- [files or folders]` — `--demo` opens a sample document instead.
- `cargo run -p filament-mcp` — the settings window; `-- serve mail|edit` runs a server on stdio (`--help` lists `serve mail`'s `--db`, `--config`, `--reports-dir`, `--offline`).
- `cargo run --release -p filament-wallpapers` — the window; `-- render [--preset NAME|--recipe FILE|--random SEED] [--size WxH] [--palette NAME] [--out DIR]` writes PNGs without one (`-- presets` lists the presets).
- Native build dependencies and distro package lists are in `README.md`. On Windows, Rust's MSVC toolchain and Visual Studio's C++ build tools are all it needs, and the same commands run in PowerShell.
- Dev builds intentionally optimize all dependencies (and `filament-ui`) at `opt-level = 3`; keep those profile overrides. First/clean builds are slow, so avoid `cargo clean`.
- `android/build.sh --abi arm64-v8a [--release]` builds Mail's APK; it needs the Android SDK and NDK, Java 17–24, and `rustup target add aarch64-linux-android` (Mail's README has the details).

## Verify

- `cargo test --workspace` — headless and fast; tests use temp dirs and loopback sockets, with no external network or keyring access.
- `cargo test -p mail-core <filter>` — run one test.
- `cargo test -p filament-mail html_view::bench -- --ignored --nocapture` — HTML renderer benchmark.
- `cargo run --release -p filament-wallpapers -- render --preset Horizon --size 1920x1080 --out DIR` — renders a wallpaper the way the window does, to check an effect change without a display.
- `cargo run -p filament-print --example html2pdf -- page.html out.pdf [a4|letter]` — lays out an HTML file the way the apps print it, to check pages and breaks (`pdftoppm`/`pdftotext` to inspect).
- `cargo clippy --workspace --all-targets` passes with pre-existing warnings; don't chase unrelated ones.
- CI is two workflows. Publish (`publish.yml`) builds the Flatpaks and the Android APK and runs no tests. Windows (`windows.yml`) runs `cargo check --workspace --all-targets --locked` and `cargo test --workspace --locked` on `windows-latest` for pull requests and pushes to `master` (not for changes only under `android/` or `packaging/`); it publishes nothing and Publish doesn't wait on it. Nothing runs the tests or clippy on Linux. Desktop builds and tests never compile Mail's `target_os = "android"` code, so a change to shared crates can break only the Android build; Publish's `android` job is what catches it. Likewise a Linux build never compiles `cfg(windows)` code: the Windows workflow is what catches that, and `cargo test --workspace` passes on a Windows host too, to check before pushing. A Windows host can't check the Linux build of the GUI crates and `mail-core` (their C dependencies need a Linux toolchain), but `cargo check --target x86_64-unknown-linux-gnu -p md-core -p filament-print -p wallpaper-core` works there (after `rustup target add x86_64-unknown-linux-gnu`).
- Tests that spell out paths build them for the platform (a drive letter and `\` on Windows); compare paths from the app with `md_core::files::canonicalize`d ones (on Windows the temp folder may be named by its 8.3 short name).
- Formatting: `filament-ui`, `filament-dirs`, `filament-winres`, `md-core`, `wallpaper-core`, `filament-edit`, `filament-mcp`, and `filament-wallpapers` are rustfmt-clean; keep them that way (`cargo fmt -p filament-ui -p filament-dirs -p filament-winres -p md-core -p wallpaper-core -p filament-edit -p filament-mcp -p filament-wallpapers`). `mail-core` and `filament-mail` are not, and `cargo fmt` would reformat much of them; there, format only code you touch.

## Architecture notes

### Shared

- Prefer `FilamentTheme` tokens and `fl_*` helpers over hardcoded styling; both light and dark themes must work. The theme (System, Light or Dark) is chosen in each app's settings with `fl_theme_choice`, not from a title-bar button; `Ctrl+Shift+T` stays as a shortcut. When two apps need the same widget, move it into `filament-ui` rather than copying it (the title bar's `fl_window_maximize_glyph` is an example).
- Keyboard focus (`filament-ui/src/control.rs`): keys go to each app's root focus handle (`fl_focus_root`, `fl_focus_home`), and the app routes them. Buttons from the `fl_*` helpers, and hand-drawn controls marked `.fl_focusable(theme)`, are Tab stops: Tab and Shift+Tab step through them from the root and back (each app's key handler calls `fl_route_control_key` / `fl_focus_step`; Edit leaves the editor with Escape then Tab), Enter or Space presses one, and a `sig` ring 2px outside shows keyboard focus only (patched GPUI's `focus_ring`). The pointer never focuses a control. Disable one with `.fl_disabled(cond)`; give text fields `.fl_field_edge(FieldState…)`; build what sits under a modal dialog inside `fl_inert_scope`. Control edges are `line2`, never `line`.
- Type follows the spec's scale (`theme.text(TextStep::…)`), and `theme.sz` never sets text under 13px at 100% text size; size icons and spacing with `sf`/`sp`, not `sz`. Overlays get a `line2` edge, never a shadow. Before animating, check `filament_ui::reduced_motion(cx)` (the desktop's setting via the settings portal, or Mail's Appearance → Motion): when it is on, jump to the end.
- Each app's `AppShell` paints `BrailleField` as a sibling of the app view. Nesting it inside would re-render the whole app on every animation tick — preserve this split.
- Text editing lives in `filament-ui`'s `TextBuffer`, so improvements made for Edit's editor reach Mail's text fields too. Edit's document and Mail's message body are both a `MarkdownEditor`; Mail sends the body as `md_core::email_html`, rendered from the same analysis the editor styles, so the email looks like what was written.
- Printing (`filament-print`): a `PrintJob` is HTML `Section`s stacked onto pages. `render_pdf` and `portal::print` block (the print dialog for as long as it is open), so run them off the UI thread; their Blitz documents are created and dropped on that thread. Pages break between lines and images, wide content shrinks to fit, and text stays text in embedded fonts. The PDF painter leaves out blurs and masks and approximates box shadows. The print dialog is the XDG portal's and isn't attached to the app's window. Edit prints `md_core::document_html` with its local images (`apps/filament-edit/src/print.rs`); Mail prints a header section and the HTML or plain-text body of each message (`app/print.rs`), loading images through the reader's own `EmailNetProvider`, so remote images follow the reader's choice.
- Touchscreens are handled in `patches/gpui` (`platform/linux/touch.rs`; Android has its own): apps see a tap as a left click, a drag as pixel `ScrollWheelEvent`s with momentum, and a long press as a right click. Mark client-drawn title bars with `.window_control_area(WindowControlArea::Drag)` so a touch drag there moves the window on Wayland.

### Windows

- Platform code is `cfg(target_os = "linux")` (D-Bus, portals, logind, the tray) or `cfg(windows)`, and everything Linux-only needs a Windows counterpart or a fallback. Don't add a dependency only Linux builds: the Windows counterparts use the `windows` crate at the version and features gpui already builds (no new crates in `Cargo.lock`).
- Title bars: GPUI's Windows backend can't move or resize a window from the app (`start_window_move`, `start_window_resize` and `show_window_menu` do nothing). Each window hides the system title bar (`fl_titlebar_options`) and its own top bar is the caption: `fl_draws_title_bar` is true there, the bar's `window_control_area(Drag)` gives Windows the drag, double-click, snapping and system menu, and `SYSTEM_MOVES_WINDOW` skips the app's own drag and double-click handlers (or the window would maximize twice). Minimize, maximize and close are `fl_window_button`s, which are the system's buttons there (snap layouts on hover). A drag area counts only where nothing in front of it takes the mouse (patched GPUI), so buttons in a title bar need nothing extra.
- Paths: folders from `filament-dirs`; `md_core::files::canonicalize` (`dunce`), never `std::fs::canonicalize`, which gives `\\?\` paths; `file://` URLs from `md_core::file_uri` or `Url::from_file_path`, never by formatting a path. NTFS ignores case, so a rename that only changes case is allowed (`md_core::file_ops`).
- Opening links and files goes through `mail_core::oauth::system_open` (the shell's `ShellExecuteW`, via `open`) or `cx.open_with_system`.
- Printing has no portal: Mail and Edit render the PDF into the temp folder and open it in the PDF app, to print from there. Save as PDF is the same everywhere.
- Edit moves files to the Recycle Bin (`SHFileOperationW`; where there is none, Windows asks before deleting for good). Every launch is its own instance (no session bus). Spelling dictionaries come from `%LOCALAPPDATA%\hunspell` or `DICPATH`, in the Windows user's language.
- Mail keeps passwords and tokens in the Windows Credential Manager (`keyring`). Background mode (tray, notifications, start at login, one instance) and the network and wake triggers that reconnect it (`desktop/`) are Linux-only; Mail's settings don't offer them there, and it reconnects when its window comes back.
- Wallpapers sets the wallpaper with `SystemParametersInfoW`. MCP's activity log and settings are not owner-only on Windows (no Unix modes); its settings reload compares the file's creation time where Linux compares its inode.
- The binaries are GUI programs (`windows_subsystem = "windows"` in each `main.rs`), so starting one opens no console window. Command-line modes (MCP's `serve` and `--help`, Wallpapers' `render` and `presets`) call `filament_ui::attach_parent_console` first, which attaches to the terminal they were started from only when standard output goes nowhere, so an MCP client's pipes are kept. PowerShell neither waits for a GUI program nor captures its output with `>`; pipe it (`| Out-Host`) or use `cmd` redirection.
- Icons: each `.exe` carries `assets/icons/<app>.ico` as icon resource 1, which GPUI loads as its windows' icon, and version information naming the app (`build.rs` via `filament-winres`). The `.ico` files are generated by `packaging/icons/generate.py --ico`; regenerate them when an icon changes.

### Filament Mail

- HTML mail: Blitz documents are `!Send`, created and owned on render worker threads. The UI only exchanges `Cmd`/`ViewEvent` messages; don't create or lay out documents on the GPUI thread. Tiles are 512px; the view cache keeps 8. Remote images stay blocked until allowed; `cid:`/`data:` images load from the cache.
- Blocking work (IMAP, SMTP, network) goes through `background::run_blocking`, never the UI thread. `mail-core` keeps one `ImapWorker` per account and one `InboxWatcher` per account for INBOX IDLE/polling.
- Changes for the server (`ImapCommand`s) apply to the cache first and are queued in its `pending_ops` table (`mail-core/src/pending_ops.rs`) before the worker sends them, so triage done offline survives restarts; the worker keeps ops while the server is out of reach (after a refused sign-in, until a sync gets through and the app retries it) and drops only those the server refuses. Syncs leave alone messages that queued ops act on (`MailDb::held_changes`). `app/offline.rs` shows the offline/waiting line and reconnects when the network returns (portal), the computer wakes (logind), or the window comes back after a minute.
- Adding a shortcut means updating `Command` (`ALL`, `id`, `label`, `scope`, `default_bindings`) in `app/shortcuts.rs` and, if user-facing, `PALETTE_COMMANDS` in `app.rs`. User overrides live in `config.toml` under `[shortcuts]`.
- Drafts (`mail-core/src/drafts.rs`, `app/drafts.rs`): the composer autosaves to the cache as a draft with a stable Message-ID, and every save queues `ImapCommand::SaveDraft`, which makes the worker upload the newest cached row and delete the server copies it replaces. Sent mail waits out the undo-send window in `pending_sends`, then is built and stored in the cache's `outbox` table (`mail-core/src/outbox.rs`, `app/outbox.rs`) before any SMTP try: it retries with backoff (and at once when the network returns), holds while its account needs signing in, and a row a crash left `sending` is checked against the Sent folder, or the person is asked, never resent blindly. Send later is an Outbox row with a `send_at`. Every way of quitting goes through `MailApp::request_quit`, which stores held mail in the Outbox and saves unsaved work first. Snooze (`mail-core/src/snooze.rs`, `app/snooze.rs`) is kept on this computer in the `snoozed` table and never changes the server's INBOX. Unsent quick replies live in the `reply_drafts` table.
- Text fields are `TextBuffer`s; the focused one is exposed to the platform's input method by `app/ime.rs`. Register new fields in `ActiveInput` and `buffer_for`/`buffer_for_mut`.
- To/Cc/Bcc (`app/recipients.rs`) keep the comma-separated text in their `TextBuffer`; chips are drawn from the entries before the last separator (`drafts::address_separators`), and the tail after it is painted with `TextBuffer::render_from`. Before each frame, fields not being typed in get a separator after their last entry, so everything there shows as chips: compare recipient text with `recipients::canonical`, never raw. Suggestions (`app/suggest.rs`, `mail_core::contacts`) rank by weight with a 75-day half-life; "Forget" keeps addresses in `$XDG_STATE_HOME/filamentmail/forgotten-addresses.toml`.

### Filament Edit

- Edit's config and personal dictionary live in `~/.config/filamentedit/` (`md-core/src/config.rs`). Spell checking uses the system's Hunspell dictionaries. A config that fails to parse is never saved over (`EditorConfig::load_error`).
- Edit writes files with `md_core::files::write_atomic` (temp file, fsync, rename). The session and crash-recovery copies of unsaved text live in `$XDG_STATE_HOME/filamentedit/` (`md-core/src/{session,recovery}.rs`, written off the UI thread by `apps/filament-edit/src/app/session.rs`); each running instance locks its own recovery folder, and a normal exit removes it.
- `watcher.rs` watches folders non-recursively, including each open file's parent folder, so saves that write a temporary file and rename it over the original are still seen.
- Go to file (`app/quick_open.rs`), Find in files (`app/find_in_files.rs`, searched on the background executor, open documents as edited) and the folder tree's menu and name fields (`app/file_ops.rs`) keep their state out of `app.rs`. File operations run off the UI thread, never replace an existing file, and move to the Trash through the XDG Trash portal (`gio trash` where there is none), never deleting; Ctrl+P and Ctrl+Shift+F are Print and Focus mode, so these use Ctrl+Alt+O and Ctrl+Alt+F.

### Filament MCP

- Each app is its own MCP server (`filament-mcp serve <app>`, named `filament-<app>`) implementing `server::Provider`. Every tool is read-only; Mail's tools carry the privacy rule in their descriptions and the server instructions, which are sent at `initialize` even while the app is off.
- The settings window writes `$XDG_CONFIG_HOME/filamentmcp/config.toml` atomically. Running servers re-read it (by mtime, size, and inode) before every request and once a second, and send `notifications/tools/list_changed` when an app's tools change, so a switch takes effect without restarting the client. Unparsable settings turn every app off.
- Other apps' data may come from a host install or a Flatpak (`~/.var/app/<id>`); `locate.rs` picks the one used last, and inside the Flatpak reads the host's folders through `HOST_XDG_*`. A Flatpak sees Mail's data folder read-only, so `MailDb::open_read_only` falls back to SQLite's `immutable=1` when there is no `-wal` file to read.
- Edit's tools only reach documents in the shared folders (scanned like Edit's sidebar, with `md_core::files`) and Edit's recent files.
- Every `tools/call` is appended as one JSON line to `$XDG_STATE_HOME/filamentmcp/activity.jsonl` (`activity.rs`; time, app, tool, client, a short argument summary, outcome, result size, duration — never result text), unless the settings' `activity_log` switch is off. The file rotates to `activity.jsonl.1` at 512 KB; the window's Activity page (`ui/activity.rs`) polls both, newest 500, merging the other install's log (host and Flatpak each keep their own state folder) when it can read it. Logging must never fail a call.
- Adding an app: follow the checklist at the top of `apps.rs`, then give the Flatpak read access to its data in `dev.lorendb.FilamentMCP.yml`.

### Filament Wallpapers

- A `Recipe` (`wallpaper-core/src/recipe.rs`) is every choice that makes a wallpaper; it is what undo, presets, saved `.toml` recipes and the config's last recipe store. Its structs are `#[serde(default)]`, so give a new field a `Default` that keeps older recipes looking as they did.
- Effects are sized in units of the sheet's short side and dots by `Geometry::for_scale`, so a recipe looks the same at any size. An effect is a `Foreground` or `Background` variant with an arm in its `sample`; list it in `ALL` (at the end), `id`, `label` and `summary`, and the panel and `Recipe::random` offer it.
- Rendering runs on the background executor, never the UI thread: the preview renders the whole wallpaper at its real size and shrinks it with `downscale`, so the preview shows the dots the file will have; preset thumbnails render at 1920×1200 and shrink. One preview render runs at a time; when it lands, the next frame starts another if the recipe, size or view changed meanwhile.
- **Set as wallpaper** writes the PNG to `$XDG_DATA_HOME/filamentwallpapers/` and hands it to the XDG wallpaper portal (`portal.rs`, ashpd); the folder keeps the newest three. Settings and the last recipe live in `$XDG_CONFIG_HOME/filamentwallpapers/config.toml`. Don't set the real wallpaper while testing: use a nested compositor with scratch XDG dirs.

## Data and storage (Filament Mail)

- SQLite schema is versioned with `PRAGMA user_version` and `MIGRATIONS` in `mail-core/src/storage.rs`. Append a new migration; never edit an applied one. Add a migration test when changing the schema.
- The app opens and migrates the cache off the UI thread at startup (`app/cache_open.rs`), showing a loading pane meanwhile; syncs, the IMAP workers, the Outbox, snoozes and drafts start once it is open (`start_with_cache`), and other connections open it only after that. A cache that can't be opened (damaged, locked, or a newer build's, which `MailDb::open` refuses before writing) gets a full-pane explanation with Retry (`mail_core::cache_problem`). Nothing ever deletes or recreates the cache. `--demo` opens no cache.
- `MailDb::open_read_only` (used by `filament-mcp` and bug reports) refuses a cache whose schema is not exactly this build's version. After a schema bump, open the app once to migrate before using the MCP server. It never writes, so it also opens a cache in a read-only folder.
- Passwords and OAuth tokens live in the OS keyring (`mail-core/src/secrets.rs`); never write them to config or SQLite.
- App IDs (`dev.lorendb.FilamentMail`, `dev.lorendb.FilamentEdit`, `dev.lorendb.FilamentMCP`, `dev.lorendb.FilamentWallpapers`) and config/data directory names (`filamentmail`, `filamentedit`, `filamentmcp`, `filamentwallpapers`) are what existing installs use; don't rename them.

## Patched dependencies

- `gpui` is pinned to 0.2.2 and vendored under `patches/gpui` via `[patch.crates-io]`, with intentional Linux CPU/rendering changes; every app builds against it. Read `patches/gpui/PATCHED.md` before touching it and keep it current. Workspace commands do not test that crate.
- When upstream GPUI docs disagree with this tree, trust `patches/gpui` for the actual API.

## Packaging and release

- Releases are rolling: every push to `master` builds every app's Flatpak, and Mail's Android APK, and publishes them to the Flatpak and F-Droid repositories on GitHub Pages, which installed apps update from. Don't push work that isn't ready to ship.
- Android (`packaging/fdroid/README.md`): CI builds an arm64 APK, and `packaging/fdroid/make-repo.sh` publishes it once the keystore secrets are set. `versionCode` is the commit count, so `master`'s history must never be rewritten.
- Flatpak builds run inside the Freedesktop 26.08 SDK (`packaging/flatpak/build.sh mail|edit|mcp|wallpapers`); a host `cargo` binary will not run in the sandbox. The SDK ships Rust 1.98, so don't require newer compiler features for shipped builds.
- CI keeps the SDK and each app's Cargo output in the Actions cache, so a push recompiles only the crates it changed ("Build caches" in `packaging/flatpak/README.md`). A manifest must build through its `target` link into the cache.
- After changing `Cargo.lock`, run `packaging/flatpak/update-cargo-sources.sh` and commit `cargo-sources.json` and `cargo-sources.stamp`.
- App icons: `assets/icons/<app>.svg` is the hand-drawn full design. The 16–48px drawings beside it are generated by `packaging/icons/generate.py` (`--check` verifies them, `--preview FILE` writes a zoomed HTML preview); change the designs there, not the SVGs. `--ico` also writes the Windows icons, `assets/icons/<app>.ico`, from those drawings and the full design (it needs `resvg`). See `packaging/icons/README.md`.
- An occasional release tag `vX.Y.Z` must match the root `Cargo.toml` version; `.github/workflows/publish.yml` then also attaches each app's `.flatpakref` to a GitHub release. Adding an app to the Flatpak repository is described in `packaging/flatpak/README.md`.

## Committing

- When the request is fully implemented and verified, commit the work. Don't leave finished changes uncommitted.
- While iterating on an unpushed commit, amend it instead of stacking fixup commits; it is fine to rewrite your own unpushed history.
- Never amend or force-push commits that are already pushed.
- Match the repo's style: short imperative summary, optionally with a `Scope:` prefix (e.g. `Flatpak:`, `gpui:`, `Mail:`, `Edit:`), describing the behavior change.
