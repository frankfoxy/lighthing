use std::ptr::null_mut;

use lighthing_core::{StorageMode, WholeMatchMode};
use lighthing_ntfs::SyncPhase;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, ClientToScreen, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush, DeleteDC,
    DeleteObject, DrawTextW, FillRect, GdiFlush, GetWindowDC, ReleaseDC, RestoreDC, SaveDC,
    SelectObject, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS, DT_HIDEPREFIX, DT_LEFT, DT_NOPREFIX, DT_PATH_ELLIPSIS,
    DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, HBITMAP, HDC, HFONT, HGDIOBJ, SRCCOPY,
    TRANSPARENT,
};
use windows_sys::Win32::UI::Controls::DRAWITEMSTRUCT;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetClientRect, GetMenuBarInfo, GetMenuItemInfoW, GetWindowRect, DI_NORMAL, HICON,
    HMENU, MENUBARINFO, MENUITEMINFOW, MIIM_ID, MIIM_STRING, OBJID_MENU,
};

use crate::config::{FilterIndicatorStyle, PreviewDock, StatusBarStyle};
use crate::theme::{rgb, scale, wide};

pub const WM_UAHDRAWMENU: u32 = 0x0091;
pub const WM_UAHDRAWMENUITEM: u32 = 0x0092;

const ODS_SELECTED: u32 = 0x0001;
const ODS_HOTLIGHT: u32 = 0x0040;
const ODS_INACTIVE: u32 = 0x0080;
const ODS_NOACCEL: u32 = 0x0100;
const ODS_COMBOBOXEDIT: u32 = 0x1000;

#[derive(Clone, Copy)]
pub enum StatusIconKind {
    Case,
    Whole,
    WholeName,
    Path,
    Regex,
    Pinyin,
    Hybrid,
    InRam,
    RamGauge,
}

#[inline]
fn unpack_rgb(c: u32) -> (u8, u8, u8) {
    ((c & 0xFF) as u8, ((c >> 8) & 0xFF) as u8, ((c >> 16) & 0xFF) as u8)
}

/// Top-down 32-bit BGRA DIB canvas with software SDF/supersampled anti-aliasing and GDI ClearType text support.
struct Canvas {
    mem_dc: HDC,
    hbmp: HBITMAP,
    old_bmp: HGDIOBJ,
    pixels: *mut u8,
    w: i32,
    h: i32,
}

impl Canvas {
    unsafe fn new(ref_dc: HDC, w: i32, h: i32) -> Option<Self> {
        if w <= 0 || h <= 0 {
            return None;
        }
        let mem_dc = CreateCompatibleDC(ref_dc);
        if mem_dc.is_null() {
            return None;
        }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut bits: *mut std::ffi::c_void = null_mut();
        let hbmp = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if hbmp.is_null() || bits.is_null() {
            if !hbmp.is_null() {
                DeleteObject(hbmp as _);
            }
            DeleteDC(mem_dc);
            return None;
        }
        let old_bmp = SelectObject(mem_dc, hbmp as _);
        Some(Self {
            mem_dc,
            hbmp,
            old_bmp,
            pixels: bits as *mut u8,
            w,
            h,
        })
    }

    /// Create an off-screen DIB initialized with a live rectangular copy of `src_dc`
    /// so translucent vector UI blends smoothly over existing painted pixels.
    unsafe fn new_capturing(src_dc: HDC, sx: i32, sy: i32, w: i32, h: i32) -> Option<Self> {
        let cv = Self::new(src_dc, w, h)?;
        BitBlt(cv.mem_dc, 0, 0, w, h, src_dc, sx, sy, SRCCOPY);
        let _ = GdiFlush();
        Some(cv)
    }

    fn fill_solid(&mut self, color: u32) {
        unsafe {
            let _ = GdiFlush();
        }
        let (r, g, b) = unpack_rgb(color);
        let len = (self.w as usize) * (self.h as usize);
        let slice = unsafe { std::slice::from_raw_parts_mut(self.pixels, len * 4) };
        for px in slice.chunks_exact_mut(4) {
            px[0] = b;
            px[1] = g;
            px[2] = r;
            px[3] = 255;
        }
    }

    #[inline]
    fn blend_px(&mut self, x: i32, y: i32, r: u8, g: u8, b: u8, alpha: f32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || alpha <= 0.002 {
            return;
        }
        let a = alpha.clamp(0.0, 1.0);
        let off = ((y as usize) * (self.w as usize) + (x as usize)) * 4;
        unsafe {
            let p = self.pixels.add(off);
            let inv = 1.0 - a;
            *p = ((*p as f32) * inv + (b as f32) * a + 0.5) as u8;
            *p.add(1) = ((*p.add(1) as f32) * inv + (g as f32) * a + 0.5) as u8;
            *p.add(2) = ((*p.add(2) as f32) * inv + (r as f32) * a + 0.5) as u8;
            *p.add(3) = 255;
        }
    }

    fn fill_rect_alpha(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: u32, alpha: f32) {
        unsafe {
            let _ = GdiFlush();
        }
        let (r, g, b) = unpack_rgb(color);
        let sx = x0.max(0);
        let sy = y0.max(0);
        let ex = x1.min(self.w);
        let ey = y1.min(self.h);
        if sx >= ex || sy >= ey {
            return;
        }
        if alpha >= 0.998 {
            for y in sy..ey {
                for x in sx..ex {
                    let off = ((y as usize) * (self.w as usize) + (x as usize)) * 4;
                    unsafe {
                        let p = self.pixels.add(off);
                        *p = b;
                        *p.add(1) = g;
                        *p.add(2) = r;
                        *p.add(3) = 255;
                    }
                }
            }
        } else {
            for y in sy..ey {
                for x in sx..ex {
                    self.blend_px(x, y, r, g, b, alpha);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_round_rect_aa(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        radius: f32,
        color: u32,
        alpha: f32,
    ) {
        unsafe {
            let _ = GdiFlush();
        }
        let (r, g, b) = unpack_rgb(color);
        let hw = ((x1 - x0) * 0.5).max(0.0);
        let hh = ((y1 - y0) * 0.5).max(0.0);
        let rad = radius.min(hw).min(hh).max(0.0);
        let cx = (x0 + x1) * 0.5;
        let cy = (y0 + y1) * 0.5;
        let ix0 = (x0.floor() as i32 - 1).max(0);
        let iy0 = (y0.floor() as i32 - 1).max(0);
        let ix1 = (x1.ceil() as i32 + 1).min(self.w);
        let iy1 = (y1.ceil() as i32 + 1).min(self.h);

        for py in iy0..iy1 {
            let dy = (py as f32 + 0.5 - cy).abs() - (hh - rad);
            for px in ix0..ix1 {
                let dx = (px as f32 + 0.5 - cx).abs() - (hw - rad);
                let qx = dx.max(0.0);
                let qy = dy.max(0.0);
                let dist = (qx * qx + qy * qy).sqrt() + dx.max(dy).min(0.0) - rad;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.002 {
                    self.blend_px(px, py, r, g, b, alpha * cov);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_round_rect_gradient_v_aa(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        radius: f32,
        top_col: u32,
        bot_col: u32,
        alpha: f32,
    ) {
        unsafe {
            let _ = GdiFlush();
        }
        let (r0, g0, b0) = unpack_rgb(top_col);
        let (r1, g1, b1) = unpack_rgb(bot_col);
        let hw = ((x1 - x0) * 0.5).max(0.0);
        let hh = ((y1 - y0) * 0.5).max(0.0);
        let rad = radius.min(hw).min(hh).max(0.0);
        let cx = (x0 + x1) * 0.5;
        let cy = (y0 + y1) * 0.5;
        let span_y = (y1 - y0).max(1.0);
        let ix0 = (x0.floor() as i32 - 1).max(0);
        let iy0 = (y0.floor() as i32 - 1).max(0);
        let ix1 = (x1.ceil() as i32 + 1).min(self.w);
        let iy1 = (y1.ceil() as i32 + 1).min(self.h);

        for py in iy0..iy1 {
            let t = ((py as f32 + 0.5 - y0) / span_y).clamp(0.0, 1.0);
            let r = (r0 as f32 + (r1 as f32 - r0 as f32) * t).round().clamp(0.0, 255.0) as u8;
            let g = (g0 as f32 + (g1 as f32 - g0 as f32) * t).round().clamp(0.0, 255.0) as u8;
            let b = (b0 as f32 + (b1 as f32 - b0 as f32) * t).round().clamp(0.0, 255.0) as u8;
            let dy = (py as f32 + 0.5 - cy).abs() - (hh - rad);
            for px in ix0..ix1 {
                let dx = (px as f32 + 0.5 - cx).abs() - (hw - rad);
                let qx = dx.max(0.0);
                let qy = dy.max(0.0);
                let dist = (qx * qx + qy * qy).sqrt() + dx.max(dy).min(0.0) - rad;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.002 {
                    self.blend_px(px, py, r, g, b, alpha * cov);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn stroke_round_rect_aa(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        radius: f32,
        stroke_w: f32,
        color: u32,
        alpha: f32,
    ) {
        unsafe {
            let _ = GdiFlush();
        }
        let (r, g, b) = unpack_rgb(color);
        let hw = ((x1 - x0) * 0.5).max(0.0);
        let hh = ((y1 - y0) * 0.5).max(0.0);
        let rad = radius.min(hw).min(hh).max(0.0);
        let cx = (x0 + x1) * 0.5;
        let cy = (y0 + y1) * 0.5;
        let half_s = stroke_w * 0.5;
        let pad = half_s.ceil() as i32 + 2;
        let ix0 = (x0.floor() as i32 - pad).max(0);
        let iy0 = (y0.floor() as i32 - pad).max(0);
        let ix1 = (x1.ceil() as i32 + pad).min(self.w);
        let iy1 = (y1.ceil() as i32 + pad).min(self.h);

        for py in iy0..iy1 {
            let dy = (py as f32 + 0.5 - cy).abs() - (hh - rad);
            for px in ix0..ix1 {
                let dx = (px as f32 + 0.5 - cx).abs() - (hw - rad);
                let qx = dx.max(0.0);
                let qy = dy.max(0.0);
                let dist = (qx * qx + qy * qy).sqrt() + dx.max(dy).min(0.0) - rad;
                let cov = (half_s + 0.5 - dist.abs()).clamp(0.0, 1.0);
                if cov > 0.002 {
                    self.blend_px(px, py, r, g, b, alpha * cov);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn stroke_line_aa(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        stroke_w: f32,
        color: u32,
        alpha: f32,
    ) {
        unsafe {
            let _ = GdiFlush();
        }
        let (r, g, b) = unpack_rgb(color);
        let vx = x1 - x0;
        let vy = y1 - y0;
        let len_sq = vx * vx + vy * vy;
        let half_s = stroke_w * 0.5;
        let pad = half_s.ceil() as i32 + 2;
        let ix0 = (x0.min(x1).floor() as i32 - pad).max(0);
        let iy0 = (y0.min(y1).floor() as i32 - pad).max(0);
        let ix1 = (x0.max(x1).ceil() as i32 + pad).min(self.w);
        let iy1 = (y0.max(y1).ceil() as i32 + pad).min(self.h);

        for py in iy0..iy1 {
            let fy = py as f32 + 0.5;
            for px in ix0..ix1 {
                let fx = px as f32 + 0.5;
                let dist = if len_sq <= 1e-6 {
                    ((fx - x0).powi(2) + (fy - y0).powi(2)).sqrt()
                } else {
                    let t = (((fx - x0) * vx + (fy - y0) * vy) / len_sq).clamp(0.0, 1.0);
                    let dx = fx - (x0 + t * vx);
                    let dy = fy - (y0 + t * vy);
                    (dx * dx + dy * dy).sqrt()
                };
                let cov = (half_s + 0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.002 {
                    self.blend_px(px, py, r, g, b, alpha * cov);
                }
            }
        }
    }

    fn stroke_polyline_aa(
        &mut self,
        pts: &[(f32, f32)],
        closed: bool,
        stroke_w: f32,
        color: u32,
        alpha: f32,
    ) {
        if pts.len() < 2 {
            return;
        }
        let (r, g, b) = unpack_rgb(color);
        let half_s = stroke_w * 0.5;
        let mut min_x = pts[0].0;
        let mut max_x = pts[0].0;
        let mut min_y = pts[0].1;
        let mut max_y = pts[0].1;
        for &(x, y) in pts.iter().skip(1) {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
        let pad = half_s.ceil() as i32 + 2;
        let ix0 = (min_x.floor() as i32 - pad).max(0);
        let iy0 = (min_y.floor() as i32 - pad).max(0);
        let ix1 = (max_x.ceil() as i32 + pad).min(self.w);
        let iy1 = (max_y.ceil() as i32 + pad).min(self.h);

        let seg_count = if closed { pts.len() } else { pts.len() - 1 };
        for py in iy0..iy1 {
            let fy = py as f32 + 0.5;
            for px in ix0..ix1 {
                let fx = px as f32 + 0.5;
                let mut min_d = f32::MAX;
                for i in 0..seg_count {
                    let (ax, ay) = pts[i];
                    let (bx, by) = pts[(i + 1) % pts.len()];
                    let vx = bx - ax;
                    let vy = by - ay;
                    let len_sq = vx * vx + vy * vy;
                    let d = if len_sq <= 1e-6 {
                        ((fx - ax).powi(2) + (fy - ay).powi(2)).sqrt()
                    } else {
                        let t = (((fx - ax) * vx + (fy - ay) * vy) / len_sq).clamp(0.0, 1.0);
                        let dx = fx - (ax + t * vx);
                        let dy = fy - (ay + t * vy);
                        (dx * dx + dy * dy).sqrt()
                    };
                    if d < min_d {
                        min_d = d;
                    }
                }
                let cov = (half_s + 0.5 - min_d).clamp(0.0, 1.0);
                if cov > 0.002 {
                    self.blend_px(px, py, r, g, b, alpha * cov);
                }
            }
        }
    }

    fn fill_circle_aa(&mut self, cx: f32, cy: f32, rad: f32, color: u32, alpha: f32) {
        unsafe {
            let _ = GdiFlush();
        }
        let (r, g, b) = unpack_rgb(color);
        let ix0 = ((cx - rad).floor() as i32 - 1).max(0);
        let iy0 = ((cy - rad).floor() as i32 - 1).max(0);
        let ix1 = ((cx + rad).ceil() as i32 + 1).min(self.w);
        let iy1 = ((cy + rad).ceil() as i32 + 1).min(self.h);

        for py in iy0..iy1 {
            let dy = py as f32 + 0.5 - cy;
            for px in ix0..ix1 {
                let dx = px as f32 + 0.5 - cx;
                let dist = (dx * dx + dy * dy).sqrt() - rad;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.002 {
                    self.blend_px(px, py, r, g, b, alpha * cov);
                }
            }
        }
    }

    fn stroke_circle_aa(
        &mut self,
        cx: f32,
        cy: f32,
        rad: f32,
        stroke_w: f32,
        color: u32,
        alpha: f32,
    ) {
        unsafe {
            let _ = GdiFlush();
        }
        let (r, g, b) = unpack_rgb(color);
        let half_s = stroke_w * 0.5;
        let pad = half_s.ceil() as i32 + 2;
        let ix0 = ((cx - rad).floor() as i32 - pad).max(0);
        let iy0 = ((cy - rad).floor() as i32 - pad).max(0);
        let ix1 = ((cx + rad).ceil() as i32 + pad).min(self.w);
        let iy1 = ((cy + rad).ceil() as i32 + pad).min(self.h);

        for py in iy0..iy1 {
            let dy = py as f32 + 0.5 - cy;
            for px in ix0..ix1 {
                let dx = px as f32 + 0.5 - cx;
                let dist = ((dx * dx + dy * dy).sqrt() - rad).abs();
                let cov = (half_s + 0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.002 {
                    self.blend_px(px, py, r, g, b, alpha * cov);
                }
            }
        }
    }

    fn fill_poly_aa(&mut self, pts: &[(f32, f32)], color: u32, alpha: f32) {
        if pts.len() < 3 {
            return;
        }
        unsafe {
            let _ = GdiFlush();
        }
        let (r, g, b) = unpack_rgb(color);
        let mut min_x = pts[0].0;
        let mut max_x = pts[0].0;
        let mut min_y = pts[0].1;
        let mut max_y = pts[0].1;
        for &(x, y) in pts.iter().skip(1) {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
        let ix0 = (min_x.floor() as i32 - 1).max(0);
        let iy0 = (min_y.floor() as i32 - 1).max(0);
        let ix1 = (max_x.ceil() as i32 + 1).min(self.w);
        let iy1 = (max_y.ceil() as i32 + 1).min(self.h);

        const SUB: [f32; 4] = [0.125, 0.375, 0.625, 0.875];
        for py in iy0..iy1 {
            for px in ix0..ix1 {
                let mut inside = 0u32;
                for &sy in &SUB {
                    let y = py as f32 + sy;
                    for &sx in &SUB {
                        let x = px as f32 + sx;
                        let mut hit = false;
                        let mut j = pts.len() - 1;
                        for i in 0..pts.len() {
                            let (xi, yi) = pts[i];
                            let (xj, yj) = pts[j];
                            if ((yi > y) != (yj > y))
                                && (x < (xj - xi) * (y - yi) / (yj - yi) + xi)
                            {
                                hit = !hit;
                            }
                            j = i;
                        }
                        if hit {
                            inside += 1;
                        }
                    }
                }
                if inside > 0 {
                    let cov = inside as f32 / 16.0;
                    self.blend_px(px, py, r, g, b, alpha * cov);
                }
            }
        }
    }

    unsafe fn blit_to(&self, dst: HDC, dx: i32, dy: i32) {
        let _ = BitBlt(dst, dx, dy, self.w, self.h, self.mem_dc, 0, 0, SRCCOPY);
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_dc.is_null() {
                if !self.old_bmp.is_null() {
                    SelectObject(self.mem_dc, self.old_bmp);
                }
                if !self.hbmp.is_null() {
                    DeleteObject(self.hbmp as _);
                }
                DeleteDC(self.mem_dc);
            }
        }
    }
}

pub unsafe fn draw_rotate_icon(hdc: HDC, rc: &RECT, clockwise: bool, color: u32, dpi: u32) {
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 2 || h <= 2 {
        return;
    }
    let Some(mut cv) = Canvas::new_capturing(hdc, rc.left, rc.top, w, h) else {
        return;
    };
    let sc = (dpi as f32 / 96.0).clamp(0.85, 2.5);
    let wf = w as f32;
    let cx = wf * 0.5;
    let cy = h as f32 * 0.5;
    let r = (w.min(h) as f32 * 0.28).max(3.5);
    let sw = (1.55 * sc).max(1.35);

    // Build clockwise ~288° circular arc (3:30 -> 6:00 -> 9:00 -> 12:00 -> 1:15)
    let start_a = 0.12_f32 * std::f32::consts::PI;
    let end_a = 1.72_f32 * std::f32::consts::PI;
    const SEGS: usize = 24;
    let mut arc_pts = Vec::with_capacity(SEGS + 1);
    for i in 0..=SEGS {
        let a = start_a + (end_a - start_a) * (i as f32 / SEGS as f32);
        let x = cx + r * a.cos();
        let y = cy + r * a.sin();
        arc_pts.push((if clockwise { x } else { wf - x }, y));
    }
    cv.stroke_polyline_aa(&arc_pts, false, sw, color, 1.0);

    // Tangent arrowhead at arc end pointing along sweep direction
    let ex = cx + r * end_a.cos();
    let ey = cy + r * end_a.sin();
    let tx = -end_a.sin();
    let ty = end_a.cos();
    let nx = -ty;
    let ny = tx;
    let head_len = (4.6 * sc).max(3.6);
    let head_hw = (3.1 * sc).max(2.4);
    let mut tri = [
        (ex + tx * head_len * 0.72, ey + ty * head_len * 0.72),
        (
            ex - tx * head_len * 0.42 + nx * head_hw,
            ey - ty * head_len * 0.42 + ny * head_hw,
        ),
        (
            ex - tx * head_len * 0.42 - nx * head_hw,
            ey - ty * head_len * 0.42 - ny * head_hw,
        ),
    ];
    if !clockwise {
        for p in &mut tri {
            p.0 = wf - p.0;
        }
    }
    cv.fill_poly_aa(&tri, color, 1.0);
    cv.blit_to(hdc, rc.left, rc.top);
}

pub fn filter_accent_color(idx: usize, dark: bool) -> u32 {
    if dark {
        match idx {
            1 => rgb(245, 158, 11),  // Folder - amber
            2 => rgb(96, 165, 250),  // File - blue
            3 => rgb(167, 139, 250), // Audio - violet
            4 => rgb(251, 146, 60),  // Compressed - orange
            5 => rgb(56, 189, 248),  // Document - sky
            6 => rgb(52, 211, 153),  // Executable - emerald
            7 => rgb(244, 114, 182), // Image - pink
            8 => rgb(248, 113, 113), // Video - coral
            9 => rgb(45, 212, 191),  // Code/EDA - teal
            10 => rgb(129, 140, 248), // Application (APP) - indigo
            _ => rgb(156, 163, 175), // All - gray
        }
    } else {
        match idx {
            1 => rgb(217, 119, 6),
            2 => rgb(37, 99, 235),
            3 => rgb(124, 58, 237),
            4 => rgb(234, 88, 12),
            5 => rgb(2, 132, 199),
            6 => rgb(5, 150, 105),
            7 => rgb(219, 39, 119),
            8 => rgb(220, 38, 38),
            9 => rgb(13, 148, 136),
            10 => rgb(79, 70, 229),
            _ => rgb(100, 116, 139),
        }
    }
}

/// Draws SVG-exact anti-aliased filter micro-icon mapped from viewBox `0..14` onto `x0..x0+sz, y0..y0+sz`.
fn draw_filter_icon_aa(cv: &mut Canvas, x0: f32, y0: f32, sz: f32, idx: usize, color: u32) {
    let s = sz / 14.0;
    let p = |vx: f32, vy: f32| -> (f32, f32) { (x0 + vx * s, y0 + vy * s) };

    match idx {
        0 => {
            // All: 2x2 rounded grid; bottom-right filled 35%
            let sw = (1.3 * s).max(1.0);
            let r = 1.0 * s;
            let (ax, ay) = p(1.8, 1.8);
            let (bx, by) = p(6.2, 6.2);
            cv.stroke_round_rect_aa(ax, ay, bx, by, r, sw, color, 1.0);
            let (ax, ay) = p(7.8, 1.8);
            let (bx, by) = p(12.2, 6.2);
            cv.stroke_round_rect_aa(ax, ay, bx, by, r, sw, color, 1.0);
            let (ax, ay) = p(1.8, 7.8);
            let (bx, by) = p(6.2, 12.2);
            cv.stroke_round_rect_aa(ax, ay, bx, by, r, sw, color, 1.0);
            let (ax, ay) = p(7.8, 7.8);
            let (bx, by) = p(12.2, 12.2);
            cv.fill_round_rect_aa(ax, ay, bx, by, r, color, 0.35);
            cv.stroke_round_rect_aa(ax, ay, bx, by, r, sw, color, 1.0);
        }
        1 => {
            // Folder: fill 24% + outline
            let pts = [
                p(1.5, 2.8),
                p(5.5, 2.8),
                p(6.7, 4.0),
                p(12.5, 4.0),
                p(12.5, 11.3),
                p(1.5, 11.3),
            ];
            cv.fill_poly_aa(&pts, color, 0.24);
            cv.stroke_polyline_aa(&pts, true, (1.25 * s).max(1.0), color, 1.0);
        }
        2 => {
            // File: page + folded corner
            let pts = [p(3.0, 1.8), p(8.3, 1.8), p(11.2, 4.7), p(11.2, 12.2), p(3.0, 12.2)];
            let sw = (1.25 * s).max(1.0);
            cv.stroke_polyline_aa(&pts, true, sw, color, 1.0);
            let fold = [p(8.1, 1.8), p(8.1, 4.9), p(11.2, 4.9)];
            cv.stroke_polyline_aa(&fold, false, (1.15 * s).max(1.0), color, 1.0);
        }
        3 => {
            // Audio: beamed eighth notes
            let beam = [p(5.5, 10.4), p(5.5, 3.1), p(11.2, 2.0), p(11.2, 9.2)];
            cv.stroke_polyline_aa(&beam, false, (1.3 * s).max(1.0), color, 1.0);
            let (cx1, cy1) = p(4.0, 10.5);
            let (cx2, cy2) = p(9.7, 9.3);
            cv.fill_circle_aa(cx1, cy1, 1.75 * s, color, 1.0);
            cv.fill_circle_aa(cx2, cy2, 1.75 * s, color, 1.0);
        }
        4 => {
            // Compressed: box 18% fill + zipper dashes + clasp
            let (ax, ay) = p(2.0, 2.0);
            let (bx, by) = p(12.0, 12.0);
            cv.fill_round_rect_aa(ax, ay, bx, by, 1.5 * s, color, 0.18);
            cv.stroke_round_rect_aa(ax, ay, bx, by, 1.5 * s, (1.25 * s).max(1.0), color, 1.0);
            for (y_a, y_b) in [(2.4, 3.8), (4.8, 6.2), (7.0, 8.0)] {
                let (lx0, ly0) = p(7.0, y_a);
                let (lx1, ly1) = p(7.0, y_b);
                cv.stroke_line_aa(lx0, ly0, lx1, ly1, (1.25 * s).max(1.0), color, 1.0);
            }
            let (cx0, cy0) = p(5.4, 7.8);
            let (cx1, cy1) = p(8.6, 10.2);
            cv.fill_round_rect_aa(cx0, cy0, cx1, cy1, 0.6 * s, color, 1.0);
        }
        5 => {
            // Document: outline + 3 lines
            let (ax, ay) = p(2.4, 1.8);
            let (bx, by) = p(11.6, 12.2);
            cv.stroke_round_rect_aa(ax, ay, bx, by, 1.2 * s, (1.25 * s).max(1.0), color, 1.0);
            let lsw = (1.2 * s).max(1.0);
            for (y, x_end) in [(4.8, 9.4), (7.1, 9.4), (9.4, 7.6)] {
                let (lx0, ly0) = p(4.6, y);
                let (lx1, ly1) = p(x_end, y);
                cv.stroke_line_aa(lx0, ly0, lx1, ly1, lsw, color, 1.0);
            }
        }
        6 => {
            // Executable: app window + >_
            let (ax, ay) = p(1.6, 2.4);
            let (bx, by) = p(12.4, 11.6);
            cv.stroke_round_rect_aa(ax, ay, bx, by, 1.4 * s, (1.25 * s).max(1.0), color, 1.0);
            let sw = (1.25 * s).max(1.0);
            cv.stroke_polyline_aa(&[p(3.8, 5.6), p(5.8, 7.1), p(3.8, 8.6)], false, sw, color, 1.0);
            let (lx0, ly0) = p(6.8, 8.8);
            let (lx1, ly1) = p(9.6, 8.8);
            cv.stroke_line_aa(lx0, ly0, lx1, ly1, sw, color, 1.0);
        }
        7 => {
            // Image: frame + sun + mountain
            let (ax, ay) = p(1.8, 2.2);
            let (bx, by) = p(12.2, 11.8);
            cv.stroke_round_rect_aa(ax, ay, bx, by, 1.3 * s, (1.25 * s).max(1.0), color, 1.0);
            let (sx, sy) = p(4.8, 5.2);
            cv.fill_circle_aa(sx, sy, 1.1 * s, color, 1.0);
            let mt = [p(2.6, 10.6), p(5.6, 7.4), p(7.7, 9.4), p(9.5, 7.7), p(11.5, 10.6)];
            cv.stroke_polyline_aa(&mt, false, (1.2 * s).max(1.0), color, 1.0);
        }
        8 => {
            // Video: frame + play triangle
            let (ax, ay) = p(1.6, 2.5);
            let (bx, by) = p(12.4, 11.5);
            cv.stroke_round_rect_aa(ax, ay, bx, by, 1.4 * s, (1.25 * s).max(1.0), color, 1.0);
            cv.fill_poly_aa(&[p(5.7, 4.9), p(9.6, 7.0), p(5.7, 9.1)], color, 1.0);
        }
        9 => {
            // Code / EDA: </>
            let sw = (1.3 * s).max(1.0);
            cv.stroke_polyline_aa(&[p(4.6, 4.1), p(1.8, 7.0), p(4.6, 9.9)], false, sw, color, 1.0);
            cv.stroke_polyline_aa(&[p(9.4, 4.1), p(12.2, 7.0), p(9.4, 9.9)], false, sw, color, 1.0);
            let (lx0, ly0) = p(7.9, 3.1);
            let (lx1, ly1) = p(6.1, 10.9);
            cv.stroke_line_aa(lx0, ly0, lx1, ly1, sw, color, 1.0);
        }
        _ => {
            // Application (APP): 4-tile launcher badge (3 filled rounded tiles + top-right accent diamond)
            let r = 1.0 * s;
            let (ax, ay) = p(1.8, 1.8);
            let (bx, by) = p(6.2, 6.2);
            cv.fill_round_rect_aa(ax, ay, bx, by, r, color, 0.85);
            let (ax, ay) = p(1.8, 7.8);
            let (bx, by) = p(6.2, 12.2);
            cv.fill_round_rect_aa(ax, ay, bx, by, r, color, 0.55);
            let (ax, ay) = p(7.8, 7.8);
            let (bx, by) = p(12.2, 12.2);
            cv.fill_round_rect_aa(ax, ay, bx, by, r, color, 0.85);
            let diamond = [p(10.0, 1.2), p(12.8, 4.0), p(10.0, 6.8), p(7.2, 4.0)];
            cv.fill_poly_aa(&diamond, color, 1.0);
        }
    }
}

/// Draws SVG-exact non-text status icons mapped from viewBox `0..14` centered at `(cx, cy)`.
fn draw_status_vector_aa(
    cv: &mut Canvas,
    cx: f32,
    cy: f32,
    sz: f32,
    kind: StatusIconKind,
    color: u32,
) {
    let x0 = cx - sz * 0.5;
    let y0 = cy - sz * 0.5;
    let s = sz / 14.0;
    let p = |vx: f32, vy: f32| -> (f32, f32) { (x0 + vx * s, y0 + vy * s) };

    match kind {
        StatusIconKind::Case => {}
        StatusIconKind::Whole => {
            // └─┘ bracket below 'ab'
            let sw = (1.25 * s).max(1.0);
            let br = [p(1.4, 10.2), p(1.4, 12.8), p(12.6, 12.8), p(12.6, 10.2)];
            cv.stroke_polyline_aa(&br, false, sw, color, 1.0);
        }
        StatusIconKind::WholeName => {
            // Tall enclosing square brackets '[' and ']' framing centered 'ab' (Full Name / whole2)
            let sw = (1.35 * s).max(1.1);
            let lb = [p(0.8, 1.8), p(-1.5, 1.8), p(-1.5, 12.2), p(0.8, 12.2)];
            let rb = [p(13.2, 1.8), p(15.5, 1.8), p(15.5, 12.2), p(13.2, 12.2)];
            cv.stroke_polyline_aa(&lb, false, sw, color, 1.0);
            cv.stroke_polyline_aa(&rb, false, sw, color, 1.0);
        }
        StatusIconKind::Path => {
            let pts = [
                p(1.5, 2.7),
                p(5.3, 2.7),
                p(6.5, 3.9),
                p(12.5, 3.9),
                p(12.5, 11.4),
                p(1.5, 11.4),
            ];
            cv.stroke_polyline_aa(&pts, true, (1.25 * s).max(1.0), color, 1.0);
            let (lx0, ly0) = p(5.4, 9.7);
            let (lx1, ly1) = p(8.6, 5.4);
            cv.stroke_line_aa(lx0, ly0, lx1, ly1, (1.45 * s).max(1.0), color, 1.0);
        }
        StatusIconKind::Regex => {
            let (dx, dy) = p(3.1, 10.2);
            cv.fill_circle_aa(dx, dy, 1.55 * s, color, 1.0);
            let sw = (1.4 * s).max(1.0);
            for ((ax, ay), (bx, by)) in [
                ((9.1, 2.2), (9.1, 8.9)),
                ((6.2, 3.85), (12.0, 7.25)),
                ((12.0, 3.85), (6.2, 7.25)),
            ] {
                let (x_a, y_a) = p(ax, ay);
                let (x_b, y_b) = p(bx, by);
                cv.stroke_line_aa(x_a, y_a, x_b, y_b, sw, color, 1.0);
            }
        }
        StatusIconKind::Pinyin => {
            let (ax, ay) = p(-0.4, -0.4);
            let (bx, by) = p(14.4, 14.4);
            cv.stroke_round_rect_aa(ax, ay, bx, by, 2.5 * s, (1.15 * s).max(1.0), color, 1.0);
        }
        StatusIconKind::Hybrid => {
            // Bottom disk drive tray + LED + top RAM chip with 3 pins
            let sw = (1.15 * s).max(1.0);
            let (tx0, ty0) = p(1.5, 7.3);
            let (tx1, ty1) = p(12.5, 12.1);
            cv.stroke_round_rect_aa(tx0, ty0, tx1, ty1, 1.1 * s, sw, color, 1.0);
            let (lx, ly) = p(10.2, 9.7);
            cv.fill_circle_aa(lx, ly, 0.85 * s, color, 1.0);
            let (sx0, sy0) = p(3.2, 9.7);
            let (sx1, sy1) = p(6.6, 9.7);
            cv.stroke_line_aa(sx0, sy0, sx1, sy1, sw, color, 1.0);

            let (cx0, cy0) = p(3.5, 2.0);
            let (cx1, cy1) = p(10.5, 6.1);
            cv.fill_round_rect_aa(cx0, cy0, cx1, cy1, 0.8 * s, color, 0.22);
            cv.stroke_round_rect_aa(cx0, cy0, cx1, cy1, 0.8 * s, sw, color, 1.0);
            for px_v in [5.2, 7.0, 8.8] {
                let (px0, py0) = p(px_v, 0.9);
                let (px1, py1) = p(px_v, 2.0);
                cv.stroke_line_aa(px0, py0, px1, py1, (1.05 * s).max(1.0), color, 1.0);
            }
        }
        StatusIconKind::InRam => {
            let sw = (1.2 * s).max(1.0);
            let (cx0, cy0) = p(2.8, 2.8);
            let (cx1, cy1) = p(11.2, 11.2);
            cv.fill_round_rect_aa(cx0, cy0, cx1, cy1, 1.2 * s, color, 0.20);
            cv.stroke_round_rect_aa(cx0, cy0, cx1, cy1, 1.2 * s, sw, color, 1.0);
            let bolt = [
                p(7.6, 4.2),
                p(5.3, 7.1),
                p(7.0, 7.1),
                p(6.4, 9.8),
                p(8.7, 6.9),
                p(7.0, 6.9),
            ];
            cv.fill_poly_aa(&bolt, color, 1.0);
            let psw = (1.05 * s).max(1.0);
            for pos in [5.0, 9.0] {
                for (a, b) in [((pos, 1.1), (pos, 2.8)), ((pos, 11.2), (pos, 12.9)), ((1.1, pos), (2.8, pos)), ((11.2, pos), (12.9, pos))] {
                    let (lx0, ly0) = p(a.0, a.1);
                    let (lx1, ly1) = p(b.0, b.1);
                    cv.stroke_line_aa(lx0, ly0, lx1, ly1, psw, color, 1.0);
                }
            }
        }
        StatusIconKind::RamGauge => {
            let base_y = 11.5;
            let (bx0, by0) = p(1.4, base_y);
            let (bx1, by1) = p(12.6, base_y);
            cv.stroke_line_aa(bx0, by0, bx1, by1, (1.15 * s).max(1.0), color, 1.0);
            for (vx, vy, alpha) in [(2.2, 6.4, 1.0), (5.7, 2.6, 1.0), (9.2, 4.6, 0.45)] {
                let (r0x, r0y) = p(vx, vy);
                let (r1x, r1y) = p(vx + 2.3, base_y);
                cv.fill_round_rect_aa(r0x, r0y, r1x, r1y, 0.4 * s, color, alpha);
            }
        }
    }
}

pub struct StatusDrawContext<'a> {
    pub dark: bool,
    pub style: StatusBarStyle,
    pub dpi: u32,
    pub font: HFONT,
    pub font_bold: HFONT,
    pub font_micro_bold: HFONT,
    pub font_pinyin: HFONT,
    pub app_icon: HICON,
    pub left_text: &'a str,
    pub sync_phase: SyncPhase,
    pub sync_label: &'a str,
    pub ram_text: &'a str,
    pub match_case: bool,
    pub whole_mode: WholeMatchMode,
    pub match_path: bool,
    pub regex: bool,
    pub pinyin: bool,
    pub filter_idx: usize,
    pub filter_name: &'a str,
    pub mode: StorageMode,
    pub hot_part: Option<usize>,
    pub show_grip: bool,
}

pub fn status_bar_height(dpi: u32) -> i32 {
    scale(23, dpi)
}

pub fn status_grip_width(dpi: u32) -> i32 {
    scale(14, dpi)
}

pub fn status_part_rects(w: i32, h: i32, dpi: u32) -> [RECT; 10] {
    let p_icon = scale(30, dpi);
    let p_filter = scale(104, dpi);
    let p_mode = scale(78, dpi);
    let p_sync = scale(70, dpi);
    let p_ram = scale(104, dpi);
    let right_sum = p_icon * 5 + p_filter + p_mode + p_sync + p_ram;
    let p0 = (w - right_sum).max(scale(80, dpi)).min(w);

    let x1 = (p0 + p_icon).min(w);
    let x2 = (x1 + p_icon).min(w);
    let x3 = (x2 + p_icon).min(w);
    let x4 = (x3 + p_icon).min(w);
    let x5 = (x4 + p_icon).min(w);
    let x6 = (x5 + p_filter).min(w);
    let x7 = (x6 + p_mode).min(w);
    let x8 = (x7 + p_sync).min(w);
    let edges = [0, p0, x1, x2, x3, x4, x5, x6, x7, x8, w];

    std::array::from_fn(|i| RECT {
        left: edges[i],
        top: 0,
        right: edges[i + 1],
        bottom: h,
    })
}

fn active_pill_colors(
    style: StatusBarStyle,
    dark: bool,
    custom_accent: Option<u32>,
) -> (u32, f32, u32, f32, u32, u32, Option<u32>) {
    // Returns: (fill, fill_alpha, border, border_alpha, text_col, icon_col, bottom_indicator_color)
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
                (
                    rgb(43, 49, 60),
                    1.0,
                    rgb(255, 255, 255),
                    0.16,
                    rgb(243, 244, 246),
                    ind,
                    Some(ind),
                )
            } else {
                (
                    rgb(226, 232, 240),
                    1.0,
                    rgb(203, 213, 225),
                    1.0,
                    rgb(15, 23, 42),
                    ind,
                    Some(ind),
                )
            }
        }
        StatusBarStyle::Blue => {
            if let Some(acc) = custom_accent {
                if dark {
                    (rgb(251, 146, 60), 0.16, acc, 1.0, rgb(255, 247, 237), acc, None)
                } else {
                    (rgb(234, 88, 12), 0.12, acc, 1.0, rgb(124, 45, 18), acc, None)
                }
            } else if dark {
                (
                    rgb(27, 58, 97),
                    1.0,
                    rgb(59, 130, 246),
                    1.0,
                    rgb(239, 246, 255),
                    rgb(96, 165, 250),
                    None,
                )
            } else {
                (
                    rgb(219, 234, 254),
                    1.0,
                    rgb(59, 130, 246),
                    1.0,
                    rgb(30, 58, 138),
                    rgb(37, 99, 235),
                    None,
                )
            }
        }
        StatusBarStyle::Orange => {
            if let Some(acc) = custom_accent {
                if dark {
                    (rgb(251, 191, 36), 0.18, acc, 1.0, rgb(254, 243, 199), acc, None)
                } else {
                    (rgb(217, 119, 6), 0.14, acc, 1.0, rgb(146, 64, 14), acc, None)
                }
            } else if dark {
                (
                    rgb(72, 34, 9),
                    1.0,
                    rgb(249, 115, 22),
                    1.0,
                    rgb(255, 247, 237),
                    rgb(251, 146, 60),
                    None,
                )
            } else {
                (
                    rgb(255, 237, 213),
                    1.0,
                    rgb(234, 88, 12),
                    1.0,
                    rgb(154, 52, 18),
                    rgb(234, 88, 12),
                    None,
                )
            }
        }
    }
}

pub fn paint_status_bar(hdc: HDC, w: i32, h: i32, ctx: &StatusDrawContext<'_>) {
    if w <= 0 || h <= 0 {
        return;
    }
    let Some(mut cv) = (unsafe { Canvas::new(hdc, w, h) }) else {
        return;
    };

    let dark = ctx.dark;
    let dpi = ctx.dpi;
    let bar_bg = if dark { rgb(24, 27, 34) } else { rgb(243, 244, 246) };
    let divider = if dark { rgb(42, 48, 60) } else { rgb(226, 232, 240) };
    let fg_main = if dark { rgb(229, 231, 235) } else { rgb(30, 41, 59) };
    let fg_muted = if dark { rgb(142, 151, 166) } else { rgb(100, 116, 139) };
    let icon_muted = if dark { rgb(124, 133, 148) } else { rgb(100, 116, 139) };
    let hover_bg = if dark { rgb(255, 255, 255) } else { rgb(15, 23, 42) };
    let hover_alpha = if dark { 0.08 } else { 0.06 };
    let hover_border_alpha = if dark { 0.12 } else { 0.10 };

    cv.fill_solid(bar_bg);
    cv.fill_rect_alpha(0, 0, w, 1, divider, 1.0);

    let rects = status_part_rects(w, h, dpi);
    for r in rects.iter().skip(1) {
        if r.left > 0 && r.left < w {
            cv.fill_rect_alpha(r.left, 1, r.left + 1, h, divider, 1.0);
        }
    }

    let pad_y = scale(3, dpi);
    let pill_rad = (3.5 * dpi as f32 / 96.0).max(2.5);
    let ind_h = (2.0 * dpi as f32 / 96.0).max(2.0);
    let ind_shift = scale(1, dpi);

    // Track colors & shifts so GDI ClearType text draws cleanly after all buffer writes.
    let mut part_colors = [fg_muted; 10];
    let mut part_y_shift = [0i32; 10];

    // Parts 1..=5: icon toggle pills (Aa, ab / [ab], Path, Regex, Pinyin)
    let whole_accent = if ctx.whole_mode == WholeMatchMode::FullName {
        Some(if dark { rgb(251, 191, 36) } else { rgb(217, 119, 6) })
    } else {
        None
    };
    let whole_kind = if ctx.whole_mode == WholeMatchMode::FullName {
        StatusIconKind::WholeName
    } else {
        StatusIconKind::Whole
    };
    for (part, active, accent, kind) in [
        (1usize, ctx.match_case, None, StatusIconKind::Case),
        (2, ctx.whole_mode != WholeMatchMode::Off, whole_accent, whole_kind),
        (3, ctx.match_path, None, StatusIconKind::Path),
        (4, ctx.regex, None, StatusIconKind::Regex),
        (5, ctx.pinyin, None, StatusIconKind::Pinyin),
    ] {
        let rc = rects[part];
        if rc.right - rc.left < 8 {
            continue;
        }
        let px0 = (rc.left + scale(3, dpi)) as f32;
        let py0 = pad_y as f32;
        let px1 = (rc.right - scale(2, dpi)) as f32;
        let py1 = (h - pad_y) as f32;
        let hovered = ctx.hot_part == Some(part);

        let icon_col = if active {
            let (fill, fa, border, ba, tc, ic, ind) = active_pill_colors(ctx.style, dark, accent);
            cv.fill_round_rect_aa(px0, py0, px1, py1, pill_rad, fill, fa);
            cv.stroke_round_rect_aa(px0, py0, px1, py1, pill_rad, 1.0, border, ba);
            if let Some(ind_col) = ind {
                let inset = scale(4, dpi) as f32;
                cv.fill_round_rect_aa(
                    px0 + inset,
                    py1 - ind_h,
                    px1 - inset,
                    py1,
                    ind_h * 0.5,
                    ind_col,
                    1.0,
                );
                part_y_shift[part] = -ind_shift;
            }
            if accent.is_some() {
                tc
            } else {
                ic
            }
        } else {
            if hovered {
                cv.fill_round_rect_aa(px0, py0, px1, py1, pill_rad, hover_bg, hover_alpha);
                cv.stroke_round_rect_aa(px0, py0, px1, py1, pill_rad, 1.0, hover_bg, hover_border_alpha);
            }
            icon_muted
        };
        part_colors[part] = if accent.is_some() && active {
            if dark { rgb(254, 243, 199) } else { rgb(146, 64, 14) }
        } else {
            icon_col
        };
        let vec_col = if active {
            accent.unwrap_or(icon_col)
        } else {
            icon_col
        };
        let cx = (px0 + px1) * 0.5;
        let cy = (py0 + py1) * 0.5 + part_y_shift[part] as f32;
        let isz = scale(13, dpi) as f32;
        draw_status_vector_aa(&mut cv, cx, cy, isz, kind, vec_col);
    }

    // Part 6: Active Filter pill
    {
        let rc = rects[6];
        let active = ctx.filter_idx != 0;
        let px0 = (rc.left + scale(4, dpi)) as f32;
        let py0 = pad_y as f32;
        let px1 = (rc.right - scale(3, dpi)) as f32;
        let py1 = (h - pad_y) as f32;
        let acc = filter_accent_color(ctx.filter_idx, dark);
        let hovered = ctx.hot_part == Some(6);

        let (text_col, icon_col) = if active {
            let (fill, fa, border, ba, tc, ic, ind) =
                active_pill_colors(ctx.style, dark, Some(acc));
            cv.fill_round_rect_aa(px0, py0, px1, py1, pill_rad, fill, fa);
            cv.stroke_round_rect_aa(px0, py0, px1, py1, pill_rad, 1.0, border, ba);
            if let Some(ind_col) = ind {
                let inset = scale(5, dpi) as f32;
                cv.fill_round_rect_aa(
                    px0 + inset,
                    py1 - ind_h,
                    px1 - inset,
                    py1,
                    ind_h * 0.5,
                    ind_col,
                    1.0,
                );
                part_y_shift[6] = -ind_shift;
            }
            (tc, ic)
        } else {
            if hovered {
                cv.fill_round_rect_aa(px0, py0, px1, py1, pill_rad, hover_bg, hover_alpha);
                cv.stroke_round_rect_aa(px0, py0, px1, py1, pill_rad, 1.0, hover_bg, hover_border_alpha);
            }
            (fg_muted, icon_muted)
        };
        part_colors[6] = text_col;
        let isz = scale(12, dpi) as f32;
        let ix0 = px0 + scale(6, dpi) as f32;
        let iy0 = (py0 + py1) * 0.5 + part_y_shift[6] as f32 - isz * 0.5;
        draw_filter_icon_aa(&mut cv, ix0, iy0, isz, ctx.filter_idx, icon_col);
    }

    // Part 7: Storage Mode pill (Hybrid vs In-RAM)
    {
        let rc = rects[7];
        let is_ram = ctx.mode == StorageMode::InMemory;
        let px0 = (rc.left + scale(4, dpi)) as f32;
        let py0 = pad_y as f32;
        let px1 = (rc.right - scale(3, dpi)) as f32;
        let py1 = (h - pad_y) as f32;
        let hovered = ctx.hot_part == Some(7);

        let (text_col, icon_col) = if is_ram {
            let (fill, fa, border, ba, tc, ic, ind) = active_pill_colors(ctx.style, dark, None);
            cv.fill_round_rect_aa(px0, py0, px1, py1, pill_rad, fill, fa);
            cv.stroke_round_rect_aa(px0, py0, px1, py1, pill_rad, 1.0, border, ba);
            if let Some(ind_col) = ind {
                let inset = scale(5, dpi) as f32;
                cv.fill_round_rect_aa(
                    px0 + inset,
                    py1 - ind_h,
                    px1 - inset,
                    py1,
                    ind_h * 0.5,
                    ind_col,
                    1.0,
                );
                part_y_shift[7] = -ind_shift;
            }
            (tc, ic)
        } else {
            if hovered {
                cv.fill_round_rect_aa(px0, py0, px1, py1, pill_rad, hover_bg, hover_alpha);
                cv.stroke_round_rect_aa(px0, py0, px1, py1, pill_rad, 1.0, hover_bg, hover_border_alpha);
            }
            let c = if dark { rgb(56, 189, 248) } else { rgb(2, 132, 199) };
            (fg_muted, c)
        };
        part_colors[7] = text_col;
        let cx = px0 + scale(12, dpi) as f32;
        let cy = (py0 + py1) * 0.5 + part_y_shift[7] as f32;
        let isz = scale(13, dpi) as f32;
        let kind = if is_ram {
            StatusIconKind::InRam
        } else {
            StatusIconKind::Hybrid
        };
        draw_status_vector_aa(&mut cv, cx, cy, isz, kind, icon_col);
    }

    // Part 8: Live Auto-Refresh Status pill
    {
        let rc = rects[8];
        let px0 = (rc.left + scale(4, dpi)) as f32;
        let py0 = pad_y as f32;
        let px1 = (rc.right - scale(3, dpi)) as f32;
        let py1 = (h - pad_y) as f32;
        let hovered = ctx.hot_part == Some(8);

        let (dot_col, highlight_pill) = match ctx.sync_phase {
            SyncPhase::Live => (
                if dark { rgb(52, 211, 153) } else { rgb(5, 150, 105) },
                false,
            ),
            SyncPhase::BurstCooldown | SyncPhase::DiskBusyDefer => (
                if dark { rgb(251, 146, 60) } else { rgb(234, 88, 12) },
                true,
            ),
            SyncPhase::Throttled => (
                if dark { rgb(250, 204, 21) } else { rgb(202, 138, 4) },
                true,
            ),
            SyncPhase::CatchingUp | SyncPhase::Compacting | SyncPhase::Rebuilding => (
                if dark { rgb(56, 189, 248) } else { rgb(2, 132, 199) },
                true,
            ),
            SyncPhase::Paused | SyncPhase::Off => (icon_muted, false),
        };

        part_colors[8] = if highlight_pill {
            let (fill, fa, border, ba, tc, _, ind) =
                active_pill_colors(ctx.style, dark, Some(dot_col));
            cv.fill_round_rect_aa(px0, py0, px1, py1, pill_rad, fill, fa);
            cv.stroke_round_rect_aa(px0, py0, px1, py1, pill_rad, 1.0, border, ba);
            if let Some(ind_col) = ind {
                let inset = scale(5, dpi) as f32;
                cv.fill_round_rect_aa(
                    px0 + inset,
                    py1 - ind_h,
                    px1 - inset,
                    py1,
                    ind_h * 0.5,
                    ind_col,
                    1.0,
                );
                part_y_shift[8] = -ind_shift;
            }
            tc
        } else if hovered {
            cv.fill_round_rect_aa(px0, py0, px1, py1, pill_rad, hover_bg, hover_alpha);
            cv.stroke_round_rect_aa(px0, py0, px1, py1, pill_rad, 1.0, hover_bg, hover_border_alpha);
            fg_main
        } else {
            fg_muted
        };

        let r_dot = (3.1 * dpi as f32 / 96.0).max(2.5);
        let cx = px0 + scale(9, dpi) as f32;
        let cy = (py0 + py1) * 0.5 + part_y_shift[8] as f32;
        if ctx.sync_phase == SyncPhase::Live || highlight_pill {
            cv.fill_circle_aa(cx, cy, r_dot * 1.75, dot_col, 0.22);
        }
        cv.fill_circle_aa(cx, cy, r_dot, dot_col, 1.0);
    }

    // Part 9: Live RAM Gauge + Memory readout + subtle resize grip
    {
        let rc = rects[9];
        if ctx.hot_part == Some(9) {
            let px0 = (rc.left + scale(4, dpi)) as f32;
            let py0 = pad_y as f32;
            let px1 = (rc.right - scale(if ctx.show_grip { 14 } else { 4 }, dpi)) as f32;
            let py1 = (h - pad_y) as f32;
            if px1 > px0 + 10.0 {
                cv.fill_round_rect_aa(px0, py0, px1, py1, pill_rad, hover_bg, hover_alpha);
                cv.stroke_round_rect_aa(px0, py0, px1, py1, pill_rad, 1.0, hover_bg, hover_border_alpha);
            }
        }
        let cx = (rc.left + scale(13, dpi)) as f32;
        let cy = (h as f32) * 0.5;
        let isz = scale(13, dpi) as f32;
        let gauge_col = if dark { rgb(52, 211, 153) } else { rgb(5, 150, 105) };
        draw_status_vector_aa(&mut cv, cx, cy, isz, StatusIconKind::RamGauge, gauge_col);
        part_colors[9] = if ctx.hot_part == Some(9) { fg_main } else { fg_muted };

        if ctx.show_grip {
            let grip_col = if dark { rgb(92, 102, 118) } else { rgb(148, 163, 184) };
            let r_dot = (0.9 * dpi as f32 / 96.0).max(0.8);
            let step = scale(3, dpi) as f32;
            let bx = (w - scale(4, dpi)) as f32;
            let by = (h - scale(4, dpi)) as f32;
            for (dx, dy) in [
                (0.0, 0.0),
                (-step, 0.0),
                (0.0, -step),
                (-step * 2.0, 0.0),
                (-step, -step),
                (0.0, -step * 2.0),
            ] {
                cv.fill_circle_aa(bx + dx, by + dy, r_dot, grip_col, 0.85);
            }
        }
    }

    // All buffer writes complete — now draw ClearType GDI text + app icon on canvas.mem_dc.
    unsafe {
        let hdc_mem = cv.mem_dc;
        let old_mode = SetBkMode(hdc_mem, TRANSPARENT as i32);
        let old_font = SelectObject(hdc_mem, ctx.font as _);

        // Part 0: monochrome app icon + status summary
        {
            let rc = rects[0];
            let mut x = rc.left + scale(8, dpi);
            if !ctx.app_icon.is_null() {
                let isz = scale(15, dpi);
                let iy = (h - isz) / 2;
                let _ = DrawIconEx(hdc_mem, x, iy, ctx.app_icon, isz, isz, 0, null_mut(), DI_NORMAL);
                x += isz + scale(7, dpi);
            }
            SetTextColor(hdc_mem, fg_main);
            let mut tr = RECT {
                left: x,
                top: 1,
                right: (rc.right - scale(6, dpi)).max(x),
                bottom: h,
            };
            let ws = wide(ctx.left_text);
            DrawTextW(
                hdc_mem,
                ws.as_ptr(),
                (ws.len() - 1) as i32,
                &mut tr,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }

        // Part 1: "Aa"
        {
            let rc = rects[1];
            SelectObject(hdc_mem, ctx.font_bold as _);
            SetTextColor(hdc_mem, part_colors[1]);
            let mut tr = RECT {
                left: rc.left + scale(3, dpi),
                top: pad_y + part_y_shift[1],
                right: rc.right - scale(2, dpi),
                bottom: h - pad_y + part_y_shift[1],
            };
            let ws = wide("Aa");
            DrawTextW(
                hdc_mem,
                ws.as_ptr(),
                (ws.len() - 1) as i32,
                &mut tr,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }

        // Part 2: "ab" (above └─┘ when Off/Word, centered inside [ ] when FullName)
        {
            let rc = rects[2];
            SelectObject(hdc_mem, ctx.font_micro_bold as _);
            SetTextColor(hdc_mem, part_colors[2]);
            let cy = (h / 2) + part_y_shift[2];
            let mut tr = if ctx.whole_mode == WholeMatchMode::FullName {
                RECT {
                    left: rc.left + scale(3, dpi),
                    top: pad_y + part_y_shift[2],
                    right: rc.right - scale(2, dpi),
                    bottom: h - pad_y + part_y_shift[2],
                }
            } else {
                RECT {
                    left: rc.left + scale(3, dpi),
                    top: cy - scale(10, dpi),
                    right: rc.right - scale(2, dpi),
                    bottom: cy + scale(2, dpi),
                }
            };
            let ws = wide("ab");
            DrawTextW(
                hdc_mem,
                ws.as_ptr(),
                (ws.len() - 1) as i32,
                &mut tr,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }

        // Part 5: "拼" strictly centered inside rounded frame
        {
            let rc = rects[5];
            SelectObject(hdc_mem, ctx.font_pinyin as _);
            SetTextColor(hdc_mem, part_colors[5]);
            let mut tr = RECT {
                left: rc.left + scale(3, dpi),
                top: pad_y + part_y_shift[5],
                right: rc.right - scale(2, dpi),
                bottom: h - pad_y + part_y_shift[5],
            };
            let ws = wide("拼");
            DrawTextW(
                hdc_mem,
                ws.as_ptr(),
                (ws.len() - 1) as i32,
                &mut tr,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }

        // Part 6: Filter name
        {
            let rc = rects[6];
            SelectObject(
                hdc_mem,
                if ctx.filter_idx != 0 { ctx.font_bold } else { ctx.font } as _,
            );
            SetTextColor(hdc_mem, part_colors[6]);
            let text_x = rc.left + scale(25, dpi);
            let mut tr = RECT {
                left: text_x,
                top: pad_y + part_y_shift[6],
                right: (rc.right - scale(5, dpi)).max(text_x),
                bottom: h - pad_y + part_y_shift[6],
            };
            let ws = wide(ctx.filter_name);
            DrawTextW(
                hdc_mem,
                ws.as_ptr(),
                (ws.len() - 1) as i32,
                &mut tr,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }

        // Part 7: Storage mode label ("Hybrid" / "In-RAM")
        {
            let rc = rects[7];
            let is_ram = ctx.mode == StorageMode::InMemory;
            SelectObject(hdc_mem, if is_ram { ctx.font_bold } else { ctx.font } as _);
            SetTextColor(hdc_mem, part_colors[7]);
            let text_x = rc.left + scale(26, dpi);
            let mut tr = RECT {
                left: text_x,
                top: pad_y + part_y_shift[7],
                right: (rc.right - scale(4, dpi)).max(text_x),
                bottom: h - pad_y + part_y_shift[7],
            };
            let lbl = if is_ram { "In-RAM" } else { "Hybrid" };
            let ws = wide(lbl);
            DrawTextW(
                hdc_mem,
                ws.as_ptr(),
                (ws.len() - 1) as i32,
                &mut tr,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }

        // Part 8: Live Sync label
        {
            let rc = rects[8];
            SelectObject(
                hdc_mem,
                if matches!(
                    ctx.sync_phase,
                    SyncPhase::BurstCooldown
                        | SyncPhase::Throttled
                        | SyncPhase::DiskBusyDefer
                        | SyncPhase::CatchingUp
                        | SyncPhase::Compacting
                        | SyncPhase::Rebuilding
                ) {
                    ctx.font_bold
                } else {
                    ctx.font
                } as _,
            );
            SetTextColor(hdc_mem, part_colors[8]);
            let text_x = rc.left + scale(21, dpi);
            let mut tr = RECT {
                left: text_x,
                top: pad_y + part_y_shift[8],
                right: (rc.right - scale(4, dpi)).max(text_x),
                bottom: h - pad_y + part_y_shift[8],
            };
            let ws = wide(ctx.sync_label);
            DrawTextW(
                hdc_mem,
                ws.as_ptr(),
                (ws.len() - 1) as i32,
                &mut tr,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }

        // Part 9: RAM readout
        {
            let rc = rects[9];
            SelectObject(hdc_mem, ctx.font as _);
            SetTextColor(hdc_mem, part_colors[9]);
            let text_x = rc.left + scale(23, dpi);
            let right_pad = scale(if ctx.show_grip { 14 } else { 6 }, dpi);
            let mut tr = RECT {
                left: text_x,
                top: 1,
                right: (rc.right - right_pad).max(text_x),
                bottom: h,
            };
            let ws = wide(ctx.ram_text);
            DrawTextW(
                hdc_mem,
                ws.as_ptr(),
                (ws.len() - 1) as i32,
                &mut tr,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }

        SelectObject(hdc_mem, old_font);
        SetBkMode(hdc_mem, old_mode);
        cv.blit_to(hdc, 0, 0);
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
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        return;
    }
    let Some(mut cv) = (unsafe { Canvas::new(hdc, w, h) }) else {
        return;
    };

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
        cv.fill_solid(bg_base);
        unsafe { cv.blit_to(hdc, rc.left, rc.top); }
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

    cv.fill_solid(bg);
    if is_edit && idx != 0 {
        cv.stroke_round_rect_aa(0.5, 0.5, w as f32 - 0.5, h as f32 - 0.5, 2.0, 1.0, accent, 1.0);
    }

    let isz = scale(12, dpi) as f32;
    let ix0 = scale(4, dpi) as f32;
    let iy0 = (h as f32 - isz) * 0.5;
    draw_filter_icon_aa(&mut cv, ix0, iy0, isz, idx, accent);

    unsafe {
        let hdc_mem = cv.mem_dc;
        let old_mode = SetBkMode(hdc_mem, TRANSPARENT as i32);
        let old_col = SetTextColor(hdc_mem, fg_main);
        let old_f = SelectObject(hdc_mem, font as _);
        let left = scale(20, dpi);
        let mut tr = RECT {
            left,
            top: 0,
            right: (w - scale(4, dpi)).max(left),
            bottom: h,
        };
        let label = names.get(idx).copied().unwrap_or("All");
        let ws = wide(label);
        DrawTextW(
            hdc_mem,
            ws.as_ptr(),
            (ws.len() - 1) as i32,
            &mut tr,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SelectObject(hdc_mem, old_f);
        SetTextColor(hdc_mem, old_col);
        SetBkMode(hdc_mem, old_mode);
        cv.blit_to(hdc, rc.left, rc.top);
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
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        return;
    }
    let Some(mut cv) = (unsafe { Canvas::new(hdc, w, h) }) else {
        return;
    };

    let win_bg = if dark { rgb(30, 30, 30) } else { rgb(243, 243, 243) };
    let chip_bg = if dark { rgb(38, 32, 28) } else { rgb(255, 244, 229) };
    let fg = if dark { rgb(249, 250, 251) } else { rgb(15, 23, 42) };
    let accent = filter_accent_color(filter_idx, dark);
    let rad = (3.5 * dpi as f32 / 96.0).max(2.5);

    cv.fill_solid(win_bg);
    cv.fill_round_rect_aa(1.0, 1.0, w as f32 - 1.0, h as f32 - 1.0, rad, chip_bg, 1.0);
    cv.stroke_round_rect_aa(1.0, 1.0, w as f32 - 1.0, h as f32 - 1.0, rad, 1.0, accent, 1.0);

    let isz = scale(12, dpi) as f32;
    let ix0 = scale(6, dpi) as f32;
    let iy0 = (h as f32 - isz) * 0.5;
    draw_filter_icon_aa(&mut cv, ix0, iy0, isz, filter_idx, accent);

    unsafe {
        let hdc_mem = cv.mem_dc;
        let old_mode = SetBkMode(hdc_mem, TRANSPARENT as i32);
        let old_col = SetTextColor(hdc_mem, fg);
        let old_f = SelectObject(hdc_mem, font as _);
        let left = scale(21, dpi);
        let mut tr = RECT {
            left,
            top: 1,
            right: (w - scale(5, dpi)).max(left),
            bottom: h - 1,
        };
        let label = format!("{filter_name} ×");
        let ws = wide(&label);
        DrawTextW(
            hdc_mem,
            ws.as_ptr(),
            (ws.len() - 1) as i32,
            &mut tr,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SelectObject(hdc_mem, old_f);
        SetTextColor(hdc_mem, old_col);
        SetBkMode(hdc_mem, old_mode);
        cv.blit_to(hdc, rc.left, rc.top);
    }
}

#[repr(C)]
struct UahMenu {
    hmenu: HMENU,
    hdc: HDC,
    dw_flags: u32,
}

#[repr(C)]
struct UahMenuItem {
    i_position: i32,
    umim: [u32; 8],
    umpm: [u32; 5],
}

#[repr(C)]
struct UahDrawMenuItem {
    dis: DRAWITEMSTRUCT,
    um: UahMenu,
    umi: UahMenuItem,
}

/// Paints an anti-aliased release update badge pill (used both on the top menu bar and fallback search row).
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_update_badge_pill(
    hdc: HDC,
    rc: &RECT,
    text: &str,
    bg_backdrop: u32,
    dark: bool,
    hot: bool,
    dpi: u32,
    font: HFONT,
) {
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);
    let Some(mut cv) = Canvas::new(hdc, w, h) else {
        return;
    };

    cv.fill_solid(bg_backdrop);
    let pad_x = scale(3, dpi).max(2) as f32;
    let pad_y = scale(2, dpi).max(1) as f32;
    let x0 = pad_x;
    let y0 = pad_y;
    let x1 = (w as f32 - pad_x).max(x0 + 4.0);
    let y1 = (h as f32 - pad_y).max(y0 + 4.0);
    let rad = ((y1 - y0) * 0.48).min(scale(9, dpi) as f32).max(3.0);

    let (top_col, bot_col, border_col, border_alpha, fg_col) = if dark {
        if hot {
            (
                rgb(34, 197, 140),
                rgb(16, 148, 102),
                rgb(167, 243, 208),
                1.0,
                rgb(255, 255, 255),
            )
        } else {
            (
                rgb(16, 152, 106),
                rgb(10, 110, 78),
                rgb(74, 222, 170),
                0.90,
                rgb(240, 253, 248),
            )
        }
    } else if hot {
        (
            rgb(187, 247, 208),
            rgb(134, 239, 172),
            rgb(21, 128, 61),
            1.0,
            rgb(16, 68, 37),
        )
    } else {
        (
            rgb(220, 252, 231),
            rgb(187, 247, 208),
            rgb(22, 163, 74),
            0.90,
            rgb(20, 83, 45),
        )
    };

    cv.fill_round_rect_gradient_v_aa(x0, y0, x1, y1, rad, top_col, bot_col, 1.0);
    cv.stroke_round_rect_aa(x0, y0, x1, y1, rad, 1.0, border_col, border_alpha);

    let dot_r = (scale(3, dpi) as f32 * 0.85).max(2.0);
    let dot_cx = x0 + scale(8, dpi).max(6) as f32;
    let dot_cy = (y0 + y1) * 0.5;
    if dark {
        cv.fill_circle_aa(dot_cx, dot_cy, dot_r + 1.4, rgb(254, 240, 138), 0.32);
        cv.fill_circle_aa(dot_cx, dot_cy, dot_r, rgb(254, 240, 138), 0.98);
    } else {
        cv.fill_circle_aa(dot_cx, dot_cy, dot_r, rgb(22, 163, 74), 0.95);
    }

    let mem_dc = cv.mem_dc;
    let old_mode = SetBkMode(mem_dc, TRANSPARENT as i32);
    let old_col = SetTextColor(mem_dc, fg_col);
    let old_f = if !font.is_null() {
        SelectObject(mem_dc, font as _)
    } else {
        null_mut()
    };
    let text_left = scale(14, dpi).min((w / 3).max(8));
    let mut tr = RECT {
        left: text_left,
        top: 0,
        right: (w - scale(5, dpi)).max(text_left + 1),
        bottom: h,
    };
    let ws = wide(text);
    DrawTextW(
        mem_dc,
        ws.as_ptr(),
        (ws.len() - 1) as i32,
        &mut tr,
        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    if !old_f.is_null() {
        SelectObject(mem_dc, old_f);
    }
    SetTextColor(mem_dc, old_col);
    SetBkMode(mem_dc, old_mode);
    cv.blit_to(hdc, rc.left, rc.top);
}

/// Paints the top-level Win32 menu bar natively in dark mode (and custom-draws the update pill tag in both themes).
#[allow(dead_code)]
pub unsafe fn handle_dark_menu_bar(
    hwnd: HWND,
    msg: u32,
    lparam: LPARAM,
    dark: bool,
    font: HFONT,
    dpi: u32,
    update_badge_id: Option<u32>,
) -> Option<LRESULT> {
    if lparam == 0 {
        return None;
    }
    if !dark && (msg != WM_UAHDRAWMENUITEM || update_badge_id.is_none()) {
        return None;
    }
    let menu_bg = if dark { rgb(32, 32, 32) } else { rgb(243, 243, 243) };
    let item_hot_bg = rgb(56, 60, 68);
    let item_fg = rgb(240, 240, 240);
    let item_inactive_fg = rgb(156, 163, 175);

    match msg {
        WM_UAHDRAWMENU => {
            if !dark {
                return None;
            }
            let um = &*(lparam as *const UahMenu);
            let mut mbi: MENUBARINFO = std::mem::zeroed();
            mbi.cbSize = std::mem::size_of::<MENUBARINFO>() as u32;
            if GetMenuBarInfo(hwnd, OBJID_MENU, 0, &mut mbi) != 0 {
                let mut wr: RECT = std::mem::zeroed();
                GetWindowRect(hwnd, &mut wr);
                let rc = RECT {
                    left: mbi.rcBar.left - wr.left,
                    top: mbi.rcBar.top - wr.top,
                    right: mbi.rcBar.right - wr.left,
                    bottom: mbi.rcBar.bottom - wr.top,
                };
                let br = CreateSolidBrush(menu_bg);
                FillRect(um.hdc, &rc, br);
                DeleteObject(br as _);
            }
            Some(0)
        }
        WM_UAHDRAWMENUITEM => {
            let udmi = &*(lparam as *const UahDrawMenuItem);
            let mut text_buf = [0u16; 128];
            let mut mii: MENUITEMINFOW = std::mem::zeroed();
            mii.cbSize = std::mem::size_of::<MENUITEMINFOW>() as u32;
            mii.fMask = MIIM_STRING | MIIM_ID;
            mii.dwTypeData = text_buf.as_mut_ptr();
            mii.cch = (text_buf.len() - 1) as u32;

            let got = GetMenuItemInfoW(udmi.um.hmenu, udmi.umi.i_position as u32, 1, &mut mii);
            let hot = (udmi.dis.itemState & (ODS_HOTLIGHT | ODS_SELECTED)) != 0;
            let inactive = (udmi.dis.itemState & ODS_INACTIVE) != 0;
            let no_accel = (udmi.dis.itemState & ODS_NOACCEL) != 0;

            if update_badge_id.is_some_and(|id| mii.wID == id) && got != 0 && mii.cch > 0 {
                let n = (mii.cch as usize).min(text_buf.len());
                let label = String::from_utf16_lossy(&text_buf[..n]);
                draw_update_badge_pill(
                    udmi.dis.hDC,
                    &udmi.dis.rcItem,
                    label.trim(),
                    menu_bg,
                    dark,
                    hot,
                    dpi,
                    font,
                );
                return Some(0);
            }
            if !dark {
                return None;
            }

            let bg_col = if hot { item_hot_bg } else { menu_bg };
            let fg_col = if inactive { item_inactive_fg } else { item_fg };

            let br = CreateSolidBrush(bg_col);
            FillRect(udmi.dis.hDC, &udmi.dis.rcItem, br);
            DeleteObject(br as _);

            if got != 0 && mii.cch > 0 {
                let old_mode = SetBkMode(udmi.dis.hDC, TRANSPARENT as i32);
                let old_col = SetTextColor(udmi.dis.hDC, fg_col);
                let old_f = if !font.is_null() {
                    SelectObject(udmi.dis.hDC, font as _)
                } else {
                    null_mut()
                };
                let mut rc = udmi.dis.rcItem;
                let mut flags = DT_CENTER | DT_SINGLELINE | DT_VCENTER;
                if no_accel {
                    flags |= DT_HIDEPREFIX;
                }
                DrawTextW(udmi.dis.hDC, text_buf.as_ptr(), mii.cch as i32, &mut rc, flags);
                if !old_f.is_null() {
                    SelectObject(udmi.dis.hDC, old_f);
                }
                SetTextColor(udmi.dis.hDC, old_col);
                SetBkMode(udmi.dis.hDC, old_mode);
            }
            Some(0)
        }
        _ => None,
    }
}

/// Covers the 1px bright system hairline Windows draws beneath the classic menu bar in dark mode.
#[allow(dead_code)]
pub unsafe fn fix_dark_menu_bar_bottom_line(hwnd: HWND, dark: bool) {
    if !dark {
        return;
    }
    let mut wr: RECT = std::mem::zeroed();
    let mut cr: RECT = std::mem::zeroed();
    if GetWindowRect(hwnd, &mut wr) == 0 || GetClientRect(hwnd, &mut cr) == 0 {
        return;
    }
    let mut pt = POINT { x: 0, y: 0 };
    if ClientToScreen(hwnd, &mut pt) == 0 {
        return;
    }
    let bottom_y = pt.y - wr.top;
    if bottom_y <= 1 {
        return;
    }
    let left_x = pt.x - wr.left;
    let right_x = left_x + (cr.right - cr.left);
    if right_x <= left_x {
        return;
    }
    let hdc = GetWindowDC(hwnd);
    if !hdc.is_null() {
        let rc = RECT {
            left: left_x,
            top: bottom_y - 1,
            right: right_x,
            bottom: bottom_y,
        };
        let br = CreateSolidBrush(rgb(48, 48, 48));
        FillRect(hdc, &rc, br);
        DeleteObject(br as _);
        ReleaseDC(hwnd, hdc);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn paint_preview_edge_bar(
    hdc: HDC,
    w: i32,
    h: i32,
    dark: bool,
    dpi: u32,
    dock: PreviewDock,
    expanded: bool,
    hovered: bool,
) {
    if w <= 0 || h <= 0 {
        return;
    }
    let Some(mut cv) = (unsafe { Canvas::new(hdc, w, h) }) else {
        return;
    };

    let bg = if hovered {
        if dark {
            if expanded { rgb(30, 56, 98) } else { rgb(29, 78, 216) }
        } else if expanded {
            rgb(219, 234, 254)
        } else {
            rgb(191, 219, 254)
        }
    } else if dark {
        if expanded { rgb(21, 25, 34) } else { rgb(18, 22, 30) }
    } else if expanded {
        rgb(236, 239, 245)
    } else {
        rgb(241, 244, 249)
    };

    let border_col = if hovered {
        if dark { rgb(96, 165, 250) } else { rgb(59, 130, 246) }
    } else if dark {
        rgb(44, 52, 68)
    } else {
        rgb(206, 213, 224)
    };

    let grip_col = if hovered {
        if dark { rgb(224, 242, 254) } else { rgb(30, 64, 175) }
    } else if dark {
        rgb(62, 74, 96)
    } else {
        rgb(168, 178, 194)
    };

    let arrow_col = if hovered {
        if dark { rgb(255, 255, 255) } else { rgb(29, 78, 216) }
    } else if dark {
        rgb(168, 180, 198)
    } else {
        rgb(71, 85, 105)
    };

    cv.fill_solid(bg);

    let wf = w as f32;
    let hf = h as f32;
    let cx = wf * 0.5;
    let cy = hf * 0.5;
    let aw = (3.4 * dpi as f32 / 96.0).max(3.0);
    let ah = (5.0 * dpi as f32 / 96.0).max(4.5);

    match dock {
        PreviewDock::Bottom => {
            cv.fill_rect_alpha(0, 0, w, 1, border_col, 1.0);
            if expanded {
                cv.fill_rect_alpha(0, h - 1, w, h, border_col, 0.85);
            }
            let bar_len = (22.0 * dpi as f32 / 96.0).min((wf - 40.0).max(8.0) * 0.25);
            let bar_t = (1.8 * dpi as f32 / 96.0).max(1.5);
            let gap = (12.0 * dpi as f32 / 96.0).max(10.0);
            if wf > 44.0 {
                cv.fill_round_rect_aa(
                    cx - gap - bar_len,
                    cy - bar_t * 0.5,
                    cx - gap,
                    cy + bar_t * 0.5,
                    bar_t * 0.5,
                    grip_col,
                    0.9,
                );
                cv.fill_round_rect_aa(
                    cx + gap,
                    cy - bar_t * 0.5,
                    cx + gap + bar_len,
                    cy + bar_t * 0.5,
                    bar_t * 0.5,
                    grip_col,
                    0.9,
                );
            }
            // Outward down (expanded == false) / inward up (expanded == true)
            let pts = if !expanded {
                [(cx - ah, cy - aw * 0.55), (cx + ah, cy - aw * 0.55), (cx, cy + aw * 0.75)]
            } else {
                [(cx - ah, cy + aw * 0.55), (cx + ah, cy + aw * 0.55), (cx, cy - aw * 0.75)]
            };
            cv.fill_poly_aa(&pts, arrow_col, 1.0);
        }
        PreviewDock::Left | PreviewDock::Right => {
            if dock == PreviewDock::Left || expanded {
                cv.fill_rect_alpha(w - 1, 0, w, h, border_col, 1.0);
            }
            if dock == PreviewDock::Right || expanded {
                cv.fill_rect_alpha(0, 0, 1, h, border_col, 1.0);
            }
            let bar_len = (22.0 * dpi as f32 / 96.0).min((hf - 40.0).max(8.0) * 0.25);
            let bar_t = (1.8 * dpi as f32 / 96.0).max(1.5);
            let gap = (12.0 * dpi as f32 / 96.0).max(10.0);
            if hf > 44.0 {
                cv.fill_round_rect_aa(
                    cx - bar_t * 0.5,
                    cy - gap - bar_len,
                    cx + bar_t * 0.5,
                    cy - gap,
                    bar_t * 0.5,
                    grip_col,
                    0.9,
                );
                cv.fill_round_rect_aa(
                    cx - bar_t * 0.5,
                    cy + gap,
                    cx + bar_t * 0.5,
                    cy + gap + bar_len,
                    bar_t * 0.5,
                    grip_col,
                    0.9,
                );
            }
            // Left collapsed -> outward left (<); Left expanded -> inward right (>)
            // Right collapsed -> outward right (>); Right expanded -> inward left (<)
            let point_left = (dock == PreviewDock::Left && !expanded)
                || (dock == PreviewDock::Right && expanded);
            let pts = if point_left {
                [(cx + aw * 0.55, cy - ah), (cx + aw * 0.55, cy + ah), (cx - aw * 0.75, cy)]
            } else {
                [(cx - aw * 0.55, cy - ah), (cx - aw * 0.55, cy + ah), (cx + aw * 0.75, cy)]
            };
            cv.fill_poly_aa(&pts, arrow_col, 1.0);
        }
    }

    unsafe {
        cv.blit_to(hdc, 0, 0);
    }
}

pub fn draw_search_hist_button(
    hdc: HDC,
    rc: &RECT,
    dark: bool,
    dpi: u32,
    hovered: bool,
    has_items: bool,
) {
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        return;
    }
    let Some(mut cv) = (unsafe { Canvas::new(hdc, w, h) }) else {
        return;
    };
    let bg = if hovered {
        if dark { rgb(46, 51, 60) } else { rgb(228, 234, 244) }
    } else if dark {
        rgb(32, 34, 38)
    } else {
        rgb(246, 247, 250)
    };
    let border = if hovered {
        if dark { rgb(96, 165, 250) } else { rgb(59, 130, 246) }
    } else if dark {
        rgb(62, 65, 72)
    } else {
        rgb(196, 200, 208)
    };
    let chev = if hovered {
        if dark { rgb(243, 244, 246) } else { rgb(17, 24, 39) }
    } else if has_items {
        if dark { rgb(190, 198, 210) } else { rgb(55, 65, 81) }
    } else if dark {
        rgb(105, 110, 120)
    } else {
        rgb(160, 166, 175)
    };

    cv.fill_round_rect_aa(
        0.5,
        0.5,
        w as f32 - 1.0,
        h as f32 - 1.0,
        scale(3, dpi) as f32,
        bg,
        1.0,
    );
    cv.stroke_round_rect_aa(
        0.5,
        0.5,
        w as f32 - 1.0,
        h as f32 - 1.0,
        scale(3, dpi) as f32,
        1.0,
        border,
        1.0,
    );

    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let cw = scale(4, dpi).max(3) as f32;
    let ch = scale(2, dpi).max(2) as f32;
    let pts = [(cx - cw, cy - ch * 0.5), (cx, cy + ch * 0.9), (cx + cw, cy - ch * 0.5)];
    cv.stroke_polyline_aa(&pts, false, 1.5, chev, 1.0);

    unsafe {
        cv.blit_to(hdc, rc.left, rc.top);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum VideoBtnIcon {
    Restart,
    PrevFrame,
    Play,
    Pause,
    NextFrame,
    Speed,
    Muted,
    Unmuted,
    CopyFrame,
    CopiedCheck,
}

#[allow(clippy::too_many_arguments)]
fn draw_video_button_on_canvas(
    cv: &mut Canvas,
    ox: i32,
    oy: i32,
    w: i32,
    h: i32,
    kind: VideoBtnIcon,
    label: Option<&str>,
    dark: bool,
    dpi: u32,
    hot: bool,
    active_accent: bool,
    disabled: bool,
    font: HFONT,
    bg_alpha: f32,
) {
    if w <= 0 || h <= 0 {
        return;
    }
    let (bg, border, fg) = match kind {
        VideoBtnIcon::Play | VideoBtnIcon::Pause => {
            if hot {
                (rgb(59, 130, 246), rgb(147, 197, 253), rgb(255, 255, 255))
            } else if active_accent {
                (
                    if dark { rgb(29, 78, 216) } else { rgb(37, 99, 235) },
                    rgb(96, 165, 250),
                    rgb(255, 255, 255),
                )
            } else if dark {
                (rgb(36, 56, 92), rgb(96, 165, 250), rgb(219, 234, 254))
            } else {
                (rgb(37, 99, 235), rgb(147, 197, 253), rgb(255, 255, 255))
            }
        }
        VideoBtnIcon::CopiedCheck => (
            rgb(20, 83, 45),
            rgb(74, 222, 128),
            rgb(134, 239, 172),
        ),
        VideoBtnIcon::Unmuted => (
            if hot { rgb(120, 80, 20) } else { rgb(82, 54, 16) },
            rgb(245, 158, 11),
            rgb(251, 191, 36),
        ),
        VideoBtnIcon::Muted if !disabled => (
            if hot { rgb(92, 42, 48) } else { rgb(58, 34, 40) },
            if hot { rgb(248, 113, 113) } else { rgb(185, 84, 92) },
            rgb(243, 244, 246),
        ),
        _ => (
            if hot {
                if dark { rgb(66, 76, 94) } else { rgb(216, 225, 239) }
            } else if dark {
                rgb(36, 42, 52)
            } else {
                rgb(229, 233, 240)
            },
            if hot {
                rgb(148, 163, 184)
            } else if dark {
                rgb(86, 98, 116)
            } else {
                rgb(180, 190, 204)
            },
            if disabled {
                if dark { rgb(105, 114, 128) } else { rgb(156, 163, 175) }
            } else if dark || bg_alpha < 0.99 {
                rgb(241, 245, 249)
            } else if hot {
                rgb(15, 23, 42)
            } else {
                rgb(51, 65, 85)
            },
        ),
    };

    let rad = scale(5, dpi).max(4) as f32;
    let fx0 = ox as f32 + 0.5;
    let fy0 = oy as f32 + 0.5;
    let fx1 = (ox + w) as f32 - 1.0;
    let fy1 = (oy + h) as f32 - 1.0;
    let chip_a = if matches!(kind, VideoBtnIcon::Play | VideoBtnIcon::Pause) && active_accent {
        0.92
    } else if hot {
        (bg_alpha + 0.22).min(0.92)
    } else {
        bg_alpha
    };
    cv.fill_round_rect_aa(fx0, fy0, fx1, fy1, rad, bg, chip_a);
    cv.stroke_round_rect_aa(fx0, fy0, fx1, fy1, rad, 1.0, border, if hot { 0.9 } else { 0.65 });

    let cx = ox as f32 + w as f32 * 0.5;
    let cy = oy as f32 + h as f32 * 0.5;
    let sc = (dpi as f32 / 96.0).max(1.0);
    let u = (scale(7, dpi) as f32).min(h as f32 * 0.30);

    match kind {
        VideoBtnIcon::Restart => {
            let bw = (2.3 * sc).max(2.0);
            cv.fill_round_rect_aa(
                cx - u * 0.95,
                cy - u * 0.85,
                cx - u * 0.95 + bw,
                cy + u * 0.85,
                0.8,
                fg,
                1.0,
            );
            let tri = [
                (cx - u * 0.35, cy),
                (cx + u * 0.95, cy - u * 0.85),
                (cx + u * 0.95, cy + u * 0.85),
            ];
            cv.fill_poly_aa(&tri, fg, 1.0);
        }
        VideoBtnIcon::PrevFrame => {
            let tri = [
                (cx - u * 0.95, cy),
                (cx + u * 0.35, cy - u * 0.85),
                (cx + u * 0.35, cy + u * 0.85),
            ];
            cv.fill_poly_aa(&tri, fg, 1.0);
            let bw = (2.3 * sc).max(2.0);
            cv.fill_round_rect_aa(
                cx + u * 0.58,
                cy - u * 0.85,
                cx + u * 0.58 + bw,
                cy + u * 0.85,
                0.8,
                fg,
                1.0,
            );
        }
        VideoBtnIcon::Play => {
            let tri = [
                (cx - u * 0.62, cy - u * 0.92),
                (cx + u * 0.92, cy),
                (cx - u * 0.62, cy + u * 0.92),
            ];
            cv.fill_poly_aa(&tri, fg, 1.0);
        }
        VideoBtnIcon::Pause => {
            let bw = (3.2 * sc).max(2.5);
            let gap = (2.6 * sc).max(2.0);
            cv.fill_round_rect_aa(
                cx - gap * 0.5 - bw,
                cy - u * 0.85,
                cx - gap * 0.5,
                cy + u * 0.85,
                1.0,
                fg,
                1.0,
            );
            cv.fill_round_rect_aa(
                cx + gap * 0.5,
                cy - u * 0.85,
                cx + gap * 0.5 + bw,
                cy + u * 0.85,
                1.0,
                fg,
                1.0,
            );
        }
        VideoBtnIcon::NextFrame => {
            let bw = (2.3 * sc).max(2.0);
            cv.fill_round_rect_aa(
                cx - u * 0.95,
                cy - u * 0.85,
                cx - u * 0.95 + bw,
                cy + u * 0.85,
                0.8,
                fg,
                1.0,
            );
            let tri = [
                (cx - u * 0.35, cy - u * 0.85),
                (cx + u * 0.95, cy),
                (cx - u * 0.35, cy + u * 0.85),
            ];
            cv.fill_poly_aa(&tri, fg, 1.0);
        }
        VideoBtnIcon::Muted | VideoBtnIcon::Unmuted => {
            let sx0 = cx - u * 1.15;
            let cone_r = cx - u * 0.05;
            let speaker = [
                (sx0, cy - u * 0.38),
                (cx - u * 0.62, cy - u * 0.38),
                (cone_r, cy - u * 0.92),
                (cone_r, cy + u * 0.92),
                (cx - u * 0.62, cy + u * 0.38),
                (sx0, cy + u * 0.38),
            ];
            cv.fill_poly_aa(&speaker, fg, 1.0);
            if matches!(kind, VideoBtnIcon::Muted) {
                let x_col = if disabled { fg } else { rgb(248, 113, 113) };
                let sw = (2.0 * sc).max(1.8);
                let xl = cx + u * 0.28;
                let xr = cx + u * 1.08;
                let yt = cy - u * 0.42;
                let yb = cy + u * 0.42;
                cv.stroke_line_aa(xl, yt, xr, yb, sw, x_col, 1.0);
                cv.stroke_line_aa(xr, yt, xl, yb, sw, x_col, 1.0);
            } else {
                let sw = (1.7 * sc).max(1.5);
                let w1 = [
                    (cx + u * 0.28, cy - u * 0.42),
                    (cx + u * 0.48, cy),
                    (cx + u * 0.28, cy + u * 0.42),
                ];
                let w2 = [
                    (cx + u * 0.68, cy - u * 0.72),
                    (cx + u * 0.96, cy),
                    (cx + u * 0.68, cy + u * 0.72),
                ];
                cv.stroke_polyline_aa(&w1, false, sw, fg, 1.0);
                cv.stroke_polyline_aa(&w2, false, sw, fg, 1.0);
            }
        }
        VideoBtnIcon::CopyFrame => {
            let sw = (1.6 * sc).max(1.4);
            let bx0 = cx - u * 1.08;
            let bx1 = cx + u * 1.08;
            let by0 = cy - u * 0.56;
            let by1 = cy + u * 0.78;
            cv.stroke_round_rect_aa(bx0, by0, bx1, by1, (2.2 * sc).max(2.0), sw, fg, 1.0);
            let top_bump = [
                (cx - u * 0.42, by0),
                (cx - u * 0.24, cy - u * 0.88),
                (cx + u * 0.24, cy - u * 0.88),
                (cx + u * 0.42, by0),
            ];
            cv.fill_poly_aa(&top_bump, fg, 0.95);
            let lens_col = rgb(96, 165, 250);
            cv.stroke_circle_aa(cx, cy + u * 0.12, u * 0.42, sw, lens_col, 1.0);
        }
        VideoBtnIcon::CopiedCheck => {
            let sw = (2.3 * sc).max(2.0);
            let chk = [
                (cx - u * 0.78, cy + u * 0.05),
                (cx - u * 0.18, cy + u * 0.65),
                (cx + u * 0.84, cy - u * 0.55),
            ];
            cv.stroke_polyline_aa(&chk, false, sw, fg, 1.0);
        }
        VideoBtnIcon::Speed => {
            if let Some(txt) = label {
                unsafe {
                    SetBkMode(cv.mem_dc, TRANSPARENT as i32);
                    let old_f = if !font.is_null() {
                        SelectObject(cv.mem_dc, font as _)
                    } else {
                        null_mut()
                    };
                    SetTextColor(cv.mem_dc, fg);
                    let wt = wide(txt);
                    let mut tr = RECT {
                        left: ox,
                        top: oy,
                        right: ox + w,
                        bottom: oy + h,
                    };
                    DrawTextW(
                        cv.mem_dc,
                        wt.as_ptr(),
                        -1,
                        &mut tr,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    if !old_f.is_null() {
                        SelectObject(cv.mem_dc, old_f);
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_video_floating_hud(
    hdc: HDC,
    hud_rc: &RECT,
    scrub_rc: &RECT,
    time_rc: &RECT,
    time_text: &str,
    frac: f64,
    knob_hot: bool,
    btn_rects: &[RECT; 7],
    btn_kinds: &[VideoBtnIcon; 7],
    speed_label: &str,
    hot_btn: Option<usize>,
    playing: bool,
    no_audio: bool,
    dark: bool,
    dpi: u32,
    font_bold: HFONT,
    font_micro: HFONT,
) {
    let w = hud_rc.right - hud_rc.left;
    let h = hud_rc.bottom - hud_rc.top;
    if w <= 0 || h <= 0 {
        return;
    }
    let Some(mut cv) = (unsafe { Canvas::new_capturing(hdc, hud_rc.left, hud_rc.top, w, h) }) else {
        return;
    };

    // Always use dark frosted glass backing over video frames for crisp legibility regardless of video brightness
    let _ = dark;
    let glass_bg = rgb(14, 18, 26);
    let rim_col = rgb(255, 255, 255);
    let rad = scale(10, dpi).max(7) as f32;
    cv.fill_round_rect_aa(0.5, 0.5, w as f32 - 1.0, h as f32 - 1.0, rad, glass_bg, 0.58);
    cv.stroke_round_rect_aa(0.5, 0.5, w as f32 - 1.0, h as f32 - 1.0, rad, 1.0, rim_col, 0.24);

    // Row 1: Translucent rounded scrub bar + bright timecode
    let ox = hud_rc.left;
    let oy = hud_rc.top;
    let sl = (scrub_rc.left - ox) as f32;
    let sr = (scrub_rc.right - ox).max(scrub_rc.left - ox + 4) as f32;
    let scy = ((scrub_rc.top + scrub_rc.bottom) / 2 - oy) as f32;
    let track_h = scale(4, dpi).max(3) as f32;
    let ty0 = scy - track_h * 0.5;
    let ty1 = ty0 + track_h;
    cv.fill_round_rect_aa(sl, ty0, sr, ty1, track_h * 0.5, rgb(255, 255, 255), 0.24);

    let span = (sr - sl).max(1.0);
    let fill_x = sl + span * (frac.clamp(0.0, 1.0) as f32);
    if fill_x > sl + 1.0 {
        cv.fill_round_rect_aa(sl, ty0, fill_x, ty1, track_h * 0.5, rgb(59, 130, 246), 0.96);
    }

    let kn_r = if knob_hot { scale(6, dpi) } else { scale(5, dpi) } as f32;
    let kn_col = if knob_hot { rgb(147, 197, 253) } else { rgb(96, 165, 250) };
    cv.fill_circle_aa(fill_x, scy, kn_r, kn_col, 1.0);
    cv.stroke_circle_aa(fill_x, scy, kn_r, 1.2, rgb(255, 255, 255), 0.95);

    unsafe {
        SetBkMode(cv.mem_dc, TRANSPARENT as i32);
        let old_f = if !font_micro.is_null() {
            SelectObject(cv.mem_dc, font_micro as _)
        } else {
            null_mut()
        };
        SetTextColor(cv.mem_dc, rgb(235, 240, 248));
        let mut r_t = RECT {
            left: time_rc.left - ox,
            top: time_rc.top - oy,
            right: time_rc.right - ox,
            bottom: time_rc.bottom - oy,
        };
        let wt = wide(time_text);
        DrawTextW(
            cv.mem_dc,
            wt.as_ptr(),
            -1,
            &mut r_t,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        if !old_f.is_null() {
            SelectObject(cv.mem_dc, old_f);
        }
    }

    // Row 2: 7 crisp translucent buttons blended right onto the floating HUD canvas
    for i in 0..7 {
        let rc = &btn_rects[i];
        let bw = rc.right - rc.left;
        let bh = rc.bottom - rc.top;
        if bw <= 0 || bh <= 0 {
            continue;
        }
        draw_video_button_on_canvas(
            &mut cv,
            rc.left - ox,
            rc.top - oy,
            bw,
            bh,
            btn_kinds[i],
            if i == 4 { Some(speed_label) } else { None },
            true,
            dpi,
            hot_btn == Some(i),
            i == 2 && playing,
            i == 5 && no_audio,
            font_bold,
            0.52,
        );
    }

    unsafe {
        cv.blit_to(hdc, hud_rc.left, hud_rc.top);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SearchTagKind {
    Filter(usize),
    MatchCase,
    WholeWord,
    MatchPath,
    Regex,
    Pinyin,
    DateFilter,
    Overflow(usize),
}

#[derive(Clone, Debug)]
pub struct SearchTagItem {
    pub kind: SearchTagKind,
    pub label: String,
}

pub fn measure_search_tag_rects(
    items: &[SearchTagItem],
    total_h: i32,
    dpi: u32,
    font: HFONT,
) -> (i32, Vec<RECT>) {
    if items.is_empty() || total_h <= 0 {
        return (0, Vec::new());
    }
    let gap = scale(4, dpi);
    let pad_l = scale(4, dpi);
    let pad_r = scale(4, dpi);
    let icon_w = scale(13, dpi);
    let x_glyph_w = scale(12, dpi);
    let inner_pad = scale(6, dpi);
    let mut rects = Vec::with_capacity(items.len());
    let mut x = pad_l;

    unsafe {
        let screen = GetWindowDC(null_mut());
        let dc = CreateCompatibleDC(screen);
        let old_f = if !dc.is_null() && !font.is_null() {
            SelectObject(dc, font as _)
        } else {
            null_mut()
        };

        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                x += gap;
            }
            let text_w = if !dc.is_null() {
                let wt = wide(&item.label);
                let mut tr = RECT { left: 0, top: 0, right: scale(200, dpi), bottom: total_h };
                DrawTextW(dc, wt.as_ptr(), -1, &mut tr, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
                (tr.right - tr.left).max(scale(14, dpi))
            } else {
                scale(item.label.chars().count() as i32 * 7 + 8, dpi)
            };
            let has_icon = matches!(item.kind, SearchTagKind::Filter(_));
            let has_close = !matches!(item.kind, SearchTagKind::Overflow(_));
            let pill_w = inner_pad
                + if has_icon { icon_w + scale(3, dpi) } else { 0 }
                + text_w
                + if has_close {
                    scale(3, dpi) + x_glyph_w + scale(3, dpi)
                } else {
                    inner_pad
                };
            let y0 = scale(1, dpi);
            let y1 = (total_h - scale(1, dpi)).max(y0 + 8);
            rects.push(RECT { left: x, top: y0, right: x + pill_w, bottom: y1 });
            x += pill_w;
        }

        if !dc.is_null() {
            if !old_f.is_null() {
                SelectObject(dc, old_f);
            }
            DeleteDC(dc);
        }
        if !screen.is_null() {
            ReleaseDC(null_mut(), screen);
        }
    }

    (x + pad_r, rects)
}

pub fn fit_search_tags_to_width(
    items: &[SearchTagItem],
    max_w: i32,
    total_h: i32,
    dpi: u32,
    font: HFONT,
) -> (Vec<SearchTagItem>, Vec<RECT>, i32) {
    if items.is_empty() || max_w <= 0 || total_h <= 0 {
        return (Vec::new(), Vec::new(), 0);
    }
    let (raw_w, raw_rects) = measure_search_tag_rects(items, total_h, dpi, font);
    if raw_w <= max_w {
        return (items.to_vec(), raw_rects, raw_w);
    }
    for keep in (0..items.len()).rev() {
        let hidden = items.len() - keep;
        let mut cand = items[..keep].to_vec();
        cand.push(SearchTagItem {
            kind: SearchTagKind::Overflow(hidden),
            label: format!("+{hidden}"),
        });
        let (cw, crects) = measure_search_tag_rects(&cand, total_h, dpi, font);
        if cw <= max_w {
            return (cand, crects, cw);
        }
    }
    (Vec::new(), Vec::new(), 0)
}

#[allow(clippy::too_many_arguments)]
pub fn paint_search_tag_strip(
    hdc: HDC,
    w: i32,
    h: i32,
    items: &[SearchTagItem],
    rects: &[RECT],
    hot_idx: Option<usize>,
    dark: bool,
    dpi: u32,
    font: HFONT,
    win_bg: u32,
) {
    if w <= 0 || h <= 0 {
        return;
    }
    let Some(mut cv) = (unsafe { Canvas::new(hdc, w, h) }) else {
        return;
    };
    cv.fill_solid(win_bg);

    let sc = (dpi as f32 / 96.0).max(1.0);
    let rad = (4.0 * sc).max(3.0);

    for (i, item) in items.iter().enumerate() {
        let Some(rc) = rects.get(i) else {
            break;
        };
        if rc.right <= 0 || rc.left >= w {
            continue;
        }
        let hot = hot_idx == Some(i);
        let accent = match item.kind {
            SearchTagKind::Filter(fidx) => filter_accent_color(fidx, dark),
            SearchTagKind::MatchCase | SearchTagKind::WholeWord => {
                if dark { rgb(96, 165, 250) } else { rgb(37, 99, 235) }
            }
            SearchTagKind::MatchPath => {
                if dark { rgb(56, 189, 248) } else { rgb(2, 132, 199) }
            }
            SearchTagKind::Regex => {
                if dark { rgb(192, 132, 252) } else { rgb(147, 51, 234) }
            }
            SearchTagKind::Pinyin => {
                if dark { rgb(52, 211, 153) } else { rgb(5, 150, 105) }
            }
            SearchTagKind::DateFilter => {
                if dark { rgb(251, 191, 36) } else { rgb(217, 119, 6) }
            }
            SearchTagKind::Overflow(_) => {
                if dark { rgb(148, 163, 184) } else { rgb(100, 116, 139) }
            }
        };
        let fill_alpha = if hot {
            if dark { 0.28 } else { 0.20 }
        } else if dark {
            0.16
        } else {
            0.11
        };
        let border_alpha = if hot { 0.90 } else { 0.55 };

        cv.fill_round_rect_aa(
            rc.left as f32 + 0.5,
            rc.top as f32 + 0.5,
            rc.right as f32 - 0.5,
            rc.bottom as f32 - 0.5,
            rad,
            accent,
            fill_alpha,
        );
        cv.stroke_round_rect_aa(
            rc.left as f32 + 0.5,
            rc.top as f32 + 0.5,
            rc.right as f32 - 0.5,
            rc.bottom as f32 - 0.5,
            rad,
            1.0,
            accent,
            border_alpha,
        );

        let mut text_x = rc.left + scale(6, dpi);
        if let SearchTagKind::Filter(fidx) = item.kind {
            let isz = scale(11, dpi) as f32;
            let ix0 = (rc.left + scale(5, dpi)) as f32;
            let iy0 = (rc.top as f32 + rc.bottom as f32 - isz) * 0.5;
            draw_filter_icon_aa(&mut cv, ix0, iy0, isz, fidx, accent);
            text_x += scale(14, dpi);
        }

        let is_overflow = matches!(item.kind, SearchTagKind::Overflow(_));
        if !is_overflow {
            // Subtle '×' dismiss cross on right edge of pill
            let x_cx = (rc.right - scale(8, dpi)) as f32;
            let x_cy = (rc.top + rc.bottom) as f32 * 0.5;
            let xr = (2.6 * sc).max(2.3);
            let x_col = if hot {
                if dark { rgb(248, 113, 113) } else { rgb(220, 38, 38) }
            } else {
                accent
            };
            cv.stroke_line_aa(x_cx - xr, x_cy - xr, x_cx + xr, x_cy + xr, 1.3 * sc, x_col, 0.92);
            cv.stroke_line_aa(x_cx + xr, x_cy - xr, x_cx - xr, x_cy + xr, 1.3 * sc, x_col, 0.92);
        }

        unsafe {
            SetBkMode(cv.mem_dc, TRANSPARENT as i32);
            let fg = if hot {
                if dark { rgb(255, 255, 255) } else { rgb(15, 23, 42) }
            } else if dark {
                rgb(235, 240, 248)
            } else {
                rgb(30, 41, 59)
            };
            SetTextColor(cv.mem_dc, fg);
            let old_f = if !font.is_null() {
                SelectObject(cv.mem_dc, font as _)
            } else {
                null_mut()
            };
            let wt = wide(&item.label);
            let right_lim = if is_overflow {
                (rc.right - scale(6, dpi)).max(text_x)
            } else {
                (rc.right - scale(14, dpi)).max(text_x)
            };
            let mut tr = RECT {
                left: text_x,
                top: rc.top,
                right: right_lim,
                bottom: rc.bottom,
            };
            DrawTextW(
                cv.mem_dc,
                wt.as_ptr(),
                -1,
                &mut tr,
                if is_overflow { DT_CENTER } else { DT_LEFT }
                    | DT_VCENTER
                    | DT_SINGLELINE
                    | DT_NOPREFIX
                    | DT_END_ELLIPSIS,
            );
            if !old_f.is_null() {
                SelectObject(cv.mem_dc, old_f);
            }
        }
    }

    unsafe {
        cv.blit_to(hdc, 0, 0);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StyledButtonKind {
    Primary,
    Danger,
    Warning,
    Secondary,
}

#[allow(clippy::too_many_arguments)]
pub fn draw_styled_button(
    dis: &DRAWITEMSTRUCT,
    label: &str,
    kind: StyledButtonKind,
    dark: bool,
    dpi: u32,
    font: HFONT,
    is_hot: bool,
) {
    const ODS_DISABLED: u32 = 0x0004;
    const ODS_FOCUS: u32 = 0x0010;

    let rc = dis.rcItem;
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);
    let pressed = (dis.itemState & ODS_SELECTED) != 0;
    let disabled = (dis.itemState & ODS_DISABLED) != 0;
    let focused = (dis.itemState & ODS_FOCUS) != 0;

    let parent_bg = if dark {
        rgb(22, 22, 26)
    } else {
        rgb(236, 238, 242)
    };

    let (fill_col, border_col, fg_col) = match kind {
        StyledButtonKind::Primary => {
            if disabled {
                if dark {
                    (rgb(36, 48, 72), rgb(56, 74, 108), rgb(128, 140, 162))
                } else {
                    (rgb(206, 220, 245), rgb(184, 202, 232), rgb(138, 152, 178))
                }
            } else if pressed {
                (rgb(29, 78, 216), rgb(96, 165, 250), rgb(255, 255, 255))
            } else if is_hot {
                (rgb(59, 130, 246), rgb(147, 197, 253), rgb(255, 255, 255))
            } else {
                (rgb(37, 99, 235), rgb(96, 165, 250), rgb(255, 255, 255))
            }
        }
        StyledButtonKind::Danger => {
            if disabled {
                if dark {
                    (rgb(68, 40, 42), rgb(90, 52, 54), rgb(138, 120, 122))
                } else {
                    (rgb(228, 198, 200), rgb(210, 178, 180), rgb(156, 130, 132))
                }
            } else if pressed {
                (rgb(164, 28, 34), rgb(225, 86, 92), rgb(255, 255, 255))
            } else if is_hot {
                (rgb(220, 52, 60), rgb(248, 113, 113), rgb(255, 255, 255))
            } else {
                (rgb(196, 38, 46), rgb(232, 74, 82), rgb(255, 255, 255))
            }
        }
        StyledButtonKind::Warning => {
            if disabled {
                if dark {
                    (rgb(64, 52, 34), rgb(86, 70, 44), rgb(136, 124, 108))
                } else {
                    (rgb(232, 218, 196), rgb(212, 196, 172), rgb(150, 138, 120))
                }
            } else if pressed {
                (rgb(160, 88, 10), rgb(235, 148, 36), rgb(255, 255, 255))
            } else if is_hot {
                (rgb(218, 124, 18), rgb(251, 182, 56), rgb(255, 255, 255))
            } else {
                (rgb(194, 104, 14), rgb(236, 146, 38), rgb(255, 255, 255))
            }
        }
        StyledButtonKind::Secondary => {
            if dark {
                if disabled {
                    (rgb(36, 36, 42), rgb(56, 56, 64), rgb(115, 115, 124))
                } else if pressed {
                    (rgb(34, 34, 40), rgb(108, 112, 128), rgb(235, 235, 240))
                } else if is_hot {
                    (rgb(56, 56, 65), rgb(120, 126, 142), rgb(252, 252, 255))
                } else {
                    (rgb(45, 45, 53), rgb(82, 84, 96), rgb(234, 234, 240))
                }
            } else if disabled {
                (rgb(235, 236, 240), rgb(210, 212, 218), rgb(150, 152, 158))
            } else if pressed {
                (rgb(214, 217, 224), rgb(148, 154, 166), rgb(24, 24, 28))
            } else if is_hot {
                (rgb(230, 233, 240), rgb(140, 148, 162), rgb(16, 16, 20))
            } else {
                (rgb(252, 252, 254), rgb(186, 190, 198), rgb(28, 28, 34))
            }
        }
    };

    unsafe {
        if let Some(mut canvas) = Canvas::new(dis.hDC, w, h) {
            canvas.fill_solid(parent_bg);
            let rad = (scale(6, dpi) as f32).max(3.0);
            canvas.fill_round_rect_aa(1.0, 1.0, w as f32 - 1.0, h as f32 - 1.0, rad, fill_col, 1.0);
            let bcol = if focused && !disabled {
                if dark {
                    rgb(236, 236, 244)
                } else {
                    rgb(52, 58, 70)
                }
            } else {
                border_col
            };
            let sw = if focused && !disabled { 1.4 } else { 1.0 };
            canvas.stroke_round_rect_aa(1.0, 1.0, w as f32 - 1.0, h as f32 - 1.0, rad, sw, bcol, 1.0);

            let old_mode = SetBkMode(canvas.mem_dc, TRANSPARENT as i32);
            let old_col = SetTextColor(canvas.mem_dc, fg_col);
            let old_f = if !font.is_null() {
                SelectObject(canvas.mem_dc, font as _)
            } else {
                null_mut()
            };
            let wtxt = wide(label);
            let mut text_rc = RECT {
                left: 6,
                top: if pressed { 1 } else { 0 },
                right: w - 6,
                bottom: h,
            };
            DrawTextW(
                canvas.mem_dc,
                wtxt.as_ptr(),
                -1,
                &mut text_rc,
                DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            if !old_f.is_null() {
                SelectObject(canvas.mem_dc, old_f);
            }
            SetTextColor(canvas.mem_dc, old_col);
            SetBkMode(canvas.mem_dc, old_mode);
            canvas.blit_to(dis.hDC, rc.left, rc.top);
        }
    }
}

pub struct ConfirmChromeSpec<'a> {
    pub dark: bool,
    pub is_danger: bool,
    pub header_title: &'a str,
    pub header_subtitle: &'a str,
    pub impact_text: &'a str,
    pub sec_targets: &'a str,
    pub sec_commands: &'a str,
    pub header_bottom: i32,
    pub pill_rect: RECT,
    pub targets_label_y: i32,
    pub rc_targets_card: RECT,
    pub show_commands_card: bool,
    pub cmd_label_y: i32,
    pub rc_cmd_card: RECT,
    pub footer_top: i32,
    pub font_title: HFONT,
    pub font_body: HFONT,
    pub font_bold: HFONT,
    pub font_micro_bold: HFONT,
}

pub unsafe fn draw_confirm_dialog_chrome(
    hdc: HDC,
    client_rc: &RECT,
    dpi: u32,
    spec: &ConfirmChromeSpec<'_>,
) {
    let w = (client_rc.right - client_rc.left).max(1);
    let h = (client_rc.bottom - client_rc.top).max(1);
    let Some(mut canvas) = Canvas::new(hdc, w, h) else {
        return;
    };

    let (win_bg, banner_bg, banner_line, accent, pill_bg, pill_border, fg_main, fg_sub, footer_bg, card_border) =
        if spec.dark {
            if spec.is_danger {
                (
                    rgb(27, 27, 31),
                    rgb(52, 23, 27),
                    rgb(122, 42, 48),
                    rgb(239, 68, 68),
                    rgb(64, 24, 28),
                    rgb(154, 48, 56),
                    rgb(248, 248, 250),
                    rgb(212, 184, 186),
                    rgb(22, 22, 26),
                    rgb(66, 68, 78),
                )
            } else {
                (
                    rgb(27, 27, 31),
                    rgb(44, 34, 20),
                    rgb(112, 78, 28),
                    rgb(245, 158, 11),
                    rgb(52, 39, 20),
                    rgb(138, 94, 28),
                    rgb(248, 248, 250),
                    rgb(214, 198, 174),
                    rgb(22, 22, 26),
                    rgb(66, 68, 78),
                )
            }
        } else if spec.is_danger {
            (
                rgb(245, 246, 249),
                rgb(254, 238, 239),
                rgb(236, 178, 182),
                rgb(208, 42, 50),
                rgb(254, 232, 234),
                rgb(232, 152, 158),
                rgb(24, 24, 28),
                rgb(112, 48, 54),
                rgb(236, 238, 242),
                rgb(206, 210, 218),
            )
        } else {
            (
                rgb(245, 246, 249),
                rgb(255, 247, 230),
                rgb(238, 206, 152),
                rgb(202, 112, 12),
                rgb(254, 243, 218),
                rgb(232, 186, 112),
                rgb(24, 24, 28),
                rgb(118, 76, 24),
                rgb(236, 238, 242),
                rgb(206, 210, 218),
            )
        };

    canvas.fill_solid(win_bg);

    // Top tinted warning / danger banner
    canvas.fill_rect_alpha(0, 0, w, spec.header_bottom, banner_bg, 1.0);
    canvas.fill_rect_alpha(0, spec.header_bottom - 1, w, spec.header_bottom, banner_line, 1.0);

    // Anti-aliased Warning / Danger triangle + exclamation icon on the left
    let pad = scale(16, dpi);
    let icon_cx = (pad + scale(20, dpi)) as f32;
    let icon_cy = (spec.header_bottom as f32) * 0.5;
    let halo_r = scale(18, dpi) as f32;
    canvas.fill_circle_aa(icon_cx, icon_cy, halo_r, accent, if spec.dark { 0.18 } else { 0.14 });

    let tri_r = scale(13, dpi) as f32;
    let tri = [
        (icon_cx, icon_cy - tri_r * 0.96),
        (icon_cx + tri_r * 0.96, icon_cy + tri_r * 0.78),
        (icon_cx - tri_r * 0.96, icon_cy + tri_r * 0.78),
    ];
    canvas.fill_poly_aa(&tri, accent, 1.0);
    canvas.stroke_polyline_aa(&tri, true, scale(2, dpi).max(2) as f32, accent, 1.0);

    let mark_col = rgb(255, 255, 255);
    let bar_hw = (scale(2, dpi) as f32 * 0.65).max(1.2);
    canvas.fill_round_rect_aa(
        icon_cx - bar_hw,
        icon_cy - tri_r * 0.42,
        icon_cx + bar_hw,
        icon_cy + tri_r * 0.20,
        bar_hw,
        mark_col,
        1.0,
    );
    canvas.fill_circle_aa(
        icon_cx,
        icon_cy + tri_r * 0.46,
        bar_hw * 1.15,
        mark_col,
        1.0,
    );

    // Impact pill badge (when non-empty)
    if !spec.impact_text.is_empty() {
        let pr = &spec.pill_rect;
        let prad = (scale(6, dpi) as f32).max(4.0);
        canvas.fill_round_rect_aa(
            pr.left as f32,
            pr.top as f32,
            pr.right as f32,
            pr.bottom as f32,
            prad,
            pill_bg,
            1.0,
        );
        canvas.stroke_round_rect_aa(
            pr.left as f32,
            pr.top as f32,
            pr.right as f32,
            pr.bottom as f32,
            prad,
            1.0,
            pill_border,
            1.0,
        );
        let dot_x = (pr.left + scale(12, dpi)) as f32;
        let dot_y = ((pr.top + pr.bottom) as f32) * 0.5;
        canvas.fill_circle_aa(dot_x, dot_y, (scale(4, dpi) as f32).max(3.0), accent, 1.0);
    }

    // Target card border & fill
    let target_card_bg = if spec.dark {
        rgb(20, 20, 24)
    } else {
        rgb(255, 255, 255)
    };
    let crad = (scale(6, dpi) as f32).max(4.0);
    let tr = &spec.rc_targets_card;
    canvas.fill_round_rect_aa(
        tr.left as f32,
        tr.top as f32,
        tr.right as f32,
        tr.bottom as f32,
        crad,
        target_card_bg,
        1.0,
    );
    canvas.stroke_round_rect_aa(
        tr.left as f32,
        tr.top as f32,
        tr.right as f32,
        tr.bottom as f32,
        crad,
        1.0,
        card_border,
        1.0,
    );

    // Command preview card (terminal-styled with left accent stripe)
    if spec.show_commands_card {
        let cmd_bg = if spec.dark {
            rgb(14, 16, 20)
        } else {
            rgb(240, 242, 246)
        };
        let cr = &spec.rc_cmd_card;
        canvas.fill_round_rect_aa(
            cr.left as f32,
            cr.top as f32,
            cr.right as f32,
            cr.bottom as f32,
            crad,
            cmd_bg,
            1.0,
        );
        canvas.fill_round_rect_aa(
            (cr.left + 1) as f32,
            (cr.top + 3) as f32,
            (cr.left + scale(4, dpi).max(3)) as f32,
            (cr.bottom - 3) as f32,
            1.5,
            accent,
            0.95,
        );
        canvas.stroke_round_rect_aa(
            cr.left as f32,
            cr.top as f32,
            cr.right as f32,
            cr.bottom as f32,
            crad,
            1.0,
            pill_border,
            0.85,
        );
    }

    // Bottom footer bar
    canvas.fill_rect_alpha(0, spec.footer_top, w, h, footer_bg, 1.0);
    canvas.fill_rect_alpha(0, spec.footer_top, w, spec.footer_top + 1, card_border, 0.85);

    // ClearType text rendering onto memory DC
    let saved = SaveDC(canvas.mem_dc);
    let old_mode = SetBkMode(canvas.mem_dc, TRANSPARENT as i32);
    let tx_left = pad + scale(46, dpi);
    let tx_right = w - pad;

    let mut rc_title = RECT {
        left: tx_left,
        top: scale(10, dpi),
        right: tx_right,
        bottom: scale(34, dpi),
    };
    let select_font = |hdc: HDC, f: HFONT| {
        if !f.is_null() {
            SelectObject(hdc, f as _);
        }
    };
    select_font(canvas.mem_dc, spec.font_title);
    SetTextColor(canvas.mem_dc, fg_main);
    DrawTextW(
        canvas.mem_dc,
        wide(spec.header_title).as_ptr(),
        -1,
        &mut rc_title,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    select_font(canvas.mem_dc, spec.font_body);
    SetTextColor(canvas.mem_dc, fg_sub);
    let mut rc_sub = RECT {
        left: tx_left,
        top: scale(32, dpi),
        right: tx_right,
        bottom: spec.header_bottom - scale(6, dpi),
    };
    DrawTextW(
        canvas.mem_dc,
        wide(spec.header_subtitle).as_ptr(),
        -1,
        &mut rc_sub,
        DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    if !spec.impact_text.is_empty() {
        select_font(canvas.mem_dc, spec.font_bold);
        SetTextColor(canvas.mem_dc, fg_main);
        let mut rc_pill_txt = RECT {
            left: spec.pill_rect.left + scale(22, dpi),
            top: spec.pill_rect.top,
            right: spec.pill_rect.right - scale(10, dpi),
            bottom: spec.pill_rect.bottom,
        };
        DrawTextW(
            canvas.mem_dc,
            wide(spec.impact_text).as_ptr(),
            -1,
            &mut rc_pill_txt,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
    }

    let sec_fg = if spec.dark {
        rgb(156, 162, 174)
    } else {
        rgb(92, 98, 110)
    };
    select_font(canvas.mem_dc, spec.font_micro_bold);
    SetTextColor(canvas.mem_dc, sec_fg);
    let mut rc_tlabel = RECT {
        left: pad,
        top: spec.targets_label_y,
        right: tx_right,
        bottom: spec.targets_label_y + scale(16, dpi),
    };
    DrawTextW(
        canvas.mem_dc,
        wide(spec.sec_targets).as_ptr(),
        -1,
        &mut rc_tlabel,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );

    if spec.show_commands_card {
        let mut rc_clabel = RECT {
            left: pad,
            top: spec.cmd_label_y,
            right: tx_right,
            bottom: spec.cmd_label_y + scale(16, dpi),
        };
        DrawTextW(
            canvas.mem_dc,
            wide(spec.sec_commands).as_ptr(),
            -1,
            &mut rc_clabel,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
    }

    if saved != 0 {
        RestoreDC(canvas.mem_dc, saved);
    } else {
        SetBkMode(canvas.mem_dc, old_mode);
    }
    canvas.blit_to(hdc, 0, 0);
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_progress_dialog_chrome(
    hdc: HDC,
    client_rc: &RECT,
    dark: bool,
    title: &str,
    detail: &str,
    subtext: &str,
    pct: Option<f32>,
    marquee_phase: f32,
    dpi: u32,
    font_title: HFONT,
    font_body: HFONT,
) {
    let w = (client_rc.right - client_rc.left).max(1);
    let h = (client_rc.bottom - client_rc.top).max(1);
    let Some(mut canvas) = Canvas::new(hdc, w, h) else {
        return;
    };

    let (bg, track_bg, track_border, accent, fg_main, fg_sub) = if dark {
        (
            rgb(27, 27, 31),
            rgb(42, 44, 52),
            rgb(68, 70, 82),
            rgb(245, 158, 11),
            rgb(245, 245, 248),
            rgb(168, 174, 186),
        )
    } else {
        (
            rgb(246, 247, 250),
            rgb(224, 228, 236),
            rgb(196, 202, 212),
            rgb(217, 119, 6),
            rgb(24, 24, 28),
            rgb(96, 102, 114),
        )
    };

    canvas.fill_solid(bg);

    let pad = scale(18, dpi);
    let bar_y0 = scale(74, dpi) as f32;
    let bar_h = scale(10, dpi).max(8) as f32;
    let bar_x0 = pad as f32;
    let bar_x1 = (w - pad).max(pad + 60) as f32;
    let rad = bar_h * 0.5;

    canvas.fill_round_rect_aa(bar_x0, bar_y0, bar_x1, bar_y0 + bar_h, rad, track_bg, 1.0);
    canvas.stroke_round_rect_aa(bar_x0, bar_y0, bar_x1, bar_y0 + bar_h, rad, 1.0, track_border, 1.0);

    let span = (bar_x1 - bar_x0 - 2.0).max(10.0);
    if let Some(p) = pct {
        let fill_w = (span * p.clamp(0.0, 1.0)).max(bar_h);
        canvas.fill_round_rect_aa(
            bar_x0 + 1.0,
            bar_y0 + 1.0,
            (bar_x0 + 1.0 + fill_w).min(bar_x1 - 1.0),
            bar_y0 + bar_h - 1.0,
            (bar_h - 2.0) * 0.5,
            accent,
            1.0,
        );
    } else {
        let pill_w = (span * 0.28).max(32.0);
        let travel = span - pill_w;
        let phase = marquee_phase.rem_euclid(1.0);
        let t = if phase <= 0.5 { phase * 2.0 } else { (1.0 - phase) * 2.0 };
        let sx = bar_x0 + 1.0 + travel * t;
        canvas.fill_round_rect_aa(
            sx,
            bar_y0 + 1.0,
            sx + pill_w,
            bar_y0 + bar_h - 1.0,
            (bar_h - 2.0) * 0.5,
            accent,
            1.0,
        );
    }

    let saved = SaveDC(canvas.mem_dc);
    let old_mode = SetBkMode(canvas.mem_dc, TRANSPARENT as i32);
    if !font_title.is_null() {
        SelectObject(canvas.mem_dc, font_title as _);
    }
    SetTextColor(canvas.mem_dc, fg_main);
    let mut rc_title = RECT {
        left: pad,
        top: scale(14, dpi),
        right: w - pad,
        bottom: scale(38, dpi),
    };
    DrawTextW(
        canvas.mem_dc,
        wide(title).as_ptr(),
        -1,
        &mut rc_title,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    if !font_body.is_null() {
        SelectObject(canvas.mem_dc, font_body as _);
    }
    SetTextColor(canvas.mem_dc, fg_sub);
    let mut rc_detail = RECT {
        left: pad,
        top: scale(42, dpi),
        right: w - pad,
        bottom: scale(64, dpi),
    };
    DrawTextW(
        canvas.mem_dc,
        wide(detail).as_ptr(),
        -1,
        &mut rc_detail,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_PATH_ELLIPSIS,
    );

    let mut rc_sub = RECT {
        left: pad,
        top: scale(96, dpi),
        right: w - pad - scale(110, dpi),
        bottom: h - scale(14, dpi),
    };
    DrawTextW(
        canvas.mem_dc,
        wide(subtext).as_ptr(),
        -1,
        &mut rc_sub,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    if saved != 0 {
        RestoreDC(canvas.mem_dc, saved);
    } else {
        SetBkMode(canvas.mem_dc, old_mode);
    }
    canvas.blit_to(hdc, 0, 0);
}

// =========================================================================
// Page/Card Dialog Renderer (KPI Strip, Stacked Bars, H-Bar Charts, Keycaps)
// =========================================================================

#[derive(Clone, Copy)]
pub enum CardBadgeTone {
    Accent,
    Success,
    Info,
    Warn,
    Danger,
    Neutral,
}

#[derive(Clone, Copy)]
pub enum CardIconKind {
    Database,
    Memory,
    Compression,
    Activity,
    Shield,
    Keyboard,
    Sparkle,
    Info,
}

pub struct KpiTile {
    pub icon: CardIconKind,
    pub label: String,
    pub value: String,
    pub subtext: String,
    pub tone: CardBadgeTone,
}

pub struct StackedSegment {
    pub label: String,
    pub value: f64,
    pub value_str: String,
    pub tone: CardBadgeTone,
}

pub struct StackedBar {
    pub title: String,
    pub total_label: String,
    pub segments: Vec<StackedSegment>,
}

pub struct HBarRow {
    pub label: String,
    pub value_text: String,
    pub ratio: f64,
    pub tone: CardBadgeTone,
    pub badge: Option<String>,
    pub dimmed: bool,
}

pub enum CardSection {
    KpiStrip {
        tiles: Vec<KpiTile>,
    },
    BarChart {
        icon: CardIconKind,
        title: String,
        label_col_w: i32,
        stacked: Option<StackedBar>,
        bars: Vec<HBarRow>,
        kv_rows: Vec<(String, String, Option<CardBadgeTone>)>,
    },
    KeyValue {
        icon: CardIconKind,
        title: String,
        label_col_w: i32,
        rows: Vec<(String, String, Option<CardBadgeTone>)>,
    },
    KeyTable {
        icon: CardIconKind,
        title: String,
        key_col_w: i32,
        rows: Vec<(String, String)>,
    },
    Highlights {
        icon: CardIconKind,
        title: String,
        items: Vec<(String, String)>,
    },
}

#[derive(Clone, Copy)]
struct CardColors {
    win_bg: u32,
    surface_bg: u32,
    card_bg: u32,
    card_border: u32,
    row_sep: u32,
    track_bg: u32,
    fg_main: u32,
    fg_sub: u32,
    fg_muted: u32,
    keycap_bg: u32,
    keycap_border: u32,
    keycap_fg: u32,
    accent: u32,
    success: u32,
    info: u32,
    warn: u32,
    danger: u32,
}

impl CardColors {
    fn for_mode(dark: bool) -> Self {
        if dark {
            Self {
                win_bg: rgb(24, 24, 27),
                surface_bg: rgb(31, 32, 37),
                card_bg: rgb(34, 35, 41),
                card_border: rgb(52, 54, 64),
                row_sep: rgb(44, 46, 54),
                track_bg: rgb(46, 48, 58),
                fg_main: rgb(242, 244, 248),
                fg_sub: rgb(186, 192, 204),
                fg_muted: rgb(146, 152, 166),
                keycap_bg: rgb(44, 46, 56),
                keycap_border: rgb(74, 78, 92),
                keycap_fg: rgb(247, 191, 82),
                accent: rgb(245, 158, 11),
                success: rgb(34, 197, 94),
                info: rgb(56, 189, 248),
                warn: rgb(251, 191, 36),
                danger: rgb(239, 68, 68),
            }
        } else {
            Self {
                win_bg: rgb(243, 244, 247),
                surface_bg: rgb(255, 255, 255),
                card_bg: rgb(255, 255, 255),
                card_border: rgb(218, 222, 230),
                row_sep: rgb(236, 238, 244),
                track_bg: rgb(230, 234, 242),
                fg_main: rgb(24, 24, 28),
                fg_sub: rgb(72, 78, 90),
                fg_muted: rgb(104, 112, 126),
                keycap_bg: rgb(242, 244, 248),
                keycap_border: rgb(200, 206, 218),
                keycap_fg: rgb(180, 83, 9),
                accent: rgb(217, 119, 6),
                success: rgb(22, 163, 74),
                info: rgb(2, 132, 199),
                warn: rgb(202, 138, 4),
                danger: rgb(220, 38, 38),
            }
        }
    }

    fn tone_color(&self, tone: CardBadgeTone) -> u32 {
        match tone {
            CardBadgeTone::Accent => self.accent,
            CardBadgeTone::Success => self.success,
            CardBadgeTone::Info => self.info,
            CardBadgeTone::Warn => self.warn,
            CardBadgeTone::Danger => self.danger,
            CardBadgeTone::Neutral => self.fg_muted,
        }
    }
}

fn draw_vector_icon(canvas: &mut Canvas, kind: CardIconKind, cx: f32, cy: f32, r: f32, color: u32) {
    let sw = (r * 0.22).max(1.3);
    match kind {
        CardIconKind::Database => {
            canvas.stroke_round_rect_aa(cx - r * 0.72, cy - r * 0.78, cx + r * 0.72, cy + r * 0.78, r * 0.25, sw, color, 0.95);
            canvas.stroke_line_aa(cx - r * 0.68, cy - r * 0.25, cx + r * 0.68, cy - r * 0.25, sw * 0.9, color, 0.85);
            canvas.stroke_line_aa(cx - r * 0.68, cy + r * 0.26, cx + r * 0.68, cy + r * 0.26, sw * 0.9, color, 0.85);
        }
        CardIconKind::Memory => {
            canvas.stroke_round_rect_aa(cx - r * 0.58, cy - r * 0.58, cx + r * 0.58, cy + r * 0.58, r * 0.18, sw, color, 0.95);
            canvas.fill_round_rect_aa(cx - r * 0.26, cy - r * 0.26, cx + r * 0.26, cy + r * 0.26, r * 0.08, color, 0.9);
            for d in [-0.32f32, 0.32] {
                canvas.stroke_line_aa(cx - r * 0.85, cy + r * d, cx - r * 0.60, cy + r * d, sw * 0.9, color, 0.85);
                canvas.stroke_line_aa(cx + r * 0.60, cy + r * d, cx + r * 0.85, cy + r * d, sw * 0.9, color, 0.85);
                canvas.stroke_line_aa(cx + r * d, cy - r * 0.85, cx + r * d, cy - r * 0.60, sw * 0.9, color, 0.85);
                canvas.stroke_line_aa(cx + r * d, cy + r * 0.60, cx + r * d, cy + r * 0.85, sw * 0.9, color, 0.85);
            }
        }
        CardIconKind::Compression => {
            canvas.fill_round_rect_aa(cx - r * 0.78, cy - r * 0.62, cx - r * 0.30, cy + r * 0.62, r * 0.12, color, 0.45);
            canvas.fill_round_rect_aa(cx - r * 0.22, cy - r * 0.20, cx + r * 0.26, cy + r * 0.62, r * 0.12, color, 0.80);
            canvas.fill_round_rect_aa(cx + r * 0.34, cy - r * 0.42, cx + r * 0.82, cy + r * 0.62, r * 0.12, color, 1.0);
        }
        CardIconKind::Activity => {
            let pts = [
                (cx - r * 0.85, cy + r * 0.05),
                (cx - r * 0.40, cy + r * 0.05),
                (cx - r * 0.14, cy - r * 0.68),
                (cx + r * 0.18, cy + r * 0.65),
                (cx + r * 0.44, cy - r * 0.05),
                (cx + r * 0.85, cy - r * 0.05),
            ];
            canvas.stroke_polyline_aa(&pts, false, sw, color, 0.98);
        }
        CardIconKind::Shield => {
            let poly = [
                (cx, cy - r * 0.82),
                (cx + r * 0.68, cy - r * 0.48),
                (cx + r * 0.54, cy + r * 0.32),
                (cx, cy + r * 0.84),
                (cx - r * 0.54, cy + r * 0.32),
                (cx - r * 0.68, cy - r * 0.48),
            ];
            canvas.stroke_polyline_aa(&poly, true, sw, color, 0.95);
            let chk = [
                (cx - r * 0.26, cy + r * 0.02),
                (cx - r * 0.04, cy + r * 0.26),
                (cx + r * 0.30, cy - r * 0.20),
            ];
            canvas.stroke_polyline_aa(&chk, false, sw, color, 0.95);
        }
        CardIconKind::Keyboard => {
            canvas.stroke_round_rect_aa(cx - r * 0.86, cy - r * 0.52, cx + r * 0.86, cy + r * 0.52, r * 0.18, sw, color, 0.95);
            for dx in [-0.46f32, -0.15, 0.15, 0.46] {
                canvas.fill_circle_aa(cx + r * dx, cy - r * 0.14, (r * 0.10).max(1.1), color, 0.9);
            }
            canvas.fill_round_rect_aa(cx - r * 0.44, cy + r * 0.14, cx + r * 0.44, cy + r * 0.30, r * 0.06, color, 0.9);
        }
        CardIconKind::Sparkle => {
            let star = [
                (cx, cy - r * 0.86),
                (cx + r * 0.24, cy - r * 0.24),
                (cx + r * 0.86, cy),
                (cx + r * 0.24, cy + r * 0.24),
                (cx, cy + r * 0.86),
                (cx - r * 0.24, cy + r * 0.24),
                (cx - r * 0.86, cy),
                (cx - r * 0.24, cy - r * 0.24),
            ];
            canvas.fill_poly_aa(&star, color, 0.92);
        }
        CardIconKind::Info => {
            canvas.stroke_round_rect_aa(cx - r * 0.78, cy - r * 0.78, cx + r * 0.78, cy + r * 0.78, r * 0.78, sw, color, 0.95);
            canvas.fill_circle_aa(cx, cy - r * 0.36, (r * 0.13).max(1.2), color, 0.95);
            canvas.stroke_line_aa(cx, cy - r * 0.08, cx, cy + r * 0.42, sw * 1.05, color, 0.95);
        }
    }
}

unsafe fn measure_pill_badge(
    canvas: &Canvas,
    max_w: i32,
    text: &str,
    font: HFONT,
    dpi: u32,
) -> i32 {
    let old_f = if !font.is_null() {
        SelectObject(canvas.mem_dc, font as _)
    } else {
        null_mut()
    };
    let wtxt = wide(text);
    let mut calc = RECT {
        left: 0,
        top: 0,
        right: max_w.max(scale(40, dpi)),
        bottom: scale(24, dpi),
    };
    DrawTextW(
        canvas.mem_dc,
        wtxt.as_ptr(),
        -1,
        &mut calc,
        DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
    );
    if !old_f.is_null() {
        SelectObject(canvas.mem_dc, old_f);
    }
    let pad_x = scale(8, dpi);
    ((calc.right - calc.left) + pad_x * 2).min(max_w.max(scale(28, dpi)))
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_pill_badge(
    canvas: &mut Canvas,
    dark: bool,
    c: &CardColors,
    x: i32,
    y: i32,
    h: i32,
    max_w: i32,
    text: &str,
    tone: CardBadgeTone,
    font: HFONT,
    dpi: u32,
) -> i32 {
    let tone_col = c.tone_color(tone);
    let old_f = if !font.is_null() {
        SelectObject(canvas.mem_dc, font as _)
    } else {
        null_mut()
    };
    let wtxt = wide(text);
    let mut calc = RECT {
        left: 0,
        top: 0,
        right: max_w.max(scale(40, dpi)),
        bottom: h,
    };
    DrawTextW(
        canvas.mem_dc,
        wtxt.as_ptr(),
        -1,
        &mut calc,
        DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
    );
    let pad_x = scale(8, dpi);
    let pw = ((calc.right - calc.left) + pad_x * 2).min(max_w.max(scale(28, dpi)));
    let rad = (h as f32 * 0.42).max(4.0);
    canvas.fill_round_rect_aa(
        x as f32,
        y as f32,
        (x + pw) as f32,
        (y + h) as f32,
        rad,
        tone_col,
        if dark { 0.18 } else { 0.12 },
    );
    canvas.stroke_round_rect_aa(
        x as f32,
        y as f32,
        (x + pw) as f32,
        (y + h) as f32,
        rad,
        1.0,
        tone_col,
        if dark { 0.55 } else { 0.45 },
    );
    let text_col = if matches!(tone, CardBadgeTone::Neutral) {
        c.fg_sub
    } else {
        tone_col
    };
    SetTextColor(canvas.mem_dc, text_col);
    let mut tr = RECT {
        left: x + pad_x / 2,
        top: y,
        right: x + pw - pad_x / 2,
        bottom: y + h,
    };
    DrawTextW(
        canvas.mem_dc,
        wtxt.as_ptr(),
        -1,
        &mut tr,
        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    if !old_f.is_null() {
        SelectObject(canvas.mem_dc, old_f);
    }
    pw
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_card_hero(
    hdc: HDC,
    client_w: i32,
    hero_h: i32,
    dpi: u32,
    dark: bool,
    app_icon: HICON,
    title: &str,
    subtitle: &str,
    badges: &[(String, CardBadgeTone)],
    font_title: HFONT,
    font_body: HFONT,
    font_micro: HFONT,
) {
    let w = client_w.max(1);
    let h = hero_h.max(1);
    let Some(mut canvas) = Canvas::new(hdc, w, h) else {
        return;
    };
    let c = CardColors::for_mode(dark);
    canvas.fill_solid(c.surface_bg);
    canvas.fill_rect_alpha(0, h - 1, w, h, c.card_border, 1.0);

    let pad = scale(16, dpi);
    let icon_sz = scale(32, dpi);
    if !app_icon.is_null() {
        let iy = (h - icon_sz) / 2;
        DrawIconEx(
            canvas.mem_dc,
            pad,
            iy,
            app_icon,
            icon_sz,
            icon_sz,
            0,
            null_mut(),
            DI_NORMAL,
        );
    }

    let saved = SaveDC(canvas.mem_dc);
    let old_mode = SetBkMode(canvas.mem_dc, TRANSPARENT as i32);
    let tx_left = pad + icon_sz + scale(12, dpi);
    if !font_title.is_null() {
        SelectObject(canvas.mem_dc, font_title as _);
    }
    let wt = wide(title);
    let mut calc = RECT {
        left: 0,
        top: 0,
        right: (w - tx_left - pad).max(60),
        bottom: scale(26, dpi),
    };
    DrawTextW(
        canvas.mem_dc,
        wt.as_ptr(),
        -1,
        &mut calc,
        DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
    );
    let title_w = (calc.right - calc.left).min((w - tx_left - pad).max(60));
    SetTextColor(canvas.mem_dc, c.fg_main);
    let mut rc_t = RECT {
        left: tx_left,
        top: scale(11, dpi),
        right: tx_left + title_w + 4,
        bottom: scale(35, dpi),
    };
    DrawTextW(
        canvas.mem_dc,
        wt.as_ptr(),
        -1,
        &mut rc_t,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    let mut bx = rc_t.right + scale(10, dpi);
    let bh = scale(18, dpi);
    let by = scale(14, dpi);
    for (btxt, btone) in badges {
        let avail = w - pad - bx;
        if avail < scale(42, dpi) {
            break;
        }
        let bw = draw_pill_badge(&mut canvas, dark, &c, bx, by, bh, avail, btxt, *btone, font_micro, dpi);
        bx += bw + scale(6, dpi);
    }

    if !font_body.is_null() {
        SelectObject(canvas.mem_dc, font_body as _);
    }
    SetTextColor(canvas.mem_dc, c.fg_muted);
    let mut rc_sub = RECT {
        left: tx_left,
        top: scale(36, dpi),
        right: w - pad,
        bottom: h - scale(8, dpi),
    };
    DrawTextW(
        canvas.mem_dc,
        wide(subtitle).as_ptr(),
        -1,
        &mut rc_sub,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    if saved != 0 {
        RestoreDC(canvas.mem_dc, saved);
    } else {
        SetBkMode(canvas.mem_dc, old_mode);
    }
    canvas.blit_to(hdc, 0, 0);
}

pub unsafe fn draw_card_footer(hdc: HDC, client_w: i32, footer_h: i32, dark: bool) {
    let w = client_w.max(1);
    let h = footer_h.max(1);
    let Some(mut canvas) = Canvas::new(hdc, w, h) else {
        return;
    };
    let c = CardColors::for_mode(dark);
    canvas.fill_solid(c.surface_bg);
    canvas.fill_rect_alpha(0, 0, w, 1, c.card_border, 1.0);
    canvas.blit_to(hdc, 0, 0);
}

pub fn measure_card_canvas_height(sections: &[CardSection], dpi: u32) -> i32 {
    let outer_pad = scale(12, dpi);
    let card_gap = scale(10, dpi);
    let card_pad = scale(12, dpi);
    let hdr_h = scale(28, dpi);
    let row_h = scale(24, dpi);
    let bar_row_h = scale(26, dpi);

    let mut y = outer_pad;
    for (idx, sec) in sections.iter().enumerate() {
        if idx > 0 {
            y += card_gap;
        }
        let sh = match sec {
            CardSection::KpiStrip { .. } => scale(68, dpi),
            CardSection::BarChart { stacked, bars, kv_rows, .. } => {
                let mut h = card_pad * 2 + hdr_h;
                if stacked.is_some() {
                    h += scale(58, dpi);
                }
                if !bars.is_empty() {
                    h += (bars.len() as i32) * bar_row_h + scale(10, dpi);
                }
                if !kv_rows.is_empty() {
                    h += scale(8, dpi) + (kv_rows.len() as i32) * row_h;
                }
                h
            }
            CardSection::KeyValue { rows, .. } => {
                card_pad * 2 + hdr_h + (rows.len() as i32) * row_h
            }
            CardSection::KeyTable { rows, .. } => {
                card_pad * 2 + hdr_h + (rows.len() as i32) * scale(25, dpi)
            }
            CardSection::Highlights { items, .. } => {
                card_pad * 2 + hdr_h + (items.len() as i32) * scale(36, dpi)
            }
        };
        y += sh;
    }
    y + outer_pad
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_card_canvas(
    hdc: HDC,
    client_w: i32,
    client_h: i32,
    scroll_y: i32,
    dpi: u32,
    dark: bool,
    sections: &[CardSection],
    font_body: HFONT,
    font_bold: HFONT,
    font_micro: HFONT,
    font_kpi: HFONT,
    font_mono: HFONT,
) {
    let w = client_w.max(1);
    let h = client_h.max(1);
    let Some(mut canvas) = Canvas::new(hdc, w, h) else {
        return;
    };
    let c = CardColors::for_mode(dark);
    canvas.fill_solid(c.win_bg);

    let outer_pad = scale(12, dpi);
    let card_gap = scale(10, dpi);
    let card_pad = scale(12, dpi);
    let hdr_h = scale(28, dpi);
    let row_h = scale(24, dpi);
    let bar_row_h = scale(26, dpi);
    let crad = (scale(7, dpi) as f32).max(5.0);
    let card_x0 = outer_pad;
    let card_x1 = (w - outer_pad).max(card_x0 + 80);

    let saved = SaveDC(canvas.mem_dc);
    let old_mode = SetBkMode(canvas.mem_dc, TRANSPARENT as i32);
    if !font_body.is_null() {
        SelectObject(canvas.mem_dc, font_body as _);
    }

    let draw_sec_header = |cv: &mut Canvas, icon: CardIconKind, title: &str, top_y: i32| {
        let icon_r = scale(6, dpi) as f32;
        draw_vector_icon(
            cv,
            icon,
            (card_x0 + card_pad + scale(7, dpi)) as f32,
            (top_y + card_pad + scale(9, dpi)) as f32,
            icon_r,
            c.accent,
        );
        if !font_bold.is_null() {
            SelectObject(cv.mem_dc, font_bold as _);
        }
        SetTextColor(cv.mem_dc, c.fg_main);
        let mut r_hdr = RECT {
            left: card_x0 + card_pad + scale(20, dpi),
            top: top_y + card_pad - scale(1, dpi),
            right: card_x1 - card_pad,
            bottom: top_y + card_pad + scale(19, dpi),
        };
        DrawTextW(
            cv.mem_dc,
            wide(title).as_ptr(),
            -1,
            &mut r_hdr,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        let div_y = top_y + card_pad + hdr_h - scale(4, dpi);
        cv.fill_rect_alpha(card_x0 + card_pad, div_y, card_x1 - card_pad, div_y + 1, c.row_sep, 1.0);
    };

    let mut cy = outer_pad - scroll_y;
    for sec in sections {
        let sec_h = match sec {
            CardSection::KpiStrip { .. } => scale(68, dpi),
            CardSection::BarChart { stacked, bars, kv_rows, .. } => {
                let mut ch = card_pad * 2 + hdr_h;
                if stacked.is_some() {
                    ch += scale(58, dpi);
                }
                if !bars.is_empty() {
                    ch += (bars.len() as i32) * bar_row_h + scale(10, dpi);
                }
                if !kv_rows.is_empty() {
                    ch += scale(8, dpi) + (kv_rows.len() as i32) * row_h;
                }
                ch
            }
            CardSection::KeyValue { rows, .. } => card_pad * 2 + hdr_h + (rows.len() as i32) * row_h,
            CardSection::KeyTable { rows, .. } => {
                card_pad * 2 + hdr_h + (rows.len() as i32) * scale(25, dpi)
            }
            CardSection::Highlights { items, .. } => {
                card_pad * 2 + hdr_h + (items.len() as i32) * scale(36, dpi)
            }
        };

        if cy + sec_h < -8 || cy > h + 8 {
            cy += sec_h + card_gap;
            continue;
        }

        match sec {
            CardSection::KpiStrip { tiles } if !tiles.is_empty() => {
                let n = tiles.len() as i32;
                let tile_gap = scale(8, dpi);
                let avail_w = card_x1 - card_x0;
                let tile_w = ((avail_w - tile_gap * (n - 1)) / n).max(40);
                for (i, tile) in tiles.iter().enumerate() {
                    let tx0 = card_x0 + (i as i32) * (tile_w + tile_gap);
                    let tx1 = if i + 1 == tiles.len() { card_x1 } else { tx0 + tile_w };
                    canvas.fill_round_rect_aa(tx0 as f32, cy as f32, tx1 as f32, (cy + sec_h) as f32, crad, c.card_bg, 1.0);
                    canvas.stroke_round_rect_aa(tx0 as f32, cy as f32, tx1 as f32, (cy + sec_h) as f32, crad, 1.0, c.card_border, 1.0);
                    let tcol = c.tone_color(tile.tone);
                    canvas.fill_round_rect_aa(
                        (tx0 + scale(8, dpi)) as f32,
                        (cy + 1) as f32,
                        (tx1 - scale(8, dpi)) as f32,
                        (cy + 4) as f32,
                        1.5,
                        tcol,
                        0.95,
                    );
                    draw_vector_icon(
                        &mut canvas,
                        tile.icon,
                        (tx1 - scale(14, dpi)) as f32,
                        (cy + scale(15, dpi)) as f32,
                        scale(5, dpi) as f32,
                        tcol,
                    );

                    let tpad = scale(10, dpi);
                    if !font_micro.is_null() {
                        SelectObject(canvas.mem_dc, font_micro as _);
                    }
                    SetTextColor(canvas.mem_dc, c.fg_muted);
                    let mut rl = RECT {
                        left: tx0 + tpad,
                        top: cy + scale(7, dpi),
                        right: tx1 - scale(22, dpi),
                        bottom: cy + scale(23, dpi),
                    };
                    DrawTextW(canvas.mem_dc, wide(&tile.label).as_ptr(), -1, &mut rl, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);

                    if !font_kpi.is_null() {
                        SelectObject(canvas.mem_dc, font_kpi as _);
                    }
                    SetTextColor(canvas.mem_dc, c.fg_main);
                    let mut rv = RECT {
                        left: tx0 + tpad,
                        top: cy + scale(23, dpi),
                        right: tx1 - tpad,
                        bottom: cy + scale(46, dpi),
                    };
                    DrawTextW(canvas.mem_dc, wide(&tile.value).as_ptr(), -1, &mut rv, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);

                    if !font_micro.is_null() {
                        SelectObject(canvas.mem_dc, font_micro as _);
                    }
                    SetTextColor(canvas.mem_dc, c.fg_muted);
                    let mut rs = RECT {
                        left: tx0 + tpad,
                        top: cy + scale(46, dpi),
                        right: tx1 - tpad,
                        bottom: cy + scale(62, dpi),
                    };
                    DrawTextW(canvas.mem_dc, wide(&tile.subtext).as_ptr(), -1, &mut rs, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
                }
            }
            CardSection::BarChart { icon, title, label_col_w, stacked, bars, kv_rows } => {
                canvas.fill_round_rect_aa(card_x0 as f32, cy as f32, card_x1 as f32, (cy + sec_h) as f32, crad, c.card_bg, 1.0);
                canvas.stroke_round_rect_aa(card_x0 as f32, cy as f32, card_x1 as f32, (cy + sec_h) as f32, crad, 1.0, c.card_border, 1.0);
                draw_sec_header(&mut canvas, *icon, title, cy);

                let mut ry = cy + card_pad + hdr_h + scale(2, dpi);
                let inner_x0 = card_x0 + card_pad;
                let inner_x1 = card_x1 - card_pad;

                if let Some(st) = stacked {
                    if !font_micro.is_null() {
                        SelectObject(canvas.mem_dc, font_micro as _);
                    }
                    SetTextColor(canvas.mem_dc, c.fg_sub);
                    let mut r_st = RECT { left: inner_x0, top: ry, right: (inner_x0 + inner_x1) / 2 + scale(40, dpi), bottom: ry + scale(16, dpi) };
                    DrawTextW(canvas.mem_dc, wide(&st.title).as_ptr(), -1, &mut r_st, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
                    SetTextColor(canvas.mem_dc, c.fg_muted);
                    let mut r_tot = RECT { left: (inner_x0 + inner_x1) / 2 - scale(40, dpi), top: ry, right: inner_x1, bottom: ry + scale(16, dpi) };
                    DrawTextW(canvas.mem_dc, wide(&st.total_label).as_ptr(), -1, &mut r_tot, DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);

                    let bar_y0 = ry + scale(19, dpi);
                    let bar_h = scale(12, dpi).max(9);
                    canvas.fill_round_rect_aa(inner_x0 as f32, bar_y0 as f32, inner_x1 as f32, (bar_y0 + bar_h) as f32, (bar_h as f32) * 0.45, c.track_bg, 1.0);

                    let total_v: f64 = st.segments.iter().map(|s| s.value.max(0.0)).sum::<f64>().max(1e-9);
                    let track_w = (inner_x1 - inner_x0 - 2) as f32;
                    let mut sx = (inner_x0 + 1) as f32;
                    let visible_segs: Vec<&StackedSegment> = st.segments.iter().filter(|s| s.value > 0.0).collect();
                    for (si, seg) in visible_segs.iter().enumerate() {
                        let frac = (seg.value / total_v).clamp(0.0, 1.0) as f32;
                        let seg_w = if si + 1 == visible_segs.len() {
                            ((inner_x1 - 1) as f32 - sx).max(0.0)
                        } else {
                            (track_w * frac - 1.5).max(3.0).min((inner_x1 - 1) as f32 - sx)
                        };
                        if seg_w >= 2.0 {
                            canvas.fill_round_rect_aa(
                                sx,
                                (bar_y0 + 1) as f32,
                                sx + seg_w,
                                (bar_y0 + bar_h - 1) as f32,
                                ((bar_h - 2) as f32 * 0.4).min(seg_w * 0.45),
                                c.tone_color(seg.tone),
                                0.95,
                            );
                        }
                        sx += seg_w + 1.5;
                    }

                    // Compact horizontal legend below stacked bar
                    let leg_y = bar_y0 + bar_h + scale(5, dpi);
                    let mut lx = inner_x0;
                    for seg in &st.segments {
                        let txt = format!("{}: {}", seg.label, seg.value_str);
                        let wt = wide(&txt);
                        let mut c_rc = RECT { left: 0, top: 0, right: scale(260, dpi), bottom: scale(16, dpi) };
                        DrawTextW(canvas.mem_dc, wt.as_ptr(), -1, &mut c_rc, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
                        let need = scale(12, dpi) + (c_rc.right - c_rc.left) + scale(12, dpi);
                        if lx + need > inner_x1 && lx > inner_x0 {
                            break;
                        }
                        canvas.fill_circle_aa((lx + scale(4, dpi)) as f32, (leg_y + scale(8, dpi)) as f32, scale(3, dpi).max(3) as f32, c.tone_color(seg.tone), 1.0);
                        SetTextColor(canvas.mem_dc, c.fg_sub);
                        let mut r_leg = RECT { left: lx + scale(10, dpi), top: leg_y, right: (lx + need).min(inner_x1), bottom: leg_y + scale(16, dpi) };
                        DrawTextW(canvas.mem_dc, wt.as_ptr(), -1, &mut r_leg, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
                        lx += need;
                    }
                    ry += scale(58, dpi);
                }

                let lcol_w = scale(*label_col_w, dpi).min((inner_x1 - inner_x0) / 3);
                let val_col_w = scale(188, dpi).min((inner_x1 - inner_x0) / 2);
                let track_x0 = inner_x0 + lcol_w + scale(10, dpi);
                let track_x1 = (inner_x1 - val_col_w - scale(10, dpi)).max(track_x0 + scale(60, dpi));

                for (bi, bar) in bars.iter().enumerate() {
                    if bi > 0 {
                        canvas.fill_rect_alpha(inner_x0, ry - 1, inner_x1, ry, c.row_sep, 0.7);
                    }
                    if !font_body.is_null() {
                        SelectObject(canvas.mem_dc, font_body as _);
                    }
                    SetTextColor(canvas.mem_dc, if bar.dimmed { c.fg_muted } else { c.fg_sub });
                    let mut rl = RECT { left: inner_x0, top: ry, right: inner_x0 + lcol_w, bottom: ry + bar_row_h };
                    DrawTextW(canvas.mem_dc, wide(&bar.label).as_ptr(), -1, &mut rl, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);

                    let bar_h = scale(9, dpi).max(7);
                    let by0 = ry + (bar_row_h - bar_h) / 2;
                    canvas.fill_round_rect_aa(track_x0 as f32, by0 as f32, track_x1 as f32, (by0 + bar_h) as f32, (bar_h as f32) * 0.5, c.track_bg, 1.0);
                    let r_clamped = bar.ratio.clamp(0.0, 1.0) as f32;
                    if r_clamped > 0.001 {
                        let span = ((track_x1 - track_x0 - 2) as f32 * r_clamped).max((bar_h - 2) as f32);
                        canvas.fill_round_rect_aa(
                            (track_x0 + 1) as f32,
                            (by0 + 1) as f32,
                            ((track_x0 + 1) as f32 + span).min((track_x1 - 1) as f32),
                            (by0 + bar_h - 1) as f32,
                            ((bar_h - 2) as f32) * 0.5,
                            c.tone_color(bar.tone),
                            if bar.dimmed { 0.55 } else { 0.95 },
                        );
                    }

                    let mut val_right = inner_x1;
                    if let Some(btxt) = &bar.badge {
                        let max_bw = scale(104, dpi);
                        let bw = measure_pill_badge(&canvas, max_bw, btxt, font_micro, dpi);
                        let badge_x = inner_x1 - bw;
                        let badge_h = scale(18, dpi);
                        let badge_y = ry + (bar_row_h - badge_h) / 2;
                        draw_pill_badge(&mut canvas, dark, &c, badge_x, badge_y, badge_h, bw, btxt, bar.tone, font_micro, dpi);
                        val_right = badge_x - scale(8, dpi);
                    }
                    if !font_bold.is_null() {
                        SelectObject(canvas.mem_dc, font_bold as _);
                    }
                    SetTextColor(canvas.mem_dc, if bar.dimmed { c.fg_muted } else { c.fg_main });
                    let mut rv = RECT { left: track_x1 + scale(8, dpi), top: ry, right: val_right, bottom: ry + bar_row_h };
                    DrawTextW(canvas.mem_dc, wide(&bar.value_text).as_ptr(), -1, &mut rv, DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);

                    ry += bar_row_h;
                }

                if !kv_rows.is_empty() {
                    ry += scale(6, dpi);
                    for (ki, (k, v, btone)) in kv_rows.iter().enumerate() {
                        if ki > 0 || !bars.is_empty() {
                            canvas.fill_rect_alpha(inner_x0, ry, inner_x1, ry + 1, c.row_sep, 0.85);
                        }
                        if !font_body.is_null() {
                            SelectObject(canvas.mem_dc, font_body as _);
                        }
                        SetTextColor(canvas.mem_dc, c.fg_muted);
                        let mut rk = RECT { left: inner_x0, top: ry, right: inner_x0 + lcol_w, bottom: ry + row_h };
                        DrawTextW(canvas.mem_dc, wide(k).as_ptr(), -1, &mut rk, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
                        let vx = inner_x0 + lcol_w + scale(12, dpi);
                        if let Some(bt) = btone {
                            draw_pill_badge(&mut canvas, dark, &c, vx, ry + scale(3, dpi), row_h - scale(6, dpi), inner_x1 - vx, v, *bt, font_micro, dpi);
                        } else {
                            SetTextColor(canvas.mem_dc, c.fg_main);
                            let mut rv = RECT { left: vx, top: ry, right: inner_x1, bottom: ry + row_h };
                            let fmt = if v.contains('\\') || v.contains("://") { DT_PATH_ELLIPSIS } else { DT_END_ELLIPSIS };
                            DrawTextW(canvas.mem_dc, wide(v).as_ptr(), -1, &mut rv, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | fmt);
                        }
                        ry += row_h;
                    }
                }
            }
            CardSection::KeyValue { icon, title, label_col_w, rows } => {
                canvas.fill_round_rect_aa(card_x0 as f32, cy as f32, card_x1 as f32, (cy + sec_h) as f32, crad, c.card_bg, 1.0);
                canvas.stroke_round_rect_aa(card_x0 as f32, cy as f32, card_x1 as f32, (cy + sec_h) as f32, crad, 1.0, c.card_border, 1.0);
                draw_sec_header(&mut canvas, *icon, title, cy);

                let inner_x0 = card_x0 + card_pad;
                let inner_x1 = card_x1 - card_pad;
                let lcol_w = scale(*label_col_w, dpi).min((inner_x1 - inner_x0) / 2);
                let mut ry = cy + card_pad + hdr_h;

                for (ri, (k, v, btone)) in rows.iter().enumerate() {
                    if ri > 0 {
                        canvas.fill_rect_alpha(inner_x0, ry, inner_x1, ry + 1, c.row_sep, 0.85);
                    }
                    if !font_body.is_null() {
                        SelectObject(canvas.mem_dc, font_body as _);
                    }
                    SetTextColor(canvas.mem_dc, c.fg_muted);
                    let mut rk = RECT { left: inner_x0, top: ry, right: inner_x0 + lcol_w, bottom: ry + row_h };
                    DrawTextW(canvas.mem_dc, wide(k).as_ptr(), -1, &mut rk, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
                    let vx = inner_x0 + lcol_w + scale(12, dpi);
                    if let Some(bt) = btone {
                        draw_pill_badge(&mut canvas, dark, &c, vx, ry + scale(3, dpi), row_h - scale(6, dpi), inner_x1 - vx, v, *bt, font_micro, dpi);
                    } else {
                        SetTextColor(canvas.mem_dc, c.fg_main);
                        let mut rv = RECT { left: vx, top: ry, right: inner_x1, bottom: ry + row_h };
                        let fmt = if v.contains('\\') || v.contains("://") { DT_PATH_ELLIPSIS } else { DT_END_ELLIPSIS };
                        DrawTextW(canvas.mem_dc, wide(v).as_ptr(), -1, &mut rv, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | fmt);
                    }
                    ry += row_h;
                }
            }
            CardSection::KeyTable { icon, title, key_col_w, rows } => {
                canvas.fill_round_rect_aa(card_x0 as f32, cy as f32, card_x1 as f32, (cy + sec_h) as f32, crad, c.card_bg, 1.0);
                canvas.stroke_round_rect_aa(card_x0 as f32, cy as f32, card_x1 as f32, (cy + sec_h) as f32, crad, 1.0, c.card_border, 1.0);
                draw_sec_header(&mut canvas, *icon, title, cy);

                let inner_x0 = card_x0 + card_pad;
                let inner_x1 = card_x1 - card_pad;
                let kcol_w = scale(*key_col_w, dpi).min((inner_x1 - inner_x0) / 2);
                let kh = scale(25, dpi);
                let cap_h = scale(19, dpi);
                let mut ry = cy + card_pad + hdr_h;

                for (ri, (keys_str, desc)) in rows.iter().enumerate() {
                    if ri > 0 {
                        canvas.fill_rect_alpha(inner_x0, ry, inner_x1, ry + 1, c.row_sep, 0.75);
                    }
                    let mut kx = inner_x0;
                    let key_max_x = inner_x0 + kcol_w;
                    let parts: Vec<&str> = keys_str.split(" / ").collect();
                    for (pi, part) in parts.iter().enumerate() {
                        let ptrim = part.trim();
                        if ptrim.is_empty() || kx + scale(20, dpi) > key_max_x {
                            continue;
                        }
                        if pi > 0 {
                            if !font_micro.is_null() {
                                SelectObject(canvas.mem_dc, font_micro as _);
                            }
                            SetTextColor(canvas.mem_dc, c.fg_muted);
                            let mut rsl = RECT { left: kx + 1, top: ry, right: kx + scale(9, dpi), bottom: ry + kh };
                            DrawTextW(canvas.mem_dc, wide("/").as_ptr(), -1, &mut rsl, DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
                            kx += scale(10, dpi);
                        }
                        if !font_mono.is_null() {
                            SelectObject(canvas.mem_dc, font_mono as _);
                        }
                        let wp = wide(ptrim);
                        let mut cr = RECT { left: 0, top: 0, right: (key_max_x - kx).max(24), bottom: cap_h };
                        DrawTextW(canvas.mem_dc, wp.as_ptr(), -1, &mut cr, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
                        let pw = ((cr.right - cr.left) + scale(12, dpi)).min(key_max_x - kx).max(scale(22, dpi));
                        let cap_y = ry + (kh - cap_h) / 2;
                        canvas.fill_round_rect_aa(kx as f32, cap_y as f32, (kx + pw) as f32, (cap_y + cap_h) as f32, 4.0, c.keycap_bg, 1.0);
                        canvas.stroke_round_rect_aa(kx as f32, cap_y as f32, (kx + pw) as f32, (cap_y + cap_h) as f32, 4.0, 1.0, c.keycap_border, 1.0);
                        SetTextColor(canvas.mem_dc, c.keycap_fg);
                        let mut rc_cap = RECT { left: kx + 3, top: cap_y, right: kx + pw - 3, bottom: cap_y + cap_h };
                        DrawTextW(canvas.mem_dc, wp.as_ptr(), -1, &mut rc_cap, DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
                        kx += pw + scale(2, dpi);
                    }

                    if !font_body.is_null() {
                        SelectObject(canvas.mem_dc, font_body as _);
                    }
                    SetTextColor(canvas.mem_dc, c.fg_main);
                    let mut rd = RECT { left: inner_x0 + kcol_w + scale(14, dpi), top: ry, right: inner_x1, bottom: ry + kh };
                    DrawTextW(canvas.mem_dc, wide(desc).as_ptr(), -1, &mut rd, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
                    ry += kh;
                }
            }
            CardSection::Highlights { icon, title, items } => {
                canvas.fill_round_rect_aa(card_x0 as f32, cy as f32, card_x1 as f32, (cy + sec_h) as f32, crad, c.card_bg, 1.0);
                canvas.stroke_round_rect_aa(card_x0 as f32, cy as f32, card_x1 as f32, (cy + sec_h) as f32, crad, 1.0, c.card_border, 1.0);
                draw_sec_header(&mut canvas, *icon, title, cy);

                let inner_x0 = card_x0 + card_pad;
                let inner_x1 = card_x1 - card_pad;
                let ih = scale(36, dpi);
                let mut ry = cy + card_pad + hdr_h;

                for (ii, (lead, desc)) in items.iter().enumerate() {
                    if ii > 0 {
                        canvas.fill_rect_alpha(inner_x0, ry, inner_x1, ry + 1, c.row_sep, 0.75);
                    }
                    canvas.fill_circle_aa(
                        (inner_x0 + scale(5, dpi)) as f32,
                        (ry + scale(11, dpi)) as f32,
                        scale(3, dpi).max(3) as f32,
                        c.accent,
                        1.0,
                    );
                    if !font_bold.is_null() {
                        SelectObject(canvas.mem_dc, font_bold as _);
                    }
                    SetTextColor(canvas.mem_dc, c.fg_main);
                    let mut rl = RECT { left: inner_x0 + scale(14, dpi), top: ry + scale(2, dpi), right: inner_x1, bottom: ry + scale(18, dpi) };
                    DrawTextW(canvas.mem_dc, wide(lead).as_ptr(), -1, &mut rl, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);

                    if !font_body.is_null() {
                        SelectObject(canvas.mem_dc, font_body as _);
                    }
                    SetTextColor(canvas.mem_dc, c.fg_muted);
                    let mut rd = RECT { left: inner_x0 + scale(14, dpi), top: ry + scale(17, dpi), right: inner_x1, bottom: ry + ih - scale(2, dpi) };
                    DrawTextW(canvas.mem_dc, wide(desc).as_ptr(), -1, &mut rd, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
                    ry += ih;
                }
            }
            _ => {}
        }

        cy += sec_h + card_gap;
    }

    if saved != 0 {
        RestoreDC(canvas.mem_dc, saved);
    } else {
        SetBkMode(canvas.mem_dc, old_mode);
    }
    canvas.blit_to(hdc, 0, 0);
}
