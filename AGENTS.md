# AGENTS.md

Filament Mail is a keyboard-first Linux email client (Rust 1.98+, edition 2024) built with GPUI. It speaks IMAP/SMTP, caches mail in SQLite, and renders HTML natively with Blitz — there is no WebKit/Chromium. The shipped target is Linux (Wayland/X11, Vulkan).

## Workspace

- `crates/mail-core` — UI-free protocol and storage layer: IMAP/SMTP, OAuth, MIME parsing, SQLite cache, sync state, bug-report bundles. Most tests live here.
- `crates/filament-ui` — GPUI design system: `FilamentTheme` tokens, `fl_*` widgets, Braille field. No mail logic.
- `crates/filament-app` — the desktop binary. `app.rs` holds most app state and rendering; `app/{shortcuts,context_menu,links}`, `html_view/{worker,tiles,net,cache,bench}`, `html_dark.rs`, `shell.rs`, `background.rs`.
- `crates/filament-mcp` — read-only MCP server over the cache. It never migrates or writes.

Keep `mail-core` free of GPUI and `filament-ui` free of mail logic.

## Build and run

- `cargo run --release -p filament-app -- --demo` — sample inbox; no account or network needed. Use this for UI work.
- `cargo build --release -p filament-mcp` — then run `target/release/filament-mcp --offline ...` (flags in `README.md`).
- Native build dependencies and distro package lists are in `README.md`.
- Dev builds intentionally optimize all dependencies (and `filament-ui`) at `opt-level = 3`; keep those profile overrides. First/clean builds are slow, so avoid `cargo clean`.

## Verify

- `cargo test --workspace` — headless and fast; tests use temp dirs and loopback sockets, with no external network or keyring access.
- `cargo test -p mail-core <filter>` — run one test.
- `cargo test -p filament-app html_view::bench -- --ignored --nocapture` — HTML renderer benchmark.
- `cargo clippy --workspace --all-targets` passes with pre-existing warnings; don't chase unrelated ones.
- There is no test/lint CI, only the release workflow. `cargo fmt` is not enforced and would reformat much of the tree; format only code you touch.

## Architecture notes

- HTML mail: Blitz documents are `!Send`, created and owned on render worker threads. The UI only exchanges `Cmd`/`ViewEvent` messages; don't create or lay out documents on the GPUI thread. Tiles are 512px; the view cache keeps 8. Remote images stay blocked until allowed; `cid:`/`data:` images load from the cache.
- `AppShell` paints `BrailleField` as a sibling of `MailApp`. Nesting it inside would re-render the whole app on every animation tick — preserve this split.
- Blocking work (IMAP, SMTP, network) goes through `background::run_blocking`, never the UI thread. `mail-core` keeps one `ImapWorker` per account and one `InboxWatcher` per account for INBOX IDLE/polling.
- Prefer `FilamentTheme` tokens and `fl_*` helpers over hardcoded styling; both light and dark themes must work.
- Adding a shortcut means updating `Command` (`ALL`, `id`, `label`, `scope`, `default_bindings`) in `app/shortcuts.rs` and, if user-facing, `PALETTE_COMMANDS` in `app.rs`. User overrides live in `config.toml` under `[shortcuts]`.

- Drafts (`mail-core/src/drafts.rs`, `app/drafts.rs`): the composer autosaves to the cache as a draft with a stable Message-ID, and every save queues `ImapCommand::SaveDraft`, which makes the worker upload the newest cached row and delete the server copies it replaces. Sent mail waits out the undo-send window in `pending_sends`; every way of quitting goes through `MailApp::request_quit`, which sends held mail and saves unsaved work first. Unsent quick replies live in the `reply_drafts` table.
- Text fields are `TextBuffer`s (undo history, IME marked text); the focused one is exposed to the platform's input method by `app/ime.rs`. Register new fields in `ActiveInput` and `buffer_for`/`buffer_for_mut`.

## Data and storage

- SQLite schema is versioned with `PRAGMA user_version` and `MIGRATIONS` in `mail-core/src/storage.rs`. Append a new migration; never edit an applied one. Add a migration test when changing the schema.
- `MailDb::open_read_only` (used by `filament-mcp` and bug reports) refuses a cache whose schema is not exactly this build's version. After a schema bump, open the app once to migrate before using the MCP server.
- Passwords and OAuth tokens live in the OS keyring (`mail-core/src/secrets.rs`); never write them to config or SQLite.

## Patched dependencies

- `gpui` is pinned to 0.2.2 and vendored under `patches/gpui` via `[patch.crates-io]`, with intentional Linux CPU/rendering changes. Read `patches/gpui/PATCHED.md` before touching it and keep it current. Workspace commands do not test that crate.
- When upstream GPUI docs disagree with this tree, trust `patches/gpui` for the actual API.

## Packaging and release

- Flatpak builds run inside the Freedesktop 26.08 SDK (`packaging/flatpak/build.sh`); a host `cargo` binary will not run in the sandbox. The SDK ships Rust 1.98, so don't require newer compiler features for shipped builds.
- After changing `Cargo.lock`, run `packaging/flatpak/update-cargo-sources.sh` and commit `cargo-sources.json` and `cargo-sources.stamp`.
- Release tag `vX.Y.Z` must match the root `Cargo.toml` version. `.github/workflows/release-flatpak.yml` builds the Flatpak inside the SDK, publishes the signed OSTree repository to GitHub Pages, and attaches `dev.lorendb.FilamentMail.flatpakref` to the GitHub release.

## Committing

- When the request is fully implemented and verified, commit the work. Don't leave finished changes uncommitted.
- While iterating on an unpushed commit, amend it instead of stacking fixup commits; it is fine to rewrite your own unpushed history.
- Never amend or force-push commits that are already pushed.
- Match the repo's style: short imperative summary, optionally with a `Scope:` prefix (e.g. `Flatpak:`, `gpui:`, `UI fixes:`), describing the behavior change.
