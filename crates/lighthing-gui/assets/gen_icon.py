"""Generate Lighthing's Night-Scene + Electric Lightning multi-size .ico."""

import math
import os
from PIL import Image, ImageDraw, ImageFilter

SIZES = [256, 64, 48, 32, 24, 16]


def render_master(size: int = 1024) -> Image.Image:
    # Base transparent RGBA canvas
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    pad = int(size * 0.05)
    box_w = size - pad * 2
    radius = int(size * 0.22)

    # Rounded-square mask for badge
    mask = Image.new("L", (size, size), 0)
    mdraw = ImageDraw.Draw(mask)
    mdraw.rounded_rectangle([pad, pad, pad + box_w, pad + box_w], radius=radius, fill=255)

    # Vertical deep midnight-indigo night-sky gradient (#060A1B -> #101B3F -> #1B2D62)
    sky = Image.new("RGBA", (size, size), (6, 10, 27, 255))
    sdraw = ImageDraw.Draw(sky)
    for y in range(size):
        t = y / (size - 1)
        if t < 0.55:
            u = t / 0.55
            r = int(6 + (16 - 6) * u)
            g = int(10 + (27 - 10) * u)
            b = int(27 + (63 - 27) * u)
        else:
            u = (t - 0.55) / 0.45
            r = int(16 + (27 - 16) * u)
            g = int(27 + (45 - 27) * u)
            b = int(63 + (98 - 63) * u)
        sdraw.line([(0, y), (size, y)], fill=(r, g, b, 255))

    # Subtle radial dusk glow near horizon/center behind lightning
    glow = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    gdraw = ImageDraw.Draw(glow)
    cx, cy = int(size * 0.52), int(size * 0.48)
    for step in range(40, 0, -1):
        frac = step / 40.0
        rad = int(size * 0.42 * frac)
        alpha = int(42 * (1.0 - frac) ** 2)
        gdraw.ellipse(
            [cx - rad, cy - rad, cx + rad, cy + rad],
            fill=(56, 102, 220, alpha),
        )
    sky = Image.alpha_composite(sky, glow)

    # Subtle night horizon / mountain ridge at bottom
    horizon = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    hdraw = ImageDraw.Draw(horizon)
    poly_back = [
        (0, int(size * 0.80)),
        (int(size * 0.22), int(size * 0.69)),
        (int(size * 0.42), int(size * 0.76)),
        (int(size * 0.68), int(size * 0.67)),
        (int(size * 0.88), int(size * 0.74)),
        (size, int(size * 0.71)),
        (size, size),
        (0, size),
    ]
    hdraw.polygon(poly_back, fill=(10, 17, 42, 235))
    poly_front = [
        (0, int(size * 0.86)),
        (int(size * 0.18), int(size * 0.79)),
        (int(size * 0.48), int(size * 0.84)),
        (int(size * 0.78), int(size * 0.76)),
        (size, int(size * 0.82)),
        (size, size),
        (0, size),
    ]
    hdraw.polygon(poly_front, fill=(5, 9, 24, 248))
    sky = Image.alpha_composite(sky, horizon)

    # Crescent moon in upper-right night sky
    moon_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    m_draw = ImageDraw.Draw(moon_layer)
    mx, my = int(size * 0.74), int(size * 0.24)
    mr = int(size * 0.088)
    m_draw.ellipse([mx - mr, my - mr, mx + mr, my + mr], fill=(224, 234, 255, 245))
    # Carve inner crescent offset
    ox, oy = int(mx + mr * 0.38), int(my - mr * 0.24)
    orad = int(mr * 0.86)
    m_draw.ellipse([ox - orad, oy - orad, ox + orad, oy + orad], fill=(0, 0, 0, 0))
    moon_glow = moon_layer.filter(ImageFilter.GaussianBlur(radius=size * 0.018))
    sky = Image.alpha_composite(sky, moon_glow)
    sky = Image.alpha_composite(sky, moon_layer)

    # Crisp twinkling stars + 4-point star sparkle in upper-left
    stars_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    st_draw = ImageDraw.Draw(stars_layer)
    # 4-point star
    sx, sy = int(size * 0.24), int(size * 0.25)
    sr_long = int(size * 0.044)
    sr_short = int(size * 0.012)
    st_draw.polygon(
        [
            (sx, sy - sr_long),
            (sx + sr_short, sy - sr_short),
            (sx + sr_long, sy),
            (sx + sr_short, sy + sr_short),
            (sx, sy + sr_long),
            (sx - sr_short, sy + sr_short),
            (sx - sr_long, sy),
            (sx - sr_short, sy - sr_short),
        ],
        fill=(235, 242, 255, 250),
    )
    dot_stars = [
        (0.18, 0.39, 0.011, 210),
        (0.35, 0.18, 0.013, 230),
        (0.45, 0.29, 0.009, 185),
        (0.62, 0.16, 0.010, 200),
        (0.83, 0.42, 0.012, 220),
        (0.20, 0.59, 0.010, 175),
        (0.79, 0.56, 0.009, 190),
    ]
    for fx, fy, fr, alpha in dot_stars:
        px, py, pr = int(size * fx), int(size * fy), max(2, int(size * fr))
        st_draw.ellipse([px - pr, py - pr, px + pr, py + pr], fill=(220, 232, 255, alpha))
    sky = Image.alpha_composite(sky, stars_layer)

    # Composite sky inside rounded-square mask
    img.paste(sky, (0, 0), mask)

    # Crisp twilight inner border
    rim = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    rdraw = ImageDraw.Draw(rim)
    rdraw.rounded_rectangle(
        [pad, pad, pad + box_w, pad + box_w],
        radius=radius,
        outline=(78, 108, 196, 170),
        width=max(2, int(size * 0.018)),
    )
    img = Image.alpha_composite(img, rim)

    # Vivid central electric-gold lightning bolt
    bolt_pts = [
        (int(size * 0.57), int(size * 0.15)),
        (int(size * 0.30), int(size * 0.53)),
        (int(size * 0.49), int(size * 0.53)),
        (int(size * 0.41), int(size * 0.87)),
        (int(size * 0.72), int(size * 0.44)),
        (int(size * 0.53), int(size * 0.44)),
    ]

    # Atmospheric amber/gold outer glow around bolt
    bolt_glow = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    bg_draw = ImageDraw.Draw(bolt_glow)
    bg_draw.polygon(bolt_pts, fill=(250, 204, 21, 185))
    bolt_glow = bolt_glow.filter(ImageFilter.GaussianBlur(radius=size * 0.055))
    img = Image.alpha_composite(img, bolt_glow)

    # Warm amber outline + golden body + bright electric-yellow inner core
    bolt_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    b_draw = ImageDraw.Draw(bolt_layer)
    b_draw.polygon(bolt_pts, fill=(250, 204, 21, 255))
    b_draw.line(bolt_pts + [bolt_pts[0]], fill=(245, 158, 11, 255), width=max(2, int(size * 0.012)))

    # Inner bright highlight facet on top-left of bolt
    core_pts = [
        (int(size * 0.55), int(size * 0.21)),
        (int(size * 0.35), int(size * 0.50)),
        (int(size * 0.52), int(size * 0.50)),
        (int(size * 0.46), int(size * 0.76)),
        (int(size * 0.65), int(size * 0.47)),
        (int(size * 0.49), int(size * 0.47)),
    ]
    b_draw.polygon(core_pts, fill=(254, 240, 138, 235))
    img = Image.alpha_composite(img, bolt_layer)

    return img


def main() -> None:
    here = os.path.dirname(os.path.abspath(__file__))
    out_ico = os.path.join(here, "lighthing.ico")
    master = render_master(1024)
    # Generate crisp resized PNG frames for ICO
    frames = [master.resize((s, s), Image.Resampling.LANCZOS) for s in SIZES]
    frames[0].save(
        out_ico,
        format="ICO",
        append_images=frames[1:],
    )
    print(f"Generated {out_ico} ({os.path.getsize(out_ico)} bytes, sizes={SIZES})")


if __name__ == "__main__":
    main()
