"""Draws terminal.ico, the icon of Oxide's terminal tabs: Windows Terminal's
window with its prompt, made as a riveted steel plate rusting at the edges.

Run `python assets/terminal_icon.py` (needs Pillow and NumPy) after changing
it. It shares its materials with icon.py, so the two icons match.
"""
import sys
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

import numpy as np
from PIL import Image

from icon import SIZES, N, X, Y, mix, noise, panel, rgb, rivet, shape, step


def bar(x0, y0, x1, y1, w, r):
    """A straight bar of width w from (x0, y0) to (x1, y1), as a clockwise polygon."""
    d = np.array([x1 - x0, y1 - y0], np.float32)
    d /= np.linalg.norm(d)
    n = np.array([-d[1], d[0]]) * w / 2
    a, b = np.array([x0, y0]), np.array([x1, y1])
    pts = [a + n, b + n, b - n, a - n]
    # Clockwise in screen space (y down).
    if np.cross(pts[1] - pts[0], pts[2] - pts[1]) < 0:
        pts.reverse()
    return shape([tuple(p) for p in pts], r)


def rect(x0, y0, x1, y1, r):
    return shape([(x0, y0), (x1, y0), (x1, y1), (x0, y1)], r)


def plate(size, light, dark):
    # The same seed each time, so every shade rusts in the same places.
    return panel(np.random.default_rng(26), rect(8, 40, 248, 216, 14), 40, 216, light, dark, size)


def raised(col, sdf, size, light, dark, top, bottom):
    """Polished steel standing out of the plate, with a shadow and a worn edge."""
    small = np.clip((64 - size) / 48, 0, 1)
    cover = np.clip(0.5 - sdf * N / 256, 0, 1)
    shadow = np.clip(0.5 - (np.roll(np.roll(sdf, 6 * N // 256, 0), 3 * N // 256, 1) - 2) * N / 256 / 4, 0, 1)
    col = mix(col, col * 0.45, shadow * 0.8)
    v = np.clip((Y - top) / (bottom - top), 0, 1)
    face = mix(rgb(light), rgb(dark), v)
    depth = np.maximum(-sdf, 0)
    face = mix(face, rgb("ffffff"), step(3 + 3 * small, 0, depth) * step(0.6, 0, v) * 0.7)
    face = mix(face, rgb("3a424a"), step(3 + 3 * small, 0, depth) * step(0.4, 1, v) * 0.55)
    rng = np.random.default_rng(7)
    spots = step(0.62, 0.8, noise(rng, 26, 26)) * step(5, 0, depth) * (1 - small * 0.5)
    face = mix(face, rgb("9a4a1c"), spots * 0.8)
    return mix(col, face, cover)


def draw(size):
    body = rect(8, 40, 248, 216, 14)
    dark = plate(size, "59626b", "373e45")
    col = dark
    # The tab row: three shades of steel, as Windows Terminal's three greys.
    band = step(81, 79, Y)
    for x0, x1, light, low in [(8, 96, "dfe4e8", "b9c1c8"), (96, 176, "aeb6bd", "8f98a0"), (176, 248, "7d868e", "687179")]:
        shade = plate(size, light, low)
        inside = step(x0 - 1, x0 + 1, X) * step(x1 + 1, x1 - 1, X)
        col = mix(col, shade, band * inside)
    seam = np.exp(-(((Y - 80) / 1.4) ** 2)) + (np.exp(-(((X - 96) / 1.2) ** 2)) + np.exp(-(((X - 176) / 1.2) ** 2))) * step(82, 78, Y)
    col = mix(col, rgb("1e2226"), np.clip(seam, 0, 1) * 0.7 * step(2, -2, -body))
    # The prompt: a chevron and an underline.
    chevron = np.minimum(bar(46, 98, 98, 140, 25, 4), bar(98, 140, 46, 182, 25, 4))
    col = raised(col, chevron, size, "f2f5f7", "aab3bb", 90, 190)
    col = raised(col, rect(122, 170, 206, 194, 5), size, "eef2f5", "b2bbc3", 170, 194)
    if size >= 48:
        for x, y in [(24, 98), (232, 98), (24, 200), (232, 200)]:
            col = rivet(col, x, y, 5.2)
    alpha = np.clip(0.5 - body * N / 256, 0, 1)
    out = np.dstack([col * alpha[..., None], alpha])  # premultiplied for clean edges
    chans = [Image.fromarray(out[..., i].astype(np.float32)).resize((size, size), Image.LANCZOS if size > 32 else Image.BOX) for i in range(4)]
    out = np.clip(np.dstack([np.asarray(c) for c in chans]), 0, 1)
    out[..., :3] /= np.maximum(out[..., 3:], 1e-4)
    return Image.fromarray((np.clip(out, 0, 1) * 255 + 0.5).astype(np.uint8), "RGBA")


if __name__ == "__main__":
    with ProcessPoolExecutor(4) as pool:
        images = list(pool.map(draw, SIZES))
    out = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).with_name("terminal.ico")
    images[0].save(out, sizes=[i.size for i in images], append_images=images[1:])
    if len(sys.argv) > 2:
        images[0].save(sys.argv[2])
