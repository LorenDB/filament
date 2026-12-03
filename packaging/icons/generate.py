#!/usr/bin/env python3
"""Write the apps' small icons (assets/icons/<app>-{16,22,24,32,48}.svg).

    packaging/icons/generate.py                  write every drawing
    packaging/icons/generate.py --check          fail if any drawing is out of date
    packaging/icons/generate.py --preview FILE   also write a zoomed HTML preview

The full scalable designs (assets/icons/<app>.svg) are drawn by hand; this
only covers the small sizes. See README.md in this directory.
"""

import argparse
import pathlib
import sys

sys.dont_write_bytecode = True  # keep __pycache__ out of the source tree

import edit
import mail
import mcp
import wallpapers
from pixelgrid import preview_html

APPS = [mail, edit, mcp, wallpapers]
ICONS = pathlib.Path(__file__).resolve().parents[2] / "assets" / "icons"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true", help="only report drawings that differ from what is on disk")
    parser.add_argument("--preview", metavar="FILE", help="write an HTML page previewing every drawing")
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
    if args.check and stale:
        sys.exit(1)


if __name__ == "__main__":
    main()
