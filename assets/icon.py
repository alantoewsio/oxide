"""Draws oxide.ico: a steel folder that is starting to rust around the edges.

Run `python assets/icon.py` (needs Pillow and NumPy) after changing it.
Each size is drawn on its own, because the small ones need bolder rust.
"""
import sys
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

import numpy as np
from PIL import Image

N = 1024
SIZES = [256, 128, 96, 64, 48, 40, 32, 24, 20, 16]
Y, X = np.mgrid[0:N, 0:N].astype(np.float32) * (256 / N) + 128 / N


def shape(points, r):
    """Signed distance (negative inside) to a clockwise polygon, corners rounded by r."""
    p = np.array(points, np.float32)
    q = []
    for i in range(len(p)):  # move every corner inwards by r
        a, b, c = p[i - 1], p[i], p[(i + 1) % len(p)]
        u, v = (b - a) / np.linalg.norm(b - a), (c - b) / np.linalg.norm(c - b)
        n, m = np.array([-u[1], u[0]]), np.array([-v[1], v[0]])
        q.append(b + (n + m) * r / (1 + n @ m))
    d, inside = np.full((N, N), 1e9, np.float32), np.zeros((N, N), bool)
    for (x0, y0), (x1, y1) in zip(q, q[1:] + q[:1]):
        ex, ey, wx, wy = x1 - x0, y1 - y0, X - x0, Y - y0
        t = np.clip((wx * ex + wy * ey) / (ex * ex + ey * ey), 0, 1)
        d = np.minimum(d, np.hypot(wx - ex * t, wy - ey * t))
        if abs(ey) > 1e-6:
            inside ^= ((y0 > Y) != (y1 > Y)) & (X < x0 + (Y - y0) * ex / ey)
    return np.where(inside, -d, d) - r


def noise(rng, cx, cy, octaves=5):
    """Smooth noise in 0..1; cx and cy are the number of cells across."""
    out, amp = np.zeros((N, N), np.float32), 1.0
    for _ in range(octaves):
        cell = rng.random((min(cy, N) + 3, min(cx, N) + 3), np.float32)
        big = Image.fromarray(cell).resize((N, N), Image.BICUBIC, box=(1, 1, cell.shape[1] - 1, cell.shape[0] - 1))
        out += np.asarray(big) * amp
        cx, cy, amp = cx * 2, cy * 2, amp * 0.55
    lo, hi = np.percentile(out, [1, 99])
    return np.clip((out - lo) / (hi - lo), 0, 1)


def step(a, b, x):
    t = np.clip((x - a) / (b - a), 0, 1)
    return t * t * (3 - 2 * t)


def rgb(h):
    return np.array([int(h[i : i + 2], 16) / 255 for i in (0, 2, 4)], np.float32)


def mix(a, b, t):
    return a + (b - a) * t[..., None]


def panel(rng, sdf, top, bottom, light, dark, size):
    """Colour of one steel sheet. Rust grows inwards from its edges."""
    small = np.clip((64 - size) / 48, 0, 1)  # 0 for large icons, 1 at 16 px
    depth = np.maximum(-sdf, 0)
    v = np.clip((Y - top) / (bottom - top), 0, 1)
    col = mix(rgb(light), rgb(dark), v)
    col = col * (1 + (noise(rng, 5, 420, 2) - 0.5) * 0.11 * (1 - small))[..., None]
    sheen = np.exp(-(((X + Y * 0.55 - 172) / 26) ** 2)) + 0.5 * np.exp(-(((X + Y * 0.55 - 232) / 9) ** 2))
    col = mix(col, rgb("ffffff"), sheen * 0.38 * (1 - v * 0.6))
    line = 2.2 + 5 * small
    lit = step(line, 0, depth)
    col = mix(col, rgb("ffffff"), lit * step(0.35, 0, v) * 0.75)
    col = mix(col, rgb("39424a"), lit * step(0.7, 1, v) * 0.6)

    # Water gathers low down and in the corners, so rust reaches further there.
    big, fine = noise(rng, 7, 7), noise(rng, 34, 34)
    side = np.minimum(X - 16, 240 - X)
    corner = np.exp(-np.maximum(side, 0) / 34) * np.exp(-np.maximum(bottom - Y, 0) / 34)
    reach = 24 * step(0.42, 1, big) * (0.6 + 0.6 * v) + 24 * corner + 1.5 * v + 2.5 * small * v
    edge = reach * (0.6 + 0.8 * fine) - depth - 1.2
    stain = step(-13, 3, edge) * 0.45 * step(1, 9, reach)
    rust = step(-0.6, 2.2, edge)
    pits = step(0.76, 0.86, noise(rng, 60, 60, 3)) * step(-20, -3, edge) * step(3, 12, reach) * (1 - small)
    col = mix(col, col * rgb("e0935a") * 1.12, stain)
    tone = noise(rng, 22, 22) * 0.6 + noise(rng, 90, 90, 3) * 0.4
    c = mix(rgb("5b2410"), rgb("b04e1a"), step(0.2, 0.55, tone))
    c = mix(c, rgb("e08a3c"), step(0.55, 0.9, tone) * 0.85)
    gy, gx = np.gradient(noise(rng, 48, 48))
    c = c * (1 + np.clip((gx + gy) * 9, -0.35, 0.35) * (1 - small))[..., None]
    c = mix(c, rgb("3a160a"), step(2.4, 0, depth) * step(0.5, 1, v) * 0.6)
    c = mix(c, rgb("f0b070"), step(2.0, 0, depth) * step(0.3, 0, v) * 0.45)
    lip = np.clip(np.exp(-(((edge - 0.6) / 1.1) ** 2)), 0, 1) * (1 - small)
    col = mix(col, rgb("4a2212"), np.maximum(pits * 0.8, lip * 0.45))
    return np.clip(mix(col, c, rust), 0, 1)


def rivet(col, x, y, r):
    d = np.hypot(X - x, Y - y)
    col = mix(col, rgb("2a1a12"), step(r + 3.5, r - 0.5, np.hypot(X - x - 0.8, Y - y - 1.6)) * 0.6)
    lit = np.clip(0.55 - ((X - x) + (Y - y)) / (2.6 * r), 0, 1)
    head = mix(rgb("6a4a38"), rgb("f1ece6"), lit)
    return mix(col, head, step(r + 0.4, r - 0.4, d))


def draw(size):
    rng = np.random.default_rng(26)
    back = shape([(16, 32), (92, 32), (124, 64), (240, 64), (240, 206), (16, 206)], 13)
    front = shape([(16, 96), (108, 96), (124, 80), (240, 80), (240, 224), (16, 224)], 13)
    cover = lambda s: np.clip(0.5 - s * N / 256, 0, 1)
    b = panel(rng, back, 32, 206, "8f9aa4", "5d6872", size)
    b = b * (1 - 0.5 * step(15, 0, front))[..., None]
    f = panel(rng, front, 80, 224, "dfe5ea", "8d98a2", size)
    if size >= 48:
        for x, y in [(34, 114), (222, 98), (34, 206), (222, 206)]:
            f = rivet(f, x, y, 5.2)
    af, ab = cover(front), cover(back)
    alpha = np.maximum(af, ab)
    col = mix(b, f, af)
    out = np.dstack([col * alpha[..., None], alpha])  # premultiplied for clean edges
    chans = [Image.fromarray(out[..., i]).resize((size, size), Image.LANCZOS if size > 32 else Image.BOX) for i in range(4)]
    out = np.clip(np.dstack([np.asarray(c) for c in chans]), 0, 1)
    out[..., :3] /= np.maximum(out[..., 3:], 1e-4)
    return Image.fromarray((np.clip(out, 0, 1) * 255 + 0.5).astype(np.uint8), "RGBA")


if __name__ == "__main__":
    with ProcessPoolExecutor(4) as pool:
        images = list(pool.map(draw, SIZES))
    out = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).with_name("oxide.ico")
    images[0].save(out, sizes=[i.size for i in images], append_images=images[1:])
