"""Generate Lighthing's Everything-style magnifying glass + enlarged lightning icons."""

import math
import os
from PIL import Image, ImageDraw, ImageFilter, ImageFont

COLOR_SIZES = [256, 64, 48, 32, 24, 16]
MONO_SIZES = [32, 24, 20, 16]

PREVIEW_PNG = os.path.join(
    r"C:\Users\frankfoxy\.gemini\antigravity\brain\643a268f-7a32-4168-9a1c-20ba66ab8b7b",
    "icon_bolt_preview.png",
)


def bolt_polygon(
    cx: float, cy: float, scale_r: float, bold: float = 1.0, small_opt: bool = False
) -> list[tuple[float, float]]:
    """Returns a bold, high-contrast zigzag lightning bolt centered at (cx, cy)."""
    waist_y = 0.14 if small_opt else 0.10
    waist_x = 0.04 if small_opt else 0.02
    norm = [
        (0.24 * bold, -0.96),
        (-0.62 * bold, waist_y),
        (-waist_x * bold, waist_y),
        (-0.24 * bold, 0.96),
        (0.62 * bold, -waist_y),
        (waist_x * bold, -waist_y),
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
    breakout: bool = False,
    small_opt: bool = False,
) -> Image.Image:
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))

    # Expanded lens geometry (~60% larger interior area than v0.2.2) + 45-degree down-left handle
    cx = size * 0.560
    cy = size * 0.425
    outer_r = size * 0.420
    inner_r = size * 0.340
    ang = math.radians(135.0)
    ux, uy = math.cos(ang), math.sin(ang)

    # 1. Bold Everything-style 45-degree handle
    h_start = (cx + ux * (outer_r - size * 0.03), cy + uy * (outer_r - size * 0.03))
    h_end = (size * 0.115, size * 0.885)
    h_mid = (
        h_start[0] + (h_end[0] - h_start[0]) * 0.32,
        h_start[1] + (h_end[1] - h_start[1]) * 0.32,
    )

    handle_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    hd = ImageDraw.Draw(handle_layer)
    draw_rounded_segment(hd, h_start, h_end, size * 0.145, (154, 52, 18, 255))
    draw_rounded_segment(hd, h_start, h_end, size * 0.112, (234, 88, 12, 255))
    perp_x, perp_y = -uy * size * 0.022, ux * size * 0.022
    draw_rounded_segment(
        hd,
        (h_start[0] + perp_x, h_start[1] + perp_y),
        (h_end[0] + perp_x, h_end[1] + perp_y),
        size * 0.028,
        (253, 186, 116, 185),
    )
    draw_rounded_segment(hd, h_start, h_mid, size * 0.125, (249, 115, 22, 255))
    img = Image.alpha_composite(img, handle_layer)

    # 2. High-contrast circular deep-midnight lens interior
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

    def draw_ring(base_img: Image.Image) -> Image.Image:
        ring_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
        rd = ImageDraw.Draw(ring_layer)
        ring_w = max(2, int(round(outer_r - inner_r)))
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
        return Image.alpha_composite(base_img, ring_layer)

    bold = 1.15 if small_opt else 1.0
    if not breakout:
        # 3a. Enlarged Lightning Bolt cleanly filling the inside of the lens
        scale_r = inner_r * (1.02 if small_opt else 0.98)
        outer_bolt = bolt_polygon(cx, cy, scale_r, bold=bold, small_opt=small_opt)

        if not small_opt:
            bolt_glow = Image.new("RGBA", (size, size), (0, 0, 0, 0))
            ImageDraw.Draw(bolt_glow).polygon(outer_bolt, fill=bolt_glow_rgba)
            bolt_glow = bolt_glow.filter(ImageFilter.GaussianBlur(radius=size * 0.018))
            glow_clipped = Image.new("RGBA", (size, size), (0, 0, 0, 0))
            glow_clipped.paste(bolt_glow, (0, 0), lens_mask)
            img = Image.alpha_composite(img, glow_clipped)

        bolt_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
        bd = ImageDraw.Draw(bolt_layer)
        bd.polygon(outer_bolt, fill=bolt_outer)
        if bolt_inner != bolt_outer:
            inner_bolt = bolt_polygon(cx, cy, scale_r * 0.72, bold=bold, small_opt=small_opt)
            bd.polygon(inner_bolt, fill=bolt_inner)

        bolt_clipped = Image.new("RGBA", (size, size), (0, 0, 0, 0))
        bolt_clipped.paste(bolt_layer, (0, 0), lens_mask)
        img = Image.alpha_composite(img, bolt_clipped)
        img = draw_ring(img)
    else:
        # 3b. Breakout white bolt ON TOP of the orange ring with a dark navy halo stroke
        img = draw_ring(img)
        scale_r = outer_r * (1.00 if small_opt else 0.96)
        outer_bolt = bolt_polygon(cx, cy, scale_r, bold=bold, small_opt=small_opt)

        # Halo/knockout mask by thickening the polygon via MaxFilter
        ksize = max(3, int(round(size * (0.045 if small_opt else 0.056))) | 1)
        halo_mask = Image.new("L", (size, size), 0)
        ImageDraw.Draw(halo_mask).polygon(outer_bolt, fill=255)
        halo_mask = halo_mask.filter(ImageFilter.MaxFilter(ksize))
        halo_layer = Image.new("RGBA", (size, size), (10, 15, 31, 245))
        halo_clipped = Image.new("RGBA", (size, size), (0, 0, 0, 0))
        halo_clipped.paste(halo_layer, (0, 0), halo_mask)
        img = Image.alpha_composite(img, halo_clipped)

        bolt_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
        bd = ImageDraw.Draw(bolt_layer)
        bd.polygon(outer_bolt, fill=bolt_outer)
        img = Image.alpha_composite(img, bolt_layer)

    return img


def render_color_master(size: int = 1024, small_opt: bool = False) -> Image.Image:
    return render_color_variant(
        (11, 18, 38),
        (22, 36, 79),
        (255, 255, 255, 255),
        (255, 255, 255, 255),
        (186, 230, 253, 160),
        size=size,
        breakout=False,
        small_opt=small_opt,
    )


def render_mono_master(
    fg_rgb: tuple[int, int, int], size: int = 1024, small_opt: bool = False
) -> Image.Image:
    """Monochrome hollow magnifying glass + enlarged lightning bolt for status bar."""
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    fg = (*fg_rgb, 255)
    d = ImageDraw.Draw(img)

    cx = size * 0.560
    cy = size * 0.425
    outer_r = size * 0.420
    inner_r = size * 0.330
    ang = math.radians(135.0)
    ux, uy = math.cos(ang), math.sin(ang)

    ring_w = max(2, int(round(outer_r - inner_r)))
    d.ellipse(
        [cx - outer_r, cy - outer_r, cx + outer_r, cy + outer_r],
        outline=fg,
        width=ring_w,
    )

    h_start = (cx + ux * (outer_r - size * 0.03), cy + uy * (outer_r - size * 0.03))
    h_end = (size * 0.115, size * 0.885)
    draw_rounded_segment(d, h_start, h_end, size * 0.130, fg)

    bold = 1.15 if small_opt else 1.0
    d.polygon(
        bolt_polygon(cx, cy, inner_r * 0.98, bold=bold, small_opt=small_opt),
        fill=fg,
    )
    return img


def make_frame(master_fn, target_size: int) -> Image.Image:
    small_opt = target_size <= 24
    master = master_fn(small_opt=small_opt)
    return master.resize((target_size, target_size), Image.Resampling.LANCZOS)


def save_preview_sheet(out_path: str) -> None:
    os.makedirs(os.path.dirname(out_path), exist_ok=True)

    def mk_a(small_opt: bool = False) -> Image.Image:
        return render_color_master(1024, small_opt=small_opt)

    def mk_b(small_opt: bool = False) -> Image.Image:
        return render_color_variant(
            (11, 18, 38),
            (22, 36, 79),
            (255, 255, 255, 255),
            (255, 255, 255, 255),
            (186, 230, 253, 160),
            size=1024,
            breakout=True,
            small_opt=small_opt,
        )

    def mk_c(small_opt: bool = False) -> Image.Image:
        return render_color_variant(
            (11, 18, 38),
            (22, 36, 79),
            (255, 232, 26, 255),
            (255, 253, 228, 255),
            (255, 230, 0, 175),
            size=1024,
            breakout=False,
            small_opt=small_opt,
        )

    def mk_mono_light(small_opt: bool = False) -> Image.Image:
        return render_mono_master((240, 240, 240), 1024, small_opt=small_opt)

    def mk_mono_dark(small_opt: bool = False) -> Image.Image:
        return render_mono_master((26, 26, 26), 1024, small_opt=small_opt)

    sheet = Image.new("RGBA", (880, 540), (24, 24, 24, 255))
    sd = ImageDraw.Draw(sheet)
    sd.rectangle([0, 0, 880, 270], fill=(24, 24, 24, 255))
    sd.rectangle([0, 270, 880, 540], fill=(243, 243, 243, 255))

    font = ImageFont.load_default()
    cols = [
        ("A: Inside White (Applied)", mk_a, mk_a, 24),
        ("B: Breakout White", mk_b, mk_b, 244),
        ("C: Inside Yellow", mk_c, mk_c, 464),
        ("Mono Status", mk_mono_light, mk_mono_dark, 684),
    ]

    for title, dark_fn, light_fn, bx in cols:
        sd.text((bx, 10), title, fill=(235, 235, 235, 255), font=font)
        sd.text((bx, 280), title, fill=(32, 32, 32, 255), font=font)
        for row_y, fn in ((34, dark_fn), (304, light_fn)):
            p128 = make_frame(fn, 128)
            p48 = make_frame(fn, 48)
            p32 = make_frame(fn, 32)
            p16 = make_frame(fn, 16)
            p16_2x = p16.resize((32, 32), Image.Resampling.NEAREST)
            sheet.alpha_composite(p128, (bx + 30, row_y))
            sheet.alpha_composite(p48, (bx + 8, row_y + 144))
            sheet.alpha_composite(p32, (bx + 68, row_y + 152))
            sheet.alpha_composite(p16, (bx + 114, row_y + 160))
            sheet.alpha_composite(p16_2x, (bx + 144, row_y + 152))
            lbl_color = (180, 180, 180, 255) if row_y < 270 else (90, 90, 90, 255)
            sd.text((bx + 10, row_y + 202), "48   32   16   16px x2", fill=lbl_color, font=font)

    sheet.save(out_path, format="PNG")


def main() -> None:
    here = os.path.dirname(os.path.abspath(__file__))

    color_ico = os.path.join(here, "lighthing.ico")
    c_frames = [
        make_frame(lambda small_opt=False: render_color_master(1024, small_opt=small_opt), s)
        for s in COLOR_SIZES
    ]
    c_frames[0].save(color_ico, format="ICO", append_images=c_frames[1:])

    white_ico = os.path.join(here, "lighthing_mono_light.ico")
    w_frames = [
        make_frame(
            lambda small_opt=False: render_mono_master((240, 240, 240), 1024, small_opt=small_opt),
            s,
        )
        for s in MONO_SIZES
    ]
    w_frames[0].save(white_ico, format="ICO", append_images=w_frames[1:])

    black_ico = os.path.join(here, "lighthing_mono_dark.ico")
    b_frames = [
        make_frame(
            lambda small_opt=False: render_mono_master((26, 26, 26), 1024, small_opt=small_opt),
            s,
        )
        for s in MONO_SIZES
    ]
    b_frames[0].save(black_ico, format="ICO", append_images=b_frames[1:])

    save_preview_sheet(PREVIEW_PNG)
    print(
        f"Generated {color_ico} ({os.path.getsize(color_ico)}B), "
        f"{white_ico} ({os.path.getsize(white_ico)}B), "
        f"{black_ico} ({os.path.getsize(black_ico)}B), "
        f"preview={PREVIEW_PNG}"
    )


if __name__ == "__main__":
    main()
