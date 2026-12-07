# Small app icons

Each app has a hand-drawn scalable icon, `assets/icons/<app>.svg`. Scaled down to 16–48px it turns to mush, so every app also ships its own drawings for 16, 22, 24, 32 and 48px. This directory generates those drawings. Edit the designs here rather than the SVGs.

```bash
packaging/icons/generate.py                          # rewrite assets/icons/<app>-<size>.svg
packaging/icons/generate.py --check                  # exit 1 if any drawing is out of date
packaging/icons/generate.py --preview /tmp/icons.html
```

The preview page shows every drawing zoomed with nearest-neighbour scaling, then at 1x next to the full design squeezed to the same size, on a dark or light background. It needs nothing but a browser.

## Windows icons

Each Windows `.exe` carries `assets/icons/<app>.ico` (built in by the app's `build.rs`). It holds the 16, 24, 32 and 48px drawings and the full design at 64, 128 and 256px, as PNGs. Regenerate the `.ico` files whenever a drawing or design changes:

```bash
packaging/icons/generate.py --ico                    # also rewrite assets/icons/<app>.ico
packaging/icons/generate.py --ico --resvg ~/bin/resvg
```

This renders with the [resvg](https://github.com/linebender/resvg) command line (`cargo install resvg`), which must be on `PATH` or given with `--resvg`. The `.ico` files aren't checked by `--check`.

## Files

- `pixelgrid.py`: the shared tile and rim, colours, pixel shapes (`hline`, `box`, `staircase`, `crops`, …), the `Canvas` that turns pixel sets into SVG, and the preview page.
- `mail.py`, `edit.py`, `mcp.py`: one module per app, each with `NAME`, `TITLE`, a `DESIGNS` table keyed by size, and `draw(size, design)`.
- `generate.py`: lists the apps in `APPS` and writes the files.

To add an app, write a module like `edit.py`, add it to `APPS`, and install its SVGs into `share/icons/hicolor/<size>x<size>/apps/` from its Flatpak manifest, as the existing manifests do.

## Drawing rules

- **Draw on whole pixels.** A pixel layer becomes rectangles on integer coordinates, so every renderer (resvg, librsvg, QtSvg) draws it crisply. A 1px stroke centred on an integer coordinate, or any non-integer width, smears across two pixels and reads as a grey band.
- **Use 1px lines.** At these sizes the full designs' frames are about 1px, and thicker lines crowd out detail. Rank secondary lines by opacity, not width. Bold elements, such as Edit's heading bar, are 2px.
- **Keep the full design's detail where it fits**: crop marks from 32px, Braille dots from 22–24px. When a detail no longer fits with at least a pixel of space around it, drop it rather than letting it touch its neighbours.
- **Diagonals up to 45°** are pixel staircases (`staircase`). Antialias only where crispness is impossible or the softness is the point: Mail's V gets a low-opacity glow at 32 and 48px, and Edit's `#` keeps the full design's slant. A lean of exactly one pixel over a stroke's height keeps both of its ends crisp.
- **Keep shapes symmetric about the canvas centre.** Even sizes centre between two columns, so the drawings use even widths, and `mirror` copies the left half.
- **Stay within SVG Tiny 1.2** (no clipPath, mask, pattern or filter), as the full designs do.
