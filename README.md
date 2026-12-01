# Filament Edit

A keyboard-first, syntax-preserving live Markdown editor built in Rust with GPUI, sharing the design language and UX conventions of Filament Mail.

## Highlights

- **Live Markdown typography without hiding syntax**: every `#`, `**`, `*`, `` ` ``, `~~`, `>`, `- [ ]`, `[label](url)`, and ` ``` ` stays visible and editable 1:1 in place. Syntax punctuation sits subtly muted at rest and brightens on the active line.
- **Filament Design Language**: Geist & Geist Mono typography, Dark / Light / System themes with WCAG AA contrast, square architectural geometry, 1px hairline borders, 10px crop-mark corner brackets, client-side window decorations, and 80%–150% UI zoom.
- **Navigation & Editing**:
  - Collapsible sidebar with a live clickable **Outline** (Table of Contents) and **Folder / Recent Files** list
  - **Command Palette** (`Ctrl+K`) and inline **Find** bar (`Ctrl+F`) with live match highlighting
  - Smart Enter (continues lists, numbered items, task lists, and blockquotes; exits on empty item), `Tab`/`Shift+Tab` indentation, clickable task checkboxes (`Ctrl+Enter` or gutter box), and formatting shortcuts (`Ctrl+B`, `Ctrl+I`, `Ctrl+E`, `Ctrl+Shift+X`, `Ctrl+L`, `Ctrl+1`–`4`)
  - Drag-and-drop `.md` files or folders onto the window

## Running

```bash
# Launch with the built-in scratchpad
cargo run -p filament-edit

# Open a specific file or folder
cargo run -p filament-edit -- path/to/notes.md
cargo run -p filament-edit -- path/to/notes-dir/
```

## Workspace

- `crates/md-core` — UI-free Markdown syntax analyzer, outline extractor, statistics, search, smart editing transforms, and config persistence.
- `crates/filament-ui` — Filament GPUI design system (`FilamentTheme`, `fl_*` widgets, `TextBuffer`, `BrailleField`, bundled Geist fonts).
- `crates/filament-edit` — Desktop GPUI application and per-line live-rendered Markdown editor.

## Tests

```bash
cargo test --workspace
```
