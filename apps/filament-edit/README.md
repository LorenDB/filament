# Filament Edit

A keyboard-first, syntax-preserving live Markdown editor built in Rust with GPUI. It is part of the [Filament](../../README.md) suite and shares its design language and UX conventions with Filament Mail.

## Highlights

- **Live Markdown typography without hiding syntax**: every `#`, `**`, `*`, `` ` ``, `~~`, `>`, `- [ ]`, `[label](url)`, and ` ``` ` stays visible and editable 1:1 in place. Syntax punctuation sits subtly muted at rest and brightens on the active line.
- **Filament Design Language**: Geist & Geist Mono typography, Dark / Light / System themes with WCAG AA contrast (chosen in **Settings**, `Ctrl+,`), square architectural geometry, 1px hairline borders, 10px crop-mark corner brackets, client-side window decorations, and 80%–150% UI zoom.
- **Navigation & Editing**:
  - Collapsible sidebar with a live clickable **Outline** (Table of Contents), the **Open** documents, a **Folders** tree, and **Recent Files**
  - Several documents open at once, each keeping its own unsaved text, undo history, caret, and scroll position (`Ctrl+Tab` / `Ctrl+Shift+Tab` to switch, `Ctrl+W` to close; closing a document or the window with unsaved changes asks first)
  - Any number of folders in the sidebar (`Ctrl+Shift+O` adds one), shown as trees of their Markdown files; hidden, `node_modules`, and `target` folders are skipped
  - Watches folders and open files: new, renamed, and deleted files show up in the tree right away, files changed by another program reload automatically, and if you have unsaved edits you choose whether to reload or overwrite
  - **Command Palette** (`Ctrl+K`) and inline **Find** bar (`Ctrl+F`) with live match highlighting
  - Smart Enter (continues lists, numbered items, task lists, and blockquotes; exits on empty item), `Tab`/`Shift+Tab` indentation, clickable task checkboxes (`Ctrl+Enter` or gutter box), and formatting shortcuts (`Ctrl+B`, `Ctrl+I`, `Ctrl+E`, `Ctrl+Shift+X`, `Ctrl+L`, `Ctrl+1`–`4`)
  - Mouse editing that works like other editors: drag selected text to move it (hold `Ctrl` to copy, `Esc` to cancel), double- or triple-click and drag to select by words or lines, and drag past the top or bottom to scroll. Right-click for Undo, Redo, Cut, Copy, Paste, Delete, and Select All
  - Touchscreens: tap to place the caret (double- or triple-tap selects a word or line), drag or flick to scroll, long-press for the editing menu, and (on Wayland) drag the title bar to move the window
  - Middle-click paste: anything you select, with the mouse or the keyboard, becomes the primary selection, and a middle click pastes it in the editor, Find, the Command Palette, or a frontmatter field
  - `Page Up`/`Page Down` move by a screenful; `Home`/`End` stop at the edge of a wrapped row first, then at the edge of the whole line
  - Drag-and-drop `.md` files or folders onto the window (several at once)
- **Your work survives crashes and restarts**:
  - Saving replaces a file in one step (written to a temporary file in the same folder, flushed to disk, then renamed over it), so a crash, a power cut, or a full disk never leaves a half-written file. Permissions and symlinks are kept; a file with other hard links to it is rewritten in place instead, so the links stay.
  - A couple of seconds after you stop typing, unsaved changes (the Untitled scratchpad included) are copied to `~/.local/state/filamentedit/recovery/`. If Filament Edit is killed or crashes, the next launch offers them back as unsaved changes, with a banner to save or discard them, and says so if the file changed on disk since. Saving, discarding, or closing normally removes the copies.
  - Starting Filament Edit without files to open reopens the last session: its documents, the active one, caret and scroll positions, and the sidebar's folders. Opening files from the command line or a file manager opens just those (with the sidebar's folders) and leaves the saved session alone. Turn off **Reopen last session** in Settings (or set `restore_session = false` in `~/.config/filamentedit/config.toml`) to always start empty.
  - If `config.toml` cannot be read (a typo, say), Filament Edit uses its defaults, shows a banner saying where the file is, and never overwrites it.
- **Printing and PDF**: **Print…** (`Ctrl+P`) opens the desktop's print dialog, and **Export as PDF…** (Command Palette) saves a PDF. The document is set on paper in the editor's fonts with its Markdown rendered: frontmatter is left out, and images stored with the document are included.
- **Spell checking**: misspelled prose gets a wavy underline; code, link targets, URLs, HTML, shortcodes, frontmatter, acronyms, and identifiers are left alone. Right-click a word (or press `Ctrl+.` at the caret) for suggestions, **Add to dictionary**, or **Ignore**; `F7` / `Shift+F7` jump to the next / previous misspelling. Uses the system's Hunspell dictionaries (`/usr/share/hunspell`, `DICPATH`, or the Flatpak runtime's) for your locale; set `spell_language = "en_GB"` in `~/.config/filamentedit/config.toml` to choose another, or turn it off in Settings or from the Command Palette. Added words are kept in `~/.config/filamentedit/dictionary.txt`.

## Running

Install the Flatpak, or build from source, as described in the [top-level README](../../README.md#installing). From a checkout:

```bash
# Launch with the built-in scratchpad
cargo run -p filament-edit

# Open specific files and/or folders
cargo run -p filament-edit -- path/to/notes.md
cargo run -p filament-edit -- path/to/notes-dir/ path/to/blog/ path/to/other.md

# Build and install the Flatpak (see packaging/flatpak/README.md)
packaging/flatpak/build.sh edit --install
```

## Code

- `crates/md-core` — UI-free Markdown syntax analyzer, outline extractor, statistics, search, smart editing transforms, spell checking, config persistence, and the HTML used for email and printing.
- `apps/filament-edit` — the desktop GPUI application and the per-line, live-rendered Markdown editor.
- It is built on the shared `crates/filament-ui` design system (`FilamentTheme`, `fl_*` widgets, `TextBuffer`, `BrailleField`, bundled Geist fonts), and prints with `crates/filament-print`.

```bash
cargo test -p md-core -p filament-edit
```
