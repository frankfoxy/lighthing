"""Generate Lighthing's Everything-style magnifying glass + centered lightning icons."""

import math
import os
from PIL import Image, ImageDraw, ImageFilter

COLOR_SIZES = [256, 64, 48, 32, 24, 16]
MONO_SIZES = [32, 24, 20, 16]


def bolt_polygon(cx: float, cy: float, scale_r: float) -> list[tuple[float, float]]:
    """Returns a bold, zigzag lightning bolt centered at (cx, cy) that reads clearly even at 16px."""
    norm = [
        (0.24, -0.82),
        (-0.56, 0.12),
        (-0.02, 0.12),
        (-0.24, 0.82),
        (0.56, -0.12),
        (0.02, -0.12),
    ]
    return [(cx + x * scale_r, cy + y * scale_r) for (x, y) in norm]


def draw_rounded_segment(
    draw: ImageDraw.ImageDraw,
    p0: tuple[float, float],
    p1: tuple[float, float],
    width: float,
    fill: tuple[int, int, int, int],
) -> None:
    draw.line([p0, p1], fill=fill, width=int(round(width)))
    r = width / 2.0
    for px, py in (p0, p1):
        draw.ellipse([px - r, py - r, px + r, py + r], fill=fill)


def render_color_variant(
    lens_top: tuple[int, int, int],
    lens_bot: tuple[int, int, int],
    bolt_outer: tuple[int, int, int, int],
    bolt_inner: tuple[int, int, int, int],
    bolt_glow_rgba: tuple[int, int, int, int],
    size: int = 1024,
) -> Image.Image:
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))

    # Magnifying glass geometry: upper-right lens + 45-degree down-left handle
    cx = size * 0.595
    cy = size * 0.405
    outer_r = size * 0.365
    inner_r = size * 0.268
    ang = math.radians(135.0)  # down-left
    ux, uy = math.cos(ang), math.sin(ang)

    # 1. Handle (under ring so ring overlaps handle join cleanly)
    h_start = (cx + ux * (outer_r - size * 0.04), cy + uy * (outer_r - size * 0.04))
    h_end = (size * 0.145, size * 0.855)
    h_mid = (
        h_start[0] + (h_end[0] - h_start[0]) * 0.32,
        h_start[1] + (h_end[1] - h_start[1]) * 0.32,
    )

    handle_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    hd = ImageDraw.Draw(handle_layer)
    draw_rounded_segment(hd, h_start, h_end, size * 0.132, (154, 52, 18, 255))
    draw_rounded_segment(hd, h_start, h_end, size * 0.104, (234, 88, 12, 255))
    perp_x, perp_y = -uy * size * 0.020, ux * size * 0.020
    draw_rounded_segment(
        hd,
        (h_start[0] + perp_x, h_start[1] + perp_y),
        (h_end[0] + perp_x, h_end[1] + perp_y),
        size * 0.026,
        (253, 186, 116, 180),
    )
    draw_rounded_segment(hd, h_start, h_mid, size * 0.120, (249, 115, 22, 255))
    img = Image.alpha_composite(img, handle_layer)

    # 2. High-contrast circular lens interior
    lens_mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(lens_mask).ellipse(
        [cx - inner_r - 2, cy - inner_r - 2, cx + inner_r + 2, cy + inner_r + 2], fill=255
    )
    lens_fill = Image.new("RGBA", (size, size), (*lens_top, 255))
    ld = ImageDraw.Draw(lens_fill)
    top_y = int(cy - inner_r)
    bot_y = int(cy + inner_r)
    for y in range(max(0, top_y), min(size, bot_y + 1)):
        t = (y - top_y) / max(1, bot_y - top_y)
        r = int(lens_top[0] + (lens_bot[0] - lens_top[0]) * t)
        g = int(lens_top[1] + (lens_bot[1] - lens_top[1]) * t)
        b = int(lens_top[2] + (lens_bot[2] - lens_top[2]) * t)
        ld.line([(0, y), (size, y)], fill=(r, g, b, 255))
    lens_clipped = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    lens_clipped.paste(lens_fill, (0, 0), lens_mask)
    img = Image.alpha_composite(img, lens_clipped)

    # 3. Centered Lightning Bolt inside lens
    outer_bolt = bolt_polygon(cx, cy, inner_r * 0.94)
    bolt_glow = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(bolt_glow).polygon(outer_bolt, fill=bolt_glow_rgba)
    bolt_glow = bolt_glow.filter(ImageFilter.GaussianBlur(radius=size * 0.032))
    glow_clipped = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    glow_clipped.paste(bolt_glow, (0, 0), lens_mask)
    img = Image.alpha_composite(img, glow_clipped)

    bolt_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    bd = ImageDraw.Draw(bolt_layer)
    bd.polygon(outer_bolt, fill=bolt_outer)
    inner_bolt = bolt_polygon(cx, cy, inner_r * 0.64)
    bd.polygon(inner_bolt, fill=bolt_inner)
    img = Image.alpha_composite(img, bolt_layer)

    # 4. Crisp Everything-style orange-amber magnifying ring with rim highlight
    ring_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    rd = ImageDraw.Draw(ring_layer)
    ring_w = int(round(outer_r - inner_r))
    rd.ellipse(
        [cx - outer_r, cy - outer_r, cx + outer_r, cy + outer_r],
        outline=(194, 65, 12, 255),
        width=ring_w,
    )
    mid_inset = ring_w * 0.12
    rd.ellipse(
        [
            cx - outer_r + mid_inset,
            cy - outer_r + mid_inset,
            cx + outer_r - mid_inset,
            cy + outer_r - mid_inset,
        ],
        outline=(249, 115, 22, 255),
        width=max(2, int(ring_w * 0.76)),
    )
    arc_inset = ring_w * 0.24
    rd.arc(
        [
            cx - outer_r + arc_inset,
            cy - outer_r + arc_inset,
            cx + outer_r - arc_inset,
            cy + outer_r - arc_inset,
        ],
        start=200,
        end=330,
        fill=(254, 215, 170, 220),
        width=max(2, int(ring_w * 0.22)),
    )
    img = Image.alpha_composite(img, ring_layer)
    return img


def render_color_master(size: int = 1024) -> Image.Image:
    # Default winning candidate (will verify in icons_compare.png)
    return render_color_variant(
        (13, 19, 38),
        (23, 37, 84),
        (255, 255, 255, 255),
        (255, 255, 255, 255),
        (186, 230, 253, 170),
        size,
    )


def render_mono_master(fg_rgb: tuple[int, int, int], size: int = 1024) -> Image.Image:
    """Monochrome hollow magnifying glass + centered lightning bolt for status bar & tray."""
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    fg = (*fg_rgb, 255)
    d = ImageDraw.Draw(img)

    cx = size * 0.595
    cy = size * 0.405
    outer_r = size * 0.365
    inner_r = size * 0.258
    ang = math.radians(135.0)
    ux, uy = math.cos(ang), math.sin(ang)

    # Ring outline
    ring_w = max(2, int(round(outer_r - inner_r)))
    d.ellipse(
        [cx - outer_r, cy - outer_r, cx + outer_r, cy + outer_r],
        outline=fg,
        width=ring_w,
    )

    # Handle
    h_start = (cx + ux * (outer_r - size * 0.03), cy + uy * (outer_r - size * 0.03))
    h_end = (size * 0.145, size * 0.855)
    draw_rounded_segment(d, h_start, h_end, size * 0.122, fg)

    # Centered bold lightning bolt
    d.polygon(bolt_polygon(cx, cy, inner_r * 0.96), fill=fg)
    return img


def save_preview_sheet(
    color_img: Image.Image, white_img: Image.Image, black_img: Image.Image, out_path: str
) -> None:
    os.makedirs(os.path.dirname(out_path), exist_ok=True)
    sheet = Image.new("RGBA", (540, 220), (30, 30, 30, 255))
    sd = ImageDraw.Draw(sheet)
    # Left dark panel (colored + white mono)
    sd.rectangle([0, 0, 360, 220], fill=(24, 24, 24, 255))
    # Right light panel (black mono)
    sd.rectangle([360, 0, 540, 220], fill=(243, 243, 243, 255))

    x_cols = [20, 200, 380]
    for img_src, bx in zip((color_img, white_img, black_img), x_cols):
        p128 = img_src.resize((128, 128), Image.Resampling.LANCZOS)
        p32 = img_src.resize((32, 32), Image.Resampling.LANCZOS)
        p16 = img_src.resize((16, 16), Image.Resampling.LANCZOS)
        sheet.alpha_composite(p128, (bx, 20))
        sheet.alpha_composite(p32, (bx + 20, 166))
        sheet.alpha_composite(p16, (bx + 76, 174))

    sheet.save(out_path, format="PNG")


def save_compare_sheet(out_path: str) -> None:
    os.makedirs(os.path.dirname(out_path), exist_ok=True)
    cand_a = render_color_variant(
        (13, 19, 38), (23, 37, 84), (255, 255, 255, 255), (255, 255, 255, 255), (186, 230, 253, 170)
    )
    cand_b = render_color_variant(
        (170, 52, 8), (217, 78, 15), (255, 255, 255, 255), (255, 255, 255, 255), (255, 237, 213, 160)
    )
    cand_c = render_color_variant(
        (13, 19, 38), (23, 37, 84), (255, 230, 0, 255), (255, 252, 180, 255), (255, 230, 0, 185)
    )
    sheet = Image.new("RGBA", (540, 420), (24, 24, 24, 255))
    sd = ImageDraw.Draw(sheet)
    sd.rectangle([0, 0, 540, 210], fill=(24, 24, 24, 255))
    sd.rectangle([0, 210, 540, 420], fill=(243, 243, 243, 255))

    x_cols = [20, 200, 380]
    for img_src, bx in zip((cand_a, cand_b, cand_c), x_cols):
        p128 = img_src.resize((128, 128), Image.Resampling.LANCZOS)
        p32 = img_src.resize((32, 32), Image.Resampling.LANCZOS)
        p16 = img_src.resize((16, 16), Image.Resampling.LANCZOS)
        for row_y in (0, 210):
            sheet.alpha_composite(p128, (bx, row_y + 18))
            sheet.alpha_composite(p32, (bx + 20, row_y + 158))
            sheet.alpha_composite(p16, (bx + 76, row_y + 166))
    sheet.save(out_path, format="PNG")


def main() -> None:
    here = os.path.dirname(os.path.abspath(__file__))

    color_master = render_color_master(1024)
    color_ico = os.path.join(here, "lighthing.ico")
    c_frames = [color_master.resize((s, s), Image.Resampling.LANCZOS) for s in COLOR_SIZES]
    c_frames[0].save(color_ico, format="ICO", append_images=c_frames[1:])

    white_master = render_mono_master((240, 240, 240), 1024)
    white_ico = os.path.join(here, "lighthing_mono_light.ico")
    w_frames = [white_master.resize((s, s), Image.Resampling.LANCZOS) for s in MONO_SIZES]
    w_frames[0].save(white_ico, format="ICO", append_images=w_frames[1:])

    black_master = render_mono_master((26, 26, 26), 1024)
    black_ico = os.path.join(here, "lighthing_mono_dark.ico")
    b_frames = [black_master.resize((s, s), Image.Resampling.LANCZOS) for s in MONO_SIZES]
    b_frames[0].save(black_ico, format="ICO", append_images=b_frames[1:])

    compare_png = os.path.join(
        r"C:\Users\frankfoxy\.gemini\antigravity\brain\643a268f-7a32-4168-9a1c-20ba66ab8b7b\scratch",
        "icons_compare.png",
    )
    save_compare_sheet(compare_png)
    print(
        f"Generated {color_ico} ({os.path.getsize(color_ico)}B), "
        f"{white_ico} ({os.path.getsize(white_ico)}B), "
        f"{black_ico} ({os.path.getsize(black_ico)}B)"
    )


if __name__ == "__main__":
    main()
