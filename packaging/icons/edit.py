"""Filament Edit's small icons: a document sheet with a Markdown heading."""

from pixelgrid import *

NAME = "filamentedit"
TITLE = "Filament Edit"

SLANT = 12 / 92  # the full design's '#' leans 12 units over 92


def hash_slanted(xt, vsep, top, bottom, r1, r2, length, slope=SLANT):
    """Path data for a slanted '#'. The verticals are parallelograms whose
    centres start at xt and xt + vsep on y = top and lean left by `slope` per
    pixel down to y = bottom. The bars sit on pixel rows r1 and r2, centred
    on the verticals at that height, so their ends follow the slant.

    Where the lean comes to a whole pixel (slope = 1 / (bottom - top)) and xt
    is a pixel centre, the stubs above and below the bars stay crisp."""
    f = lambda v: f"{round(v, 3):g}"
    d = []
    for x in (xt, xt + vsep):
        xb = x - slope * (bottom - top)
        d.append(f"M{f(x - .5)} {top}L{f(x + .5)} {top}L{f(xb + .5)} {bottom}L{f(xb - .5)} {bottom}z")
    for r in (r1, r2):
        cx = xt + vsep / 2 - slope * (r + .5 - top)
        d.append(f"M{f(cx - length / 2)} {r}h{f(length)}v1h-{f(length)}z")
    return " ".join(d)


# sheet: sheet outline (x0, y0, x1, y1); hash: '#' path data; bar, square,
# caret: filled pixel boxes (x0, y0, x1, y1); lines: prose lines as
# (row, x0, x1, opacity); dots: Braille dots as (pixels, colour, opacity);
# crops: see pixelgrid.crops.
DESIGNS = {
    16: dict(
        sheet=(3, 3, 12, 12),
        hash=hash_slanted(6.8, 2, 5, 10, 6, 8, 5),
    ),
    22: dict(
        sheet=(5, 4, 16, 17),
        hash=hash_slanted(8.8, 2, 6, 11, 7, 9, 5),
        bar=(13, 8, 14, 8),
        lines=[(12, 7, 14, 0.88), (14, 7, 10, 0.6)],
        caret=(12, 13, 12, 15),
        dots=[([(14, 15)], ORANGE, 0.6)],
    ),
    24: dict(
        sheet=(5, 4, 18, 19),
        hash=hash_slanted(8.8, 2, 6, 11, 7, 9, 5),
        bar=(13, 8, 16, 8),
        square=(16, 6, 16, 6),
        lines=[(12, 7, 16, 0.88), (14, 7, 14, 0.65), (16, 7, 10, 0.45)],
        caret=(12, 15, 12, 17),
        dots=[([(16, 17)], ORANGE, 0.5), ([(14, 17)], ORANGE, 0.75)],
    ),
    32: dict(
        crops=(4, 5, 3, 26),
        sheet=(7, 6, 24, 25),
        hash=hash_slanted(11.5, 3, 9, 15, 10, 13, 6.2, slope=1 / 6),
        bar=(17, 11, 22, 12),
        square=(21, 8, 22, 9),
        lines=[(17, 9, 22, 0.88), (19, 9, 19, 0.65), (21, 9, 15, 0.45)],
        caret=(17, 20, 17, 22),
        dots=[
            ([(19, 21), (21, 21)], WHITE, 0.2),
            ([(21, 23)], ORANGE, 0.5),
            ([(19, 23)], ORANGE, 0.75),
        ],
    ),
    48: dict(
        crops=(6, 8, 4, 39),
        sheet=(10, 9, 37, 38),
        hash=hash_slanted(16.5, 4, 14, 22, 16, 19, 8.5, slope=1 / 8),
        bar=(24, 17, 33, 18),
        square=(32, 13, 33, 14),
        lines=[(25, 13, 33, 0.88), (28, 13, 29, 0.65), (31, 13, 23, 0.45)],
        caret=(25, 30, 25, 32),
        dots=[
            ([(28, 32), (30, 32), (33, 32), (35, 32), (35, 34), (35, 36)], WHITE, 0.18),
            ([(33, 34), (33, 36), (28, 36), (30, 36)], ORANGE, 0.5),
            ([(28, 34), (30, 34)], ORANGE, 0.75),
        ],
    ),
}


def draw(size, d):
    c = Canvas(size, TITLE, f"{NAME}.svg")
    c.tile()
    if d.get("crops"):
        c.layer(crops(size, *d["crops"]), GREY, comment="Crop-mark corner brackets")
    c.raw(interior(*d["sheet"]), comment="Document sheet")
    for i, (pixels, color, opacity) in enumerate(d.get("dots", [])):
        c.layer(pixels, color, opacity, comment="Braille dots, lit near the caret" if i == 0 else None)
    for i, (y, x0, x1, opacity) in enumerate(d.get("lines", [])):
        c.layer(hline(x0, x1, y), WHITE, opacity, comment="Prose lines" if i == 0 else None)
    if d.get("bar"):
        c.layer(fill(*d["bar"]), WHITE, comment="Heading bar")
    c.raw(f'<path d="{d["hash"]}" fill="{ORANGE}"/>', comment="Markdown '#' filament, slanted like the full design")
    orange = []
    for key in ("square", "caret"):
        if d.get(key):
            orange += fill(*d[key])
    c.layer(orange, ORANGE, comment="Attention square and caret")
    c.layer(box(*d["sheet"]), WHITE, comment="Sheet frame")
    return c.svg()
