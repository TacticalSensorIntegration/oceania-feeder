#!/usr/bin/env python3
"""Draws the icons (needs Pillow): a disc with a small white aircraft. Run it again only to change them."""
from pathlib import Path
from PIL import Image, ImageDraw

HERE = Path(__file__).parent
PLANE = [(16, 5), (19, 13), (27, 18), (27, 21), (19, 19), (18, 25), (21, 27), (21, 28.5),
         (16, 27.5), (11, 28.5), (11, 27), (14, 25), (13, 19), (5, 21), (5, 18), (13, 13)]


def disc(colour, size, over=8):
    k = size * over / 32
    im = Image.new("RGBA", (size * over,) * 2, (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    d.ellipse([k * 0.5, k * 0.5, k * 31.5, k * 31.5], fill="white")
    d.ellipse([k * 1.8, k * 1.8, k * 30.2, k * 30.2], fill=colour)
    d.polygon([(x * k, y * k) for x, y in PLANE], fill="white")
    return im.resize((size, size), Image.LANCZOS)


for name, colour, sizes in [("app", "#1f6feb", (16, 20, 24, 32, 40, 48, 64, 128)), ("green", "#2e9e4f", (16, 20, 24, 32, 40, 48)),
                            ("amber", "#e0a000", (16, 20, 24, 32, 40, 48)), ("red", "#c0392b", (16, 20, 24, 32, 40, 48))]:
    ims = [disc(colour, s) for s in sizes]
    ims[-1].save(HERE / f"{name}.ico", sizes=[(s, s) for s in sizes], append_images=ims[:-1], bitmap_format="bmp")
for s in (58, 116):   # the installer's corner picture, at 100 % and 200 %
    im = Image.new("RGB", (s, s), "white")
    p = disc("#1f6feb", s - 4)
    im.paste(p, (2, 2), p)
    im.save(HERE / f"setup-{s}.bmp")
