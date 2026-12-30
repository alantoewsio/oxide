"""Draws Oxide's icons: riveted steel that is starting to rust around the edges.

files, terminal, note, taskman and settings.ico are the kinds of tab.
oxide.ico, the program's own icon, is a stack of all five. Each fills the box
that File Explorer's icon fills, so they look the same size beside it.

Run `python assets/icon.py [name ...]` (needs Pillow and NumPy) after changing
it. Each size is drawn on its own, because small ones need bolder rust.
"""
import os
import sys
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

os.environ.setdefault("OMP_NUM_THREADS", "1")  # the pool below keeps the cores busy
import numpy as np
from PIL import Image, ImageFilter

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
    side = np.minimum(X, 256 - X)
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


T, B = 20, 244  # File Explorer's folder: the full width, rows 20 to 244 of 256
K = N / 256
# The rows it fills at each size, so ours land on the same pixels.
ROWS = {256: (20, 244), 128: (10, 122), 96: (7, 91), 64: (5, 61), 48: (3, 46), 40: (3, 38), 32: (2, 30), 24: (2, 23), 20: (1, 19), 16: (1, 15)}

cover = lambda s: np.clip(0.5 - s * K, 0, 1)
sheet = lambda size, light, dark, s=None: panel(np.random.default_rng(26), rect(0, T, 256, B, 15) if s is None else s, T, B, light, dark, size)
pack = lambda col, a: np.dstack([col * a[..., None], a]).astype(np.float32)
SCREWS = [(18, 226), (238, 226)]


def rivets(col, size, spots, r=5.6):
    for x, y in spots if size >= 48 else []:
        col = rivet(col, x, y, r)
    return col


def folder(size):
    back = shape([(0, T), (87, T), (122, 52), (256, 52), (256, 230), (0, 230)], 15)
    front = shape([(0, 86), (105, 86), (122, 70), (256, 70), (256, B), (0, B)], 15)
    rng = np.random.default_rng(26)
    b = panel(rng, back, T, 230, "8f9aa4", "5d6872", size) * (1 - 0.5 * step(15, 0, front))[..., None]
    f = panel(rng, front, 70, B, "dfe5ea", "8d98a2", size)
    f = rivets(f, size, [(20, 106), (236, 90), (20, 224), (236, 224)])
    return pack(mix(b, f, cover(front)), np.maximum(cover(front), cover(back)))


def terminal(size):
    body = rect(0, T, 256, B, 15)
    col = sheet(size, "59626b", "373e45")
    e = 70
    for x0, x1, light, low in [(-9, 94, "dfe4e8", "b9c1c8"), (94, 179, "aeb6bd", "8f98a0"), (179, 265, "7d868e", "687179")]:
        col = mix(col, sheet(size, light, low), step(e + 1, e - 1, Y) * step(x0 - 1, x0 + 1, X) * step(x1 + 1, x1 - 1, X))
    seam = np.exp(-(((Y - e) / 1.4) ** 2)) + (np.exp(-(((X - 94) / 1.2) ** 2)) + np.exp(-(((X - 179) / 1.2) ** 2))) * step(e + 2, e - 2, Y)
    col = mix(col, rgb("1e2226"), np.clip(seam, 0, 1) * 0.7 * step(2, -2, -body))
    ch = np.minimum(bar(42, 104, 102, 153, 29, 5), bar(102, 153, 42, 202, 29, 5))
    col = raised(col, ch, size, "f2f5f7", "aab3bb", 94, 212)
    col = raised(col, rect(126, 184, 218, 212, 6), size, "eef2f5", "b2bbc3", 184, 212)
    return pack(rivets(col, size, [(18, 90), (238, 90)] + SCREWS), cover(body))


def note(size):
    small = np.clip((64 - size) / 48, 0, 1)
    c = 66  # the folded corner
    s = shape([(0, T), (256 - c, T), (256, T + c), (256, B), (0, B)], 15)
    col = sheet(size, "f3f6f8", "b3bdc6", s)
    w = 13 + 9 * small
    rows = [(76, 150), (118, 216), (160, 216), (202, 160)] if size > 24 else [(84, 150), (140, 214), (196, 170)]
    for y, x1 in rows:  # engraved lines
        l = rect(38, y - w / 2, x1, y + w / 2, 5)
        col = mix(col, rgb("ffffff"), cover(np.roll(l, int(2.5 * K), 0)) * 0.7)
        col = mix(col, mix(rgb("2f373e"), rgb("59646e"), np.clip((Y - y + w / 2) / w, 0, 1)), cover(l))
    flap = shape([(256 - c, T), (256, T + c), (256 - c, T + c)], 5)
    col = mix(col, col * 0.4, step(12, 0, np.roll(np.roll(flap, int(4 * K), 0), int(-3 * K), 1)) * 0.7)
    t = np.clip((X - (256 - c) + (Y - T)) / (2 * c), 0, 1)
    f = mix(rgb("7d8892"), rgb("c9d1d8"), t)
    f = mix(f, rgb("a5501f"), step(0.45, 0.75, noise(np.random.default_rng(5), 26, 26)) * step(14, 0, -flap) * 0.85)
    col = mix(col, f, cover(flap))
    return pack(rivets(col, size, [(18, 38)] + SCREWS), np.maximum(cover(s), cover(flap)))


def taskman(size):
    small = np.clip((64 - size) / 48, 0, 1)
    body = rect(0, T, 256, B, 15)
    col = sheet(size, "a9b3bc", "6f7a84")
    scr = rect(24, 44, 232, 220, 9)  # a gauge set into the plate
    inner = mix(rgb("20262b"), rgb("343d45"), np.clip((Y - 44) / 176, 0, 1))
    grid = sum(np.exp(-(((X - x) / 1.3) ** 2)) for x in (76, 128, 180)) + sum(np.exp(-(((Y - y) / 1.3) ** 2)) for y in (88, 132, 176))
    inner = mix(inner, rgb("7a8792"), np.clip(grid, 0, 1) * 0.45 * (1 - small))
    inner = mix(inner, rgb("0c0f11"), step(-10, 0, scr) * 0.7)
    col = mix(col, rgb("ffffff"), cover(np.roll(scr, int(2.5 * K), 0)) * 0.45)
    col = mix(col, inner, cover(scr))
    pts = [(36, 146), (78, 146), (104, 78), (146, 194), (172, 122), (186, 146), (220, 146)]
    w = 15 + 8 * small
    line = np.full((N, N), 1e9, np.float32)
    for (x0, y0), (x1, y1) in zip(pts, pts[1:]):
        t = np.clip(((X - x0) * (x1 - x0) + (Y - y0) * (y1 - y0)) / ((x1 - x0) ** 2 + (y1 - y0) ** 2), 0, 1)
        line = np.minimum(line, np.hypot(X - x0 - t * (x1 - x0), Y - y0 - t * (y1 - y0)))
    col = raised(col, line - w / 2, size, "ffc27a", "d9742a", 70, 200)
    return pack(rivets(col, size, [(12, 34), (244, 34), (12, 230), (244, 230)], 4.2), cover(body))


def settings(size):
    body = rect(0, T, 256, B, 15)
    col = sheet(size, "8a95a0", "56616b")
    cx, cy, n = 128, 132, 8
    r = np.hypot(X - cx, Y - cy)
    gear = r - 60
    for i in range(n):
        a = np.pi * 2 * (i + 0.5) / n
        gear = np.minimum(gear, bar(cx, cy, cx + 86 * np.cos(a), cy + 86 * np.sin(a), 33, 5))
    gear = np.maximum(gear, 27 - r)
    col = raised(col, gear, size, "f4f7f9", "a3adb6", 46, 218)
    return pack(rivets(col, size, [(18, 38), (238, 38)] + SCREWS), cover(body))


def fit(art, size, rows=None):
    """Shrinks the box of the 1024 px art onto its pixels at this size."""
    t, b = rows or ROWS[size]
    f = Image.LANCZOS if size > 32 else Image.BOX
    out = np.zeros((size, size, 4), np.float32)
    for i in range(4):
        out[t:b, :, i] = np.asarray(Image.fromarray(art[..., i]).resize((size, b - t), f, box=(0, T * K, N, B * K)))
    out = np.clip(out, 0, 1)
    out[..., :3] /= np.maximum(out[..., 3:], 1e-4)
    return Image.fromarray((np.clip(out, 0, 1) * 255 + 0.5).astype(np.uint8), "RGBA")


def over(dst, src):
    return src + dst * (1 - src[..., 3:])


def warp(art, m):
    """m maps output 256-units (x, y, 1) to art 256-units."""
    c = [m[0][0], m[0][1], m[0][2] * K, m[1][0], m[1][1], m[1][2] * K]
    # Shrink first so thin detail does not alias.
    return np.dstack([np.asarray(Image.fromarray(art[..., i]).transform((N, N), Image.AFFINE, c, Image.BICUBIC)) for i in range(4)]).clip(0, 1)


def shade(a, dx, dy, blur, k):
    im = Image.fromarray((a * 255).astype(np.uint8)).filter(ImageFilter.GaussianBlur(blur * K))
    s = np.roll(np.roll(np.asarray(im) / 255.0, int(dy * K), 0), int(dx * K), 1) * k
    return np.dstack([np.zeros((N, N, 3)), s]).astype(np.float32)


def clipped(sh, out):  # shadows fall on the cards behind, never outside them
    sh[..., 3] *= out[..., 3]
    return sh


def stack(size):
    """The program's icon: a card of each kind, the folder in front. All but
    the one at the back are 25% transparent. Five are too many below 40 px."""
    cards = [settings, taskman, note, terminal, folder] if size >= 40 else [taskman, terminal, folder]
    n = len(cards) - 1
    s = 0.68 if size >= 40 else 0.72
    dx, dy = 256 * (1 - s) / n, 224 * (1 - s) / n
    out = np.zeros((N, N, 4), np.float32)
    for i, c in enumerate(cards):
        ox, oy = dx * (n - i), T + dy * i  # back card top right, folder bottom left
        art = warp(c(size * s), [[1 / s, 0, -ox / s], [0, 1 / s, T - oy / s]])
        k = 0.75 if i else 1
        out = over(out, clipped(shade(art[..., 3], 3, -3, 5, 0.75 * k), out))
        out = over(out, art * np.float32(k))
    return out


ICONS = {"oxide": stack, "files": folder, "terminal": terminal, "note": note, "taskman": taskman, "settings": settings}


def draw(name, size):
    return fit(ICONS[name](size), size)


if __name__ == "__main__":
    with ProcessPoolExecutor(min(10, os.cpu_count() or 1)) as pool:
        jobs = {n: [pool.submit(draw, n, s) for s in SIZES] for n in sys.argv[1:] or ICONS}
        for name, sizes in jobs.items():
            images = [j.result() for j in sizes]
            images[0].save(Path(__file__).with_name(f"{name}.ico"), sizes=[i.size for i in images], append_images=images[1:])
