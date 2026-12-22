use std::ffi::c_void;
use std::ptr::null_mut;
use std::time::Instant;

use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, CreatePen, CreateSolidBrush, DeleteDC,
    DeleteObject, DrawTextW, FillRect, GdiFlush, IntersectClipRect, LineTo, MoveToEx, RestoreDC,
    SaveDC, SelectObject, SetBkMode, SetStretchBltMode, SetTextColor, StretchDIBits, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, COLORONCOLOR, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC, HFONT, PS_SOLID, SRCCOPY, TRANSPARENT,
};

use crate::preview::DecodedImage;
use crate::theme::{rgb, scale, wide};

pub const MAX_ZOOM: f64 = 64.0;
const FIXED_SHIFT: i32 = 14;
const FIXED_ONE: i32 = 1 << FIXED_SHIFT;
const FIXED_HALF: i32 = 1 << (FIXED_SHIFT - 1);
const BAND_H: usize = 32;

struct AxisPlan {
    starts: Vec<i32>,
    lens: Vec<u16>,
    offsets: Vec<u32>,
    weights: Vec<i16>,
}

#[inline]
fn sinc(x: f64) -> f64 {
    let ax = x.abs();
    if ax < 1e-7 {
        1.0
    } else {
        let px = std::f64::consts::PI * x;
        px.sin() / px
    }
}

#[inline]
fn lanczos2(t: f64) -> f64 {
    let at = t.abs();
    if at >= 2.0 {
        0.0
    } else {
        sinc(t) * sinc(t * 0.5)
    }
}

fn build_axis_plan(
    dst0: i32,
    out_len: usize,
    vp_center: f64,
    center: f64,
    z: f64,
    src_len: i32,
) -> AxisPlan {
    let mut starts = Vec::with_capacity(out_len);
    let mut lens = Vec::with_capacity(out_len);
    let mut offsets = Vec::with_capacity(out_len);
    let mut weights = Vec::with_capacity(out_len * 8);
    let mut raw_w: Vec<f64> = Vec::with_capacity(16);

    let inv_z = 1.0 / z;
    let use_lanczos = z >= 0.125;
    let max_k = (src_len - 1).max(0);
    let radius = if use_lanczos { 2.0 * inv_z } else { 0.5 * inv_z };

    for o in 0..out_len {
        let c = center + ((dst0 + o as i32) as f64 + 0.5 - vp_center) * inv_z;
        let lo = c - radius;
        let hi = c + radius;
        let k0 = (lo.floor() as i32).clamp(0, max_k);
        let k1 = (hi.ceil() as i32).clamp(k0, max_k);

        raw_w.clear();
        let mut sum = 0.0_f64;
        if use_lanczos {
            for k in k0..=k1 {
                let w = lanczos2((k as f64 + 0.5 - c) * z);
                raw_w.push(w);
                sum += w;
            }
        } else {
            for k in k0..=k1 {
                let kf = k as f64;
                let w = ((kf + 1.0).min(hi) - kf.max(lo)).max(0.0);
                raw_w.push(w);
                sum += w;
            }
        }

        // Trim leading/trailing zero taps
        let mut first = 0usize;
        let mut last = raw_w.len();
        while first < last && raw_w[first].abs() < 1e-9 {
            first += 1;
        }
        while last > first && raw_w[last - 1].abs() < 1e-9 {
            last -= 1;
        }

        let off = weights.len() as u32;
        if first >= last || sum.abs() < 1e-9 {
            let nearest = (c.floor() as i32).clamp(0, max_k);
            starts.push(nearest);
            lens.push(1);
            offsets.push(off);
            weights.push(FIXED_ONE as i16);
            continue;
        }

        let s_idx = k0 + first as i32;
        let tap_slice = &raw_w[first..last];
        let inv_sum = FIXED_ONE as f64 / sum;
        let mut int_sum = 0i32;
        let mut peak_pos = 0usize;
        let mut peak_abs = -1.0_f64;
        for (ti, &wf) in tap_slice.iter().enumerate() {
            let scaled = wf * inv_sum;
            let q = scaled.round().clamp(-30_000.0, 30_000.0) as i16;
            int_sum += q as i32;
            weights.push(q);
            if wf.abs() > peak_abs {
                peak_abs = wf.abs();
                peak_pos = ti;
            }
        }
        let residual = FIXED_ONE - int_sum;
        if residual != 0 {
            let p_slot = &mut weights[off as usize + peak_pos];
            *p_slot = (*p_slot as i32 + residual).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        }
        starts.push(s_idx);
        lens.push(tap_slice.len() as u16);
        offsets.push(off);
    }

    AxisPlan {
        starts,
        lens,
        offsets,
        weights,
    }
}

#[inline]
fn display_to_source_px_q(rot_q: u8, dx: i32, dy: i32, img_w: i32, img_h: i32) -> (i32, i32) {
    match rot_q & 3 {
        1 => (dy, img_h - 1 - dx),
        2 => (img_w - 1 - dx, img_h - 1 - dy),
        3 => (img_w - 1 - dy, dx),
        _ => (dx, dy),
    }
}

pub fn rotate_bgra_copy(img: &DecodedImage, rotation_quarters: u8) -> (i32, i32, Vec<u8>) {
    let q = rotation_quarters & 3;
    if q == 0 || !has_valid_bgra(img) {
        return (img.width, img.height, img.bgra.clone());
    }
    let w = img.width as usize;
    let h = img.height as usize;
    let (dw, dh) = if (q & 1) != 0 { (h, w) } else { (w, h) };
    let mut out = vec![0u8; dw * dh * 4];
    for dy in 0..dh {
        let dst_row = dy * dw * 4;
        for dx in 0..dw {
            let (sx, sy) = match q {
                1 => (dy, h - 1 - dx),
                2 => (w - 1 - dx, h - 1 - dy),
                _ => (w - 1 - dy, dx),
            };
            let si = (sy * w + sx) * 4;
            let di = dst_row + dx * 4;
            out[di..di + 4].copy_from_slice(&img.bgra[si..si + 4]);
        }
    }
    (dw as i32, dh as i32, out)
}

#[inline]
pub(crate) fn has_valid_bgra(img: &DecodedImage) -> bool {
    if img.width <= 0 || img.height <= 0 {
        return false;
    }
    (img.width as usize)
        .checked_mul(img.height as usize)
        .and_then(|px| px.checked_mul(4))
        .is_some_and(|need| img.bgra.len() >= need)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelSample {
    pub x: u32,
    pub y: u32,
    pub buf_x: i32,
    pub buf_y: i32,
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
    pub luma: u8,
    pub approx_coord: bool,
}

impl PixelSample {
    pub fn hex_rgb(&self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    pub fn hex_rgba(&self) -> String {
        format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
    }

    pub fn clipboard_summary(&self, has_alpha: bool) -> String {
        let xy = if self.approx_coord {
            format!("~X: {}, ~Y: {}", self.x, self.y)
        } else {
            format!("X: {}, Y: {}", self.x, self.y)
        };
        if has_alpha {
            format!(
                "{xy} | RGBA({}, {}, {}, {}) | {} | Y: {}",
                self.r,
                self.g,
                self.b,
                self.a,
                self.hex_rgba(),
                self.luma
            )
        } else {
            format!(
                "{xy} | RGB({}, {}, {}) | {} | Y: {}",
                self.r,
                self.g,
                self.b,
                self.hex_rgb(),
                self.luma
            )
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LoupeMode {
    #[default]
    Auto,
    ForceOn,
    ForceOff,
}

pub struct ImageViewState {
    pub fit_mode: bool,
    pub zoom: f64,
    pub center_x: f64,
    pub center_y: f64,
    pub center_init: bool,
    pub rotation_quarters: u8,
    pub panning: bool,
    pub pan_start_pt: POINT,
    pub pan_start_cx: f64,
    pub pan_start_cy: f64,
    pub minimap_dragging: bool,
    pub loupe_mode: LoupeMode,
    pub inspected_px: Option<(i32, i32)>,
    pub minimap_on: bool,
    pub hover_pt: Option<POINT>,
    pub canvas_rc: RECT,
    pub minimap_rc: RECT,
    pub minimap_img_rc: RECT,
    pub copied_flash_text: Option<String>,
    pub copied_flash_until: Option<Instant>,
    pub vp_buf: Vec<u8>,
    pub minimap_buf: Vec<u8>,
    tmp_buf: Vec<i16>,
}

impl Default for ImageViewState {
    fn default() -> Self {
        let zero = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        Self {
            fit_mode: true,
            zoom: 1.0,
            center_x: 0.0,
            center_y: 0.0,
            center_init: false,
            rotation_quarters: 0,
            panning: false,
            pan_start_pt: POINT { x: 0, y: 0 },
            pan_start_cx: 0.0,
            pan_start_cy: 0.0,
            minimap_dragging: false,
            loupe_mode: LoupeMode::Auto,
            inspected_px: None,
            minimap_on: true,
            hover_pt: None,
            canvas_rc: zero,
            minimap_rc: zero,
            minimap_img_rc: zero,
            copied_flash_text: None,
            copied_flash_until: None,
            vp_buf: Vec::new(),
            minimap_buf: Vec::new(),
            tmp_buf: Vec::new(),
        }
    }
}

impl ImageViewState {
    #[inline]
    pub fn rotation_degrees(&self) -> u16 {
        ((self.rotation_quarters & 3) as u16) * 90
    }

    #[inline]
    pub fn display_dims(&self, img: &DecodedImage) -> (i32, i32) {
        if (self.rotation_quarters & 1) != 0 {
            (img.height, img.width)
        } else {
            (img.width, img.height)
        }
    }

    #[cfg(test)]
    #[inline]
    pub fn display_orig_dims(&self, img: &DecodedImage) -> (u32, u32) {
        if (self.rotation_quarters & 1) != 0 {
            (img.orig_height, img.orig_width)
        } else {
            (img.orig_width, img.orig_height)
        }
    }

    #[inline]
    pub fn display_to_source_px(&self, dx: i32, dy: i32, img: &DecodedImage) -> (i32, i32) {
        display_to_source_px_q(self.rotation_quarters & 3, dx, dy, img.width, img.height)
    }

    pub fn rotate_by(&mut self, delta_cw: u8, img: &DecodedImage, vp_rc: &RECT) {
        let delta = delta_cw & 3;
        if delta == 0 {
            return;
        }
        let (old_w_i, old_h_i) = self.display_dims(img);
        let old_w = old_w_i.max(1) as f64;
        let old_h = old_h_i.max(1) as f64;
        let (ocx, ocy) = self.effective_center(img);

        self.rotation_quarters = (self.rotation_quarters + delta) & 3;
        self.inspected_px = None;
        self.panning = false;
        self.minimap_dragging = false;

        if self.fit_mode {
            self.set_fit(img);
        } else {
            let (ncx, ncy) = match delta {
                1 => (old_h - ocy, ocx),
                2 => (old_w - ocx, old_h - ocy),
                _ => (ocy, old_w - ocx),
            };
            self.center_x = ncx;
            self.center_y = ncy;
            self.center_init = true;
            self.clamp_pan(img, vp_rc);
        }
    }

    pub fn rotate_cw(&mut self, img: &DecodedImage, vp_rc: &RECT) {
        self.rotate_by(1, img, vp_rc);
    }

    pub fn rotate_ccw(&mut self, img: &DecodedImage, vp_rc: &RECT) {
        self.rotate_by(3, img, vp_rc);
    }

    pub fn rotate_180(&mut self, img: &DecodedImage, vp_rc: &RECT) {
        self.rotate_by(2, img, vp_rc);
    }

    pub fn reset_rotation(&mut self, img: &DecodedImage, vp_rc: &RECT) {
        let cur = self.rotation_quarters & 3;
        if cur != 0 {
            self.rotate_by((4 - cur) & 3, img, vp_rc);
        }
    }

    pub fn reset_for_new_image(&mut self) {
        let zero = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        self.fit_mode = true;
        self.zoom = 1.0;
        self.center_x = 0.0;
        self.center_y = 0.0;
        self.center_init = false;
        self.rotation_quarters = 0;
        self.panning = false;
        self.minimap_dragging = false;
        self.inspected_px = None;
        if self.loupe_mode == LoupeMode::ForceOff {
            self.loupe_mode = LoupeMode::Auto;
        }
        self.hover_pt = None;
        self.minimap_rc = zero;
        self.minimap_img_rc = zero;
        self.copied_flash_text = None;
        self.copied_flash_until = None;
    }

    pub fn is_loupe_active(&self, img: &DecodedImage, vp_rc: &RECT) -> bool {
        match self.loupe_mode {
            LoupeMode::ForceOn => true,
            LoupeMode::ForceOff => false,
            LoupeMode::Auto => {
                let (dw, dh) = self.display_dims(img);
                !self.fit_mode && self.effective_zoom(img, vp_rc) > Self::fit_zoom(dw, dh, vp_rc) * 1.05
            }
        }
    }

    pub fn toggle_loupe(&mut self, img: &DecodedImage, vp_rc: &RECT) {
        if self.is_loupe_active(img, vp_rc) {
            self.loupe_mode = LoupeMode::ForceOff;
            self.inspected_px = None;
        } else {
            self.loupe_mode = LoupeMode::ForceOn;
        }
    }

    pub fn clear_buffers(&mut self) {
        self.reset_for_new_image();
        self.canvas_rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        self.vp_buf.clear();
        self.vp_buf.shrink_to_fit();
        self.minimap_buf.clear();
        self.minimap_buf.shrink_to_fit();
        self.tmp_buf.clear();
        self.tmp_buf.shrink_to_fit();
    }

    pub fn fit_zoom(img_w: i32, img_h: i32, vp_rc: &RECT) -> f64 {
        let vp_w = (vp_rc.right - vp_rc.left).max(1) as f64;
        let vp_h = (vp_rc.bottom - vp_rc.top).max(1) as f64;
        let sx = vp_w / img_w.max(1) as f64;
        let sy = vp_h / img_h.max(1) as f64;
        sx.min(sy).clamp(0.02, 1.0)
    }

    fn min_zoom_for(&self, img: &DecodedImage, vp_rc: &RECT) -> f64 {
        let (dw, dh) = self.display_dims(img);
        (Self::fit_zoom(dw, dh, vp_rc) * 0.25).clamp(0.02, 0.25)
    }

    pub fn effective_zoom(&self, img: &DecodedImage, vp_rc: &RECT) -> f64 {
        if self.fit_mode || !self.zoom.is_finite() {
            let (dw, dh) = self.display_dims(img);
            Self::fit_zoom(dw, dh, vp_rc)
        } else {
            self.zoom.clamp(self.min_zoom_for(img, vp_rc), MAX_ZOOM)
        }
    }

    fn effective_center(&self, img: &DecodedImage) -> (f64, f64) {
        if self.center_init {
            (self.center_x, self.center_y)
        } else {
            let (dw, dh) = self.display_dims(img);
            (dw.max(1) as f64 * 0.5, dh.max(1) as f64 * 0.5)
        }
    }

    pub fn ensure_center(&mut self, img: &DecodedImage, vp_rc: &RECT) {
        if !self.center_init {
            let (dw, dh) = self.display_dims(img);
            self.center_x = dw.max(1) as f64 * 0.5;
            self.center_y = dh.max(1) as f64 * 0.5;
            self.center_init = true;
        }
        self.clamp_pan(img, vp_rc);
    }

    pub fn clamp_pan(&mut self, img: &DecodedImage, vp_rc: &RECT) {
        let z = self.effective_zoom(img, vp_rc);
        let (dw, dh) = self.display_dims(img);
        let img_w = dw.max(1) as f64;
        let img_h = dh.max(1) as f64;
        let vp_w = (vp_rc.right - vp_rc.left).max(1) as f64;
        let vp_h = (vp_rc.bottom - vp_rc.top).max(1) as f64;
        let half_w = vp_w / (2.0 * z);
        let half_h = vp_h / (2.0 * z);

        if half_w >= img_w * 0.5 {
            self.center_x = img_w * 0.5;
        } else {
            self.center_x = self.center_x.clamp(half_w, img_w - half_w);
        }
        if half_h >= img_h * 0.5 {
            self.center_y = img_h * 0.5;
        } else {
            self.center_y = self.center_y.clamp(half_h, img_h - half_h);
        }
    }

    pub fn is_pannable(&self, img: &DecodedImage, vp_rc: &RECT) -> bool {
        let z = self.effective_zoom(img, vp_rc);
        let (dw, dh) = self.display_dims(img);
        let vp_w = (vp_rc.right - vp_rc.left).max(1) as f64;
        let vp_h = (vp_rc.bottom - vp_rc.top).max(1) as f64;
        (dw.max(1) as f64 * z) > vp_w + 1.5 || (dh.max(1) as f64 * z) > vp_h + 1.5
    }

    pub fn screen_to_image(&self, pt: POINT, img: &DecodedImage, vp_rc: &RECT) -> (f64, f64) {
        let z = self.effective_zoom(img, vp_rc);
        let vp_cx = vp_rc.left as f64 + (vp_rc.right - vp_rc.left).max(1) as f64 * 0.5;
        let vp_cy = vp_rc.top as f64 + (vp_rc.bottom - vp_rc.top).max(1) as f64 * 0.5;
        let (cx, cy) = self.effective_center(img);
        (
            cx + ((pt.x as f64 + 0.5) - vp_cx) / z,
            cy + ((pt.y as f64 + 0.5) - vp_cy) / z,
        )
    }

    pub fn image_to_screen(&self, ix: f64, iy: f64, img: &DecodedImage, vp_rc: &RECT) -> (f64, f64) {
        let z = self.effective_zoom(img, vp_rc);
        let vp_cx = vp_rc.left as f64 + (vp_rc.right - vp_rc.left).max(1) as f64 * 0.5;
        let vp_cy = vp_rc.top as f64 + (vp_rc.bottom - vp_rc.top).max(1) as f64 * 0.5;
        let (cx, cy) = self.effective_center(img);
        (vp_cx + (ix - cx) * z, vp_cy + (iy - cy) * z)
    }

    pub fn zoom_at_point(
        &mut self,
        anchor: POINT,
        wheel_delta: i32,
        img: &DecodedImage,
        vp_rc: &RECT,
    ) {
        if wheel_delta == 0 {
            return;
        }
        self.ensure_center(img, vp_rc);
        let (dw, dh) = self.display_dims(img);
        let fz = Self::fit_zoom(dw, dh, vp_rc);
        let min_z = self.min_zoom_for(img, vp_rc);
        let old_z = self.effective_zoom(img, vp_rc);
        let steps = wheel_delta as f64 / 120.0;
        let new_z = (old_z * 1.25_f64.powf(steps)).clamp(min_z, MAX_ZOOM);

        // Snap softly into Fit mode when zooming out across fit_zoom
        if wheel_delta < 0 && old_z > fz * 1.03 && new_z <= fz && new_z >= fz * 0.78 {
            self.set_fit(img);
            return;
        }

        let vp_cx = vp_rc.left as f64 + (vp_rc.right - vp_rc.left).max(1) as f64 * 0.5;
        let vp_cy = vp_rc.top as f64 + (vp_rc.bottom - vp_rc.top).max(1) as f64 * 0.5;
        let ax = anchor.x as f64 + 0.5;
        let ay = anchor.y as f64 + 0.5;
        let ix = self.center_x + (ax - vp_cx) / old_z;
        let iy = self.center_y + (ay - vp_cy) / old_z;

        self.fit_mode = false;
        self.zoom = new_z;
        self.center_x = ix - (ax - vp_cx) / new_z;
        self.center_y = iy - (ay - vp_cy) / new_z;
        self.clamp_pan(img, vp_rc);
    }

    pub fn set_fit(&mut self, img: &DecodedImage) {
        let (dw, dh) = self.display_dims(img);
        self.fit_mode = true;
        self.zoom = 1.0;
        self.center_x = dw.max(1) as f64 * 0.5;
        self.center_y = dh.max(1) as f64 * 0.5;
        self.center_init = true;
    }

    pub fn set_zoom_anchored(
        &mut self,
        target_zoom: f64,
        anchor: Option<POINT>,
        img: &DecodedImage,
        vp_rc: &RECT,
    ) {
        if !target_zoom.is_finite() || target_zoom <= 0.0 {
            return;
        }
        self.ensure_center(img, vp_rc);
        let old_z = self.effective_zoom(img, vp_rc);
        let min_z = self.min_zoom_for(img, vp_rc);
        let new_z = target_zoom.clamp(min_z, MAX_ZOOM);
        let vp_cx = vp_rc.left as f64 + (vp_rc.right - vp_rc.left).max(1) as f64 * 0.5;
        let vp_cy = vp_rc.top as f64 + (vp_rc.bottom - vp_rc.top).max(1) as f64 * 0.5;

        if let Some(a) = anchor {
            let ax = a.x as f64 + 0.5;
            let ay = a.y as f64 + 0.5;
            let ix = self.center_x + (ax - vp_cx) / old_z;
            let iy = self.center_y + (ay - vp_cy) / old_z;
            self.fit_mode = false;
            self.zoom = new_z;
            self.center_x = ix - (ax - vp_cx) / new_z;
            self.center_y = iy - (ay - vp_cy) / new_z;
        } else {
            self.fit_mode = false;
            self.zoom = new_z;
        }
        self.clamp_pan(img, vp_rc);
    }

    pub fn set_1to1(&mut self, anchor: Option<POINT>, img: &DecodedImage, vp_rc: &RECT) {
        self.set_zoom_anchored(1.0, anchor, img, vp_rc);
    }

    pub fn toggle_fit_or_1to1(&mut self, anchor: Option<POINT>, img: &DecodedImage, vp_rc: &RECT) {
        let (dw, dh) = self.display_dims(img);
        let fz = Self::fit_zoom(dw, dh, vp_rc);
        let cur_z = self.effective_zoom(img, vp_rc);
        if self.fit_mode {
            if fz >= 0.999 {
                // Already 1:1 in fit mode -> toggle to 200% for quick inspection
                self.set_zoom_anchored(2.0, anchor, img, vp_rc);
            } else {
                self.set_1to1(anchor, img, vp_rc);
            }
        } else if (cur_z - 1.0).abs() < 0.02 || fz >= 0.999 {
            self.set_fit(img);
        } else {
            self.set_1to1(anchor, img, vp_rc);
        }
    }

    pub fn begin_pan(&mut self, pt: POINT, img: &DecodedImage, vp_rc: &RECT) {
        self.ensure_center(img, vp_rc);
        self.panning = true;
        self.pan_start_pt = pt;
        self.pan_start_cx = self.center_x;
        self.pan_start_cy = self.center_y;
    }

    pub fn update_pan(&mut self, pt: POINT, img: &DecodedImage, vp_rc: &RECT) {
        if !self.panning {
            return;
        }
        let z = self.effective_zoom(img, vp_rc);
        let dx = (pt.x - self.pan_start_pt.x) as f64 / z;
        let dy = (pt.y - self.pan_start_pt.y) as f64 / z;
        self.center_x = self.pan_start_cx - dx;
        self.center_y = self.pan_start_cy - dy;
        self.center_init = true;
        self.clamp_pan(img, vp_rc);
    }

    pub fn pan_by_screen_delta(&mut self, dx_px: f64, dy_px: f64, img: &DecodedImage, vp_rc: &RECT) {
        self.ensure_center(img, vp_rc);
        let z = self.effective_zoom(img, vp_rc);
        self.center_x += dx_px / z;
        self.center_y += dy_px / z;
        self.clamp_pan(img, vp_rc);
    }

    pub fn pan_to_minimap_pt(&mut self, pt: POINT, img: &DecodedImage, vp_rc: &RECT) {
        let (dw, dh) = self.display_dims(img);
        let mw = (self.minimap_img_rc.right - self.minimap_img_rc.left).max(1) as f64;
        let mh = (self.minimap_img_rc.bottom - self.minimap_img_rc.top).max(1) as f64;
        let u = ((pt.x as f64 + 0.5 - self.minimap_img_rc.left as f64) / mw).clamp(0.0, 1.0);
        let v = ((pt.y as f64 + 0.5 - self.minimap_img_rc.top as f64) / mh).clamp(0.0, 1.0);
        self.ensure_center(img, vp_rc);
        self.center_x = u * dw.max(1) as f64;
        self.center_y = v * dh.max(1) as f64;
        self.clamp_pan(img, vp_rc);
    }

    pub fn sample_pixel_at_buf(&self, dx: i32, dy: i32, img: &DecodedImage) -> Option<PixelSample> {
        if !has_valid_bgra(img) {
            return None;
        }
        let (dw, dh) = self.display_dims(img);
        let dx = dx.clamp(0, dw - 1);
        let dy = dy.clamp(0, dh - 1);
        let (bx, by) = self.display_to_source_px(dx, dy, img);
        let bx = bx.clamp(0, img.width - 1);
        let by = by.clamp(0, img.height - 1);
        let idx = ((by as usize) * (img.width as usize) + (bx as usize)) * 4;
        let b = img.bgra[idx];
        let g = img.bgra[idx + 1];
        let r = img.bgra[idx + 2];
        let a = img.bgra[idx + 3];
        let luma = ((77u32 * r as u32 + 150u32 * g as u32 + 29u32 * b as u32 + 128) >> 8) as u8;
        let same_res = img.width as u32 == img.orig_width && img.height as u32 == img.orig_height;
        let (x, y, approx_coord) = if same_res || img.orig_width == 0 || img.orig_height == 0 {
            (bx as u32, by as u32, false)
        } else {
            let ox = (((bx as f64 + 0.5) * img.orig_width as f64 / img.width as f64).floor() as u32)
                .min(img.orig_width - 1);
            let oy = (((by as f64 + 0.5) * img.orig_height as f64 / img.height as f64).floor() as u32)
                .min(img.orig_height - 1);
            (ox, oy, true)
        };
        Some(PixelSample {
            x,
            y,
            buf_x: dx,
            buf_y: dy,
            r,
            g,
            b,
            a,
            luma,
            approx_coord,
        })
    }

    pub fn sample_pixel_at_screen(
        &self,
        pt: POINT,
        img: &DecodedImage,
        vp_rc: &RECT,
    ) -> Option<PixelSample> {
        if !has_valid_bgra(img) {
            return None;
        }
        let (dw, dh) = self.display_dims(img);
        let (ix, iy) = self.screen_to_image(pt, img, vp_rc);
        if ix < 0.0 || iy < 0.0 || ix >= dw as f64 || iy >= dh as f64 {
            return None;
        }
        let dx = (ix.floor() as i32).clamp(0, dw - 1);
        let dy = (iy.floor() as i32).clamp(0, dh - 1);
        self.sample_pixel_at_buf(dx, dy, img)
    }

    pub fn active_sample(&self, img: &DecodedImage, vp_rc: &RECT) -> Option<(PixelSample, POINT)> {
        if self.panning || self.minimap_dragging {
            return None;
        }
        if let Some((dx, dy)) = self.inspected_px {
            let s = self.sample_pixel_at_buf(dx, dy, img)?;
            let (sx, sy) = self.image_to_screen(s.buf_x as f64 + 0.5, s.buf_y as f64 + 0.5, img, vp_rc);
            return Some((
                s,
                POINT {
                    x: sx.round() as i32,
                    y: sy.round() as i32,
                },
            ));
        }
        let pt = self.hover_pt?;
        let in_vp = pt.x >= vp_rc.left
            && pt.x < vp_rc.right
            && pt.y >= vp_rc.top
            && pt.y < vp_rc.bottom;
        let in_minimap = self.minimap_rc.right > self.minimap_rc.left
            && pt.x >= self.minimap_rc.left
            && pt.x < self.minimap_rc.right
            && pt.y >= self.minimap_rc.top
            && pt.y < self.minimap_rc.bottom;
        if !in_vp || in_minimap {
            return None;
        }
        self.sample_pixel_at_screen(pt, img, vp_rc).map(|s| (s, pt))
    }

    pub fn step_inspected_pixel(
        &mut self,
        step_x: i32,
        step_y: i32,
        step: i32,
        img: &DecodedImage,
        vp_rc: &RECT,
    ) -> bool {
        let (dw, dh) = self.display_dims(img);
        if dw <= 0 || dh <= 0 || step <= 0 {
            return false;
        }
        self.ensure_center(img, vp_rc);
        let (cur_x, cur_y) = if let Some((px, py)) = self.inspected_px {
            (px, py)
        } else if let Some(hp) = self.hover_pt {
            if let Some(s) = self.sample_pixel_at_screen(hp, img, vp_rc) {
                (s.buf_x, s.buf_y)
            } else {
                (
                    (self.center_x.floor() as i32).clamp(0, dw - 1),
                    (self.center_y.floor() as i32).clamp(0, dh - 1),
                )
            }
        } else {
            (
                (self.center_x.floor() as i32).clamp(0, dw - 1),
                (self.center_y.floor() as i32).clamp(0, dh - 1),
            )
        };

        let nx = (cur_x + step_x * step).clamp(0, dw - 1);
        let ny = (cur_y + step_y * step).clamp(0, dh - 1);
        self.inspected_px = Some((nx, ny));
        if !self.is_loupe_active(img, vp_rc) {
            self.loupe_mode = LoupeMode::ForceOn;
        }

        if self.is_pannable(img, vp_rc) {
            let z = self.effective_zoom(img, vp_rc);
            let (sx, sy) = self.image_to_screen(nx as f64 + 0.5, ny as f64 + 0.5, img, vp_rc);
            let mx = ((vp_rc.right - vp_rc.left) / 5).clamp(16, 84) as f64;
            let my = ((vp_rc.bottom - vp_rc.top) / 5).clamp(16, 84) as f64;
            let min_sx = vp_rc.left as f64 + mx;
            let max_sx = vp_rc.right as f64 - mx;
            let min_sy = vp_rc.top as f64 + my;
            let max_sy = vp_rc.bottom as f64 - my;
            if min_sx < max_sx {
                if sx < min_sx {
                    self.center_x += (sx - min_sx) / z;
                } else if sx > max_sx {
                    self.center_x += (sx - max_sx) / z;
                }
            }
            if min_sy < max_sy {
                if sy < min_sy {
                    self.center_y += (sy - min_sy) / z;
                } else if sy > max_sy {
                    self.center_y += (sy - max_sy) / z;
                }
            }
            self.clamp_pan(img, vp_rc);
        }

        let (nsx, nsy) = self.image_to_screen(nx as f64 + 0.5, ny as f64 + 0.5, img, vp_rc);
        self.hover_pt = Some(POINT {
            x: nsx.round() as i32,
            y: nsy.round() as i32,
        });
        true
    }
}

#[inline]
fn sample_bgra_clamped(img: &DecodedImage, x: i32, y: i32) -> (u8, u8, u8, u8) {
    let cx = x.clamp(0, img.width - 1) as usize;
    let cy = y.clamp(0, img.height - 1) as usize;
    let idx = (cy * img.width as usize + cx) * 4;
    (
        img.bgra[idx],
        img.bgra[idx + 1],
        img.bgra[idx + 2],
        img.bgra[idx + 3],
    )
}

#[inline]
fn checker_color_rgb(sx: i32, sy: i32, cell: i32, dark: bool) -> (u32, u32, u32) {
    let odd = ((sx.div_euclid(cell)) + (sy.div_euclid(cell))) & 1 != 0;
    if dark {
        if odd { (30, 30, 34) } else { (44, 44, 50) }
    } else if odd {
        (214, 216, 222)
    } else {
        (236, 238, 242)
    }
}

#[inline]
fn composite_alpha(b: u8, g: u8, r: u8, a: u8, bg: (u32, u32, u32)) -> (u8, u8, u8) {
    if a == 255 {
        return (b, g, r);
    }
    let aa = a as u32;
    let inv = 255 - aa;
    (
        ((b as u32 * aa + bg.2 * inv + 127) / 255) as u8,
        ((g as u32 * aa + bg.1 * inv + 127) / 255) as u8,
        ((r as u32 * aa + bg.0 * inv + 127) / 255) as u8,
    )
}

pub(crate) fn render_viewport_to_buf(
    vp_rc: &RECT,
    img: &DecodedImage,
    view: &mut ImageViewState,
    dark: bool,
    dpi: u32,
) -> Option<(i32, i32, usize, usize, i32, i32, f64)> {
    view.canvas_rc = *vp_rc;
    if !has_valid_bgra(img) || vp_rc.right <= vp_rc.left || vp_rc.bottom <= vp_rc.top {
        return None;
    }

    let (dw, dh) = view.display_dims(img);
    view.ensure_center(img, vp_rc);
    let z = view.effective_zoom(img, vp_rc);
    let (sx0_f, sy0_f) = view.image_to_screen(0.0, 0.0, img, vp_rc);
    let (sx1_f, sy1_f) = view.image_to_screen(dw as f64, dh as f64, img, vp_rc);

    let img_scr_x0 = sx0_f.round() as i32;
    let img_scr_y0 = sy0_f.round() as i32;
    let img_scr_x1 = sx1_f.round() as i32;
    let img_scr_y1 = sy1_f.round() as i32;

    let dst_x0 = img_scr_x0.max(vp_rc.left);
    let dst_y0 = img_scr_y0.max(vp_rc.top);
    let dst_x1 = img_scr_x1.min(vp_rc.right);
    let dst_y1 = img_scr_y1.min(vp_rc.bottom);
    if dst_x1 <= dst_x0 || dst_y1 <= dst_y0 {
        return None;
    }

    let rw = (dst_x1 - dst_x0) as usize;
    let rh = (dst_y1 - dst_y0) as usize;
    let needed = rw * rh * 4;
    if view.vp_buf.len() < needed {
        view.vp_buf.resize(needed, 0);
    }

    let vp_cx = vp_rc.left as f64 + (vp_rc.right - vp_rc.left).max(1) as f64 * 0.5;
    let vp_cy = vp_rc.top as f64 + (vp_rc.bottom - vp_rc.top).max(1) as f64 * 0.5;
    let cx = view.center_x;
    let cy = view.center_y;
    let inv_z = 1.0 / z;
    let cell = scale(8, dpi).max(4);
    let rot_q = view.rotation_quarters & 3;
    let img_w = img.width as usize;
    let img_h = img.height as usize;
    let has_alpha = img.has_alpha;
    let src = &img.bgra;

    if z < 0.999 {
        // Banded 2-pass separable Lanczos-2 (z >= 0.125) / exact Box-Area (z < 0.125) resampler
        let plan_x = build_axis_plan(dst_x0, rw, vp_cx, cx, z, dw);
        let plan_y = build_axis_plan(dst_y0, rh, vp_cy, cy, z, dh);
        let ch = if has_alpha { 4usize } else { 3usize };
        let stride_row = img_w * 4;

        let mut by0 = 0usize;
        while by0 < rh {
            let by1 = (by0 + BAND_H).min(rh);
            let mut min_dy = i32::MAX;
            let mut max_dy = i32::MIN;
            for ry in by0..by1 {
                let s = plan_y.starts[ry];
                let e = s + plan_y.lens[ry] as i32 - 1;
                if s < min_dy {
                    min_dy = s;
                }
                if e > max_dy {
                    max_dy = e;
                }
            }
            let band_src_rows = (max_dy - min_dy + 1).max(1) as usize;
            let tmp_needed = band_src_rows * rw * ch;
            if view.tmp_buf.len() < tmp_needed {
                view.tmp_buf.resize(tmp_needed, 0);
            }

            // Pass 1: Horizontal resample for display rows [min_dy..=max_dy]
            for tr in 0..band_src_rows {
                let dy_i = min_dy + tr as i32;
                let dy_u = dy_i as usize;
                let t_row = &mut view.tmp_buf[(tr * rw * ch)..((tr + 1) * rw * ch)];
                if !has_alpha {
                    match rot_q {
                        0 => {
                            let row_base = dy_u * stride_row;
                            for ci in 0..rw {
                                let sx0 = plan_x.starts[ci] as usize;
                                let len = plan_x.lens[ci] as usize;
                                let woff = plan_x.offsets[ci] as usize;
                                let mut ab = 0i32;
                                let mut ag = 0i32;
                                let mut ar = 0i32;
                                for t in 0..len {
                                    let wt = plan_x.weights[woff + t] as i32;
                                    let si = row_base + (sx0 + t) * 4;
                                    ab += src[si] as i32 * wt;
                                    ag += src[si + 1] as i32 * wt;
                                    ar += src[si + 2] as i32 * wt;
                                }
                                let di = ci * 3;
                                t_row[di] = ((ab + FIXED_HALF) >> FIXED_SHIFT) as i16;
                                t_row[di + 1] = ((ag + FIXED_HALF) >> FIXED_SHIFT) as i16;
                                t_row[di + 2] = ((ar + FIXED_HALF) >> FIXED_SHIFT) as i16;
                            }
                        }
                        2 => {
                            let row_base = (img_h - 1 - dy_u) * stride_row;
                            for ci in 0..rw {
                                let sx0 = plan_x.starts[ci] as usize;
                                let len = plan_x.lens[ci] as usize;
                                let woff = plan_x.offsets[ci] as usize;
                                let mut ab = 0i32;
                                let mut ag = 0i32;
                                let mut ar = 0i32;
                                for t in 0..len {
                                    let wt = plan_x.weights[woff + t] as i32;
                                    let si = row_base + (img_w - 1 - sx0 - t) * 4;
                                    ab += src[si] as i32 * wt;
                                    ag += src[si + 1] as i32 * wt;
                                    ar += src[si + 2] as i32 * wt;
                                }
                                let di = ci * 3;
                                t_row[di] = ((ab + FIXED_HALF) >> FIXED_SHIFT) as i16;
                                t_row[di + 1] = ((ag + FIXED_HALF) >> FIXED_SHIFT) as i16;
                                t_row[di + 2] = ((ar + FIXED_HALF) >> FIXED_SHIFT) as i16;
                            }
                        }
                        1 => {
                            let col_off = dy_u * 4;
                            for ci in 0..rw {
                                let sx0 = plan_x.starts[ci] as usize;
                                let len = plan_x.lens[ci] as usize;
                                let woff = plan_x.offsets[ci] as usize;
                                let mut ab = 0i32;
                                let mut ag = 0i32;
                                let mut ar = 0i32;
                                for t in 0..len {
                                    let wt = plan_x.weights[woff + t] as i32;
                                    let si = (img_h - 1 - sx0 - t) * stride_row + col_off;
                                    ab += src[si] as i32 * wt;
                                    ag += src[si + 1] as i32 * wt;
                                    ar += src[si + 2] as i32 * wt;
                                }
                                let di = ci * 3;
                                t_row[di] = ((ab + FIXED_HALF) >> FIXED_SHIFT) as i16;
                                t_row[di + 1] = ((ag + FIXED_HALF) >> FIXED_SHIFT) as i16;
                                t_row[di + 2] = ((ar + FIXED_HALF) >> FIXED_SHIFT) as i16;
                            }
                        }
                        _ => {
                            let col_off = (img_w - 1 - dy_u) * 4;
                            for ci in 0..rw {
                                let sx0 = plan_x.starts[ci] as usize;
                                let len = plan_x.lens[ci] as usize;
                                let woff = plan_x.offsets[ci] as usize;
                                let mut ab = 0i32;
                                let mut ag = 0i32;
                                let mut ar = 0i32;
                                for t in 0..len {
                                    let wt = plan_x.weights[woff + t] as i32;
                                    let si = (sx0 + t) * stride_row + col_off;
                                    ab += src[si] as i32 * wt;
                                    ag += src[si + 1] as i32 * wt;
                                    ar += src[si + 2] as i32 * wt;
                                }
                                let di = ci * 3;
                                t_row[di] = ((ab + FIXED_HALF) >> FIXED_SHIFT) as i16;
                                t_row[di + 1] = ((ag + FIXED_HALF) >> FIXED_SHIFT) as i16;
                                t_row[di + 2] = ((ar + FIXED_HALF) >> FIXED_SHIFT) as i16;
                            }
                        }
                    }
                } else {
                    for ci in 0..rw {
                        let sx0 = plan_x.starts[ci];
                        let len = plan_x.lens[ci] as usize;
                        let woff = plan_x.offsets[ci] as usize;
                        let mut ab = 0i32;
                        let mut ag = 0i32;
                        let mut ar = 0i32;
                        let mut aa = 0i32;
                        for t in 0..len {
                            let wt = plan_x.weights[woff + t] as i32;
                            let (sb, sg, sr, sa) = {
                                let dx_i = sx0 + t as i32;
                                let (px, py) = match rot_q {
                                    1 => (dy_i, img.height - 1 - dx_i),
                                    2 => (img.width - 1 - dx_i, img.height - 1 - dy_i),
                                    3 => (img.width - 1 - dy_i, dx_i),
                                    _ => (dx_i, dy_i),
                                };
                                let si = (py as usize * img_w + px as usize) * 4;
                                (
                                    src[si] as i32,
                                    src[si + 1] as i32,
                                    src[si + 2] as i32,
                                    src[si + 3] as i32,
                                )
                            };
                            let pb = (sb * sa + 127) / 255;
                            let pg = (sg * sa + 127) / 255;
                            let pr = (sr * sa + 127) / 255;
                            ab += pb * wt;
                            ag += pg * wt;
                            ar += pr * wt;
                            aa += sa * wt;
                        }
                        let di = ci * 4;
                        t_row[di] = ((ab + FIXED_HALF) >> FIXED_SHIFT) as i16;
                        t_row[di + 1] = ((ag + FIXED_HALF) >> FIXED_SHIFT) as i16;
                        t_row[di + 2] = ((ar + FIXED_HALF) >> FIXED_SHIFT) as i16;
                        t_row[di + 3] = ((aa + FIXED_HALF) >> FIXED_SHIFT) as i16;
                    }
                }
            }

            // Pass 2: Vertical resample into dst rows [by0..by1)
            for ry in by0..by1 {
                let sy_chk = dst_y0 + ry as i32;
                let tr0 = (plan_y.starts[ry] - min_dy) as usize;
                let len = plan_y.lens[ry] as usize;
                let woff = plan_y.offsets[ry] as usize;
                let dst_row = &mut view.vp_buf[(ry * rw * 4)..((ry + 1) * rw * 4)];
                if !has_alpha {
                    for ci in 0..rw {
                        let mut ab = 0i32;
                        let mut ag = 0i32;
                        let mut ar = 0i32;
                        let base_col = ci * 3;
                        for t in 0..len {
                            let wt = plan_y.weights[woff + t] as i32;
                            let ti = (tr0 + t) * rw * 3 + base_col;
                            ab += view.tmp_buf[ti] as i32 * wt;
                            ag += view.tmp_buf[ti + 1] as i32 * wt;
                            ar += view.tmp_buf[ti + 2] as i32 * wt;
                        }
                        let di = ci * 4;
                        dst_row[di] = ((ab + FIXED_HALF) >> FIXED_SHIFT).clamp(0, 255) as u8;
                        dst_row[di + 1] = ((ag + FIXED_HALF) >> FIXED_SHIFT).clamp(0, 255) as u8;
                        dst_row[di + 2] = ((ar + FIXED_HALF) >> FIXED_SHIFT).clamp(0, 255) as u8;
                        dst_row[di + 3] = 255;
                    }
                } else {
                    for ci in 0..rw {
                        let mut ab = 0i32;
                        let mut ag = 0i32;
                        let mut ar = 0i32;
                        let mut aa = 0i32;
                        let base_col = ci * 4;
                        for t in 0..len {
                            let wt = plan_y.weights[woff + t] as i32;
                            let ti = (tr0 + t) * rw * 4 + base_col;
                            ab += view.tmp_buf[ti] as i32 * wt;
                            ag += view.tmp_buf[ti + 1] as i32 * wt;
                            ar += view.tmp_buf[ti + 2] as i32 * wt;
                            aa += view.tmp_buf[ti + 3] as i32 * wt;
                        }
                        let pa = ((aa + FIXED_HALF) >> FIXED_SHIFT).clamp(0, 255) as u32;
                        let pb = ((ab + FIXED_HALF) >> FIXED_SHIFT).clamp(0, pa as i32) as u32;
                        let pg = ((ag + FIXED_HALF) >> FIXED_SHIFT).clamp(0, pa as i32) as u32;
                        let pr = ((ar + FIXED_HALF) >> FIXED_SHIFT).clamp(0, pa as i32) as u32;
                        let di = ci * 4;
                        if pa == 255 {
                            dst_row[di] = pb as u8;
                            dst_row[di + 1] = pg as u8;
                            dst_row[di + 2] = pr as u8;
                        } else {
                            let bg = checker_color_rgb(
                                (dst_x0 + ci as i32).wrapping_sub(img_scr_x0),
                                sy_chk.wrapping_sub(img_scr_y0),
                                cell,
                                dark,
                            );
                            let inv = 255 - pa;
                            dst_row[di] = (pb + (bg.2 * inv + 127) / 255).min(255) as u8;
                            dst_row[di + 1] = (pg + (bg.1 * inv + 127) / 255).min(255) as u8;
                            dst_row[di + 2] = (pr + (bg.0 * inv + 127) / 255).min(255) as u8;
                        }
                        dst_row[di + 3] = 255;
                    }
                }
            }
            by0 = by1;
        }
    } else if z > 1.001 && z < 1.999 {
        // Smooth 2D bilinear interpolation for slight non-integer zoom-in (e.g. 125% - 175%)
        let max_dx = dw - 1;
        let max_dy = dh - 1;
        let mut col_x0 = vec![0i32; rw];
        let mut col_x1 = vec![0i32; rw];
        let mut col_fx = vec![0f64; rw];
        for ci in 0..rw {
            let sx = dst_x0 + ci as i32;
            let fx_full = (cx + ((sx as f64 + 0.5) - vp_cx) * inv_z - 0.5).clamp(0.0, max_dx as f64);
            let x0 = (fx_full.floor() as i32).clamp(0, max_dx);
            col_x0[ci] = x0;
            col_x1[ci] = (x0 + 1).min(max_dx);
            col_fx[ci] = fx_full - x0 as f64;
        }
        for ry in 0..rh {
            let sy = dst_y0 + ry as i32;
            let fy_full = (cy + ((sy as f64 + 0.5) - vp_cy) * inv_z - 0.5).clamp(0.0, max_dy as f64);
            let y0 = (fy_full.floor() as i32).clamp(0, max_dy);
            let y1 = (y0 + 1).min(max_dy);
            let fy = fy_full - y0 as f64;
            let ify = 1.0 - fy;
            let dst_row = &mut view.vp_buf[(ry * rw * 4)..((ry + 1) * rw * 4)];
            for ci in 0..rw {
                let x0 = col_x0[ci];
                let x1 = col_x1[ci];
                let fx = col_fx[ci];
                let ifx = 1.0 - fx;
                let w00 = ifx * ify;
                let w10 = fx * ify;
                let w01 = ifx * fy;
                let w11 = fx * fy;
                let (p00x, p00y) = display_to_source_px_q(rot_q, x0, y0, img.width, img.height);
                let (p10x, p10y) = display_to_source_px_q(rot_q, x1, y0, img.width, img.height);
                let (p01x, p01y) = display_to_source_px_q(rot_q, x0, y1, img.width, img.height);
                let (p11x, p11y) = display_to_source_px_q(rot_q, x1, y1, img.width, img.height);
                let i00 = (p00y as usize * img_w + p00x as usize) * 4;
                let i10 = (p10y as usize * img_w + p10x as usize) * 4;
                let i01 = (p01y as usize * img_w + p01x as usize) * 4;
                let i11 = (p11y as usize * img_w + p11x as usize) * 4;
                let di = ci * 4;
                if !has_alpha {
                    dst_row[di] = (src[i00] as f64 * w00 + src[i10] as f64 * w10 + src[i01] as f64 * w01 + src[i11] as f64 * w11).round().clamp(0.0, 255.0) as u8;
                    dst_row[di + 1] = (src[i00 + 1] as f64 * w00 + src[i10 + 1] as f64 * w10 + src[i01 + 1] as f64 * w01 + src[i11 + 1] as f64 * w11).round().clamp(0.0, 255.0) as u8;
                    dst_row[di + 2] = (src[i00 + 2] as f64 * w00 + src[i10 + 2] as f64 * w10 + src[i01 + 2] as f64 * w01 + src[i11 + 2] as f64 * w11).round().clamp(0.0, 255.0) as u8;
                } else {
                    let a00 = src[i00 + 3] as f64 / 255.0;
                    let a10 = src[i10 + 3] as f64 / 255.0;
                    let a01 = src[i01 + 3] as f64 / 255.0;
                    let a11 = src[i11 + 3] as f64 / 255.0;
                    let pa = (a00 * w00 + a10 * w10 + a01 * w01 + a11 * w11).clamp(0.0, 1.0);
                    let pb = (src[i00] as f64 * a00 * w00 + src[i10] as f64 * a10 * w10 + src[i01] as f64 * a01 * w01 + src[i11] as f64 * a11 * w11).clamp(0.0, 255.0 * pa);
                    let pg = (src[i00 + 1] as f64 * a00 * w00 + src[i10 + 1] as f64 * a10 * w10 + src[i01 + 1] as f64 * a01 * w01 + src[i11 + 1] as f64 * a11 * w11).clamp(0.0, 255.0 * pa);
                    let pr = (src[i00 + 2] as f64 * a00 * w00 + src[i10 + 2] as f64 * a10 * w10 + src[i01 + 2] as f64 * a01 * w01 + src[i11 + 2] as f64 * a11 * w11).clamp(0.0, 255.0 * pa);
                    let bg = checker_color_rgb(
                        (dst_x0 + ci as i32).wrapping_sub(img_scr_x0),
                        sy.wrapping_sub(img_scr_y0),
                        cell,
                        dark,
                    );
                    let inv = 1.0 - pa;
                    dst_row[di] = (pb + bg.2 as f64 * inv).round().clamp(0.0, 255.0) as u8;
                    dst_row[di + 1] = (pg + bg.1 as f64 * inv).round().clamp(0.0, 255.0) as u8;
                    dst_row[di + 2] = (pr + bg.0 as f64 * inv).round().clamp(0.0, 255.0) as u8;
                }
                dst_row[di + 3] = 255;
            }
        }
    } else {
        // Exact 1:1 and >= 200% crisp nearest-neighbor pixel inspection
        let mut col_dx = vec![0i32; rw];
        for (ci, slot) in col_dx.iter_mut().enumerate() {
            let sx = dst_x0 + ci as i32;
            let ix = cx + ((sx as f64 + 0.5) - vp_cx) * inv_z;
            *slot = (ix.floor() as i32).clamp(0, dw - 1);
        }
        for ry in 0..rh {
            let sy = dst_y0 + ry as i32;
            let iy = cy + ((sy as f64 + 0.5) - vp_cy) * inv_z;
            let dy_i = (iy.floor() as i32).clamp(0, dh - 1);
            let dst_row = &mut view.vp_buf[(ry * rw * 4)..((ry + 1) * rw * 4)];
            for (ci, &dx_i) in col_dx.iter().enumerate() {
                let (px, py) = display_to_source_px_q(rot_q, dx_i, dy_i, img.width, img.height);
                let si = (py as usize * img_w + px as usize) * 4;
                let di = ci * 4;
                let a = src[si + 3];
                if !has_alpha || a == 255 {
                    dst_row[di] = src[si];
                    dst_row[di + 1] = src[si + 1];
                    dst_row[di + 2] = src[si + 2];
                    dst_row[di + 3] = 255;
                } else {
                    let bg = checker_color_rgb(
                        (dst_x0 + ci as i32).wrapping_sub(img_scr_x0),
                        sy.wrapping_sub(img_scr_y0),
                        cell,
                        dark,
                    );
                    let (fb, fg, fr) = composite_alpha(src[si], src[si + 1], src[si + 2], a, bg);
                    dst_row[di] = fb;
                    dst_row[di + 1] = fg;
                    dst_row[di + 2] = fr;
                    dst_row[di + 3] = 255;
                }
            }
        }
    }

    Some((dst_x0, dst_y0, rw, rh, img_scr_x0, img_scr_y0, z))
}

pub unsafe fn paint_image_viewport(
    hdc: HDC,
    vp_rc: &RECT,
    img: &DecodedImage,
    view: &mut ImageViewState,
    dark: bool,
    dpi: u32,
) {
    let Some((dst_x0, dst_y0, rw, rh, img_scr_x0, img_scr_y0, z)) =
        render_viewport_to_buf(vp_rc, img, view, dark, dpi)
    else {
        return;
    };
    let (dw, dh) = view.display_dims(img);
    let dst_x1 = dst_x0 + rw as i32;
    let dst_y1 = dst_y0 + rh as i32;
    let img_scr_x1 = img_scr_x0 + (dw as f64 * z).round() as i32;
    let img_scr_y1 = img_scr_y0 + (dh as f64 * z).round() as i32;

    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: rw as i32,
        biHeight: -(rh as i32),
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    SetStretchBltMode(hdc, COLORONCOLOR);
    StretchDIBits(
        hdc,
        dst_x0,
        dst_y0,
        rw as i32,
        rh as i32,
        0,
        0,
        rw as i32,
        rh as i32,
        view.vp_buf.as_ptr() as *const _,
        &bi,
        DIB_RGB_COLORS,
        SRCCOPY,
    );

    // Subtle 1px pixel gridlines when zoomed >= 8x
    if z >= 8.0 {
        let saved = SaveDC(hdc);
        IntersectClipRect(hdc, dst_x0, dst_y0, dst_x1, dst_y1);
        let grid_col = if dark { rgb(52, 56, 66) } else { rgb(196, 200, 210) };
        let grid_pen = CreatePen(PS_SOLID, 1, grid_col);
        let old_pen = SelectObject(hdc, grid_pen as _);

        let (vis_x0_f, vis_y0_f) = view.screen_to_image(POINT { x: dst_x0, y: dst_y0 }, img, vp_rc);
        let (vis_x1_f, vis_y1_f) = view.screen_to_image(POINT { x: dst_x1 - 1, y: dst_y1 - 1 }, img, vp_rc);
        let gx0 = (vis_x0_f.floor() as i32).max(1);
        let gx1 = (vis_x1_f.ceil() as i32).min(dw - 1);
        let gy0 = (vis_y0_f.floor() as i32).max(1);
        let gy1 = (vis_y1_f.ceil() as i32).min(dh - 1);

        for ix in gx0..=gx1 {
            let (sx_f, _) = view.image_to_screen(ix as f64, 0.0, img, vp_rc);
            let sx = sx_f.round() as i32;
            if sx > dst_x0 && sx < dst_x1 {
                MoveToEx(hdc, sx, dst_y0, null_mut());
                LineTo(hdc, sx, dst_y1);
            }
        }
        for iy in gy0..=gy1 {
            let (_, sy_f) = view.image_to_screen(0.0, iy as f64, img, vp_rc);
            let sy = sy_f.round() as i32;
            if sy > dst_y0 && sy < dst_y1 {
                MoveToEx(hdc, dst_x0, sy, null_mut());
                LineTo(hdc, dst_x1, sy);
            }
        }
        SelectObject(hdc, old_pen);
        DeleteObject(grid_pen as _);
        RestoreDC(hdc, saved);
    }

    // Active pixel cell highlight on main canvas when loupe is active and pixels are visible
    if view.is_loupe_active(img, vp_rc) && z >= 3.0 {
        if let Some((s, _)) = view.active_sample(img, vp_rc) {
            let (px0, py0) = view.image_to_screen(s.buf_x as f64, s.buf_y as f64, img, vp_rc);
            let (px1, py1) =
                view.image_to_screen((s.buf_x + 1) as f64, (s.buf_y + 1) as f64, img, vp_rc);
            let rx0 = px0.round() as i32;
            let ry0 = py0.round() as i32;
            let rx1 = (px1.round() as i32 - 1).max(rx0 + 1);
            let ry1 = (py1.round() as i32 - 1).max(ry0 + 1);
            let saved = SaveDC(hdc);
            IntersectClipRect(hdc, dst_x0, dst_y0, dst_x1, dst_y1);
            draw_rect_outline(hdc, rx0, ry0, rx1, ry1, rgb(56, 189, 248));
            if rx1 - rx0 >= 4 && ry1 - ry0 >= 4 {
                draw_rect_outline(hdc, rx0 + 1, ry0 + 1, rx1 - 1, ry1 - 1, rgb(255, 255, 255));
            }
            RestoreDC(hdc, saved);
        }
    }

    // Subtle 1px outer frame around visible image boundaries
    let frame_col = if dark { rgb(48, 52, 60) } else { rgb(206, 211, 218) };
    let pen = CreatePen(PS_SOLID, 1, frame_col);
    let old_pen = SelectObject(hdc, pen as _);
    if img_scr_x0 >= vp_rc.left && img_scr_x0 < vp_rc.right {
        MoveToEx(hdc, img_scr_x0, dst_y0, null_mut());
        LineTo(hdc, img_scr_x0, dst_y1);
    }
    if img_scr_x1 > vp_rc.left && img_scr_x1 <= vp_rc.right {
        MoveToEx(hdc, img_scr_x1 - 1, dst_y0, null_mut());
        LineTo(hdc, img_scr_x1 - 1, dst_y1);
    }
    if img_scr_y0 >= vp_rc.top && img_scr_y0 < vp_rc.bottom {
        MoveToEx(hdc, dst_x0, img_scr_y0, null_mut());
        LineTo(hdc, dst_x1, img_scr_y0);
    }
    if img_scr_y1 > vp_rc.top && img_scr_y1 <= vp_rc.bottom {
        MoveToEx(hdc, dst_x0, img_scr_y1 - 1, null_mut());
        LineTo(hdc, dst_x1, img_scr_y1 - 1);
    }
    SelectObject(hdc, old_pen);
    DeleteObject(pen as _);
}

pub unsafe fn paint_image_minimap(
    hdc: HDC,
    vp_rc: &RECT,
    img: &DecodedImage,
    view: &mut ImageViewState,
    dark: bool,
    dpi: u32,
) {
    paint_image_minimap_ex(hdc, vp_rc, img, view, dark, dpi, false);
}

pub unsafe fn paint_image_minimap_ex(
    hdc: HDC,
    vp_rc: &RECT,
    img: &DecodedImage,
    view: &mut ImageViewState,
    dark: bool,
    dpi: u32,
    top_right: bool,
) {
    let vp_w = vp_rc.right - vp_rc.left;
    let vp_h = vp_rc.bottom - vp_rc.top;
    if !view.minimap_on
        || !view.is_pannable(img, vp_rc)
        || vp_w < scale(180, dpi)
        || vp_h < scale(140, dpi)
        || !has_valid_bgra(img)
    {
        let zero = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        view.minimap_rc = zero;
        view.minimap_img_rc = zero;
        return;
    }

    let (dw, dh) = view.display_dims(img);
    let max_mw = scale(148, dpi).min(vp_w / 3).max(40);
    let max_mh = scale(112, dpi).min(vp_h / 3).max(32);
    let aspect_s = (max_mw as f64 / dw as f64).min(max_mh as f64 / dh as f64);
    let mw = ((dw as f64 * aspect_s).round() as i32).clamp(24, max_mw);
    let mh = ((dh as f64 * aspect_s).round() as i32).clamp(20, max_mh);

    let pad = scale(4, dpi);
    let margin = scale(10, dpi);
    let card_w = mw + pad * 2;
    let card_h = mh + pad * 2;
    let (card_top, card_bottom) = if top_right {
        let top = (vp_rc.top + margin)
            .min(vp_rc.bottom - 2 - card_h)
            .max(vp_rc.top + 4);
        let bottom = (top + card_h).min(vp_rc.bottom - 2);
        (top, bottom)
    } else {
        let top = (vp_rc.bottom - margin - card_h).max(vp_rc.top + 4);
        let bottom = (vp_rc.bottom - margin).min(vp_rc.bottom - 2);
        (top, bottom)
    };
    let card_rc = RECT {
        left: (vp_rc.right - margin - card_w).max(vp_rc.left + 4),
        top: card_top,
        right: (vp_rc.right - margin).min(vp_rc.right - 2),
        bottom: card_bottom,
    };
    let img_rc = RECT {
        left: card_rc.left + pad,
        top: card_rc.top + pad,
        right: card_rc.left + pad + mw,
        bottom: card_rc.top + pad + mh,
    };
    view.minimap_rc = card_rc;
    view.minimap_img_rc = img_rc;

    // Visible display rectangle inside [0..dw, 0..dh]
    let (vx0, vy0) = view.screen_to_image(POINT { x: vp_rc.left, y: vp_rc.top }, img, vp_rc);
    let (vx1, vy1) = view.screen_to_image(POINT { x: vp_rc.right, y: vp_rc.bottom }, img, vp_rc);
    let u0 = (vx0 / dw as f64).clamp(0.0, 1.0);
    let v0 = (vy0 / dh as f64).clamp(0.0, 1.0);
    let u1 = (vx1 / dw as f64).clamp(0.0, 1.0);
    let v1 = (vy1 / dh as f64).clamp(0.0, 1.0);

    let mut rx0 = (u0 * mw as f64).round() as i32;
    let mut ry0 = (v0 * mh as f64).round() as i32;
    let mut rx1 = (u1 * mw as f64).round() as i32;
    let mut ry1 = (v1 * mh as f64).round() as i32;
    if rx1 - rx0 < 6 {
        let mid = (rx0 + rx1) / 2;
        rx0 = (mid - 3).clamp(0, mw.saturating_sub(6));
        rx1 = (rx0 + 6).min(mw);
    }
    if ry1 - ry0 < 6 {
        let mid = (ry0 + ry1) / 2;
        ry0 = (mid - 3).clamp(0, mh.saturating_sub(6));
        ry1 = (ry0 + 6).min(mh);
    }

    let m_len = (mw as usize) * (mh as usize) * 4;
    if view.minimap_buf.len() < m_len {
        view.minimap_buf.resize(m_len, 0);
    }
    for my in 0..mh {
        let dy0 = (((my as f64 + 0.25) * dh as f64 / mh as f64).floor() as i32).clamp(0, dh - 1);
        let dy1 = (((my as f64 + 0.75) * dh as f64 / mh as f64).floor() as i32).clamp(0, dh - 1);
        let in_y = my >= ry0 && my < ry1;
        for mx in 0..mw {
            let dx0 = (((mx as f64 + 0.25) * dw as f64 / mw as f64).floor() as i32).clamp(0, dw - 1);
            let dx1 = (((mx as f64 + 0.75) * dw as f64 / mw as f64).floor() as i32).clamp(0, dw - 1);
            let (s00x, s00y) = view.display_to_source_px(dx0, dy0, img);
            let (s10x, s10y) = view.display_to_source_px(dx1, dy0, img);
            let (s01x, s01y) = view.display_to_source_px(dx0, dy1, img);
            let (s11x, s11y) = view.display_to_source_px(dx1, dy1, img);
            let p00 = sample_bgra_clamped(img, s00x, s00y);
            let p10 = sample_bgra_clamped(img, s10x, s10y);
            let p01 = sample_bgra_clamped(img, s01x, s01y);
            let p11 = sample_bgra_clamped(img, s11x, s11y);
            let b = ((p00.0 as u32 + p10.0 as u32 + p01.0 as u32 + p11.0 as u32 + 2) >> 2) as u8;
            let g = ((p00.1 as u32 + p10.1 as u32 + p01.1 as u32 + p11.1 as u32 + 2) >> 2) as u8;
            let r = ((p00.2 as u32 + p10.2 as u32 + p01.2 as u32 + p11.2 as u32 + 2) >> 2) as u8;
            let a = ((p00.3 as u32 + p10.3 as u32 + p01.3 as u32 + p11.3 as u32 + 2) >> 2) as u8;
            let (fb, fg, fr) = if !img.has_alpha || a == 255 {
                (b, g, r)
            } else {
                composite_alpha(b, g, r, a, (24, 26, 30))
            };
            let inside = in_y && mx >= rx0 && mx < rx1;
            let di = ((my as usize) * (mw as usize) + (mx as usize)) * 4;
            if inside {
                view.minimap_buf[di] = fb;
                view.minimap_buf[di + 1] = fg;
                view.minimap_buf[di + 2] = fr;
            } else {
                // Dim outside viewport so the active region stands out clearly
                view.minimap_buf[di] = ((fb as u32 * 45) / 100) as u8;
                view.minimap_buf[di + 1] = ((fg as u32 * 45) / 100) as u8;
                view.minimap_buf[di + 2] = ((fr as u32 * 45) / 100) as u8;
            }
            view.minimap_buf[di + 3] = 255;
        }
    }

    let card_bg = if dark { rgb(20, 22, 26) } else { rgb(30, 34, 42) };
    let b_card = CreateSolidBrush(card_bg);
    FillRect(hdc, &card_rc, b_card);
    DeleteObject(b_card as _);

    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: mw,
        biHeight: -mh,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    StretchDIBits(
        hdc,
        img_rc.left,
        img_rc.top,
        mw,
        mh,
        0,
        0,
        mw,
        mh,
        view.minimap_buf.as_ptr() as *const _,
        &bi,
        DIB_RGB_COLORS,
        SRCCOPY,
    );

    // Card outer border
    let border_col = if view.minimap_dragging {
        rgb(56, 189, 248)
    } else if dark {
        rgb(72, 78, 92)
    } else {
        rgb(100, 110, 128)
    };
    draw_rect_outline(
        hdc,
        card_rc.left,
        card_rc.top,
        card_rc.right - 1,
        card_rc.bottom - 1,
        border_col,
    );

    // Active viewport highlight box inside minimap
    let vx_l = img_rc.left + rx0;
    let vy_t = img_rc.top + ry0;
    let vx_r = (img_rc.left + rx1 - 1).clamp(vx_l + 2, img_rc.right - 1);
    let vy_b = (img_rc.top + ry1 - 1).clamp(vy_t + 2, img_rc.bottom - 1);
    if vx_r - vx_l >= 4 && vy_b - vy_t >= 4 {
        draw_rect_outline(hdc, vx_l + 1, vy_t + 1, vx_r - 1, vy_b - 1, rgb(14, 165, 233));
    }
    draw_rect_outline(hdc, vx_l, vy_t, vx_r, vy_b, rgb(125, 211, 252));
}

#[inline]
fn blend_bgra(buf: &mut [u8], idx: usize, r: u8, g: u8, b: u8, alpha: f64) {
    if alpha <= 0.001 {
        return;
    }
    let a = alpha.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    buf[idx] = ((buf[idx] as f64 * inv) + (b as f64 * a)).round().clamp(0.0, 255.0) as u8;
    buf[idx + 1] = ((buf[idx + 1] as f64 * inv) + (g as f64 * a)).round().clamp(0.0, 255.0) as u8;
    buf[idx + 2] = ((buf[idx + 2] as f64 * inv) + (r as f64 * a)).round().clamp(0.0, 255.0) as u8;
    buf[idx + 3] = 255;
}

#[inline]
fn sdf_round_rect(dx: f64, dy: f64, half_w: f64, half_h: f64, radius: f64) -> f64 {
    let qx = dx.abs() - (half_w - radius);
    let qy = dy.abs() - (half_h - radius);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn paint_image_loupe(
    hdc: HDC,
    vp_rc: &RECT,
    img: &DecodedImage,
    view: &ImageViewState,
    sample: &PixelSample,
    anchor_pt: POINT,
    dark: bool,
    dpi: u32,
    font_mono: HFONT,
    font_micro: HFONT,
) {
    if !has_valid_bgra(img) {
        return;
    }

    let vp_w = vp_rc.right - vp_rc.left;
    let vp_h = vp_rc.bottom - vp_rc.top;
    let rad = scale(74, dpi).clamp(48, 120);
    if vp_w < rad * 2 + 12 || vp_h < rad * 2 + 12 {
        return;
    }

    let cell = (((rad * 2) / 10).max(11)) as f64;
    let shadow_r = scale(12, dpi);
    let shadow_dy = scale(5, dpi);

    // Floating dark-glass pill docked cleanly beneath (or above) circular ring
    let max_pill_w = (vp_w - 12).max(1);
    let pill_w = scale(292, dpi).min(max_pill_w);
    let pill_h = scale(42, dpi).max(34);
    if pill_w < 120 || vp_h < pill_h + 8 {
        return;
    }
    let pill_gap = scale(10, dpi);
    let pill_rad = scale(9, dpi) as f64;

    let cx = anchor_pt.x;
    let cy = anchor_pt.y;
    let pill_x_min = vp_rc.left + 6;
    let pill_x_max = (vp_rc.right - pill_w - 6).max(pill_x_min);
    let pill_x = (cx - pill_w / 2).clamp(pill_x_min, pill_x_max);
    let pill_y_min = vp_rc.top + 4;
    let pill_y_max = (vp_rc.bottom - pill_h - 4).max(pill_y_min);
    let mut pill_y = cy + rad + pill_gap;
    let mut pill_rc = RECT {
        left: pill_x,
        top: pill_y,
        right: pill_x + pill_w,
        bottom: pill_y + pill_h,
    };
    let overlaps_map =
        view.minimap_rc.right > view.minimap_rc.left && rects_overlap(&pill_rc, &view.minimap_rc);
    if pill_rc.bottom > vp_rc.bottom - 4 || overlaps_map {
        let alt_y = cy - rad - pill_gap - pill_h;
        if alt_y >= pill_y_min {
            pill_y = alt_y;
            pill_rc.top = pill_y;
            pill_rc.bottom = pill_y + pill_h;
        } else {
            pill_y = pill_y.clamp(pill_y_min, pill_y_max);
            pill_rc.top = pill_y;
            pill_rc.bottom = pill_y + pill_h;
        }
    }

    // Tight bounding box enclosing both circular optical lens and floating pill, clipped to viewport
    let raw_left = (cx - rad - shadow_r).min(pill_rc.left - 8);
    let raw_top = (cy - rad - shadow_r).min(pill_rc.top - 8);
    let raw_right = (cx + rad + shadow_r + 1).max(pill_rc.right + 8);
    let raw_bottom = (cy + rad + shadow_r + shadow_dy + 1).max(pill_rc.bottom + 10);
    let bb = RECT {
        left: raw_left.max(vp_rc.left),
        top: raw_top.max(vp_rc.top),
        right: raw_right.min(vp_rc.right),
        bottom: raw_bottom.min(vp_rc.bottom),
    };
    let bw = bb.right - bb.left;
    let bh = bb.bottom - bb.top;
    if bw <= 0 || bh <= 0 {
        return;
    }

    let mem_dc = CreateCompatibleDC(hdc);
    if mem_dc.is_null() {
        return;
    }
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: bw,
        biHeight: -bh,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    let mut bits_ptr: *mut c_void = null_mut();
    let hbmp = CreateDIBSection(mem_dc, &bi, DIB_RGB_COLORS, &mut bits_ptr, null_mut(), 0);
    if hbmp.is_null() || bits_ptr.is_null() {
        if !hbmp.is_null() {
            DeleteObject(hbmp as _);
        }
        DeleteDC(mem_dc);
        return;
    }
    let old_bmp = SelectObject(mem_dc, hbmp as _);
    if old_bmp.is_null() || old_bmp as isize == -1 {
        DeleteObject(hbmp as _);
        DeleteDC(mem_dc);
        return;
    }
    BitBlt(mem_dc, 0, 0, bw, bh, hdc, bb.left, bb.top, SRCCOPY);
    let _ = GdiFlush();

    let buf = std::slice::from_raw_parts_mut(bits_ptr as *mut u8, (bw as usize) * (bh as usize) * 4);
    let cx_l = (cx - bb.left) as f64 + 0.5;
    let cy_l = (cy - bb.top) as f64 + 0.5;
    let rad_f = rad as f64;
    let sh_r = shadow_r as f64;
    let sh_dy = shadow_dy as f64;

    // Live accent color for outer ring (boost slightly if near-black so bezel always reads clearly)
    let (ar, ag, ab) = if sample.luma < 56 {
        (56u8, 189u8, 248u8)
    } else {
        (sample.r, sample.g, sample.b)
    };

    let pill_cx = (pill_rc.left - bb.left) as f64 + pill_w as f64 * 0.5;
    let pill_cy = (pill_rc.top - bb.top) as f64 + pill_h as f64 * 0.5;
    let pill_hw = pill_w as f64 * 0.5;
    let pill_hh = pill_h as f64 * 0.5;

    let sw_sz = scale(24, dpi).clamp(16, pill_h - 10);
    let sw_left = pill_rc.left + scale(9, dpi) - bb.left;
    let sw_top = pill_rc.top + (pill_h - sw_sz) / 2 - bb.top;
    let sw_cx = sw_left as f64 + sw_sz as f64 * 0.5;
    let sw_cy = sw_top as f64 + sw_sz as f64 * 0.5;
    let sw_h = sw_sz as f64 * 0.5;
    let (sw_b, sw_g, sw_r) = composite_alpha(sample.b, sample.g, sample.r, sample.a, (24, 26, 30));

    let fill_rgb = if dark { (17u8, 20u8, 27u8) } else { (22u8, 26u8, 34u8) };
    let border_rgb = if dark { (56u8, 66u8, 84u8) } else { (78u8, 88u8, 106u8) };
    let tick_len = scale(7, dpi) as f64;

    for ly in 0..bh {
        let py_f = ly as f64 + 0.5;
        let ry = py_f - cy_l;
        let dy_sh = py_f - (cy_l + sh_dy);
        let p_dy = py_f - pill_cy;
        let p_dy_sh = py_f - (pill_cy + 3.0);

        for lx in 0..bw {
            let px_f = lx as f64 + 0.5;
            let rx = px_f - cx_l;
            let idx = ((ly as usize) * (bw as usize) + (lx as usize)) * 4;

            // 1. Optical circular lens + bezel + drop shadow
            let d_sh = rx.hypot(dy_sh);
            let d = rx.hypot(ry);
            if d_sh > rad_f - 2.0 && d_sh < rad_f + sh_r && d >= rad_f {
                let t = 1.0 - ((d_sh - (rad_f - 2.0)) / (sh_r + 2.0)).clamp(0.0, 1.0);
                blend_bgra(buf, idx, 0, 0, 0, 0.58 * t * t);
            }

            if d <= rad_f + 3.0 {
                // Interior pixel neighborhood (11x11 centered at cursor/inspected pixel)
                if d < rad_f - 1.4 {
                    let fx = rx / cell + 5.5;
                    let fy = ry / cell + 5.5;
                    let gx = fx.floor() as i32 - 5;
                    let gy = fy.floor() as i32 - 5;
                    let ux = fx - fx.floor();
                    let uy = fy - fy.floor();

                    let (dw, dh) = view.display_dims(img);
                    let px_x = sample.buf_x + gx;
                    let px_y = sample.buf_y + gy;
                    let (mut pr, mut pg, mut pb) =
                        if px_x < 0 || px_y < 0 || px_x >= dw || px_y >= dh {
                            if ((gx + gy) & 1) == 0 { (24u8, 26u8, 32u8) } else { (36u8, 39u8, 47u8) }
                        } else {
                            let (sx, sy) = view.display_to_source_px(px_x, px_y, img);
                            let (b, g, r, a) = sample_bgra_clamped(img, sx, sy);
                            if !img.has_alpha || a == 255 {
                                (r, g, b)
                            } else {
                                let chk = if ((gx + gy) & 1) == 0 {
                                    (36, 39, 46)
                                } else {
                                    (52, 56, 64)
                                };
                                let (cb, cg, cr) = composite_alpha(b, g, r, a, chk);
                                (cr, cg, cb)
                            }
                        };

                    // Subtle 1px cell gridlines
                    let on_grid = ux * cell < 1.0 || uy * cell < 1.0;
                    if on_grid && !(gx == 0 && gy == 0) {
                        pr = ((pr as u32 * 68 + 15 * 32) / 100) as u8;
                        pg = ((pg as u32 * 68 + 23 * 32) / 100) as u8;
                        pb = ((pb as u32 * 68 + 42 * 32) / 100) as u8;
                    }

                    // Dual-contrast center pixel reticle
                    if gx == 0 && gy == 0 {
                        let ex = ux.min(1.0 - ux) * cell;
                        let ey = uy.min(1.0 - uy) * cell;
                        let edge = ex.min(ey);
                        if edge < 1.25 {
                            pr = 15;
                            pg = 23;
                            pb = 42;
                        } else if edge < 2.55 {
                            pr = 255;
                            pg = 255;
                            pb = 255;
                        }
                    }

                    let lens_cov = ((rad_f - 1.4 - d) + 0.5).clamp(0.0, 1.0);
                    blend_bgra(buf, idx, pr, pg, pb, lens_cov);
                }

                // Optical rings: dark outer contrast rim + live sampled accent rim + inner highlight
                if d >= rad_f + 0.6 && d <= rad_f + 2.6 {
                    let cov = (1.0 - (d - (rad_f + 1.5)).abs()).clamp(0.0, 1.0);
                    blend_bgra(buf, idx, 11, 12, 15, cov * 0.92);
                }
                if d >= rad_f - 1.6 && d <= rad_f + 1.3 {
                    let cov = (1.0 - ((d - (rad_f - 0.15)).abs() / 1.45)).clamp(0.0, 1.0);
                    blend_bgra(buf, idx, ar, ag, ab, cov);
                }
                if d >= rad_f - 2.6 && d <= rad_f - 1.3 {
                    let cov = (1.0 - ((d - (rad_f - 1.95)).abs() / 0.7)).clamp(0.0, 1.0);
                    blend_bgra(buf, idx, 255, 255, 255, cov * 0.30);
                }

                // Cardinal cyan axis ticks pointing toward center pixel at N / S / E / W
                let on_v_tick = rx.abs() <= 1.0 && ry.abs() >= (rad_f - tick_len) && ry.abs() <= rad_f;
                let on_h_tick = ry.abs() <= 1.0 && rx.abs() >= (rad_f - tick_len) && rx.abs() <= rad_f;
                if on_v_tick || on_h_tick {
                    blend_bgra(buf, idx, 125, 211, 252, 0.92);
                }
            }

            // 2. Floating dark-glass pill beneath/above ring
            let p_dx = px_f - pill_cx;
            let sd_sh = sdf_round_rect(p_dx, p_dy_sh, pill_hw + 4.0, pill_hh + 4.0, pill_rad + 3.0);
            if sd_sh < 5.0 {
                let sd_body_chk = sdf_round_rect(p_dx, p_dy, pill_hw, pill_hh, pill_rad);
                if sd_body_chk > 0.0 {
                    let t = ((5.0 - sd_sh) / 9.0).clamp(0.0, 1.0);
                    blend_bgra(buf, idx, 0, 0, 0, 0.45 * t * t);
                }
            }

            let sd = sdf_round_rect(p_dx, p_dy, pill_hw, pill_hh, pill_rad);
            if sd < 0.8 {
                let cov = (0.8 - sd).clamp(0.0, 1.0);
                if sd > -1.1 {
                    blend_bgra(buf, idx, border_rgb.0, border_rgb.1, border_rgb.2, cov);
                } else {
                    blend_bgra(buf, idx, fill_rgb.0, fill_rgb.1, fill_rgb.2, cov * 0.94);
                }

                // Color swatch inside pill
                let sw_sd = sdf_round_rect(px_f - sw_cx, py_f - sw_cy, sw_h, sw_h, 4.0);
                if sw_sd < 0.8 {
                    let s_cov = (0.8 - sw_sd).clamp(0.0, 1.0);
                    if sw_sd > -1.0 {
                        blend_bgra(buf, idx, 226, 232, 240, s_cov * 0.9);
                    } else {
                        blend_bgra(buf, idx, sw_r, sw_g, sw_b, s_cov);
                    }
                }
            }
        }
    }

    BitBlt(hdc, bb.left, bb.top, bw, bh, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    DeleteObject(hbmp as _);
    DeleteDC(mem_dc);

    // Draw crisp ClearType monospace readout inside the floating pill
    SetBkMode(hdc, TRANSPARENT as i32);
    let old_f = SelectObject(hdc, font_mono as _);
    let txt_x = pill_rc.left + scale(9, dpi) + sw_sz + scale(8, dpi);
    let txt_r = (pill_rc.right - scale(9, dpi)).max(txt_x + 20);
    let mid_y = (pill_rc.top + pill_rc.bottom) / 2;

    let xy_pfx = if sample.approx_coord { "~" } else { "" };
    let top_line = format!(
        "{xy_pfx}X:{}  {xy_pfx}Y:{}   {}   Y:{}",
        sample.x,
        sample.y,
        sample.hex_rgb(),
        sample.luma
    );
    let bot_left = if img.has_alpha {
        format!("R:{} G:{} B:{} A:{}", sample.r, sample.g, sample.b, sample.a)
    } else {
        format!("R:{}  G:{}  B:{}", sample.r, sample.g, sample.b)
    };

    SetTextColor(hdc, rgb(248, 250, 252));
    let mut r_top = RECT {
        left: txt_x,
        top: pill_rc.top + scale(3, dpi),
        right: txt_r,
        bottom: mid_y + 1,
    };
    let w_top = wide(&top_line);
    DrawTextW(
        hdc,
        w_top.as_ptr(),
        (w_top.len() - 1) as i32,
        &mut r_top,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    let hint_w = scale(92, dpi);
    SetTextColor(hdc, rgb(125, 211, 252));
    let mut r_bot_l = RECT {
        left: txt_x,
        top: mid_y,
        right: (txt_r - hint_w).max(txt_x + 20),
        bottom: pill_rc.bottom - scale(3, dpi),
    };
    let w_bl = wide(&bot_left);
    DrawTextW(
        hdc,
        w_bl.as_ptr(),
        (w_bl.len() - 1) as i32,
        &mut r_bot_l,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    SelectObject(hdc, font_micro as _);
    SetTextColor(hdc, rgb(148, 163, 184));
    let mut r_bot_r = RECT {
        left: (txt_r - hint_w).max(txt_x),
        top: mid_y,
        right: txt_r,
        bottom: pill_rc.bottom - scale(3, dpi),
    };
    let w_br = wide("±1px · Ctrl±10");
    DrawTextW(
        hdc,
        w_br.as_ptr(),
        (w_br.len() - 1) as i32,
        &mut r_bot_r,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    SelectObject(hdc, old_f);
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn paint_image_footer_bar(
    hdc: HDC,
    foot_rc: &RECT,
    img: &DecodedImage,
    view: &ImageViewState,
    sample: Option<&PixelSample>,
    zoom: f64,
    size_str: &str,
    mtime_str: &str,
    dark: bool,
    dpi: u32,
    font_micro: HFONT,
    font_mono: HFONT,
) {
    let border_col = if dark { rgb(42, 45, 52) } else { rgb(222, 226, 232) };
    let pen = CreatePen(PS_SOLID, 1, border_col);
    let old_pen = SelectObject(hdc, pen as _);
    MoveToEx(hdc, foot_rc.left, foot_rc.top, null_mut());
    LineTo(hdc, foot_rc.right, foot_rc.top);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as _);

    SetBkMode(hdc, TRANSPARENT as i32);
    let zoom_pct = (zoom * 100.0).round() as i32;

    if let (Some(txt), Some(until)) = (&view.copied_flash_text, view.copied_flash_until) {
        if Instant::now() < until {
            let old_f = SelectObject(hdc, font_micro as _);
            SetTextColor(hdc, if dark { rgb(134, 239, 172) } else { rgb(22, 163, 74) });
            let mut rf = *foot_rc;
            let wt = wide(txt);
            DrawTextW(
                hdc,
                wt.as_ptr(),
                (wt.len() - 1) as i32,
                &mut rf,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            SelectObject(hdc, old_f);
            return;
        }
    }

    if let Some(s) = sample {
        let pad_x = scale(10, dpi);
        let sw_sz = scale(12, dpi).max(8);
        let sw_top = foot_rc.top + ((foot_rc.bottom - foot_rc.top - sw_sz) / 2);
        let sw_rc = RECT {
            left: foot_rc.left + pad_x,
            top: sw_top,
            right: foot_rc.left + pad_x + sw_sz,
            bottom: sw_top + sw_sz,
        };
        let (sw_b, sw_g, sw_r) = composite_alpha(s.b, s.g, s.r, s.a, (24, 26, 30));
        let b_sw = CreateSolidBrush(rgb(sw_r, sw_g, sw_b));
        FillRect(hdc, &sw_rc, b_sw);
        DeleteObject(b_sw as _);
        draw_rect_outline(
            hdc,
            sw_rc.left,
            sw_rc.top,
            sw_rc.right,
            sw_rc.bottom,
            if dark { rgb(140, 148, 164) } else { rgb(100, 110, 125) },
        );

        let old_f = SelectObject(hdc, font_mono as _);
        SetTextColor(hdc, if dark { rgb(226, 232, 240) } else { rgb(30, 41, 59) });
        let xy_prefix = if s.approx_coord { "~" } else { "" };
        let rgba_part = if img.has_alpha {
            format!("R:{} G:{} B:{} A:{}", s.r, s.g, s.b, s.a)
        } else {
            format!("R:{} G:{} B:{}", s.r, s.g, s.b)
        };
        let left_info = format!(
            "{xy_prefix}X:{}  {xy_prefix}Y:{}   |   {rgba_part}   |   {}   |   Y:{}",
            s.x,
            s.y,
            s.hex_rgb(),
            s.luma
        );
        let rot_deg = view.rotation_degrees();
        let (zoom_txt, zoom_w) = if rot_deg != 0 {
            (format!("{rot_deg}° · {zoom_pct}%"), scale(82, dpi))
        } else {
            (format!("{zoom_pct}%"), scale(48, dpi))
        };

        let mut rl = RECT {
            left: sw_rc.right + scale(7, dpi),
            top: foot_rc.top,
            right: (foot_rc.right - pad_x - zoom_w).max(sw_rc.right + 20),
            bottom: foot_rc.bottom,
        };
        let wl = wide(&left_info);
        DrawTextW(
            hdc,
            wl.as_ptr(),
            (wl.len() - 1) as i32,
            &mut rl,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );

        SelectObject(hdc, font_micro as _);
        SetTextColor(hdc, if dark { rgb(125, 211, 252) } else { rgb(3, 105, 161) });
        let mut rz = RECT {
            left: (foot_rc.right - pad_x - zoom_w).max(foot_rc.left),
            top: foot_rc.top,
            right: foot_rc.right - pad_x,
            bottom: foot_rc.bottom,
        };
        let wz = wide(&zoom_txt);
        DrawTextW(
            hdc,
            wz.as_ptr(),
            (wz.len() - 1) as i32,
            &mut rz,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(hdc, old_f);
    } else {
        let old_f = SelectObject(hdc, font_micro as _);
        SetTextColor(hdc, if dark { rgb(148, 154, 166) } else { rgb(100, 110, 125) });
        let rot_deg = view.rotation_degrees();
        let info = if rot_deg != 0 {
            format!(
                "{} × {} px   |   {rot_deg}°   |   {zoom_pct}%   |   {size_str}   |   {mtime_str}",
                img.orig_width, img.orig_height
            )
        } else {
            format!(
                "{} × {} px   |   {zoom_pct}%   |   {size_str}   |   {mtime_str}",
                img.orig_width, img.orig_height
            )
        };
        let wi = wide(&info);
        let mut rf = RECT {
            left: foot_rc.left + scale(8, dpi),
            top: foot_rc.top,
            right: (foot_rc.right - scale(8, dpi)).max(foot_rc.left),
            bottom: foot_rc.bottom,
        };
        DrawTextW(
            hdc,
            wi.as_ptr(),
            (wi.len() - 1) as i32,
            &mut rf,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SelectObject(hdc, old_f);
    }
}

unsafe fn draw_rect_outline(hdc: HDC, l: i32, t: i32, r: i32, b: i32, color: u32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old = SelectObject(hdc, pen as _);
    MoveToEx(hdc, l, t, null_mut());
    LineTo(hdc, r, t);
    LineTo(hdc, r, b);
    LineTo(hdc, l, b);
    LineTo(hdc, l, t);
    SelectObject(hdc, old);
    DeleteObject(pen as _);
}

#[inline]
fn rects_overlap(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_img(w: i32, h: i32, ow: u32, oh: u32, has_alpha: bool) -> DecodedImage {
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                bgra[i] = ((x * 17) & 0xFF) as u8;
                bgra[i + 1] = ((y * 29) & 0xFF) as u8;
                bgra[i + 2] = (((x + y) * 13) & 0xFF) as u8;
                bgra[i + 3] = if has_alpha && x == 1 && y == 1 { 128 } else { 255 };
            }
        }
        DecodedImage {
            width: w,
            height: h,
            orig_width: ow,
            orig_height: oh,
            has_alpha,
            bgra,
            source_label: String::from("Test"),
        }
    }

    #[test]
    fn cursor_anchored_zoom_preserves_image_point() {
        let img = dummy_img(2000, 1000, 2000, 1000, false);
        let vp = RECT { left: 10, top: 40, right: 510, bottom: 540 }; // 500x500
        let mut view = ImageViewState::default();
        view.ensure_center(&img, &vp);

        let anchor = POINT { x: 185, y: 215 };
        // Zoom in first so image becomes larger than viewport (panner freedom)
        view.set_zoom_anchored(1.0, Some(POINT { x: 260, y: 290 }), &img, &vp);
        let before = view.screen_to_image(anchor, &img, &vp);
        view.zoom_at_point(anchor, 240, &img, &vp);
        let after = view.screen_to_image(anchor, &img, &vp);
        assert!((before.0 - after.0).abs() < 1e-4, "dx={}", before.0 - after.0);
        assert!((before.1 - after.1).abs() < 1e-4, "dy={}", before.1 - after.1);

        view.zoom_at_point(anchor, 480, &img, &vp);
        let after2 = view.screen_to_image(anchor, &img, &vp);
        assert!((before.0 - after2.0).abs() < 1e-4);
        assert!((before.1 - after2.1).abs() < 1e-4);
    }

    #[test]
    fn pan_clamping_centers_when_smaller_and_clamps_when_larger() {
        let img = dummy_img(400, 200, 400, 200, false);
        let vp = RECT { left: 0, top: 0, right: 600, bottom: 400 };
        let mut view = ImageViewState::default();
        view.ensure_center(&img, &vp);
        view.center_x = 12.0;
        view.center_y = 190.0;
        view.clamp_pan(&img, &vp);
        assert!((view.center_x - 200.0).abs() < 1e-6);
        assert!((view.center_y - 100.0).abs() < 1e-6);
        assert!(!view.is_pannable(&img, &vp));

        // Zoom to 4x -> 1600x800 > 600x400 -> half_w = 75, half_h = 50
        view.set_zoom_anchored(4.0, None, &img, &vp);
        assert!(view.is_pannable(&img, &vp));
        view.center_x = -500.0;
        view.center_y = 999.0;
        view.clamp_pan(&img, &vp);
        assert!((view.center_x - 75.0).abs() < 1e-6);
        assert!((view.center_y - 150.0).abs() < 1e-6);
    }

    #[test]
    fn minimap_pan_roundtrip() {
        let img = dummy_img(2000, 1000, 2000, 1000, false);
        let vp = RECT { left: 0, top: 0, right: 400, bottom: 400 };
        let mut view = ImageViewState::default();
        view.set_zoom_anchored(1.0, None, &img, &vp);
        view.minimap_img_rc = RECT { left: 280, top: 320, right: 380, bottom: 370 };

        // Click top-left corner of minimap -> clamped to half_w=200, half_h=200
        view.pan_to_minimap_pt(POINT { x: 280, y: 320 }, &img, &vp);
        assert!((view.center_x - 200.0).abs() < 1e-6);
        assert!((view.center_y - 200.0).abs() < 1e-6);

        // Click bottom-right corner -> clamped to (1800, 800)
        view.pan_to_minimap_pt(POINT { x: 379, y: 369 }, &img, &vp);
        assert!((view.center_x - 1800.0).abs() < 1e-6);
        assert!((view.center_y - 800.0).abs() < 1e-6);
    }

    #[test]
    fn sample_pixel_exact_and_downscaled_coords() {
        let img = dummy_img(4, 4, 4, 4, true);
        let vp = RECT { left: 0, top: 0, right: 40, bottom: 40 };
        let mut view = ImageViewState::default();
        view.set_zoom_anchored(10.0, None, &img, &vp);
        view.center_x = 2.0;
        view.center_y = 2.0;
        // Screen pixel (12, 14) falls squarely inside source pixel (1, 1)
        let s = view.sample_pixel_at_screen(POINT { x: 12, y: 14 }, &img, &vp).unwrap();
        assert_eq!((s.x, s.y, s.buf_x, s.buf_y), (1, 1, 1, 1));
        assert_eq!((s.b, s.g, s.r, s.a), (17, 29, 26, 128));
        assert!(!s.approx_coord);
        assert_eq!(s.hex_rgba(), "#1A1D1180");

        let down = dummy_img(100, 100, 2000, 2000, false);
        let mut v2 = ImageViewState::default();
        v2.set_zoom_anchored(1.0, None, &down, &vp);
        v2.center_x = 50.0;
        v2.center_y = 50.0;
        let s2 = v2.sample_pixel_at_screen(POINT { x: 20, y: 20 }, &down, &vp).unwrap();
        assert!(s2.approx_coord);
        assert!(s2.x >= 990 && s2.x <= 1020);
        assert!(s2.y >= 990 && s2.y <= 1020);
    }

    #[test]
    fn toggle_fit_and_1to1_transitions() {
        let large = dummy_img(1600, 1200, 1600, 1200, false);
        let vp = RECT { left: 0, top: 0, right: 400, bottom: 300 };
        let mut view = ImageViewState::default();
        assert!(view.fit_mode);
        view.toggle_fit_or_1to1(None, &large, &vp);
        assert!(!view.fit_mode);
        assert!((view.effective_zoom(&large, &vp) - 1.0).abs() < 1e-6);
        view.toggle_fit_or_1to1(None, &large, &vp);
        assert!(view.fit_mode);

        let small = dummy_img(100, 80, 100, 80, false);
        let mut v2 = ImageViewState::default();
        v2.toggle_fit_or_1to1(None, &small, &vp);
        assert!(!v2.fit_mode);
        assert!((v2.effective_zoom(&small, &vp) - 2.0).abs() < 1e-6);
        v2.toggle_fit_or_1to1(None, &small, &vp);
        assert!(v2.fit_mode);
    }

    #[test]
    fn loupe_auto_mode_and_manual_toggle() {
        let img = dummy_img(1600, 1200, 1600, 1200, false);
        let vp = RECT { left: 0, top: 0, right: 400, bottom: 300 };
        let mut view = ImageViewState::default();
        // Fit zoom is 0.25 -> Auto loupe starts OFF
        assert_eq!(view.loupe_mode, LoupeMode::Auto);
        assert!(!view.is_loupe_active(&img, &vp));

        // Zoom in past fit -> Auto loupe activates automatically
        view.set_zoom_anchored(1.0, None, &img, &vp);
        assert!(view.is_loupe_active(&img, &vp));

        // Manual toggle hides it and persists ForceOff while zoomed
        view.toggle_loupe(&img, &vp);
        assert_eq!(view.loupe_mode, LoupeMode::ForceOff);
        assert!(!view.is_loupe_active(&img, &vp));

        // Resetting for new image restores ForceOff back to Auto, while preserving ForceOn
        view.reset_for_new_image();
        assert_eq!(view.loupe_mode, LoupeMode::Auto);
        view.toggle_loupe(&img, &vp);
        assert_eq!(view.loupe_mode, LoupeMode::ForceOn);
        view.reset_for_new_image();
        assert_eq!(view.loupe_mode, LoupeMode::ForceOn);
    }

    #[test]
    fn keyboard_pixel_step_1_5_10_and_clamp() {
        let img = dummy_img(100, 80, 100, 80, false);
        let vp = RECT { left: 0, top: 0, right: 100, bottom: 80 };
        let mut view = ImageViewState::default();
        view.set_zoom_anchored(4.0, None, &img, &vp);
        view.center_x = 50.0;
        view.center_y = 40.0;
        view.inspected_px = Some((50, 40));

        assert!(view.step_inspected_pixel(1, 0, 1, &img, &vp));
        assert_eq!(view.inspected_px, Some((51, 40)));

        assert!(view.step_inspected_pixel(0, -1, 5, &img, &vp));
        assert_eq!(view.inspected_px, Some((51, 35)));

        // Step far right (+10 several times) -> pans viewport to follow & clamps at width - 1
        let start_cx = view.center_x;
        for _ in 0..6 {
            assert!(view.step_inspected_pixel(1, 0, 10, &img, &vp));
        }
        assert_eq!(view.inspected_px, Some((99, 35)));
        assert!(view.center_x > start_cx);
        let (smp, _) = view.active_sample(&img, &vp).unwrap();
        assert_eq!((smp.x, smp.y), (99, 35));
    }

    #[test]
    fn loupe_narrow_viewport_and_invalid_bgra_and_nan_zoom_safety() {
        let mut bad = dummy_img(10, 10, 10, 10, false);
        bad.bgra.truncate(8);
        assert!(!has_valid_bgra(&bad));

        let img = dummy_img(64, 64, 64, 64, false);
        let mut view = ImageViewState::default();
        let vp_test = RECT { left: 0, top: 0, right: 200, bottom: 200 };
        view.set_zoom_anchored(f64::NAN, None, &img, &vp_test);
        assert!(view.zoom.is_finite() && view.zoom > 0.0);

        view.set_zoom_anchored(2.0, None, &img, &vp_test);
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        if !dc.is_null() {
            for vp_w in 160..=171 {
                let vp = RECT { left: 0, top: 0, right: vp_w, bottom: 220 };
                if let Some((smp, anchor)) = view.active_sample(&img, &vp) {
                    unsafe {
                        paint_image_loupe(
                            dc,
                            &vp,
                            &img,
                            &view,
                            &smp,
                            anchor,
                            true,
                            96,
                            null_mut(),
                            null_mut(),
                        );
                    }
                }
            }
            unsafe {
                DeleteDC(dc);
            }
        }
    }

    #[test]
    fn video_top_right_minimap_and_four_way_pan() {
        let img = dummy_img(1920, 1080, 1920, 1080, false);
        let vp = RECT { left: 0, top: 0, right: 640, bottom: 480 };
        let mut view = ImageViewState::default();
        view.set_zoom_anchored(1.0, None, &img, &vp);
        assert!(view.is_pannable(&img, &vp));
        let start_x = view.center_x;
        let start_y = view.center_y;

        view.pan_by_screen_delta(120.0, 0.0, &img, &vp);
        assert!(view.center_x > start_x);
        view.pan_by_screen_delta(-240.0, 0.0, &img, &vp);
        assert!(view.center_x < start_x);
        view.pan_by_screen_delta(0.0, 100.0, &img, &vp);
        assert!(view.center_y > start_y);
        view.pan_by_screen_delta(0.0, -200.0, &img, &vp);
        assert!(view.center_y < start_y);

        // Top-right minimap renders in the upper half and stays clear of bottom HUD area
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        if !dc.is_null() {
            unsafe {
                paint_image_minimap_ex(dc, &vp, &img, &mut view, true, 96, true);
                DeleteDC(dc);
            }
            assert!(view.minimap_rc.right > view.minimap_rc.left);
            assert!(view.minimap_rc.top < 40);
            assert!(view.minimap_rc.bottom < vp.bottom / 2);
            // Jumping to bottom-right of minimap moves center past image midpoint
            view.pan_to_minimap_pt(
                POINT {
                    x: view.minimap_img_rc.right - 1,
                    y: view.minimap_img_rc.bottom - 1,
                },
                &img,
                &vp,
            );
            assert!(view.center_x > 960.0 && view.center_y > 540.0);
        }
    }

    #[test]
    fn rotation_quarters_dims_coords_pan_copy_and_reset() {
        let img = dummy_img(100, 60, 100, 60, false);
        let vp = RECT { left: 0, top: 0, right: 200, bottom: 200 };
        let mut view = ImageViewState::default();

        assert_eq!(view.display_dims(&img), (100, 60));
        assert_eq!(view.display_orig_dims(&img), (100, 60));
        assert_eq!(view.rotation_degrees(), 0);

        view.set_zoom_anchored(8.0, None, &img, &vp);
        view.center_x = 30.0;
        view.center_y = 20.0;
        let orig_cx = view.center_x;
        let orig_cy = view.center_y;

        view.rotate_cw(&img, &vp);
        assert_eq!(view.rotation_degrees(), 90);
        assert_eq!(view.display_dims(&img), (60, 100));
        assert_eq!(view.display_orig_dims(&img), (60, 100));
        // CW 90: (0,0) display -> (0, height-1) source; center maps (old_h - ocy, ocx)
        assert_eq!(view.display_to_source_px(0, 0, &img), (0, 59));
        assert!((view.center_x - 40.0).abs() < 1e-6, "center_x={}", view.center_x);
        assert!((view.center_y - 30.0).abs() < 1e-6, "center_y={}", view.center_y);

        // Loupe stepping uses rotated display bounds [0..60, 0..100]
        view.inspected_px = Some((58, 98));
        assert!(view.step_inspected_pixel(1, 1, 5, &img, &vp));
        assert_eq!(view.inspected_px, Some((59, 99)));

        // Rotated BGRA copy matches display_to_source_px
        let (rw, rh, rbuf) = rotate_bgra_copy(&img, view.rotation_quarters);
        assert_eq!((rw, rh), (60, 100));
        let si = (59usize * 100usize) * 4;
        assert_eq!(&rbuf[0..4], &img.bgra[si..si + 4]);

        // Minimap jump while rotated clamps inside rotated display dimensions (half_w=12.5, half_h=12.5)
        view.minimap_img_rc = RECT { left: 100, top: 100, right: 160, bottom: 200 };
        view.pan_to_minimap_pt(POINT { x: 159, y: 199 }, &img, &vp);
        assert!((view.center_x - 47.5).abs() < 1e-6, "center_x={}", view.center_x);
        assert!((view.center_y - 87.5).abs() < 1e-6, "center_y={}", view.center_y);

        // Restore center & rotate 3 more CW steps back to 0°
        view.center_x = 40.0;
        view.center_y = 30.0;
        view.rotate_cw(&img, &vp);
        assert_eq!(view.rotation_degrees(), 180);
        view.rotate_cw(&img, &vp);
        assert_eq!(view.rotation_degrees(), 270);
        view.rotate_cw(&img, &vp);
        assert_eq!(view.rotation_degrees(), 0);
        assert!((view.center_x - orig_cx).abs() < 1e-6);
        assert!((view.center_y - orig_cy).abs() < 1e-6);

        // CCW & 180 & reset
        view.rotate_ccw(&img, &vp);
        assert_eq!(view.rotation_degrees(), 270);
        view.rotate_180(&img, &vp);
        assert_eq!(view.rotation_degrees(), 90);
        view.reset_rotation(&img, &vp);
        assert_eq!(view.rotation_degrees(), 0);

        // New image resets rotation back to 0°
        view.rotate_cw(&img, &vp);
        view.reset_for_new_image();
        assert_eq!(view.rotation_degrees(), 0);
    }

    #[test]
    fn lanczos2_downscale_preserves_thin_1px_strokes_and_uniform_fills() {
        // 1920x1080 dark canvas with 1px white vertical stroke at x=500 and horizontal stroke at y=300
        let (w, h) = (1920usize, 1080usize);
        let mut bgra = vec![0u8; w * h * 4];
        for p in bgra.chunks_exact_mut(4) {
            p[0] = 16;
            p[1] = 16;
            p[2] = 16;
            p[3] = 255;
        }
        for y in 0..h {
            let si = (y * w + 500) * 4;
            bgra[si] = 255;
            bgra[si + 1] = 255;
            bgra[si + 2] = 255;
        }
        for x in 0..w {
            let si = (300 * w + x) * 4;
            bgra[si] = 255;
            bgra[si + 1] = 255;
            bgra[si + 2] = 255;
        }
        let img = DecodedImage {
            width: w as i32,
            height: h as i32,
            orig_width: w as u32,
            orig_height: h as u32,
            has_alpha: false,
            bgra,
            source_label: String::from("Test"),
        };
        let vp = RECT { left: 0, top: 0, right: 640, bottom: 360 };
        let mut view = ImageViewState::default();
        let (_, _, rw, rh, _, _, _) =
            render_viewport_to_buf(&vp, &img, &mut view, true, 96).unwrap();
        assert_eq!((rw, rh), (640, 360));

        // Vertical stroke around x=500/3 ≈ 166 must stay clearly visible along every row
        // (1px white over 16 bg at 1/3 scale yields Lanczos-2 peak ~79 at subpixel offset 1/3)
        let v_col = (500 * 640) / 1920;
        let mut row_hits = 0usize;
        let mut min_v_peak = 255u8;
        for ry in 10..350 {
            let mut mx = 0u8;
            for dx in -1i32..=1 {
                let cx = (v_col + dx).clamp(0, 639) as usize;
                mx = mx.max(view.vp_buf[(ry * rw + cx) * 4]);
            }
            min_v_peak = min_v_peak.min(mx);
            if mx >= 65 {
                row_hits += 1;
            }
        }
        assert_eq!(row_hits, 340, "expected continuous vertical stroke (min_peak={min_v_peak})");

        // Horizontal stroke around y=300/3 = 100 must stay clearly visible across every column
        let h_row = (300 * 360) / 1080;
        let mut col_hits = 0usize;
        let mut min_h_peak = 255u8;
        for rx in 10..630 {
            let mut mx = 0u8;
            for dy in -1i32..=1 {
                let cy = (h_row + dy).clamp(0, 359) as usize;
                mx = mx.max(view.vp_buf[(cy * rw + rx) * 4]);
            }
            min_h_peak = min_h_peak.min(mx);
            if mx >= 65 {
                col_hits += 1;
            }
        }
        assert_eq!(col_hits, 620, "expected continuous horizontal stroke (min_peak={min_h_peak})");

        // Uniform background patch far from strokes stays exact (16 ± 1 LSB)
        let bg_sample = view.vp_buf[(10 * rw + 10) * 4];
        assert!((bg_sample as i32 - 16).abs() <= 1, "got {bg_sample}");

        // Rotated 90° CW also preserves continuous stroke along rotated axis
        view.rotate_cw(&img, &vp);
        let (_, _, rw2, rh2, _, _, _) =
            render_viewport_to_buf(&vp, &img, &mut view, true, 96).unwrap();
        assert!(rw2 > 0 && rh2 > 0);
        let mut max_lum = 0u8;
        for px in view.vp_buf[..(rw2 * rh2 * 4)].chunks_exact(4) {
            max_lum = max_lum.max(px[0]);
        }
        assert!(max_lum >= 45, "rotated downscale lost stroke brightness: {max_lum}");
    }
}
