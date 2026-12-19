#!/usr/bin/env python3
"""Procedural monochrome wallpapers for the Argus Mono theme.

Everything is drawn from analytic shapes with NumPy and Pillow, so the pack has
no font, stock-photo or third-party asset dependencies.

    python tools/build_wallpapers.py --out wallpapers --size 1920x1080 --size 3840x2160
"""
from __future__ import annotations

import argparse
from pathlib import Path

import numpy as np
from PIL import Image


def smoothstep(a: float, b: float, v: np.ndarray) -> np.ndarray:
    t = np.clip((v - a) / (b - a), 0.0, 1.0)
    return t * t * (3.0 - 2.0 * t)


def canvas(w: int, h: int):
    yy, xx = np.mgrid[0:h, 0:w].astype(np.float32)
    # Coordinates are normalised to the image height: y is 0..1, x is 0..aspect.
    x = (xx + 0.5) / h
    y = (yy + 0.5) / h
    return x, y, w / h


def vignette(x: np.ndarray, y: np.ndarray, aspect: float, strength: float = 0.42) -> np.ndarray:
    dx = (x / aspect - 0.5) * 1.55
    dy = (y - 0.5) * 1.25
    return 1.0 - strength * smoothstep(0.35, 1.15, np.sqrt(dx * dx + dy * dy))


def add(img: np.ndarray, layer: np.ndarray, opacity: float = 1.0):
    """Screen-like accumulation of light onto a dark luminance field."""
    np.clip(img + layer * opacity * (1.0 - img), 0.0, 1.0, out=img)


def line_gauss(dist: np.ndarray, sigma: float) -> np.ndarray:
    return np.exp(-(dist * dist) / (sigma * sigma))


def angular_distance(theta: np.ndarray, center: float) -> np.ndarray:
    return np.abs(np.arctan2(np.sin(theta - center), np.cos(theta - center)))


def rounded_box_sdf(px, py, cx, cy, hx, hy, r):
    qx = np.abs(px - cx) - hx + r
    qy = np.abs(py - cy) - hy + r
    outside = np.sqrt(np.maximum(qx, 0.0) ** 2 + np.maximum(qy, 0.0) ** 2)
    return outside + np.minimum(np.maximum(qx, qy), 0.0) - r


def orbit(w: int, h: int) -> np.ndarray:
    x, y, a = canvas(w, h)
    cx, cy = 0.71 * a, 0.50
    dx, dy = x - cx, y - cy
    r = np.sqrt(dx * dx + dy * dy)
    theta = np.arctan2(dy, dx)
    px = 1.0 / h

    img = np.full((h, w), 0.018, dtype=np.float32)
    img += 0.034 * np.exp(-((dx / 0.56) ** 2 + (dy / 0.50) ** 2))
    img += 0.010 * np.exp(-(((x - 0.22 * a) / 0.42) ** 2 + ((y - 0.34) / 0.46) ** 2))
    img *= vignette(x, y, a, 0.5)

    # Keep the left side, where desktop icons sit, calm.
    quiet = 0.22 + 0.78 * smoothstep(0.30 * a, 0.56 * a, x)
    light = np.zeros_like(img)

    # Full, very fine rings.
    for radius, width, alpha in (
        (0.77, 0.9, 0.09),
        (0.685, 0.75, 0.07),
        (0.602, 1.15, 0.13),
        (0.530, 0.8, 0.08),
        (0.352, 0.75, 0.12),
        (0.262, 0.8, 0.10),
        (0.195, 1.0, 0.16),
        (0.128, 0.8, 0.10),
    ):
        light += alpha * line_gauss(r - radius, width * px)

    # Broken major arcs: one bright crescent and several quiet echoes.
    arcs = (
        (0.445, 2.1, -0.40, 1.12, 0.72, 0.20),
        (0.444, 4.6, -0.15, 0.88, 0.34, 0.35),
        (0.585, 1.35, 2.05, 0.66, 0.24, 0.32),
        (0.585, 1.35, -0.55, 0.32, 0.10, 0.45),
        (0.670, 1.1, 1.67, 0.42, 0.13, 0.42),
        (0.730, 1.05, -1.12, 0.34, 0.20, 0.32),
        (0.320, 1.6, -0.93, 0.62, 0.20, 0.25),
        (0.085, 1.9, 0.30, 1.60, 0.45, 0.22),
    )
    for radius, width, center, half, alpha, soft in arcs:
        d = angular_distance(theta, center)
        gate = 1.0 - smoothstep(half - soft, half + soft, d)
        light += alpha * line_gauss(r - radius, width * px) * gate

    # Radial tick marks on the outer measuring ring.
    ticks = np.zeros_like(img)
    tick_mask = line_gauss(r - 0.602, 0.55 * px)
    count = 48
    phase = np.cos(theta * count + 0.7)
    ticks = tick_mask * smoothstep(0.988, 0.999, phase)
    light += 0.13 * ticks

    # A few small markers placed on ring intersections.
    for radius, angle, size, alpha in (
        (0.602, -0.14, 1.35, 0.55),
        (0.602, 0.92, 0.95, 0.35),
        (0.445, 2.08, 1.0, 0.40),
        (0.730, -1.43, 0.85, 0.38),
        (0.530, 1.20, 0.75, 0.28),
    ):
        sx, sy = cx + radius * np.cos(angle), cy + radius * np.sin(angle)
        light += alpha * np.exp(-(((x - sx) ** 2 + (y - sy) ** 2) / (size * px * 2.4) ** 2))

    add(img, light * quiet)

    # Soft central bloom without adding a coloured accent.
    img += 0.016 * np.exp(-((r / 0.17) ** 2))
    return img


def monolith(w: int, h: int) -> np.ndarray:
    x, y, a = canvas(w, h)
    px = 1.0 / h
    img = np.full((h, w), 0.016, dtype=np.float32)
    img += 0.040 * np.exp(-(((x - 0.69 * a) / 0.48) ** 2 + ((y - 0.50) / 0.54) ** 2))
    img += 0.012 * np.exp(-(((x - 0.20 * a) / 0.45) ** 2 + ((y - 0.30) / 0.44) ** 2))
    img *= vignette(x, y, a, 0.48)

    # A faint horizon seam gives the void a sense of scale.
    seam_y = 0.835
    seam = line_gauss(y - seam_y, 0.9 * px) * (0.35 + 0.65 * np.exp(-(((x - 0.66 * a) / (0.42 * a)) ** 2)))
    add(img, seam, 0.055)

    def slab(cx, cy, hx, hy, radius, strength_z):
        sdf = rounded_box_sdf(x, y, cx, cy, hx, hy, radius)
        inside = 1.0 - smoothstep(-0.75 * px, 0.75 * px, sdf)
        t = np.clip((x - (cx - hx)) / (2.0 * hx), 0.0, 1.0)
        # Matte face, lit from the right, and a soft vertical fall-off.
        face = 0.028 + 0.030 * (t ** 2.2) + 0.008 * np.exp(-(((y - 0.42) / 0.36) ** 2)) * (0.4 + 0.6 * t)
        light = face * strength_z
        # Rim light on the right edge only, with a whisper on the top edge.
        right = smoothstep(cx - 0.15 * hx, cx + 0.55 * hx, x)
        edge = line_gauss(sdf, 1.05 * px)
        light += edge * (0.62 * right + 0.070 * (1.0 - right))
        # A second, inner highlight a few pixels inside the face.
        inner = line_gauss(sdf + 7.5 * px, 3.4 * px) * right
        light += inner * 0.12
        # External atmosphere around the silhouette.
        outside = smoothstep(-px, px, sdf)
        halo = np.exp(-(np.maximum(sdf, 0.0) / 0.055) ** 2) * outside
        add(img, halo, 0.028 * strength_z)
        return inside, light

    # A distant, darker slab and the main pillar in front.
    inside_back, light_back = slab(0.582 * a, 0.53, 0.092, 0.54, 0.028, 0.62)
    inside_front, light_front = slab(0.700 * a, 0.54, 0.096, 0.635, 0.032, 1.0)

    # The back slab sits visually behind the front one.
    add(img, light_back * inside_back)
    # Darken the part of the back slab covered by the front silhouette.
    covered = inside_back * (1.0 - inside_front)
    img = img * (1.0 - covered * 0.35) + 0.020 * covered * 0.35
    add(img, light_front * inside_front)

    # Matte falloff toward the bottom of the front slab.
    front_mask = inside_front
    img -= front_mask * 0.014 * smoothstep(0.72, 1.0, y)
    return np.clip(img, 0.0, 1.0)


def signal(w: int, h: int) -> np.ndarray:
    x, y, a = canvas(w, h)
    px = 1.0 / h
    cx, cy = 0.675 * a, 0.50
    img = np.full((h, w), 0.017, dtype=np.float32)
    img += 0.037 * np.exp(-(((x - cx) / 0.43) ** 2 + ((y - cy) / 0.34) ** 2))
    img += 0.010 * np.exp(-(((x - 0.24 * a) / 0.42) ** 2 + ((y - 0.40) / 0.44) ** 2))
    img *= vignette(x, y, a, 0.48)

    # Hairline baseline, fading toward both edges.
    edge = smoothstep(0.06 * a, 0.25 * a, x) * (1.0 - smoothstep(0.89 * a, 0.98 * a, x))
    baseline = line_gauss(y - 0.55, 0.70 * px) * edge
    add(img, baseline, 0.16)

    # Tiny calibrated ticks along the baseline.
    tick_x = np.abs(((x - 0.08 * a + 0.035) % 0.07) - 0.035)
    ticks = line_gauss(tick_x, 0.55 * px) * (y > 0.576) * (y < 0.590) * edge
    add(img, ticks, 0.065)

    xs = x[0]  # (w,), normalised to height
    k = xs - cx

    def trace(amp: float, freq: float, phase: float, shift_px: float = 0.0) -> np.ndarray:
        kk = k - shift_px * px
        env = np.exp(-(kk / 0.185) ** 2)
        carrier = np.sin(kk * freq + phase) + 0.34 * np.sin(kk * freq * 2.31 + phase * 1.7) * np.exp(-(kk / 0.105) ** 2)
        return 0.55 - amp * env * carrier

    traces = (
        (0.094, 124.0, 0.42, 0.0, 0.92),
        (0.086, 129.0, 0.15, 7.5, 0.18),
        (0.076, 118.0, 0.93, 18.0, 0.24),
        (0.106, 134.0, 0.03, -15.0, 0.13),
    )
    for amp, freq, phase, shift_px, alpha in traces:
        curve = trace(amp, freq, phase, shift_px)  # (w,)
        kk = k - shift_px * px
        gate = smoothstep(0.002, 0.06, np.exp(-(kk / 0.185) ** 2))
        slope = np.gradient(curve, px)  # dy / dx in normalised units
        dist = np.abs(y - curve[None, :]) / np.sqrt(1.0 + slope[None, :] ** 2)
        core = line_gauss(dist, 0.72 * px)
        glow = np.exp(-(dist / (8.5 * px)) ** 2)
        add(img, (core + glow * 0.085) * gate[None, :], alpha)

    # Three quiet sample points along the centre line.
    for sx, sy, alpha in ((cx - 0.020, 0.635, 0.36), (cx + 0.014, 0.405, 0.42), (cx + 0.055, 0.665, 0.26)):
        add(img, np.exp(-(((x - sx) ** 2 + (y - sy) ** 2) / (2.2 * px) ** 2)), alpha)
    return img


def topography(w: int, h: int) -> np.ndarray:
    x, y, a = canvas(w, h)
    px = 1.0 / h
    img = np.full((h, w), 0.018, dtype=np.float32)
    img += 0.032 * np.exp(-(((x - 0.70 * a) / 0.46) ** 2 + ((y - 0.48) / 0.44) ** 2))
    img += 0.009 * np.exp(-(((x - 0.2 * a) / 0.4) ** 2 + ((y - 0.5) / 0.5) ** 2))
    img *= vignette(x, y, a, 0.46)

    def bump(cx, cy, sx, sy, strength, tw=0.0):
        dx = x - cx
        dy = y - cy
        return strength * np.exp(-((dx / sx) ** 2 + (dy / sy) ** 2)) * (1.0 + tw * dx / sx)

    z = 0.02
    z += bump(0.70 * a, 0.48, 0.235, 0.195, 1.20, -0.12)
    z += bump(0.585 * a, 0.63, 0.14, 0.115, 0.42, 0.08)
    z += bump(0.80 * a, 0.30, 0.12, 0.10, 0.30, -0.06)
    z += bump(0.34 * a, 0.74, 0.30, 0.22, 0.16, 0.10)

    gy, gx = np.gradient(z, px, px)
    grad = np.sqrt(gx * gx + gy * gy)

    quiet = 0.28 + 0.72 * smoothstep(0.27 * a, 0.56 * a, x)
    freq = 19.0
    phase = z * freq
    delta = np.abs(phase - np.round(phase)) / freq
    dist = delta / np.maximum(grad, 1e-5)
    fine = line_gauss(dist, 0.72 * px) * (grad > 0.01)

    freq_major = freq / 4.0
    phase_major = z * freq_major
    delta_major = np.abs(phase_major - np.round(phase_major)) / freq_major
    dist_major = delta_major / np.maximum(grad, 1e-5)
    major = line_gauss(dist_major, 1.15 * px) * (grad > 0.01)

    # Fade the contours toward the dark edges of the field.
    field_fade = smoothstep(0.05, 0.24, z) * (1.0 - 0.35 * smoothstep(0.70, 1.05, z))
    add(img, (fine * 0.21 + major * 0.34) * quiet * field_fade)
    img += 0.012 * np.exp(-(((x - 0.70 * a) / 0.16) ** 2 + ((y - 0.48) / 0.14) ** 2))
    return img


def grid(w: int, h: int) -> np.ndarray:
    x, y, a = canvas(w, h)
    px = 1.0 / h
    cx, cy = 0.675 * a, 0.50
    dx, dy = x - cx, y - cy
    rr = np.sqrt(dx * dx + dy * dy)
    img = np.full((h, w), 0.017, dtype=np.float32)
    img += 0.036 * np.exp(-(((dx / 0.45) ** 2 + (dy / 0.40) ** 2)))
    img += 0.009 * np.exp(-((((x - 0.22 * a) / 0.43) ** 2 + ((y - 0.35) / 0.42) ** 2)))
    img *= vignette(x, y, a, 0.45)

    # A drafting field that is strongest around the right-hand focal point.
    focus = np.exp(-((rr / 0.40) ** 2))
    left_quiet = 0.35 + 0.65 * smoothstep(0.22 * a, 0.52 * a, x)
    spacing = 0.075
    origin_x, origin_y = cx % spacing, cy % spacing

    def field(step, width, alpha):
        gx = np.abs((((x - origin_x + step * 0.5) % step) - step * 0.5))
        gy = np.abs((((y - origin_y + step * 0.5) % step) - step * 0.5))
        gxv = line_gauss(gx, width * px)
        gyv = line_gauss(gy, width * px)
        fieldv = np.maximum(gxv, gyv)
        add(img, fieldv * focus * left_quiet, alpha)

    field(spacing / 4.0, 0.50, 0.085)
    field(spacing, 0.72, 0.26)

    # Focal reticle: concentric guides, axes and registration marks.
    ring_layer = line_gauss(rr - 0.245, 0.85 * px) + line_gauss(rr - 0.250, 0.70 * px) * 0.35
    ring_layer += line_gauss(rr - 0.140, 0.65 * px) * 0.52
    ring_layer += line_gauss(rr - 0.017, 1.25 * px) * 0.92
    add(img, ring_layer, 0.39)

    axis_h = line_gauss(dy, 0.75 * px) * (0.30 + 0.70 * np.exp(-(((dx) / 0.44) ** 2))) * (rr < 0.30)
    axis_v = line_gauss(dx, 0.75 * px) * (0.30 + 0.70 * np.exp(-(((dy) / 0.44) ** 2))) * (rr < 0.30)
    add(img, axis_h + axis_v, 0.25)

    # Four diagonal registration ticks around the focus.
    ticks = np.zeros_like(img)
    for sx, sy in ((-1, -1), (1, -1), (1, 1), (-1, 1)):
        px0, py0 = cx + sx * 0.188, cy + sy * 0.188
        along = (dx * sx + dy * sy)
        perp = np.abs(dx * sy - dy * sx)
        ticks += line_gauss(perp, 0.65 * px) * (along > -0.004) * (along < 0.022) * (np.abs(rr - 0.266) < 0.025)
    add(img, ticks, 0.38)
    return img


def horizon(w: int, h: int) -> np.ndarray:
    x, y, a = canvas(w, h)
    px = 1.0 / h
    # A huge dark body rising from below; its rim is the only bright contour.
    cx, cy = 0.72 * a, 1.79
    radius = 1.46
    dx, dy = x - cx, y - cy
    r = np.sqrt(dx * dx + dy * dy)

    # Sky: almost black at the top, with a faint glow hugging the horizon.
    sky_glow = np.exp(-(((x - 0.69 * a) / 0.58) ** 2))
    haze = np.exp(-np.maximum(0.0, (y - 0.46)) / 0.36)
    img = np.full((h, w), 0.013, dtype=np.float32)
    img += 0.014 * sky_glow * (0.35 + 0.65 * haze)
    img += 0.024 * sky_glow * np.exp(-(((y - 0.59) / 0.30) ** 2))
    img += 0.008 * np.exp(-(((x - 0.22 * a) / 0.42) ** 2 + ((y - 0.28) / 0.40) ** 2))
    img *= vignette(x, y, a, 0.50)

    # Planet silhouette, darker than the sky, with a touch of reflected light.
    inside = 1.0 - smoothstep(-0.9 * px, 0.9 * px, r - radius)
    body = 0.008 + 0.020 * np.exp(-np.maximum(0.0, radius - r) / 0.10)
    img = img * (1.0 - inside) + body * inside

    # Atmospheric rim: bright near the centre, fading along the arc.
    angle = np.arctan2(dy, dx)
    # Top of the body points toward -y: angle ~ -pi/2; measure from it.
    top_dist = np.abs(np.arctan2(np.sin(angle + np.pi / 2), np.cos(angle + np.pi / 2)))
    rim_fade = 1.0 - smoothstep(0.35, 1.35, top_dist)
    left_quiet = 0.45 + 0.55 * smoothstep(0.18 * a, 0.50 * a, x)
    rim = line_gauss(r - radius, 1.05 * px) * rim_fade * left_quiet
    glow_in = np.exp(-(np.maximum(radius - r, 0.0) / 0.010) ** 2) * inside * rim_fade * left_quiet
    glow_out = np.exp(-(np.maximum(r - radius, 0.0) / 0.035) ** 2) * (1.0 - inside) * rim_fade * left_quiet
    add(img, rim + glow_in * 0.32, 0.88)
    add(img, glow_out, 0.085)

    # A quiet orbital arc above the horizon, echoing the icon geometry.
    ox, oy = 0.69 * a, 0.69
    rr = np.sqrt((x - ox) ** 2 + (y - oy) ** 2)
    th = np.arctan2(y - oy, x - ox)
    gate = 1.0 - smoothstep(0.34, 0.43, angular_distance(th, -1.86))
    arc = line_gauss(rr - 0.415, 0.72 * px) * gate * (0.3 + 0.7 * smoothstep(0.32 * a, 0.57 * a, x))
    add(img, arc, 0.26)
    add(img, np.exp(-(((x - (ox + 0.415 * np.cos(-1.86))) ** 2 + (y - (oy + 0.415 * np.sin(-1.86))) ** 2) / (2.1 * px) ** 2)), 0.50)
    return np.clip(img, 0.0, 1.0)


WALLPAPERS = {
    "orbit": orbit,
    "monolith": monolith,
    "signal": signal,
    "topography": topography,
    "grid": grid,
    "horizon": horizon,
}


def render(name: str, width: int, height: int) -> Image.Image:
    img = WALLPAPERS[name](width, height)
    arr = (np.clip(img, 0.0, 1.0) * 255.0 + 0.5).astype(np.uint8)
    return Image.fromarray(arr, mode="L")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--out", type=Path, default=Path(__file__).resolve().parents[1] / "wallpapers")
    parser.add_argument("--size", action="append", default=[], metavar="WxH")
    parser.add_argument("--only", action="append", choices=sorted(WALLPAPERS), default=[])
    args = parser.parse_args()
    sizes = args.size or ["1920x1080", "2560x1440", "3840x2160"]
    parsed = []
    for item in sizes:
        w, h = (int(v) for v in item.lower().split("x"))
        if w < 640 or h < 360 or w > 7680 or h > 4320:
            parser.error(f"unsupported size {item}")
        parsed.append((w, h))
    names = args.only or list(WALLPAPERS)
    args.out.mkdir(parents=True, exist_ok=True)
    for w, h in parsed:
        for name in names:
            target = args.out / f"argus-mono-{name}-{w}x{h}.png"
            render(name, w, h).save(target, optimize=True)
            print(target)


if __name__ == "__main__":
    main()
