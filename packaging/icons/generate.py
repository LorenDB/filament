#!/usr/bin/env python3
"""Write the apps' small icons (assets/icons/<app>-{16,22,24,32,48}.svg).

    packaging/icons/generate.py                  write every drawing
    packaging/icons/generate.py --check          fail if any drawing is out of date
    packaging/icons/generate.py --preview FILE   also write a zoomed HTML preview
    packaging/icons/generate.py --ico            also write assets/icons/<app>.ico
                                                 (Windows; needs resvg)

The full scalable designs (assets/icons/<app>.svg) are drawn by hand; this
only covers the small sizes. See README.md in this directory.
"""

import argparse
import pathlib
import struct
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True  # keep __pycache__ out of the source tree

import edit
import mail
import mcp
import wallpapers
from pixelgrid import preview_html

APPS = [mail, edit, mcp, wallpapers]
ICONS = pathlib.Path(__file__).resolve().parents[2] / "assets" / "icons"

# The Windows icon's sizes: the small drawings where there is one, the full
# design above them. Windows scales the nearest for 20 and 40px.
ICO_DRAWN = [16, 24, 32, 48]
ICO_FULL = [64, 128, 256]


def render_png(resvg, svg, size):
    """`svg` rendered at `size`×`size` by the `resvg` command line, as PNG bytes."""
    with tempfile.TemporaryDirectory() as tmp:
        out = pathlib.Path(tmp) / "icon.png"
        subprocess.run([resvg, "-w", str(size), "-h", str(size), str(svg), str(out)], check=True)
        return out.read_bytes()


def ico_bytes(images):
    """An .ico holding `images`, (size, PNG bytes) pairs, smallest first."""
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = len(header) + 16 * len(images)
    entries = blobs = b""
    for size, png in images:
        side = 0 if size >= 256 else size  # 0 means 256
        entries += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(png), offset)
        offset += len(png)
        blobs += png
    return header + entries + blobs


def write_ico(app, resvg):
    images = [(size, render_png(resvg, ICONS / f"{app.NAME}-{size}.svg", size)) for size in ICO_DRAWN]
    images += [(size, render_png(resvg, ICONS / f"{app.NAME}.svg", size)) for size in ICO_FULL]
    path = ICONS / f"{app.NAME}.ico"
    path.write_bytes(ico_bytes(images))
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true", help="only report drawings that differ from what is on disk")
    parser.add_argument("--preview", metavar="FILE", help="write an HTML page previewing every drawing")
    parser.add_argument("--ico", action="store_true", help="also write each app's Windows icon (.ico) with resvg")
    parser.add_argument("--resvg", default="resvg", metavar="PATH", help="the resvg command line to render with")
    args = parser.parse_args()

    stale = []
    pages = []
    for app in APPS:
        drawings = {size: app.draw(size, d) for size, d in app.DESIGNS.items()}
        for size, svg in drawings.items():
            path = ICONS / f"{app.NAME}-{size}.svg"
            if path.exists() and path.read_text() == svg:
                continue
            stale.append(path)
            if not args.check:
                path.write_text(svg)
        pages.append((app.TITLE, (ICONS / f"{app.NAME}.svg").read_text(), drawings))

    if args.preview:
        pathlib.Path(args.preview).write_text(preview_html(pages))
    for path in stale:
        print(f"{'out of date' if args.check else 'wrote'}: {path.relative_to(ICONS.parents[1])}")
    if args.ico and not args.check:
        for app in APPS:
            print(f"wrote: {write_ico(app, args.resvg).relative_to(ICONS.parents[1])}")
    if args.check and stale:
        sys.exit(1)


if __name__ == "__main__":
    main()
