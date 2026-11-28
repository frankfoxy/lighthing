use std::ptr::null_mut;

use lighthing_core::StorageMode;
use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, Ellipse, FillRect, FrameRect,
    GetStockObject, LineTo, MoveToEx, Polygon, Rectangle, RoundRect, SelectObject, SetBkMode,
    SetTextColor, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    HDC, HFONT, NULL_BRUSH, PS_SOLID, TRANSPARENT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{DrawIconEx, HICON, DI_NORMAL};

use crate::config::{FilterIndicatorStyle, StatusBarStyle};
use crate::theme::{rgb, scale, wide};

const ODS_SELECTED: u32 = 0x0001;
const ODS_COMBOBOXEDIT: u32 = 0x1000;

#[derive(Clone, Copy)]
pub enum StatusIconKind {
    Case,
    Whole,
    Path,
    Regex,
    Pinyin,
    Hybrid,
    InRam,
    RamGauge,
}

pub fn filter_accent_color(idx: usize, dark: bool) -> u32 {
    if dark {
        match idx {
            1 => rgb(245, 158, 11),  // Folder - amber
            2 => rgb(148, 163, 184), // Files - slate
            3 => rgb(167, 139, 250), // Audio - violet
            4 => rgb(251, 146, 60),  // Compressed - orange
            5 => rgb(56, 189, 248),  // Document - sky
            6 => rgb(52, 211, 153),  // Executable - emerald
            7 => rgb(244, 114, 182), // Image - pink
            8 => rgb(248, 113, 113), // Video - coral
            9 => rgb(45, 212, 191),  // Code/EDA - teal
            _ => rgb(156, 163, 175), // Everything - gray
        }
    } else {
        match idx {
            1 => rgb(217, 119, 6),
            2 => rgb(71, 85, 105),
            3 => rgb(124, 58, 237),
            4 => rgb(234, 88, 12),
            5 => rgb(2, 132, 199),
            6 => rgb(5, 150, 105),
            7 => rgb(219, 39, 119),
            8 => rgb(220, 38, 38),
            9 => rgb(13, 148, 136),
            _ => rgb(100, 116, 139),
        }
    }
}

fn fill_solid(hdc: HDC, rc: &RECT, color: u32) {
    unsafe {
        let br = CreateSolidBrush(color);
        FillRect(hdc, rc, br);
        DeleteObject(br as _);
    }
}

fn draw_round_box(hdc: HDC, rc: &RECT, radius: i32, fill: Option<u32>, border: Option<u32>, pen_w: i32) {
    unsafe {
        let old_br = match fill {
            Some(c) => SelectObject(hdc, CreateSolidBrush(c) as _),
            None => SelectObject(hdc, GetStockObject(NULL_BRUSH)),
        };
        let old_pen = match border {
            Some(c) => SelectObject(hdc, CreatePen(PS_SOLID, pen_w.max(1), c) as _),
            None => SelectObject(hdc, CreatePen(PS_SOLID, 1, fill.unwrap_or(0)) as _),
        };
        RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, radius, radius);
        let used_br = SelectObject(hdc, old_br);
        let used_pen = SelectObject(hdc, old_pen);
        if fill.is_some() {
            DeleteObject(used_br);
        }
        DeleteObject(used_pen);
    }
}

fn line(hdc: HDC, x0: i32, y0: i32, x1: i32, y1: i32) {
    unsafe {
        MoveToEx(hdc, x0, y0, null_mut());
        LineTo(hdc, x1, y1);
    }
}

/// Draws crisp pure-GDI vector micro-icons centered at `(cx, cy)` inside box `sz x sz`.
pub fn draw_filter_icon(hdc: HDC, cx: i32, cy: i32, sz: i32, idx: usize, color: u32) {
    let r = (sz / 2).max(4);
    let x0 = cx - r;
    let y0 = cy - r;
    let x1 = cx + r;
    let y1 = cy + r;
    let pw = (sz / 10).max(1);

    unsafe {
        let pen = CreatePen(PS_SOLID, pw, color);
        let br_solid = CreateSolidBrush(color);
        let null_br = GetStockObject(NULL_BRUSH);
        let old_pen = SelectObject(hdc, pen as _);
        let old_br = SelectObject(hdc, null_br);

        match idx {
            0 => {
                // Everything: 2x2 grid squares
                let g = (sz / 10).max(1);
                let box_sz = ((sz - g * 2) / 2).max(3);
                Rectangle(hdc, x0, y0, x0 + box_sz, y0 + box_sz);
                Rectangle(hdc, x1 - box_sz, y0, x1, y0 + box_sz);
                Rectangle(hdc, x0, y1 - box_sz, x0 + box_sz, y1);
                SelectObject(hdc, br_solid as _);
                Rectangle(hdc, x1 - box_sz, y1 - box_sz, x1, y1);
                SelectObject(hdc, null_br);
            }
            1 => {
                // Folder: tab + folder body
                let tab_h = (sz / 5).max(2);
                let pts = [
                    POINT { x: x0, y: y0 + 1 },
                    POINT { x: cx - 1, y: y0 + 1 },
                    POINT { x: cx + 1, y: y0 + tab_h + 1 },
                    POINT { x: x1, y: y0 + tab_h + 1 },
                    POINT { x: x1, y: y1 - 1 },
                    POINT { x: x0, y: y1 - 1 },
                    POINT { x: x0, y: y0 + 1 },
                ];
                let _ = Polygon(hdc, pts.as_ptr(), pts.len() as i32);
            }
            2 => {
                // Files: document with folded corner
                let fold = (sz / 4).max(3);
                let pts = [
                    POINT { x: x0 + 1, y: y0 },
                    POINT { x: x1 - 1 - fold, y: y0 },
                    POINT { x: x1 - 1, y: y0 + fold },
                    POINT { x: x1 - 1, y: y1 },
                    POINT { x: x0 + 1, y: y1 },
                    POINT { x: x0 + 1, y: y0 },
                ];
                let _ = Polygon(hdc, pts.as_ptr(), pts.len() as i32);
                line(hdc, x1 - 1 - fold, y0, x1 - 1 - fold, y0 + fold);
                line(hdc, x1 - 1 - fold, y0 + fold, x1 - 1, y0 + fold);
            }
            3 => {
                // Audio: double beamed eighth note
                line(hdc, cx - 2, y1 - 2, cx - 2, y0 + 1);
                line(hdc, cx - 2, y0 + 1, x1 - 1, y0);
                line(hdc, x1 - 1, y0, x1 - 1, y1 - 3);
                SelectObject(hdc, br_solid as _);
                let nr = (sz / 6).max(2);
                Ellipse(hdc, cx - 2 - nr * 2 + 1, y1 - nr * 2, cx - 1, y1 + 1);
                Ellipse(hdc, x1 - 1 - nr * 2 + 1, y1 - 1 - nr * 2, x1, y1);
                SelectObject(hdc, null_br);
            }
            4 => {
                // Compressed: box + zipper spine + clasp
                Rectangle(hdc, x0 + 1, y0 + 1, x1 - 1, y1 - 1);
                let step = (sz / 5).max(2);
                let mut zy = y0 + 2;
                while zy < cy + 1 {
                    line(hdc, cx - 1, zy, cx + 2, zy);
                    zy += step;
                }
                SelectObject(hdc, br_solid as _);
                Rectangle(hdc, cx - 2, cy + 1, cx + 3, y1 - 2);
                SelectObject(hdc, null_br);
            }
            5 => {
                // Document: page + horizontal lines
                Rectangle(hdc, x0 + 1, y0, x1 - 1, y1);
                line(hdc, x0 + 3, y0 + sz / 3, x1 - 3, y0 + sz / 3);
                line(hdc, x0 + 3, cy, x1 - 3, cy);
                line(hdc, x0 + 3, y1 - sz / 3, cx + 1, y1 - sz / 3);
            }
            6 => {
                // Executable: app box + >_ prompt
                Rectangle(hdc, x0, y0 + 1, x1, y1 - 1);
                line(hdc, x0 + 2, cy - 2, cx, cy);
                line(hdc, cx, cy, x0 + 2, cy + 2);
                line(hdc, cx + 1, cy + 2, x1 - 2, cy + 2);
            }
            7 => {
                // Image: frame + sun + mountain
                Rectangle(hdc, x0, y0 + 1, x1, y1 - 1);
                line(hdc, x0 + 2, y1 - 2, cx - 1, cy);
                line(hdc, cx - 1, cy, cx + 1, y1 - 3);
                line(hdc, cx + 1, y1 - 3, x1 - 3, cy + 1);
                line(hdc, x1 - 3, cy + 1, x1 - 1, y1 - 2);
                SelectObject(hdc, br_solid as _);
                Ellipse(hdc, cx + 1, y0 + 3, cx + 4, y0 + 6);
                SelectObject(hdc, null_br);
            }
            8 => {
                // Video: frame + play triangle
                Rectangle(hdc, x0, y0 + 1, x1, y1 - 1);
                SelectObject(hdc, br_solid as _);
                let pr = (sz / 4).max(2);
                let pts = [
                    POINT { x: cx - pr + 1, y: cy - pr },
                    POINT { x: cx + pr + 1, y: cy },
                    POINT { x: cx - pr + 1, y: cy + pr },
                ];
                let _ = Polygon(hdc, pts.as_ptr(), 3);
                SelectObject(hdc, null_br);
            }
            _ => {
                // Code / EDA: < / >
                line(hdc, cx - 2, cy - 3, x0 + 1, cy);
                line(hdc, x0 + 1, cy, cx - 2, cy + 3);
                line(hdc, cx + 2, cy - 3, x1 - 1, cy);
                line(hdc, x1 - 1, cy, cx + 2, cy + 3);
                line(hdc, cx + 1, y0 + 2, cx - 1, y1 - 2);
            }
        }

        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_br);
        DeleteObject(pen as _);
        DeleteObject(br_solid as _);
    }
}

pub fn draw_status_icon(hdc: HDC, rc: &RECT, kind: StatusIconKind, color: u32, font_bold: HFONT) {
    let w = (rc.right - rc.left).max(12);
    let h = (rc.bottom - rc.top).max(12);
    let sz = w.min(h);
    let cx = (rc.left + rc.right) / 2;
    let cy = (rc.top + rc.bottom) / 2;
    let r = (sz / 2).max(5);

    unsafe {
        let old_mode = SetBkMode(hdc, TRANSPARENT as i32);
        let old_col = SetTextColor(hdc, color);
        match kind {
            StatusIconKind::Case => {
                let old_f = SelectObject(hdc, font_bold as _);
                let mut tr = *rc;
                let ws = wide("Aa");
                DrawTextW(
                    hdc,
                    ws.as_ptr(),
                    (ws.len() - 1) as i32,
                    &mut tr,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                SelectObject(hdc, old_f);
            }
            StatusIconKind::Whole => {
                let old_f = SelectObject(hdc, font_bold as _);
                let mut tr = RECT {
                    left: rc.left,
                    top: rc.top - 1,
                    right: rc.right,
                    bottom: rc.bottom - 2,
                };
                let ws = wide("ab");
                DrawTextW(
                    hdc,
                    ws.as_ptr(),
                    (ws.len() - 1) as i32,
                    &mut tr,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                SelectObject(hdc, old_f);
                let pen = CreatePen(PS_SOLID, 1, color);
                let old_p = SelectObject(hdc, pen as _);
                let bx0 = cx - r;
                let bx1 = cx + r;
                let by1 = cy + r - 1;
                let by0 = by1 - 2;
                line(hdc, bx0, by0, bx0, by1);
                line(hdc, bx0, by1, bx1, by1);
                line(hdc, bx1, by1, bx1, by0);
                SelectObject(hdc, old_p);
                DeleteObject(pen as _);
            }
            StatusIconKind::Path => {
                let pen = CreatePen(PS_SOLID, 1, color);
                let br = GetStockObject(NULL_BRUSH);
                let old_p = SelectObject(hdc, pen as _);
                let old_b = SelectObject(hdc, br);
                let pts = [
                    POINT { x: cx - r, y: cy - r + 1 },
                    POINT { x: cx - 1, y: cy - r + 1 },
                    POINT { x: cx + 1, y: cy - r + 3 },
                    POINT { x: cx + r, y: cy - r + 3 },
                    POINT { x: cx + r, y: cy + r - 1 },
                    POINT { x: cx - r, y: cy + r - 1 },
                    POINT { x: cx - r, y: cy - r + 1 },
                ];
                let _ = Polygon(hdc, pts.as_ptr(), pts.len() as i32);
                line(hdc, cx - 2, cy + r - 2, cx + 3, cy - r + 4);
                SelectObject(hdc, old_p);
                SelectObject(hdc, old_b);
                DeleteObject(pen as _);
            }
            StatusIconKind::Regex => {
                let pen = CreatePen(PS_SOLID, 1, color);
                let br = CreateSolidBrush(color);
                let old_p = SelectObject(hdc, pen as _);
                let old_b = SelectObject(hdc, br as _);
                Ellipse(hdc, cx - r, cy + r - 4, cx - r + 4, cy + r);
                let ax = cx + 2;
                let ay = cy - 1;
                let d = (r - 2).max(3);
                line(hdc, ax, ay - d, ax, ay + d);
                line(hdc, ax - d, ay - d / 2, ax + d, ay + d / 2);
                line(hdc, ax + d, ay - d / 2, ax - d, ay + d / 2);
                SelectObject(hdc, old_p);
                SelectObject(hdc, old_b);
                DeleteObject(pen as _);
                DeleteObject(br as _);
            }
            StatusIconKind::Pinyin => {
                let old_f = SelectObject(hdc, font_bold as _);
                let frame = RECT {
                    left: cx - r,
                    top: cy - r,
                    right: cx + r + 1,
                    bottom: cy + r + 1,
                };
                draw_round_box(hdc, &frame, 3, None, Some(color), 1);
                let mut tr = frame;
                let ws = wide("拼");
                DrawTextW(
                    hdc,
                    ws.as_ptr(),
                    (ws.len() - 1) as i32,
                    &mut tr,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                SelectObject(hdc, old_f);
            }
            StatusIconKind::Hybrid => {
                // RAM chip top + Disk drive bottom
                let pen = CreatePen(PS_SOLID, 1, color);
                let br_null = GetStockObject(NULL_BRUSH);
                let br_sol = CreateSolidBrush(color);
                let old_p = SelectObject(hdc, pen as _);
                let old_b = SelectObject(hdc, br_null);
                // Top chip + pins
                Rectangle(hdc, cx - 4, cy - r + 1, cx + 5, cy);
                line(hdc, cx - 2, cy - r - 1, cx - 2, cy - r + 1);
                line(hdc, cx, cy - r - 1, cx, cy - r + 1);
                line(hdc, cx + 2, cy - r - 1, cx + 2, cy - r + 1);
                // Bottom disk tray + activity dot
                Rectangle(hdc, cx - r, cy + 1, cx + r, cy + r);
                line(hdc, cx - r + 2, cy + 3, cx, cy + 3);
                SelectObject(hdc, br_sol as _);
                Ellipse(hdc, cx + r - 4, cy + 2, cx + r - 1, cy + 5);
                SelectObject(hdc, old_p);
                SelectObject(hdc, old_b);
                DeleteObject(pen as _);
                DeleteObject(br_sol as _);
            }
            StatusIconKind::InRam => {
                // Microchip with side pins + inner lightning
                let pen = CreatePen(PS_SOLID, 1, color);
                let br_null = GetStockObject(NULL_BRUSH);
                let old_p = SelectObject(hdc, pen as _);
                let old_b = SelectObject(hdc, br_null);
                let cr = (r - 2).max(4);
                Rectangle(hdc, cx - cr, cy - cr, cx + cr + 1, cy + cr + 1);
                for off in [-2, 2] {
                    line(hdc, cx + off, cy - cr - 2, cx + off, cy - cr);
                    line(hdc, cx + off, cy + cr + 1, cx + off, cy + cr + 3);
                    line(hdc, cx - cr - 2, cy + off, cx - cr, cy + off);
                    line(hdc, cx + cr + 1, cy + off, cx + cr + 3, cy + off);
                }
                line(hdc, cx + 1, cy - 3, cx - 2, cy);
                line(hdc, cx - 2, cy, cx + 2, cy);
                line(hdc, cx + 2, cy, cx - 1, cy + 3);
                SelectObject(hdc, old_p);
                SelectObject(hdc, old_b);
                DeleteObject(pen as _);
            }
            StatusIconKind::RamGauge => {
                // 3-bar memory meter over horizontal base
                let pen = CreatePen(PS_SOLID, 1, color);
                let br = CreateSolidBrush(color);
                let old_p = SelectObject(hdc, pen as _);
                let old_b = SelectObject(hdc, br as _);
                let by = cy + r - 1;
                line(hdc, cx - r, by, cx + r, by);
                Rectangle(hdc, cx - 4, by - 4, cx - 2, by);
                Rectangle(hdc, cx - 1, by - 8, cx + 1, by);
                Rectangle(hdc, cx + 2, by - 6, cx + 4, by);
                SelectObject(hdc, old_p);
                SelectObject(hdc, old_b);
                DeleteObject(pen as _);
                DeleteObject(br as _);
            }
        }
        SetTextColor(hdc, old_col);
        SetBkMode(hdc, old_mode);
    }
}

pub struct StatusDrawContext<'a> {
    pub dark: bool,
    pub style: StatusBarStyle,
    pub dpi: u32,
    pub font: HFONT,
    pub font_bold: HFONT,
    pub app_icon: HICON,
    pub left_text: &'a str,
    pub ram_text: &'a str,
    pub match_case: bool,
    pub whole_word: bool,
    pub match_path: bool,
    pub regex: bool,
    pub pinyin: bool,
    pub filter_idx: usize,
    pub filter_name: &'a str,
    pub mode: StorageMode,
}

fn active_pill_colors(
    style: StatusBarStyle,
    dark: bool,
    custom_accent: Option<u32>,
) -> (u32, u32, u32, Option<u32>) {
    // Returns: (fill, border, icon/text accent, bottom_indicator_color)
    match style {
        StatusBarStyle::Underline => {
            let ind = custom_accent.unwrap_or_else(|| {
                if dark {
                    rgb(56, 189, 248)
                } else {
                    rgb(37, 99, 235)
                }
            });
            if dark {
                (rgb(44, 50, 62), rgb(64, 72, 86), rgb(243, 244, 246), Some(ind))
            } else {
                (rgb(226, 232, 240), rgb(203, 213, 225), rgb(15, 23, 42), Some(ind))
            }
        }
        StatusBarStyle::Blue => {
            if let Some(acc) = custom_accent {
                if dark {
                    (rgb(56, 36, 22), acc, rgb(255, 247, 237), None)
                } else {
                    (rgb(255, 237, 213), acc, rgb(124, 45, 18), None)
                }
            } else if dark {
                (rgb(27, 58, 97), rgb(59, 130, 246), rgb(96, 165, 250), None)
            } else {
                (rgb(219, 234, 254), rgb(59, 130, 246), rgb(37, 99, 235), None)
            }
        }
        StatusBarStyle::Orange => {
            if dark {
                (rgb(72, 34, 9), rgb(249, 115, 22), rgb(251, 146, 60), None)
            } else {
                (rgb(255, 237, 213), rgb(234, 88, 12), rgb(234, 88, 12), None)
            }
        }
    }
}

pub fn draw_status_part(hdc: HDC, rc: &RECT, part: usize, ctx: &StatusDrawContext<'_>) {
    let dark = ctx.dark;
    let bar_bg = if dark { rgb(24, 27, 34) } else { rgb(243, 243, 243) };
    let divider = if dark { rgb(44, 50, 62) } else { rgb(212, 212, 216) };
    let fg_main = if dark { rgb(229, 231, 235) } else { rgb(30, 41, 59) };
    let fg_muted = if dark { rgb(138, 147, 162) } else { rgb(100, 116, 139) };

    fill_solid(hdc, rc, bar_bg);

    unsafe {
        if part > 0 {
            let pen = CreatePen(PS_SOLID, 1, divider);
            let old_p = SelectObject(hdc, pen as _);
            line(hdc, rc.left, rc.top + 3, rc.left, rc.bottom - 3);
            SelectObject(hdc, old_p);
            DeleteObject(pen as _);
        }

        let old_mode = SetBkMode(hdc, TRANSPARENT as i32);
        let old_font = SelectObject(hdc, ctx.font as _);

        match part {
            0 => {
                let mut x = rc.left + scale(6, ctx.dpi);
                if !ctx.app_icon.is_null() {
                    let isz = scale(15, ctx.dpi);
                    let iy = (rc.top + rc.bottom - isz) / 2;
                    let _ = DrawIconEx(hdc, x, iy, ctx.app_icon, isz, isz, 0, null_mut(), DI_NORMAL);
                    x += isz + scale(6, ctx.dpi);
                }
                SetTextColor(hdc, fg_main);
                let mut tr = RECT {
                    left: x,
                    top: rc.top,
                    right: rc.right - scale(4, ctx.dpi),
                    bottom: rc.bottom,
                };
                let ws = wide(ctx.left_text);
                DrawTextW(
                    hdc,
                    ws.as_ptr(),
                    (ws.len() - 1) as i32,
                    &mut tr,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
            }
            1..=5 => {
                let (active, kind) = match part {
                    1 => (ctx.match_case, StatusIconKind::Case),
                    2 => (ctx.whole_word, StatusIconKind::Whole),
                    3 => (ctx.match_path, StatusIconKind::Path),
                    4 => (ctx.regex, StatusIconKind::Regex),
                    _ => (ctx.pinyin, StatusIconKind::Pinyin),
                };
                let pill_rc = RECT {
                    left: rc.left + scale(3, ctx.dpi),
                    top: rc.top + scale(2, ctx.dpi),
                    right: rc.right - scale(2, ctx.dpi),
                    bottom: rc.bottom - scale(2, ctx.dpi),
                };
                let icon_col = if active {
                    let (fill, border, acc, ind) = active_pill_colors(ctx.style, dark, None);
                    draw_round_box(hdc, &pill_rc, scale(4, ctx.dpi), Some(fill), Some(border), 1);
                    if let Some(ind_col) = ind {
                        let ind_rc = RECT {
                            left: pill_rc.left + scale(4, ctx.dpi),
                            top: pill_rc.bottom - scale(2, ctx.dpi),
                            right: pill_rc.right - scale(4, ctx.dpi),
                            bottom: pill_rc.bottom,
                        };
                        fill_solid(hdc, &ind_rc, ind_col);
                    }
                    acc
                } else {
                    fg_muted
                };
                let icon_sz = scale(14, ctx.dpi);
                let cx = (pill_rc.left + pill_rc.right) / 2;
                let cy = (pill_rc.top + pill_rc.bottom) / 2;
                let irc = RECT {
                    left: cx - icon_sz / 2,
                    top: cy - icon_sz / 2,
                    right: cx + icon_sz / 2,
                    bottom: cy + icon_sz / 2,
                };
                draw_status_icon(hdc, &irc, kind, icon_col, ctx.font_bold);
            }
            6 => {
                let active = ctx.filter_idx != 0;
                let pill_rc = RECT {
                    left: rc.left + scale(4, ctx.dpi),
                    top: rc.top + scale(2, ctx.dpi),
                    right: rc.right - scale(3, ctx.dpi),
                    bottom: rc.bottom - scale(2, ctx.dpi),
                };
                let acc = filter_accent_color(ctx.filter_idx, dark);
                let text_col = if active {
                    let (fill, border, _, ind) = active_pill_colors(ctx.style, dark, Some(acc));
                    draw_round_box(hdc, &pill_rc, scale(4, ctx.dpi), Some(fill), Some(border), 1);
                    if let Some(ind_col) = ind {
                        let ind_rc = RECT {
                            left: pill_rc.left + scale(5, ctx.dpi),
                            top: pill_rc.bottom - scale(2, ctx.dpi),
                            right: pill_rc.right - scale(5, ctx.dpi),
                            bottom: pill_rc.bottom,
                        };
                        fill_solid(hdc, &ind_rc, ind_col);
                    }
                    if dark { rgb(249, 250, 251) } else { rgb(15, 23, 42) }
                } else {
                    fg_muted
                };
                let isz = scale(12, ctx.dpi);
                let icx = pill_rc.left + scale(9, ctx.dpi);
                let icy = (pill_rc.top + pill_rc.bottom) / 2;
                draw_filter_icon(hdc, icx, icy, isz, ctx.filter_idx, if active { acc } else { fg_muted });
                SetTextColor(hdc, text_col);
                let mut tr = RECT {
                    left: icx + isz / 2 + scale(4, ctx.dpi),
                    top: pill_rc.top,
                    right: pill_rc.right - scale(4, ctx.dpi),
                    bottom: pill_rc.bottom,
                };
                let ws = wide(ctx.filter_name);
                DrawTextW(
                    hdc,
                    ws.as_ptr(),
                    (ws.len() - 1) as i32,
                    &mut tr,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
            }
            7 => {
                let is_ram = ctx.mode == StorageMode::InMemory;
                let pill_rc = RECT {
                    left: rc.left + scale(4, ctx.dpi),
                    top: rc.top + scale(2, ctx.dpi),
                    right: rc.right - scale(3, ctx.dpi),
                    bottom: rc.bottom - scale(2, ctx.dpi),
                };
                let (icon_col, text_col) = if is_ram {
                    let (fill, border, acc, ind) = active_pill_colors(ctx.style, dark, None);
                    draw_round_box(hdc, &pill_rc, scale(4, ctx.dpi), Some(fill), Some(border), 1);
                    if let Some(ind_col) = ind {
                        let ind_rc = RECT {
                            left: pill_rc.left + scale(5, ctx.dpi),
                            top: pill_rc.bottom - scale(2, ctx.dpi),
                            right: pill_rc.right - scale(5, ctx.dpi),
                            bottom: pill_rc.bottom,
                        };
                        fill_solid(hdc, &ind_rc, ind_col);
                    }
                    (acc, if dark { rgb(249, 250, 251) } else { rgb(15, 23, 42) })
                } else {
                    let c = if dark { rgb(56, 189, 248) } else { rgb(2, 132, 199) };
                    (c, fg_muted)
                };
                let isz = scale(13, ctx.dpi);
                let icx = pill_rc.left + scale(10, ctx.dpi);
                let icy = (pill_rc.top + pill_rc.bottom) / 2;
                let irc = RECT {
                    left: icx - isz / 2,
                    top: icy - isz / 2,
                    right: icx + isz / 2,
                    bottom: icy + isz / 2,
                };
                let kind = if is_ram {
                    StatusIconKind::InRam
                } else {
                    StatusIconKind::Hybrid
                };
                draw_status_icon(hdc, &irc, kind, icon_col, ctx.font_bold);
                SetTextColor(hdc, text_col);
                let mut tr = RECT {
                    left: icx + isz / 2 + scale(4, ctx.dpi),
                    top: pill_rc.top,
                    right: pill_rc.right - scale(3, ctx.dpi),
                    bottom: pill_rc.bottom,
                };
                let lbl = if is_ram { "In-RAM" } else { "Hybrid" };
                let ws = wide(lbl);
                DrawTextW(
                    hdc,
                    ws.as_ptr(),
                    (ws.len() - 1) as i32,
                    &mut tr,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
            8 => {
                let isz = scale(12, ctx.dpi);
                let icx = rc.left + scale(12, ctx.dpi);
                let icy = (rc.top + rc.bottom) / 2;
                let irc = RECT {
                    left: icx - isz / 2,
                    top: icy - isz / 2,
                    right: icx + isz / 2,
                    bottom: icy + isz / 2,
                };
                let gauge_col = if dark { rgb(52, 211, 153) } else { rgb(5, 150, 105) };
                draw_status_icon(hdc, &irc, StatusIconKind::RamGauge, gauge_col, ctx.font_bold);
                SetTextColor(hdc, fg_muted);
                let mut tr = RECT {
                    left: icx + isz / 2 + scale(4, ctx.dpi),
                    top: rc.top,
                    right: rc.right - scale(14, ctx.dpi),
                    bottom: rc.bottom,
                };
                let ws = wide(ctx.ram_text);
                DrawTextW(
                    hdc,
                    ws.as_ptr(),
                    (ws.len() - 1) as i32,
                    &mut tr,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
            _ => {}
        }

        SelectObject(hdc, old_font);
        SetBkMode(hdc, old_mode);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_filter_combo_item(
    hdc: HDC,
    rc: &RECT,
    item_id: u32,
    item_state: u32,
    dark: bool,
    dpi: u32,
    active_filter: usize,
    indicator: FilterIndicatorStyle,
    font: HFONT,
    names: &[&str],
) {
    let is_edit = (item_state & ODS_COMBOBOXEDIT) != 0;
    let is_sel = (item_state & ODS_SELECTED) != 0;

    let bg_base = if dark { rgb(24, 27, 34) } else { rgb(255, 255, 255) };
    let bg_hover = if dark { rgb(38, 52, 74) } else { rgb(219, 234, 254) };
    let fg_main = if dark { rgb(235, 238, 245) } else { rgb(20, 24, 31) };

    let idx = if (item_id as usize) < names.len() {
        Some(item_id as usize)
    } else if is_edit {
        Some(active_filter.min(names.len().saturating_sub(1)))
    } else {
        None
    };

    let Some(idx) = idx else {
        fill_solid(hdc, rc, bg_base);
        return;
    };

    let accent = filter_accent_color(idx, dark);
    let bg = if is_edit && idx != 0 {
        if indicator == FilterIndicatorStyle::Compact {
            if dark { rgb(44, 34, 26) } else { rgb(255, 244, 229) }
        } else if dark {
            rgb(30, 32, 38)
        } else {
            rgb(248, 250, 252)
        }
    } else if !is_edit && is_sel {
        bg_hover
    } else {
        bg_base
    };

    fill_solid(hdc, rc, bg);

    unsafe {
        if is_edit && idx != 0 {
            let br = CreateSolidBrush(accent);
            FrameRect(hdc, rc, br);
            DeleteObject(br as _);
        }

        let isz = scale(12, dpi);
        let icx = rc.left + scale(10, dpi);
        let icy = (rc.top + rc.bottom) / 2;
        draw_filter_icon(hdc, icx, icy, isz, idx, accent);

        let old_mode = SetBkMode(hdc, TRANSPARENT as i32);
        let old_col = SetTextColor(hdc, fg_main);
        let old_f = SelectObject(hdc, font as _);
        let mut tr = RECT {
            left: icx + isz / 2 + scale(5, dpi),
            top: rc.top,
            right: rc.right - scale(4, dpi),
            bottom: rc.bottom,
        };
        let label = names.get(idx).copied().unwrap_or("Everything");
        let ws = wide(label);
        DrawTextW(
            hdc,
            ws.as_ptr(),
            (ws.len() - 1) as i32,
            &mut tr,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SelectObject(hdc, old_f);
        SetTextColor(hdc, old_col);
        SetBkMode(hdc, old_mode);
    }
}

pub fn draw_filter_chip(
    hdc: HDC,
    rc: &RECT,
    filter_idx: usize,
    filter_name: &str,
    dark: bool,
    dpi: u32,
    font: HFONT,
) {
    let win_bg = if dark { rgb(30, 30, 30) } else { rgb(243, 243, 243) };
    let chip_bg = if dark { rgb(38, 32, 28) } else { rgb(255, 244, 229) };
    let fg = if dark { rgb(249, 250, 251) } else { rgb(15, 23, 42) };
    let accent = filter_accent_color(filter_idx, dark);

    fill_solid(hdc, rc, win_bg);
    let inner = RECT {
        left: rc.left + 1,
        top: rc.top + 1,
        right: rc.right - 1,
        bottom: rc.bottom - 1,
    };
    draw_round_box(hdc, &inner, scale(6, dpi), Some(chip_bg), Some(accent), 1);

    let isz = scale(12, dpi);
    let icx = inner.left + scale(10, dpi);
    let icy = (inner.top + inner.bottom) / 2;
    draw_filter_icon(hdc, icx, icy, isz, filter_idx, accent);

    unsafe {
        let old_mode = SetBkMode(hdc, TRANSPARENT as i32);
        let old_col = SetTextColor(hdc, fg);
        let old_f = SelectObject(hdc, font as _);
        let mut tr = RECT {
            left: icx + isz / 2 + scale(4, dpi),
            top: inner.top,
            right: inner.right - scale(4, dpi),
            bottom: inner.bottom,
        };
        let label = format!("{filter_name} ×");
        let ws = wide(&label);
        DrawTextW(
            hdc,
            ws.as_ptr(),
            (ws.len() - 1) as i32,
            &mut tr,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SelectObject(hdc, old_f);
        SetTextColor(hdc, old_col);
        SetBkMode(hdc, old_mode);
    }
}
