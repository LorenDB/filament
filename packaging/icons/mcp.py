"""Filament MCP's small icons: a plug with filament prongs and a cable."""

from pixelgrid import *

NAME = "filamentmcp"
TITLE = "Filament MCP"

# body: plug outline (x0, y0, x1, y1); prong: left prong's column and its
# top row (it runs down to the body); cable: last row of the 2px cable below
# the body; sq: side of the attention square, sqy: its top row; glow:
# opacity of the prongs' antialiased glow; crops: see pixelgrid.crops.
# dots: Braille dots in the body as (dim, lit, hot) pixel lists for the left
# half, mirrored onto the right.
DESIGNS = {
    16: dict(body=(4, 6, 11, 11), prong=(6, 3), cable=13, sq=2, sqy=8, glow=0, crops=None, dots=None),
    22: dict(body=(5, 9, 16, 16), prong=(8, 4), cable=19, sq=2, sqy=11, glow=0, crops=None,
             dots=([(7, 14)], [], [(9, 14)])),
    24: dict(body=(6, 10, 17, 17), prong=(9, 4), cable=20, sq=2, sqy=12, glow=0, crops=None,
             dots=([(8, 15)], [], [(10, 15)])),
    32: dict(body=(9, 13, 22, 23), prong=(12, 5), cable=27, sq=2, sqy=16, glow=0.16, crops=(4, 5, 3, 26),
             dots=([(12, 19), (12, 21)], [(14, 21)], [(14, 19)])),
    48: dict(body=(14, 20, 33, 34), prong=(18, 8), cable=40, sq=4, sqy=23, glow=0.22, crops=(6, 8, 4, 39),
             dots=([(17, 30), (17, 32), (19, 32)], [(19, 30), (21, 32)], [(21, 30)])),
}


def draw(size, d):
    c = Canvas(size, TITLE, f"{NAME}.svg")
    c.tile()
    x0, y0, x1, y1 = d["body"]
    if d["crops"]:
        c.layer(crops(size, *d["crops"]), GREY, comment="Crop-mark corner brackets")
    mid = size // 2  # the cable and square straddle columns mid - 1 and mid
    c.layer(fill(mid - 1, y1 + 1, mid, d["cable"]), WHITE, comment="Cable")
    c.raw(interior(x0, y0, x1, y1), comment="Plug body")
    if d["dots"]:
        comment = "Braille dots, lit under the attention square"
        for pixels, color, opacity in zip(d["dots"], (WHITE, ORANGE, ORANGE), (0.2, 0.45, 0.7)):
            if pixels:
                c.layer(pixels + mirror(pixels, size), color, opacity, comment)
                comment = None
    px_, top = d["prong"]
    prongs = vline(px_, top, y0 - 1)
    prongs += mirror(prongs, size)
    if d["glow"]:
        glow = " ".join(f"M{x + .5:g} {top}V{y0}" for x in (px_, size - 1 - px_))
        c.raw(f'<path d="{glow}" fill="none" stroke="{ORANGE}" stroke-opacity="{d["glow"]:g}" '
              f'stroke-width="3" stroke-linecap="butt"/>', comment="Filament glow")
    c.layer(prongs, ORANGE, comment="Filament prongs")
    h = d["sq"] // 2
    top_sq = d["sqy"]
    c.layer(fill(mid - h, top_sq, mid + h - 1, top_sq + d["sq"] - 1), ORANGE, comment="Attention square")
    c.layer(box(x0, y0, x1, y1), WHITE, comment="Plug frame")
    return c.svg()
