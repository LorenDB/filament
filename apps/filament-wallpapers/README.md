# Filament Wallpapers

Makes wallpapers in Filament's Braille dot style: every picture is a field of dots on the Braille grid that Filament's apps draw behind their windows, lit to make a foreground effect over a background effect in a colour palette. It is part of the [Filament](../../README.md) suite, and grew out of the generator that drew Filament's first wallpapers.

## Highlights

- **Mix and match**: pick a **foreground** (Horizon, Twist, Helix, Filament, Ripple, Splash, Threads, Ribbon, Ridges, Orbits, Nova, Waveform, Galaxy, Saturn, Jupiter, Mars, Moon, Pulsar map, Attractor, Limb, Black hole, Comet, Tracks), move it across and down the sheet, zoom it, turn it a quarter at a time or tilt it to any angle, mirror it, and change its warmth and seed. Behind it goes a **background** (Drift, Stars, Aurora, Rain, Lava, Contours, Clouds, Glow, Milky Way, Grid, Flow, Cells) with its own colour, strength, density, scale, moment and seed, faded towards an edge or into a vignette if you like. Then a **palette** (Filament, Filament Light, Ember, Amber, Glacier, Moss, Dusk, Rose, Blueprint, Mono, Paper, Newsprint, Mars), or ground, ink and accent colours of your own: take any palette's, or mix any colour from a hex value or hue, saturation and lightness. Last, the dots' size and grid spacing.
- **Presets** to start from, each shown as a thumbnail in the current palette: the original generator's nine designs plus Orbit, Nova, Waveform, Galaxy, Aurora, Downpour, Survey, Saturn, Jupiter, Mars, Moon, Pulsar map, Attractor, Limb, Event horizon, Comet, Bubble chamber, Vanishing point and Specimen. Picking one keeps your palette and dots.
- **Shuffle** (`R`) makes a random wallpaper; **Vary** (`V`) nudges the current one.
- **A live preview** at the wallpaper's exact size, fitted to the window or at 1:1. Drag in the preview to move the subject and scroll to zoom it; at 1:1, drag or scroll to look around.
- **Every size**: wallpapers are made at your screen's size or any common size, and drawn for that size rather than scaled, so the dots stay crisp.
- **Set as wallpaper** (`Ctrl+B`) through the desktop's wallpaper portal, **Save PNG…**, save every common size at once, and save or open **recipes**: small TOML files that hold every choice, to share or come back to.
- **Undo and redo** for every change, and the app opens where you left it.
- **Keyboard first**, in the Filament design language, with light and dark themes.

## Running

Install the Flatpak, or build from source, as described in the [top-level README](../../README.md#installing). From a checkout:

```bash
cargo run --release -p filament-wallpapers

# Render without a window: every preset at the usual sizes, one preset,
# a saved recipe, or a random wallpaper, into a folder
cargo run --release -p filament-wallpapers -- render --out walls/
cargo run --release -p filament-wallpapers -- render --preset Galaxy --size 2560x1440 --palette Ember
cargo run --release -p filament-wallpapers -- render --preset Helix --ground '#101820' --accent '#fee715'
cargo run --release -p filament-wallpapers -- render --recipe mine.toml --random 7
cargo run --release -p filament-wallpapers -- presets

# Build and install the Flatpak (see packaging/flatpak/README.md)
packaging/flatpak/build.sh wallpapers --install
```

`filament-wallpapers --help` lists the `render` options. Files are named `filament-<name>-<W>x<H>.png`.

## Keys

| Keys | |
|---|---|
| `↑` `↓` or `j` `k` | Move between controls (`Tab` / `Shift+Tab` jumps between sections) |
| `←` `→` or `h` `l` | Change the control (`Shift` for bigger steps); `Home` / `End` for a slider's ends |
| `Space` / `Enter` | Next option of the focused choice (`Shift` goes back) |
| `Enter` on Ground, Ink or Accent | Mix a colour of your own: type its hex value, or step down to hue, saturation and lightness (`Esc` closes the mixer) |
| `R` / `V` | Shuffle / vary |
| `F` / `B` / `P` | Next foreground / background / palette (`Shift` goes back) |
| `T` / `M` | Turn / mirror the foreground |
| `[` / `]` | Previous / next preset |
| `Z` or `1` | Fit the preview / show it at 1:1 (`Esc` fits it again); double-click does the same |
| `Ctrl+Z` / `Ctrl+Shift+Z` or `Ctrl+Y` | Undo / redo |
| `Ctrl+S` / `Ctrl+E` | Save a PNG / save every size |
| `Ctrl+Shift+S` / `Ctrl+O` | Save / open a recipe |
| `Ctrl+B` | Set as wallpaper |
| `Ctrl+,` | Settings: the window's theme (System, Light or Dark) |
| `Ctrl+Shift+T` | Light or dark theme |
| `Ctrl+Q` / `Ctrl+W` | Close |

## Files

- Settings, including the recipe on screen: `~/.config/filamentwallpapers/config.toml`.
- Wallpapers set with **Set as wallpaper** are written to `~/.local/share/filamentwallpapers/` (the desktop needs the file to stay), which keeps the newest three.

## Code

- `crates/wallpaper-core` — the UI-free renderer: the Braille dot field and its dithering (`field.rs`), foreground and background effects (`foreground.rs` and its `foreground/` modules, `background.rs`), palettes, recipes (`recipe.rs`), the renderer (`render.rs`) and a linear-light downscaler for previews (`scale.rs`).
- `apps/filament-wallpapers` — the GPUI app (`app.rs` state, `ui.rs` rendering, `controls.rs` the panel's controls, `preview.rs` the preview and thumbnail jobs, `portal.rs` the wallpaper portal) and the `render` command (`cli.rs`).
- It is built on the shared `crates/filament-ui` design system.

```bash
cargo test -p wallpaper-core -p filament-wallpapers
```
