"""Generate test images for the image-to-epicycles pipeline (numpy only, no PIL).

usage: python -I gen_trace_images.py OUT_DIR
Writes 256x256 PGM (P5) images: circle, star, flower, letter_k, twoblob, noisy_circle (and circle.png/.bmp copies),
plus tiny 4x3 loader images (tiny_*.{pgm,ppm,bmp,png}) whose pixel values are listed in DOCS/IMAGE_TRACE.md tests.
"""
import struct
import sys
import zlib
from pathlib import Path

import numpy as np

S = 256
SS = 4  # supersampling per axis


def grid():
    # sample positions (pixel centre = integer coordinate, matching the Killer tracer)
    n = S * SS
    c = (np.arange(n) + 0.5) / SS - 0.5
    return np.meshgrid(c, c)


def coverage(mask):
    return mask.reshape(S, SS, S, SS).mean(axis=(1, 3))


def to_gray(cov):
    return np.round(255 * (1 - cov)).astype(np.uint8)  # dark shape on white


def in_poly(xs, ys, poly):
    inside = np.zeros(xs.shape, bool)
    n = len(poly)
    for i in range(n):
        x0, y0 = poly[i]
        x1, y1 = poly[(i + 1) % n]
        cond = (y0 > ys) != (y1 > ys)
        with np.errstate(divide="ignore", invalid="ignore"):
            xi = x0 + (ys - y0) * (x1 - x0) / (y1 - y0)
        inside ^= cond & (xs < xi)
    return inside


def circle(xs, ys, cx, cy, r):
    return (xs - cx) ** 2 + (ys - cy) ** 2 <= r * r


def make_all():
    xs, ys = grid()
    out = {}
    out["circle"] = to_gray(coverage(circle(xs, ys, 128, 128, 60)))
    star = []
    for i in range(10):
        r = 100 if i % 2 == 0 else 40
        a = -np.pi / 2 + i * np.pi / 5
        star.append((128 + r * np.cos(a), 128 + r * np.sin(a)))
    out["star"] = to_gray(coverage(in_poly(xs, ys, star)))
    th = np.arctan2(ys - 128, xs - 128)
    rho = np.hypot(xs - 128, ys - 128)
    out["flower"] = to_gray(coverage(rho <= 60 + 25 * np.cos(5 * th)))
    stem = [(70, 40), (100, 40), (100, 216), (70, 216)]
    kmask = in_poly(xs, ys, stem) | in_poly(xs, ys, [(100, 118), (176, 40), (216, 40), (118, 136)]) | \
        in_poly(xs, ys, [(100, 120), (118, 120), (216, 216), (176, 216)])
    out["letter_k"] = to_gray(coverage(kmask))
    two = circle(xs, ys, 80, 128, 40) | ((xs >= 135) & (xs <= 205) & (ys >= 93) & (ys <= 163))
    out["twoblob"] = to_gray(coverage(two))
    rng = np.random.default_rng(7)
    hard = np.where(circle(*np.meshgrid(np.arange(S), np.arange(S)), 128, 128, 60), 0.0, 255.0)
    out["noisy_circle"] = np.clip(np.round(hard + rng.normal(0, 50, hard.shape)), 0, 255).astype(np.uint8)
    return out


def pgm(a):
    return b"P5\n%d %d\n255\n" % (a.shape[1], a.shape[0]) + a.tobytes()


def png(a, ctype=0, w=None):
    h = a.shape[0]
    w = w or a.shape[1]
    raw = b"".join(b"\x00" + a[y].tobytes() for y in range(h))

    def chunk(k, d):
        return struct.pack(">I", len(d)) + k + d + struct.pack(">I", zlib.crc32(k + d) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", w, h, 8, ctype, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")


def bmp24(rgb):
    h, w = rgb.shape[:2]
    stride = (w * 3 + 3) // 4 * 4
    rows = b""
    for y in range(h - 1, -1, -1):  # bottom-up
        row = rgb[y][:, ::-1].tobytes()  # BGR
        rows += row + b"\x00" * (stride - len(row))
    hdr = b"BM" + struct.pack("<IHHI", 54 + len(rows), 0, 0, 54)
    dib = struct.pack("<IiiHHIIiiII", 40, w, h, 1, 24, 0, len(rows), 2835, 2835, 0, 0)
    return hdr + dib + rows


def bmp8(a, pal):
    h, w = a.shape
    stride = (w + 3) // 4 * 4
    rows = b""
    for y in range(h - 1, -1, -1):
        row = a[y].tobytes()
        rows += row + b"\x00" * (stride - len(row))
    pbytes = b"".join(bytes([b, g, r, 0]) for r, g, b in pal)
    off = 54 + len(pbytes)
    hdr = b"BM" + struct.pack("<IHHI", off + len(rows), 0, 0, off)
    dib = struct.pack("<IiiHHIIiiII", 40, w, h, 1, 8, 0, len(rows), 2835, 2835, len(pal), 0)
    return hdr + dib + pbytes + rows


def tiny(out):
    # 4 wide, 3 tall. Gray values:
    g = np.array([[0, 64, 128, 255], [10, 20, 30, 40], [255, 200, 100, 0]], np.uint8)
    out.joinpath("tiny_p5.pgm").write_bytes(pgm(g))
    out.joinpath("tiny_p2.pgm").write_bytes(
        b"P2\n# comment\n4 3\n255\n" + b"\n".join(b" ".join(b"%d" % v for v in r) for r in g) + b"\n")
    out.joinpath("tiny_png_gray.png").write_bytes(png(g, 0))
    # colour: R, G, B, white / black, gray, yellow, cyan / magenta, red-ish, mid, dark
    rgb = np.array([[[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]],
                    [[0, 0, 0], [128, 128, 128], [255, 255, 0], [0, 255, 255]],
                    [[255, 0, 255], [200, 50, 50], [100, 100, 100], [10, 20, 30]]], np.uint8)
    out.joinpath("tiny_p6.ppm").write_bytes(b"P6\n4 3\n255\n" + rgb.tobytes())
    out.joinpath("tiny_p3.ppm").write_bytes(
        b"P3\n4 3\n255\n" + b" ".join(b"%d" % v for v in rgb.reshape(-1)) + b"\n")
    out.joinpath("tiny_bmp24.bmp").write_bytes(bmp24(rgb))  # width 4 -> 12 bytes/row, no padding
    rgb3 = rgb[:, :3, :]  # width 3 -> 9 bytes/row, padded to 12
    out.joinpath("tiny_bmp24_w3.bmp").write_bytes(bmp24(rgb3))
    pal = [(0, 0, 0), (255, 255, 255), (255, 0, 0), (0, 0, 255)]
    idx = np.array([[0, 1, 2, 3], [3, 2, 1, 0], [1, 1, 0, 0]], np.uint8)
    out.joinpath("tiny_bmp8.bmp").write_bytes(bmp8(idx, pal))
    # PNG RGB (colour type 2)
    out.joinpath("tiny_png_rgb.png").write_bytes(png(rgb.reshape(3, 12), 2, w=4))


def main():
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    for name, a in make_all().items():
        out.joinpath(name + ".pgm").write_bytes(pgm(a))
        if name == "circle":
            out.joinpath("circle.png").write_bytes(png(a, 0))
            out.joinpath("circle.bmp").write_bytes(bmp8(a, [(i, i, i) for i in range(256)]))
    tiny(out)
    print("wrote", len(list(out.iterdir())), "files to", out)


if __name__ == "__main__":
    main()
