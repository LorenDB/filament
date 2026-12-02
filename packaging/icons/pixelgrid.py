"""Helpers for drawing the apps' small icons (16-48px) on the pixel grid.

A drawing is a list of layers painted in order. A pixel layer is a set of
(x, y) pixel indices that becomes one <path> of whole-pixel rectangles, so
every renderer (resvg, librsvg, QtSvg) draws it crisply. Anything that must
be antialiased, such as a glow or a slanted stroke, goes in as raw SVG.

Output stays within SVG Tiny 1.2 (no clipPath, mask, pattern or filter) so
Plasma's QtSvg draws the same thing as librsvg and resvg.
"""

import base64
import html

WHITE = "#ecebe7"
ORANGE = "#ff5b37"
GREY = "#62666e"
INK = "#0a0a0b"

# Tile inset from the canvas edge and corner radius, per size.
TILE = {16: (1, 3), 22: (1, 4), 24: (1, 5), 32: (1, 6), 48: (2, 9)}


class Canvas:
    def __init__(self, size, title, full_design):
        self.size = size
        self.title = title
        self.note = f"{size}px drawing on the pixel grid. The full design is {full_design}."
        self.defs = ""
        self.parts = []

    def tile(self):
        """The shared rounded tile: a dark vertical gradient and a 1px rim."""
        s = self.size
        m, r = TILE[s]
        e = s - m
        self.defs = f"""  <defs>
    <linearGradient id="tile" x1="0" y1="{m}" x2="0" y2="{e}" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="#16171a"/>
      <stop offset="0.45" stop-color="#111214"/>
      <stop offset="1" stop-color="#0a0a0b"/>
    </linearGradient>
    <linearGradient id="rim" x1="0" y1="{m}" x2="0" y2="{e}" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="#5a5e66"/>
      <stop offset="0.4" stop-color="#3a3d43"/>
      <stop offset="1" stop-color="#303237"/>
    </linearGradient>
  </defs>"""
        self.parts.append(
            f'  <rect x="{m}" y="{m}" width="{s - 2 * m}" height="{s - 2 * m}" rx="{r}" ry="{r}" fill="url(#tile)"/>')
        self.parts.append(
            f'  <rect x="{m + .5:g}" y="{m + .5:g}" width="{s - 2 * m - 1}" height="{s - 2 * m - 1}" '
            f'rx="{r - .5:g}" ry="{r - .5:g}" fill="none" stroke="url(#rim)" stroke-width="1"/>')

    def layer(self, pixels, color, opacity=1.0, comment=None):
        """Paint a set of pixels in one colour, merged into rectangles."""
        pixels = set(pixels)
        if not pixels:
            return
        # Horizontal runs, then stack identical runs on consecutive rows.
        runs = []
        for x, y in sorted(pixels, key=lambda p: (p[1], p[0])):
            if runs and runs[-1][1] == y and runs[-1][0] + runs[-1][2] == x:
                runs[-1][2] += 1
            else:
                runs.append([x, y, 1])
        rects = []
        for x, y, w in runs:
            for r in rects:
                if r[0] == x and r[2] == w and r[1] + r[3] == y:
                    r[3] += 1
                    break
            else:
                rects.append([x, y, w, 1])
        rects.sort(key=lambda r: (r[1], r[0]))
        d = " ".join(f"M{x} {y}h{w}v{h}h-{w}z" for x, y, w, h in rects)
        op = "" if opacity >= 1 else f' fill-opacity="{opacity:g}"'
        self.raw(f'<path d="{d}" fill="{color}"{op}/>', comment)

    def raw(self, svg, comment=None):
        if comment:
            self.parts.append(f"  <!-- {comment} -->")
        self.parts.append("  " + svg)

    def svg(self):
        s = self.size
        body = "\n".join(self.parts)
        return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {s} {s}" width="{s}" height="{s}" '
                f'version="1.2" baseProfile="tiny">\n  <title>{self.title}</title>\n'
                f"  <!-- {self.note} -->\n{self.defs}\n{body}\n</svg>\n")


# Pixel shapes. Coordinates are pixel indices and ranges are inclusive.

def hline(x0, x1, y):
    return [(x, y) for x in range(x0, x1 + 1)]


def vline(x, y0, y1):
    return [(x, y) for y in range(y0, y1 + 1)]


def box(x0, y0, x1, y1):
    """A 1px outline whose outer pixels span (x0, y0)-(x1, y1)."""
    return hline(x0, x1, y0) + hline(x0, x1, y1) + vline(x0, y0, y1) + vline(x1, y0, y1)


def fill(x0, y0, x1, y1):
    return [(x, y) for y in range(y0, y1 + 1) for x in range(x0, x1 + 1)]


def interior(x0, y0, x1, y1):
    """SVG for the ink fill inside a box() outline."""
    return f'<rect x="{x0 + 1}" y="{y0 + 1}" width="{x1 - x0 - 1}" height="{y1 - y0 - 1}" fill="{INK}"/>'


def mirror(pixels, size):
    """Reflect pixels across the canvas's vertical centre line."""
    return [(size - 1 - x, y) for x, y in pixels]


def staircase(x0, y0, x1, y1):
    """A 1px line from (x0, y0) to (x1, y1) with one pixel per column, for
    slopes up to 45 degrees."""
    n = x1 - x0
    return [(x0 + i, y0 + round(i * (y1 - y0) / n)) for i in range(n + 1)]


def crops(size, x, y, arm, y_bottom):
    """Crop-mark corner brackets: the top-left one has its corner pixel at
    (x, y), the bottom-left at (x, y_bottom), each arm `arm` pixels long; the
    right-hand pair mirrors them."""
    tl = hline(x, x + arm - 1, y) + vline(x, y, y + arm - 1)
    bl = hline(x, x + arm - 1, y_bottom) + vline(x, y_bottom - arm + 1, y_bottom)
    return tl + bl + mirror(tl, size) + mirror(bl, size)


def preview_html(apps):
    """A self-contained page showing each drawing at 1x and zoomed with
    nearest-neighbour scaling, next to the full design squeezed to the same
    size, on dark and light backgrounds.

    `apps` is a list of (title, full design SVG text, {size: SVG text})."""
    def uri(svg):
        return "data:image/svg+xml;base64," + base64.b64encode(svg.encode()).decode()

    rows = []
    for title, full, drawings in apps:
        cells = []
        for size, svg in sorted(drawings.items()):
            cells.append(
                f'<figure><canvas data-src="{uri(svg)}" data-size="{size}" class="zoom"></canvas>'
                f'<div class="actual"><canvas data-src="{uri(svg)}" data-size="{size}"></canvas>'
                f'<canvas data-src="{uri(full)}" data-size="{size}" title="full design at {size}px"></canvas></div>'
                f"<figcaption>{size}px</figcaption></figure>")
        rows.append(f"<h2>{html.escape(title)}</h2><div class=row>{''.join(cells)}</div>")
    return f"""<!doctype html>
<meta charset="utf-8">
<title>Icon preview</title>
<style>
  body {{ font: 14px system-ui, sans-serif; margin: 24px; background: #2b2b2b; color: #ddd; }}
  .light {{ background: #eff0f1; color: #222; }}
  .row {{ display: flex; flex-wrap: wrap; gap: 24px; align-items: flex-end; }}
  figure {{ margin: 0; text-align: center; }}
  canvas {{ image-rendering: pixelated; display: block; }}
  .actual {{ display: flex; gap: 8px; justify-content: center; margin-top: 8px; }}
  label {{ margin-right: 16px; }}
</style>
<p><label><input type="checkbox" id="light"> Light background</label>
<label>Zoom <input type="range" id="zoom" min="2" max="16" value="8"></label>
Each drawing is shown zoomed, then at 1x beside the full design scaled to the same size.</p>
{''.join(rows)}
<script>
  const zoom = document.getElementById('zoom');
  function draw() {{
    for (const c of document.querySelectorAll('canvas')) {{
      const size = +c.dataset.size, img = new Image();
      img.onload = () => {{
        c.width = c.height = size;
        c.getContext('2d').drawImage(img, 0, 0, size, size);
      }};
      img.src = c.dataset.src;
      c.style.width = c.style.height = (c.classList.contains('zoom') ? size * zoom.value : size) + 'px';
    }}
  }}
  zoom.oninput = draw;
  document.getElementById('light').onchange = e => document.body.classList.toggle('light', e.target.checked);
  draw();
</script>
"""
