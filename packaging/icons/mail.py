"""Filament Mail's small icons: the envelope, its filament V and lower folds."""

from pixelgrid import *

NAME = "filamentmail"
TITLE = "Filament Mail"

# env: envelope outline (x0, y0, x1, y1); vy: the V's bottom row; sq: side of
# the attention square, sqy: its offset from vy; fold: longest fold line;
# glow: opacity of the V's antialiased glow; crops: see pixelgrid.crops.
# dots: Braille dots in the lower fold as (dim, lit, hot) pixel lists for the
# left half, mirrored onto the right.
DESIGNS = {
    16: dict(env=(3, 4, 12, 11), vy=8, sq=2, sqy=0, fold=2, glow=0, crops=None, dots=None),
    22: dict(env=(4, 6, 17, 15), vy=11, sq=2, sqy=0, fold=3, glow=0, crops=None, dots=None),
    24: dict(env=(4, 6, 19, 17), vy=12, sq=2, sqy=0, fold=4, glow=0, crops=None,
             dots=([(8, 15)], [], [(10, 15)])),
    32: dict(env=(6, 9, 25, 22), vy=17, sq=2, sqy=0, fold=6, glow=0.16, crops=(4, 6, 3, 25),
             dots=([(10, 20)], [(12, 20)], [(14, 20), (14, 18)])),
    48: dict(env=(9, 14, 38, 33), vy=26, sq=4, sqy=-2, fold=9, glow=0.22, crops=(6, 9, 4, 38),
             dots=([(13, 28), (13, 30), (16, 30)], [(16, 28), (19, 30)], [(19, 28), (22, 30), (20, 26)])),
}


def draw(size, d):
    c = Canvas(size, TITLE, f"{NAME}.svg")
    c.tile()
    x0, y0, x1, y1 = d["env"]
    if d["crops"]:
        c.layer(crops(size, *d["crops"]), GREY, comment="Crop-mark corner brackets")
    c.raw(interior(x0, y0, x1, y1))

    mid = size // 2  # the V's vertex sits between columns mid - 1 and mid
    vy = d["vy"]
    left = staircase(x0 + 1, y0 + 1, mid - 1, vy)
    v = left + mirror(left, size)

    # Fold lines climb from the bottom inner corners at 45 degrees, stopping
    # a pixel short of the filament.
    fold = []
    v_row = dict(left)
    for i in range(d["fold"]):
        x, y = x0 + 1 + i, y1 - 1 - i
        if x in v_row and y <= v_row[x] + 1:
            break
        fold.append((x, y))
    fold += mirror(fold, size)

    if d["dots"]:
        comment = "Braille dots in the lower fold, lit under the vertex"
        for pixels, color, opacity in zip(d["dots"], (WHITE, ORANGE, ORANGE), (0.2, 0.45, 0.7)):
            if pixels:
                c.layer(pixels + mirror(pixels, size), color, opacity, comment)
                comment = None
    c.layer(fold, WHITE, 0.6 if size < 32 else 0.7, comment="Lower fold lines from the bottom inner corners")
    if d["glow"]:
        pts = " ".join(f"{x + .5:g},{y + .5:g}" for x, y in [(x0 + 1, y0 + 1), (mid, vy + .5), (x1 - 1, y0 + 1)])
        c.raw(f'<polyline points="{pts}" fill="none" stroke="{ORANGE}" stroke-opacity="{d["glow"]:g}" '
              f'stroke-width="3" stroke-linecap="butt" stroke-linejoin="miter"/>', comment="Filament glow")
    c.layer(v, ORANGE, comment="Filament V")
    h = d["sq"] // 2
    top = vy + d["sqy"]
    c.layer(fill(mid - h, top, mid + h - 1, top + d["sq"] - 1), ORANGE, comment="Attention square at the vertex")
    c.layer(box(x0, y0, x1, y1), WHITE, comment="Envelope frame")
    return c.svg()
