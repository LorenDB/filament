"""Filament Wallpapers' small icons: a screen frame holding a square sun
setting on a horizon, the first Filament wallpaper."""

from pixelgrid import *

NAME = "filamentwallpapers"
TITLE = "Filament Wallpapers"

# frame: screen outline (x0, y0, x1, y1); sun: the square sun's fill;
# horizon: (row, first, last column) of the horizon line and `core`, the
# columns drawn at full strength (the rest at half), or None for all at
# `horizon_op`; reflection: (first, last, row, opacity) rows below it;
# stars: (x, y, opacity) for the left half, mirrored onto the right;
# crops: see pixelgrid.crops.
DESIGNS = {
    16: dict(frame=(2, 4, 13, 11), sun=(7, 6, 8, 7), horizon=(8, 3, 12), core=None, horizon_op=0.6,
             reflection=[], stars=[], crops=None),
    22: dict(frame=(3, 6, 18, 15), sun=(10, 8, 11, 9), horizon=(11, 5, 16), core=None, horizon_op=0.65,
             reflection=[(10, 11, 13, 0.5)], stars=[(6, 8, 0.6)], crops=None),
    24: dict(frame=(3, 6, 20, 17), sun=(11, 9, 12, 10), horizon=(12, 5, 18), core=None, horizon_op=0.65,
             reflection=[(11, 12, 14, 0.55)], stars=[(6, 8, 0.6)], crops=None),
    32: dict(frame=(7, 10, 24, 21), sun=(14, 12, 17, 15), horizon=(17, 9, 22), core=(12, 19), horizon_op=0.5,
             reflection=[(14, 17, 19, 0.55)], stars=[(10, 12, 0.6), (10, 19, 0.22), (12, 19, 0.22)],
             crops=(4, 5, 3, 26)),
    48: dict(frame=(10, 15, 37, 32), sun=(21, 18, 26, 23), horizon=(25, 13, 34), core=(17, 30), horizon_op=0.5,
             reflection=[(20, 27, 27, 0.6), (22, 25, 29, 0.4)],
             stars=[(14, 18, 0.6), (17, 21, 0.3), (13, 29, 0.2), (15, 29, 0.2)],
             crops=(6, 8, 4, 39)),
}


def draw(size, d):
    c = Canvas(size, TITLE, f"{NAME}.svg")
    c.tile()
    x0, y0, x1, y1 = d["frame"]
    if d["crops"]:
        c.layer(crops(size, *d["crops"]), GREY, comment="Crop-mark corner brackets")
    c.raw(interior(x0, y0, x1, y1), comment="Screen")
    comment = "Stars and Braille dots"
    for x, y, op in d["stars"]:
        c.layer([(x, y)] + mirror([(x, y)], size), WHITE, op, comment)
        comment = None
    row, first, last = d["horizon"]
    if d["core"]:
        a, b = d["core"]
        c.layer(hline(first, a - 1, row) + hline(b + 1, last, row), ORANGE, d["horizon_op"], "Horizon, fading out")
        c.layer(hline(a, b, row), ORANGE, comment="Horizon")
    else:
        c.layer(hline(first, last, row), ORANGE, d["horizon_op"], "Horizon")
    comment = "Reflection"
    for a, b, y, op in d["reflection"]:
        c.layer(hline(a, b, y), ORANGE, op, comment)
        comment = None
    c.layer(fill(*d["sun"]), ORANGE, comment="Square sun")
    c.layer(box(x0, y0, x1, y1), WHITE, comment="Screen frame")
    return c.svg()
