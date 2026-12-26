"""Generate LinkDesk B2-B3 Prism Tri-Gradient icons (icon.png + multi-size icon.ico)."""
from __future__ import annotations

import math
from pathlib import Path
from PIL import Image, ImageChops, ImageDraw, ImageFilter


def cubic_bezier(p0, p1, p2, p3, steps=48):
    pts = []
    for i in range(steps + 1):
        t = i / steps
        mt = 1.0 - t
        x = mt**3 * p0[0] + 3 * mt**2 * t * p1[0] + 3 * mt * t**2 * p2[0] + t**3 * p3[0]
        y = mt**3 * p0[1] + 3 * mt**2 * t * p1[1] + 3 * mt * t**2 * p2[1] + t**3 * p3[1]
        pts.append((x, y))
    return pts


def scale_pts(pts, s):
    return [(x * s, y * s) for x, y in pts]


def squircle_poly(s, inset=0.0):
    a = 16.0 + inset
    b = 240.0 - inset
    r = 54.0 - inset * 0.45
    h = 36.0 - inset * 0.30
    pts = []
    pts.extend([(a + r, a), (b - r, a)])
    pts.extend(cubic_bezier((b - r, a), (b - r + h, a), (b, a + r - h), (b, a + r)))
    pts.append((b, b - r))
    pts.extend(cubic_bezier((b, b - r), (b, b - r + h), (b - r + h, b), (b - r, b)))
    pts.append((a + r, b))
    pts.extend(cubic_bezier((a + r, b), (a + r - h, b), (a, b - r + h), (a, b - r)))
    pts.append((a, a + r))
    pts.extend(cubic_bezier((a, a + r), (a, a + r - h), (a + r - h, a), (a + r, a)))
    return scale_pts(pts, s)


def d_outer_poly(s):
    pts = [(112.0, 90.0), (154.0, 90.0)]
    pts.extend(cubic_bezier((154.0, 90.0), (186.0, 90.0), (202.0, 106.0), (202.0, 139.0)))
    pts.extend(cubic_bezier((202.0, 139.0), (202.0, 172.0), (186.0, 188.0), (154.0, 188.0)))
    pts.append((112.0, 188.0))
    return scale_pts(pts, s)


def d_inner_poly(s):
    pts = [(132.0, 110.0), (152.0, 110.0)]
    pts.extend(cubic_bezier((152.0, 110.0), (172.0, 110.0), (182.0, 120.0), (182.0, 139.0)))
    pts.extend(cubic_bezier((182.0, 139.0), (182.0, 158.0), (172.0, 168.0), (152.0, 168.0)))
    pts.append((132.0, 168.0))
    return scale_pts(pts, s)


def lerp_stops(t: float, stops):
    if t <= stops[0][0]:
        return stops[0][1]
    if t >= stops[-1][0]:
        return stops[-1][1]
    for i in range(len(stops) - 1):
        t0, c0 = stops[i]
        t1, c1 = stops[i + 1]
        if t0 <= t <= t1:
            f = (t - t0) / (t1 - t0) if t1 > t0 else 0.0
            return tuple(int(round(c0[k] + (c1[k] - c0[k]) * f)) for k in range(len(c0)))
    return stops[-1][1]


def make_linear_gradient(size: int, p0, p1, stops):
    """Create RGBA linear gradient image in coordinate space [0..256]."""
    img = Image.new("RGBA", (size, size))
    px = img.load()
    x0, y0 = p0
    x1, y1 = p1
    dx, dy = x1 - x0, y1 - y0
    denom = dx * dx + dy * dy
    inv_s = 256.0 / size
    for y in range(size):
        vy = (y + 0.5) * inv_s - y0
        for x in range(size):
            vx = (x + 0.5) * inv_s - x0
            t = (vx * dx + vy * dy) / denom
            r, g, b = lerp_stops(t, stops)
            px[x, y] = (r, g, b, 255)
    return img


def make_radial_halo(size: int):
    """Soft cyan-indigo ambient halo matching B2-B3."""
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    px = img.load()
    cx, cy = 256.0 * 0.50, 256.0 * 0.52
    rad = 256.0 * 0.45
    stops = [
        (0.0, (56, 189, 248, int(round(255 * 0.18)))),
        (0.60, (99, 102, 241, int(round(255 * 0.06)))),
        (1.0, (255, 255, 255, 0)),
    ]
    inv_s = 256.0 / size
    for y in range(size):
        dy = (y + 0.5) * inv_s - cy
        for x in range(size):
            dx = (x + 0.5) * inv_s - cx
            t = math.hypot(dx, dy) / rad
            if t < 1.0:
                px[x, y] = lerp_stops(t, stops)
    return img


def render_master(size=1024) -> Image.Image:
    s = size / 256.0
    canvas = Image.new("RGBA", (size, size), (0, 0, 0, 0))

    # 1. Squircle tile base
    tile_mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(tile_mask).polygon(squircle_poly(s, inset=0.0), fill=255)

    tile_grad = make_linear_gradient(
        size,
        (16.0, 16.0),
        (240.0, 240.0),
        [(0.0, (255, 255, 255)), (1.0, (238, 242, 250))],
    )
    halo = make_radial_halo(size)
    tile_layer = Image.alpha_composite(tile_grad, halo)
    tile_layer.putalpha(tile_mask)
    canvas = Image.alpha_composite(canvas, tile_layer)

    # 2. Crisp #CBD5E1 inner rim (3px wide in 256-space)
    inner_mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(inner_mask).polygon(squircle_poly(s, inset=3.0), fill=255)
    rim_mask = ImageChops.subtract(tile_mask, inner_mask)
    rim_layer = Image.new("RGBA", (size, size), (203, 213, 225, 255))
    rim_layer.putalpha(rim_mask)
    canvas = Image.alpha_composite(canvas, rim_layer)

    # 3. Letter D mask (outer - inner - weave cutout)
    d_mask = Image.new("L", (size, size), 0)
    dd = ImageDraw.Draw(d_mask)
    dd.polygon(d_outer_poly(s), fill=255)
    dd.polygon(d_inner_poly(s), fill=0)
    dd.polygon(scale_pts([(104, 135), (158, 135), (144, 169), (104, 169)], s), fill=0)

    # 4. Letter L mask (razor-sharp 90-degree polygon)
    l_mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(l_mask).polygon(
        scale_pts([(54, 64), (74, 64), (74, 142), (148, 142), (148, 162), (54, 162)], s),
        fill=255,
    )

    # 5. Soft indigo drop shadow behind L + D (dx=0, dy=5, blur=5, #1E3A8A @ 16%)
    combined_mask = ImageChops.lighter(d_mask, l_mask)
    shadow_alpha = Image.new("L", (size, size), 0)
    shadow_alpha.paste(combined_mask, (0, int(round(5 * s))))
    shadow_alpha = shadow_alpha.filter(ImageFilter.GaussianBlur(radius=5.0 * s))
    shadow_alpha = shadow_alpha.point(lambda a: int(round(a * 0.16)))
    shadow_alpha = ImageChops.multiply(shadow_alpha, tile_mask)
    shadow_layer = Image.new("RGBA", (size, size), (30, 58, 138, 255))
    shadow_layer.putalpha(shadow_alpha)
    canvas = Image.alpha_composite(canvas, shadow_layer)

    # 6. Letter D gradient (#06B6D4 -> #10B981 -> #34D399)
    d_grad = make_linear_gradient(
        size,
        (112.0, 90.0),
        (202.0, 188.0),
        [(0.0, (6, 182, 212)), (0.5, (16, 185, 129)), (1.0, (52, 211, 153))],
    )
    d_grad.putalpha(d_mask)
    canvas = Image.alpha_composite(canvas, d_grad)

    # 7. Letter L gradient (#6366F1 -> #0284C7 -> #06B6D4)
    l_grad = make_linear_gradient(
        size,
        (54.0, 64.0),
        (152.0, 162.0),
        [(0.0, (99, 102, 241)), (0.5, (2, 132, 199)), (1.0, (6, 182, 212))],
    )
    l_grad.putalpha(l_mask)
    canvas = Image.alpha_composite(canvas, l_grad)

    return canvas


def main():
    repo_root = Path(__file__).resolve().parent.parent
    icons_dir = repo_root / "apps" / "desktop" / "src-tauri" / "icons"
    icons_dir.mkdir(parents=True, exist_ok=True)

    master = render_master(1024)

    png_256 = master.resize((256, 256), Image.Resampling.LANCZOS)
    png_path = icons_dir / "icon.png"
    png_256.save(png_path, format="PNG", optimize=True)

    ico_sizes = [16, 24, 32, 48, 64, 128, 256]
    ico_frames = [master.resize((sz, sz), Image.Resampling.LANCZOS) for sz in ico_sizes]
    ico_path = icons_dir / "icon.ico"
    ico_frames[-1].save(
        ico_path,
        format="ICO",
        sizes=[(sz, sz) for sz in ico_sizes],
        append_images=ico_frames[:-1],
    )

    print(f"Wrote {png_path} ({png_path.stat().st_size} bytes, 256x256)")
    print(f"Wrote {ico_path} ({ico_path.stat().st_size} bytes, frames={ico_sizes})")


if __name__ == "__main__":
    main()
