use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::Path;
use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use lighthing_core::trim_process_heap;
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreatePen, CreateSolidBrush, DeleteDC,
    DeleteObject, DrawFocusRect, DrawTextW, FillRect, RoundRect, SelectObject, SetBkMode,
    SetStretchBltMode, SetTextColor, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    DT_WORDBREAK, HALFTONE, HDC, HFONT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::Com::{
    CoFreeUnusedLibrariesEx, CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::UI::Controls::SetScrollInfo;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_DELETE, VK_DOWN, VK_END, VK_F2, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT,
    VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetScrollInfo, PostMessageW, SB_BOTTOM, SB_LINEDOWN, SB_LINEUP, SB_PAGEDOWN, SB_PAGEUP,
    SB_THUMBPOSITION, SB_THUMBTRACK, SB_TOP, SB_VERT, SCROLLINFO, SIF_ALL, SIF_POS, SIF_RANGE,
    SIF_PAGE, WM_APP,
};

use crate::preview::{load_shell_thumbnail_bgra, ThumbBgra};
use crate::theme::{scale, wide, ThemePalette};

pub const WM_THUMB_READY: u32 = WM_APP + 32;
pub const WM_THUMB_ACTION: u32 = WM_APP + 33;

pub const THUMB_ACT_SEL_CHANGED: usize = 1;
pub const THUMB_ACT_OPEN: usize = 2;
pub const THUMB_ACT_CONTEXT_MENU: usize = 3;
pub const THUMB_ACT_ZOOM_CHANGED: usize = 4;
pub const THUMB_ACT_BEGIN_DRAG: usize = 5;
pub const THUMB_ACT_KEY_DELETE: usize = 6;
pub const THUMB_ACT_KEY_F2: usize = 7;
pub const THUMB_ACT_KEY_TAB: usize = 8;
pub const THUMB_ACT_CLICK_OPEN: usize = 9;
pub const THUMB_ACT_KEY_BATCH_RENAME: usize = 10;

pub const MAX_THUMB_CACHE: usize = 256;
const MAX_PENDING_JOBS: usize = 96;
pub const MIN_THUMB_PX: i32 = 72;
pub const MAX_THUMB_PX: i32 = 280;

pub struct ThumbReady {
    pub key: String,
    pub px: i32,
    pub gen: u64,
    pub bgra: Option<ThumbBgra>,
}

#[derive(Clone, Debug)]
pub struct ThumbItemView {
    pub name: String,
    pub full_path: String,
    pub is_dir: bool,
    pub is_cut: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridLayout {
    pub cols: usize,
    pub cell_w: i32,
    pub cell_h: i32,
    pub thumb_px: i32,
    pub pad_x: i32,
    pub pad_y: i32,
    pub margin_x: i32,
    pub total_rows: usize,
    pub total_h: i32,
}

pub fn compute_grid_layout(
    client_w: i32,
    thumb_size: i32,
    total_items: usize,
    dpi: u32,
) -> GridLayout {
    let thumb_px = scale(thumb_size.clamp(MIN_THUMB_PX, MAX_THUMB_PX), dpi);
    let pad_x = scale(14, dpi);
    let pad_y = scale(10, dpi);
    let label_h = scale(38, dpi);
    let cell_w = thumb_px + pad_x * 2;
    let cell_h = thumb_px + pad_y * 2 + label_h;
    let usable_w = (client_w - scale(16, dpi)).max(cell_w);
    let cols = (usable_w / cell_w).max(1) as usize;
    let total_rows = total_items.div_ceil(cols);
    let used_w = (cols as i32) * cell_w;
    let margin_x = ((client_w - used_w) / 2).max(scale(8, dpi));
    let total_h = (total_rows as i64)
        .saturating_mul(cell_h as i64)
        .saturating_add(scale(16, dpi) as i64)
        .clamp(0, i32::MAX as i64) as i32;
    GridLayout {
        cols,
        cell_w,
        cell_h,
        thumb_px,
        pad_x,
        pad_y,
        margin_x,
        total_rows,
        total_h,
    }
}

impl GridLayout {
    pub fn visible_range(&self, scroll_y: i32, client_h: i32, total_items: usize) -> Range<usize> {
        if total_items == 0 || client_h <= 0 || self.cell_h <= 0 {
            return 0..0;
        }
        let first_row = (scroll_y.max(0) / self.cell_h) as usize;
        let last_row = ((scroll_y.max(0) + client_h) / self.cell_h + 1) as usize;
        let start = (first_row.saturating_mul(self.cols)).min(total_items);
        let end = (last_row.saturating_mul(self.cols)).min(total_items);
        start..end
    }

    pub fn item_rect(&self, idx: usize, scroll_y: i32) -> RECT {
        let row = idx / self.cols;
        let col = idx % self.cols;
        let left = self.margin_x + (col as i32) * self.cell_w;
        let top = 8 + (row as i32) * self.cell_h - scroll_y;
        RECT {
            left,
            top,
            right: left + self.cell_w - 4,
            bottom: top + self.cell_h - 4,
        }
    }

    pub fn hit_test(&self, x: i32, y: i32, scroll_y: i32, total_items: usize) -> Option<usize> {
        if total_items == 0 || self.cell_w <= 0 || self.cell_h <= 0 {
            return None;
        }
        let rel_x = x - self.margin_x;
        let rel_y = y + scroll_y - 8;
        if rel_x < 0 || rel_y < 0 {
            return None;
        }
        let col = (rel_x / self.cell_w) as usize;
        let row = (rel_y / self.cell_h) as usize;
        if col >= self.cols {
            return None;
        }
        let idx = row.saturating_mul(self.cols).saturating_add(col);
        if idx < total_items {
            Some(idx)
        } else {
            None
        }
    }
}

struct ThumbJob {
    key: String,
    full_path: String,
    px: i32,
    gen: u64,
}

struct ThumbWorker {
    stop: Arc<AtomicBool>,
    queue: Arc<(Mutex<VecDeque<ThumbJob>>, Condvar)>,
    handle: Option<JoinHandle<()>>,
}

impl ThumbWorker {
    fn start(hwnd_owner: HWND, active_gen: Arc<AtomicU64>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let queue = Arc::new((Mutex::new(VecDeque::<ThumbJob>::new()), Condvar::new()));
        let stop_bg = Arc::clone(&stop);
        let q_bg = Arc::clone(&queue);
        let owner_raw = hwnd_owner as isize;
        let handle = thread::Builder::new()
            .name("thumb-loader".to_string())
            .spawn(move || unsafe {
                let _ = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
                let mut needs_reclaim = false;
                loop {
                    let mut timed_out_reclaim = false;
                    let job = {
                        let (lock, cvar) = &*q_bg;
                        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
                        while q.is_empty() && !stop_bg.load(Ordering::Relaxed) {
                            if needs_reclaim {
                                let (nq, res) = cvar
                                    .wait_timeout(q, Duration::from_secs(5))
                                    .unwrap_or_else(|e| e.into_inner());
                                q = nq;
                                if q.is_empty() && res.timed_out() && !stop_bg.load(Ordering::Relaxed)
                                {
                                    timed_out_reclaim = true;
                                    break;
                                }
                            } else {
                                q = cvar.wait(q).unwrap_or_else(|e| e.into_inner());
                            }
                        }
                        if stop_bg.load(Ordering::Relaxed) {
                            break;
                        }
                        if timed_out_reclaim {
                            None
                        } else {
                            q.pop_front()
                        }
                    };
                    if timed_out_reclaim {
                        CoFreeUnusedLibrariesEx(0, 0);
                        trim_process_heap();
                        needs_reclaim = false;
                        continue;
                    }
                    let Some(job) = job else {
                        continue;
                    };
                    if stop_bg.load(Ordering::Relaxed) {
                        break;
                    }
                    if job.gen != active_gen.load(Ordering::Relaxed) {
                        continue;
                    }
                    let bgra = load_shell_thumbnail_bgra(Path::new(&job.full_path), job.px, true);
                    needs_reclaim = true;
                    if stop_bg.load(Ordering::Relaxed) {
                        break;
                    }
                    let ready = ThumbReady {
                        key: job.key,
                        px: job.px,
                        gen: job.gen,
                        bgra,
                    };
                    PostMessageW(
                        owner_raw as HWND,
                        WM_THUMB_READY,
                        0,
                        Box::into_raw(Box::new(ready)) as LPARAM,
                    );
                }
                CoFreeUnusedLibrariesEx(0, 0);
                trim_process_heap();
                CoUninitialize();
            })
            .ok();
        Self {
            stop,
            queue,
            handle,
        }
    }

    fn enqueue(&self, job: ThumbJob) {
        let (lock, cvar) = &*self.queue;
        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        while q.len() >= MAX_PENDING_JOBS {
            q.pop_front();
        }
        q.push_back(job);
        cvar.notify_one();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        {
            let (lock, cvar) = &*self.queue;
            let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
            q.clear();
            cvar.notify_all();
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ThumbWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct CacheSlot {
    px: i32,
    bgra: Option<ThumbBgra>,
}

pub struct ThumbGrid {
    hwnd_owner: HWND,
    thumb_size: i32,
    total_items: usize,
    scroll_y: i32,
    selected: HashSet<usize>,
    focused: Option<usize>,
    anchor: Option<usize>,
    drag_start: Option<(i32, i32)>,
    drag_fired: bool,
    collapse_on_up: Option<usize>,
    gen: Arc<AtomicU64>,
    cache: HashMap<String, CacheSlot>,
    lru_order: VecDeque<String>,
    inflight: HashSet<String>,
    worker: Option<ThumbWorker>,
}

impl ThumbGrid {
    pub fn new(hwnd_owner: HWND, thumb_size: i32) -> Self {
        Self {
            hwnd_owner,
            thumb_size: thumb_size.clamp(MIN_THUMB_PX, MAX_THUMB_PX),
            total_items: 0,
            scroll_y: 0,
            selected: HashSet::new(),
            focused: None,
            anchor: None,
            drag_start: None,
            drag_fired: false,
            collapse_on_up: None,
            gen: Arc::new(AtomicU64::new(1)),
            cache: HashMap::new(),
            lru_order: VecDeque::new(),
            inflight: HashSet::new(),
            worker: None,
        }
    }

    pub fn scroll_y(&self) -> i32 {
        self.scroll_y
    }

    pub fn set_owner(&mut self, hwnd_owner: HWND) {
        self.hwnd_owner = hwnd_owner;
    }

    pub fn thumb_size(&self) -> i32 {
        self.thumb_size
    }

    pub fn set_thumb_size(&mut self, px: i32) {
        let clamped = px.clamp(MIN_THUMB_PX, MAX_THUMB_PX);
        if clamped != self.thumb_size {
            self.thumb_size = clamped;
            self.cache.clear();
            self.lru_order.clear();
            self.inflight.clear();
            self.gen.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn set_item_count(&mut self, count: usize, reset_scroll: bool) {
        self.total_items = count;
        if reset_scroll {
            self.scroll_y = 0;
        }
        self.selected.retain(|&idx| idx < count);
        if self.focused.is_some_and(|f| f >= count) {
            self.focused = if count > 0 { Some(count - 1) } else { None };
        }
        if self.anchor.is_some_and(|a| a >= count) {
            self.anchor = self.focused;
        }
    }

    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.focused = None;
        self.anchor = None;
    }

    pub fn set_selection(&mut self, rows: &[usize], focused: Option<usize>) {
        self.selected.clear();
        for &r in rows {
            if r < self.total_items {
                self.selected.insert(r);
            }
        }
        self.focused = focused.filter(|&f| f < self.total_items).or_else(|| rows.first().copied());
        self.anchor = self.focused;
    }

    pub fn select_all(&mut self, cap: usize) -> usize {
        let n = self.total_items.min(cap);
        self.selected.clear();
        for i in 0..n {
            self.selected.insert(i);
        }
        if n > 0 && self.focused.is_none() {
            self.focused = Some(0);
            self.anchor = Some(0);
        }
        n
    }

    pub fn invert_selection(&mut self, cap: usize) -> usize {
        let n = self.total_items.min(cap);
        let mut next = HashSet::with_capacity(n.saturating_sub(self.selected.len()));
        for i in 0..n {
            if !self.selected.contains(&i) {
                next.insert(i);
            }
        }
        self.selected = next;
        self.selected.len()
    }

    pub fn selected_rows(&self) -> Vec<usize> {
        let mut out: Vec<usize> = self.selected.iter().copied().collect();
        out.sort_unstable();
        out
    }

    pub fn focused_row(&self) -> Option<usize> {
        self.focused
    }

    pub fn item_viewport_top(&self, row: usize, client_w: i32, client_h: i32, dpi: u32) -> Option<i32> {
        if row >= self.total_items || client_h <= 0 {
            return None;
        }
        let layout = compute_grid_layout(client_w, self.thumb_size, self.total_items, dpi);
        if layout.cell_h <= 0 {
            return None;
        }
        let rc = layout.item_rect(row, self.scroll_y);
        if rc.bottom > 0 && rc.top < client_h {
            Some(rc.top)
        } else {
            None
        }
    }

    pub fn anchor_scroll_to_row(
        &mut self,
        hwnd_thumb: HWND,
        row: usize,
        target_top_px: i32,
        client_w: i32,
        client_h: i32,
        dpi: u32,
    ) {
        if self.total_items == 0 || row >= self.total_items || client_h <= 0 {
            self.sync_scrollbar(hwnd_thumb, client_w, client_h, dpi);
            return;
        }
        let layout = compute_grid_layout(client_w, self.thumb_size, self.total_items, dpi);
        let virtual_top = 8 + ((row / layout.cols) as i32) * layout.cell_h;
        let max_scroll = (layout.total_h - client_h).max(0);
        self.scroll_y = (virtual_top - target_top_px).clamp(0, max_scroll);
        self.sync_scrollbar(hwnd_thumb, client_w, client_h, dpi);
    }

    pub fn ensure_row_visible(&mut self, hwnd_thumb: HWND, row: usize, client_w: i32, client_h: i32, dpi: u32) {
        if self.total_items == 0 || client_h <= 0 {
            return;
        }
        let layout = compute_grid_layout(client_w, self.thumb_size, self.total_items, dpi);
        let r = row / layout.cols;
        let top = 8 + (r as i32) * layout.cell_h;
        let bottom = top + layout.cell_h;
        if top < self.scroll_y {
            self.scroll_y = top.saturating_sub(8).max(0);
        } else if bottom > self.scroll_y + client_h {
            self.scroll_y = (bottom - client_h).max(0);
        }
        self.sync_scrollbar(hwnd_thumb, client_w, client_h, dpi);
    }

    pub fn sync_scrollbar(&mut self, hwnd_thumb: HWND, client_w: i32, client_h: i32, dpi: u32) {
        let layout = compute_grid_layout(client_w, self.thumb_size, self.total_items, dpi);
        let max_scroll = (layout.total_h - client_h).max(0);
        self.scroll_y = self.scroll_y.clamp(0, max_scroll);
        if !hwnd_thumb.is_null() {
            unsafe {
                let si = SCROLLINFO {
                    cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                    fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                    nMin: 0,
                    nMax: layout.total_h.max(0),
                    nPage: client_h.max(1) as u32,
                    nPos: self.scroll_y,
                    nTrackPos: 0,
                };
                SetScrollInfo(hwnd_thumb, SB_VERT, &si, 1);
            }
        }
    }

    pub fn set_frozen_scrollbar_hint(
        &self,
        hwnd_thumb: HWND,
        total_delta: i64,
        above_delta: i64,
        client_w: i32,
        client_h: i32,
        dpi: u32,
    ) {
        if hwnd_thumb.is_null() {
            return;
        }
        let virt_items = (self.total_items as i64 + total_delta).clamp(1, 250_000) as usize;
        let layout = compute_grid_layout(client_w, self.thumb_size, virt_items, dpi);
        let max_scroll = (layout.total_h - client_h).max(0);
        let above_rows = above_delta.max(0) as usize / layout.cols.max(1);
        let virt_y = (self.scroll_y as i64 + (above_rows as i64 * layout.cell_h as i64))
            .clamp(0, max_scroll as i64) as i32;
        unsafe {
            let si = SCROLLINFO {
                cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                nMin: 0,
                nMax: layout.total_h.max(0),
                nPage: client_h.max(1) as u32,
                nPos: virt_y,
                nTrackPos: 0,
            };
            SetScrollInfo(hwnd_thumb, SB_VERT, &si, 1);
        }
    }

    pub fn clear_and_reclaim(&mut self) {
        self.gen.fetch_add(1, Ordering::Relaxed);
        if let Some(mut w) = self.worker.take() {
            w.shutdown();
        }
        self.cache.clear();
        self.cache.shrink_to_fit();
        self.lru_order.clear();
        self.lru_order.shrink_to_fit();
        self.inflight.clear();
        self.inflight.shrink_to_fit();
        trim_process_heap();
    }

    #[cfg(test)]
    pub fn cache_len(&self) -> usize {
        self.cache.len()
    }

    pub fn insert_cache_entry(&mut self, key: String, px: i32, bgra: Option<ThumbBgra>) {
        self.inflight.remove(&key);
        if self.cache.contains_key(&key) {
            self.lru_order.retain(|k| k != &key);
        }
        while self.cache.len() >= MAX_THUMB_CACHE {
            if let Some(old_k) = self.lru_order.pop_front() {
                self.cache.remove(&old_k);
            } else {
                break;
            }
        }
        self.lru_order.push_back(key.clone());
        self.cache.insert(key, CacheSlot { px, bgra });
    }

    pub fn on_thumb_ready(&mut self, ready: ThumbReady) -> bool {
        if ready.gen != self.gen.load(Ordering::Relaxed) {
            self.inflight.remove(&ready.key);
            return false;
        }
        self.insert_cache_entry(ready.key, ready.px, ready.bgra);
        true
    }

    fn request_thumb(&mut self, key: &str, full_path: &str, px: i32) {
        if self.inflight.contains(key) {
            return;
        }
        if self.worker.is_none() && !self.hwnd_owner.is_null() {
            self.worker = Some(ThumbWorker::start(self.hwnd_owner, Arc::clone(&self.gen)));
        }
        if let Some(ref w) = self.worker {
            self.inflight.insert(key.to_string());
            w.enqueue(ThumbJob {
                key: key.to_string(),
                full_path: full_path.to_string(),
                px,
                gen: self.gen.load(Ordering::Relaxed),
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint<F>(
        &mut self,
        hwnd: HWND,
        hdc: HDC,
        client_w: i32,
        client_h: i32,
        dpi: u32,
        dark: bool,
        pal: &ThemePalette,
        font: HFONT,
        has_focus: bool,
        mut get_item: F,
    ) where
        F: FnMut(usize) -> Option<ThumbItemView>,
    {
        if client_w <= 0 || client_h <= 0 {
            return;
        }
        self.sync_scrollbar(hwnd, client_w, client_h, dpi);
        let layout = compute_grid_layout(client_w, self.thumb_size, self.total_items, dpi);
        let range = layout.visible_range(self.scroll_y, client_h, self.total_items);

        unsafe {
            let mem_dc = CreateCompatibleDC(hdc);
            let bmp = CreateCompatibleBitmap(hdc, client_w, client_h);
            let old_bmp = SelectObject(mem_dc, bmp as _);
            let bg_brush = CreateSolidBrush(pal.list_bg);
            let full_rc = RECT {
                left: 0,
                top: 0,
                right: client_w,
                bottom: client_h,
            };
            FillRect(mem_dc, &full_rc, bg_brush);
            DeleteObject(bg_brush as _);

            let sel_brush = CreateSolidBrush(if has_focus { pal.sel_bg } else { pal.sel_unfocused_bg });
            let card_bg = if dark { 0x0026_2628 } else { 0x00F6_F6F8 };
            let card_brush = CreateSolidBrush(card_bg);
            let card_border = CreatePen(PS_SOLID, 1, if dark { 0x003A_3A40 } else { 0x00DC_DCE2 });
            let dir_fill = CreateSolidBrush(if dark { 0x002C_4B6E } else { 0x00A8_D4FF });
            let placeholder_brush = CreateSolidBrush(if dark { 0x002D_2E34 } else { 0x00EA_ECF2 });
            let old_font = SelectObject(mem_dc, font as _);
            SetBkMode(mem_dc, TRANSPARENT as i32);

            let mut to_request: Vec<(String, String)> = Vec::new();
            let thumb_box_px = layout.thumb_px;

            for idx in range {
                let Some(item) = get_item(idx) else {
                    continue;
                };
                let cell_rc = layout.item_rect(idx, self.scroll_y);
                let is_sel = self.selected.contains(&idx);
                let tile_bg = if is_sel {
                    if has_focus { pal.sel_bg } else { pal.sel_unfocused_bg }
                } else {
                    card_bg
                };

                let old_pen = SelectObject(mem_dc, card_border as _);
                let old_b = SelectObject(mem_dc, if is_sel { sel_brush } else { card_brush } as _);
                RoundRect(mem_dc, cell_rc.left, cell_rc.top, cell_rc.right, cell_rc.bottom, 8, 8);
                SelectObject(mem_dc, old_b);
                SelectObject(mem_dc, old_pen);

                let box_left = cell_rc.left + ((cell_rc.right - cell_rc.left) - thumb_box_px) / 2;
                let box_top = cell_rc.top + layout.pad_y;

                let cache_hit = self
                    .cache
                    .get(&item.full_path)
                    .filter(|c| c.px == thumb_box_px);

                if let Some(slot) = cache_hit {
                    if let Some(ref thumb) = slot.bgra {
                        draw_bgra_fit(mem_dc, thumb, box_left, box_top, thumb_box_px, tile_bg);
                    } else {
                        draw_placeholder(mem_dc, &item, box_left, box_top, thumb_box_px, dir_fill, placeholder_brush, pal);
                    }
                } else {
                    draw_placeholder(mem_dc, &item, box_left, box_top, thumb_box_px, dir_fill, placeholder_brush, pal);
                    to_request.push((item.full_path.clone(), item.full_path.clone()));
                }

                let text_top = box_top + thumb_box_px + scale(5, dpi);
                let mut text_rc = RECT {
                    left: cell_rc.left + scale(6, dpi),
                    top: text_top,
                    right: cell_rc.right - scale(6, dpi),
                    bottom: cell_rc.bottom - scale(4, dpi),
                };
                let fg = if item.is_cut {
                    pal.cut_fg
                } else if is_sel {
                    pal.sel_fg
                } else {
                    pal.list_fg
                };
                SetTextColor(mem_dc, fg);
                let wn = wide(&item.name);
                DrawTextW(
                    mem_dc,
                    wn.as_ptr(),
                    (wn.len() - 1) as i32,
                    &mut text_rc,
                    DT_CENTER | DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX,
                );

                if has_focus && self.focused == Some(idx) {
                    let focus_rc = RECT {
                        left: cell_rc.left + 2,
                        top: cell_rc.top + 2,
                        right: cell_rc.right - 2,
                        bottom: cell_rc.bottom - 2,
                    };
                    DrawFocusRect(mem_dc, &focus_rc);
                }
            }

            SelectObject(mem_dc, old_font);
            DeleteObject(placeholder_brush as _);
            DeleteObject(dir_fill as _);
            DeleteObject(card_border as _);
            DeleteObject(card_brush as _);
            DeleteObject(sel_brush as _);

            BitBlt(hdc, 0, 0, client_w, client_h, mem_dc, 0, 0, SRCCOPY);
            SelectObject(mem_dc, old_bmp);
            DeleteObject(bmp as _);
            DeleteDC(mem_dc);

            for (k, p) in to_request {
                self.request_thumb(&k, &p, thumb_box_px);
            }
        }
    }

    pub fn on_lbutton_down(
        &mut self,
        x: i32,
        y: i32,
        ctrl: bool,
        shift: bool,
        client_w: i32,
        dpi: u32,
    ) -> Option<usize> {
        self.drag_start = Some((x, y));
        self.drag_fired = false;
        self.collapse_on_up = None;
        let layout = compute_grid_layout(client_w, self.thumb_size, self.total_items, dpi);
        let hit = layout.hit_test(x, y, self.scroll_y, self.total_items);
        let mut changed = false;
        if let Some(idx) = hit {
            if shift {
                let anchor = self.anchor.unwrap_or(idx);
                if !ctrl {
                    self.selected.clear();
                }
                let lo = anchor.min(idx);
                let hi = anchor.max(idx);
                for r in lo..=hi {
                    self.selected.insert(r);
                }
                self.focused = Some(idx);
                changed = true;
            } else if ctrl {
                if self.selected.contains(&idx) {
                    self.selected.remove(&idx);
                } else {
                    self.selected.insert(idx);
                }
                self.focused = Some(idx);
                self.anchor = Some(idx);
                changed = true;
            } else if self.selected.contains(&idx) {
                self.collapse_on_up = Some(idx);
                if self.focused != Some(idx) {
                    self.focused = Some(idx);
                    changed = true;
                }
            } else {
                self.selected.clear();
                self.selected.insert(idx);
                self.focused = Some(idx);
                self.anchor = Some(idx);
                changed = true;
            }
        } else if !ctrl && !shift && !self.selected.is_empty() {
            self.selected.clear();
            changed = true;
        }
        changed.then_some(THUMB_ACT_SEL_CHANGED)
    }

    pub fn on_mouse_move(&mut self, x: i32, y: i32, lbtn_down: bool) -> Option<usize> {
        if !lbtn_down {
            self.drag_start = None;
            return None;
        }
        if !self.drag_fired {
            if let Some((sx, sy)) = self.drag_start {
                if ((x - sx).abs() >= 5 || (y - sy).abs() >= 5) && !self.selected.is_empty() {
                    self.drag_fired = true;
                    self.collapse_on_up = None;
                    return Some(THUMB_ACT_BEGIN_DRAG);
                }
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub fn on_lbutton_up(
        &mut self,
        x: i32,
        y: i32,
        ctrl: bool,
        shift: bool,
        single_click_open: bool,
        client_w: i32,
        dpi: u32,
    ) -> Option<usize> {
        let was_drag = self.drag_fired;
        self.drag_start = None;
        self.drag_fired = false;
        let collapse = self.collapse_on_up.take();
        if was_drag {
            return None;
        }
        if let Some(idx) = collapse {
            self.selected.clear();
            self.selected.insert(idx);
            self.focused = Some(idx);
            self.anchor = Some(idx);
        }
        if single_click_open && !ctrl && !shift {
            let layout = compute_grid_layout(client_w, self.thumb_size, self.total_items, dpi);
            if let Some(hit) = layout.hit_test(x, y, self.scroll_y, self.total_items) {
                self.selected.clear();
                self.selected.insert(hit);
                self.focused = Some(hit);
                return Some(THUMB_ACT_CLICK_OPEN);
            }
        }
        collapse.map(|_| THUMB_ACT_SEL_CHANGED)
    }

    pub fn on_dblclk(&mut self, x: i32, y: i32, client_w: i32, dpi: u32) -> Option<usize> {
        let layout = compute_grid_layout(client_w, self.thumb_size, self.total_items, dpi);
        let hit = layout.hit_test(x, y, self.scroll_y, self.total_items)?;
        self.selected.clear();
        self.selected.insert(hit);
        self.focused = Some(hit);
        self.anchor = Some(hit);
        Some(THUMB_ACT_OPEN)
    }

    pub fn on_rbutton_down(&mut self, x: i32, y: i32, client_w: i32, dpi: u32) -> Option<usize> {
        let layout = compute_grid_layout(client_w, self.thumb_size, self.total_items, dpi);
        let hit = layout.hit_test(x, y, self.scroll_y, self.total_items)?;
        if !self.selected.contains(&hit) {
            self.selected.clear();
            self.selected.insert(hit);
            self.focused = Some(hit);
            self.anchor = Some(hit);
        }
        Some(THUMB_ACT_CONTEXT_MENU)
    }

    pub fn on_wheel(
        &mut self,
        hwnd_thumb: HWND,
        delta: i16,
        ctrl: bool,
        client_w: i32,
        client_h: i32,
        dpi: u32,
    ) -> Option<usize> {
        if ctrl {
            let step = if delta >= 0 { 16 } else { -16 };
            let next = (self.thumb_size + step).clamp(MIN_THUMB_PX, MAX_THUMB_PX);
            if next != self.thumb_size {
                self.set_thumb_size(next);
                self.sync_scrollbar(hwnd_thumb, client_w, client_h, dpi);
                return Some(THUMB_ACT_ZOOM_CHANGED);
            }
            return None;
        }
        let scroll_step = scale(64, dpi);
        let dy = -((delta as i32) * scroll_step) / 120;
        self.scroll_y = self.scroll_y.saturating_add(dy);
        self.sync_scrollbar(hwnd_thumb, client_w, client_h, dpi);
        None
    }

    pub fn on_vscroll(
        &mut self,
        hwnd_thumb: HWND,
        wparam: WPARAM,
        client_w: i32,
        client_h: i32,
        dpi: u32,
    ) {
        let layout = compute_grid_layout(client_w, self.thumb_size, self.total_items, dpi);
        let max_scroll = (layout.total_h - client_h).max(0);
        let code = (wparam & 0xFFFF) as i32;
        let line = scale(48, dpi);
        let page = (client_h - line).max(line);
        match code {
            SB_LINEUP => self.scroll_y -= line,
            SB_LINEDOWN => self.scroll_y += line,
            SB_PAGEUP => self.scroll_y -= page,
            SB_PAGEDOWN => self.scroll_y += page,
            SB_TOP => self.scroll_y = 0,
            SB_BOTTOM => self.scroll_y = max_scroll,
            SB_THUMBTRACK | SB_THUMBPOSITION => unsafe {
                let mut si: SCROLLINFO = std::mem::zeroed();
                si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
                si.fMask = SIF_ALL;
                if GetScrollInfo(hwnd_thumb, SB_VERT, &mut si) != 0 {
                    self.scroll_y = si.nTrackPos;
                }
            },
            _ => {}
        }
        self.sync_scrollbar(hwnd_thumb, client_w, client_h, dpi);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn on_keydown(
        &mut self,
        hwnd_thumb: HWND,
        vk: u16,
        ctrl: bool,
        shift: bool,
        client_w: i32,
        client_h: i32,
        dpi: u32,
    ) -> Option<usize> {
        if vk == VK_RETURN {
            return Some(THUMB_ACT_OPEN);
        }
        if vk == VK_DELETE {
            return Some(THUMB_ACT_KEY_DELETE);
        }
        if vk == VK_F2 {
            return Some(if shift {
                THUMB_ACT_KEY_BATCH_RENAME
            } else {
                THUMB_ACT_KEY_F2
            });
        }
        if vk == VK_TAB {
            return Some(THUMB_ACT_KEY_TAB);
        }
        if ctrl && vk == b'A' as u16 {
            self.select_all(10_000);
            return Some(THUMB_ACT_SEL_CHANGED);
        }
        if self.total_items == 0 {
            return None;
        }
        let layout = compute_grid_layout(client_w, self.thumb_size, self.total_items, dpi);
        let cur = self.focused.unwrap_or(0).min(self.total_items - 1);
        let cols = layout.cols;
        let page_items = ((client_h / layout.cell_h.max(1)).max(1) as usize) * cols;
        let next = match vk {
            VK_LEFT => cur.saturating_sub(1),
            VK_RIGHT => (cur + 1).min(self.total_items - 1),
            VK_UP => cur.saturating_sub(cols),
            VK_DOWN => (cur + cols).min(self.total_items - 1),
            VK_HOME => 0,
            VK_END => self.total_items - 1,
            VK_PRIOR => cur.saturating_sub(page_items),
            VK_NEXT => (cur + page_items).min(self.total_items - 1),
            _ => return None,
        };
        if shift {
            let anchor = self.anchor.unwrap_or(cur);
            self.selected.clear();
            for r in anchor.min(next)..=anchor.max(next) {
                self.selected.insert(r);
            }
            self.focused = Some(next);
        } else {
            self.selected.clear();
            self.selected.insert(next);
            self.focused = Some(next);
            self.anchor = Some(next);
        }
        self.ensure_row_visible(hwnd_thumb, next, client_w, client_h, dpi);
        Some(THUMB_ACT_SEL_CHANGED)
    }

    pub fn select_row_aligned(
        &mut self,
        hwnd_thumb: HWND,
        row: usize,
        client_w: i32,
        client_h: i32,
        dpi: u32,
    ) {
        if row >= self.total_items {
            return;
        }
        self.selected.clear();
        self.selected.insert(row);
        self.focused = Some(row);
        self.anchor = Some(row);
        self.ensure_row_visible(hwnd_thumb, row, client_w, client_h, dpi);
    }
}

unsafe fn draw_bgra_fit(
    hdc: HDC,
    thumb: &ThumbBgra,
    box_left: i32,
    box_top: i32,
    box_px: i32,
    tile_bg_colorref: u32,
) {
    if thumb.width <= 0 || thumb.height <= 0 || thumb.bgra.len() < (thumb.width * thumb.height * 4) as usize {
        return;
    }
    let scale_f = (box_px as f32 / thumb.width as f32).min(box_px as f32 / thumb.height as f32).min(1.0);
    let draw_w = ((thumb.width as f32) * scale_f).round().max(1.0) as i32;
    let draw_h = ((thumb.height as f32) * scale_f).round().max(1.0) as i32;
    let dx = box_left + (box_px - draw_w) / 2;
    let dy = box_top + (box_px - draw_h) / 2;

    let bg_r = (tile_bg_colorref & 0xFF) as u16;
    let bg_g = ((tile_bg_colorref >> 8) & 0xFF) as u16;
    let bg_b = ((tile_bg_colorref >> 16) & 0xFF) as u16;
    let mut comp = thumb.bgra.clone();
    for px in comp.chunks_exact_mut(4) {
        let a = px[3] as u16;
        if a == 255 {
            continue;
        }
        let inv = 255 - a;
        px[0] = ((px[0] as u16 * a + bg_b * inv + 127) / 255) as u8;
        px[1] = ((px[1] as u16 * a + bg_g * inv + 127) / 255) as u8;
        px[2] = ((px[2] as u16 * a + bg_r * inv + 127) / 255) as u8;
        px[3] = 255;
    }

    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: thumb.width,
        biHeight: -thumb.height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    SetStretchBltMode(hdc, HALFTONE);
    StretchDIBits(
        hdc,
        dx,
        dy,
        draw_w,
        draw_h,
        0,
        0,
        thumb.width,
        thumb.height,
        comp.as_ptr() as *const _,
        &bi,
        DIB_RGB_COLORS,
        SRCCOPY,
    );
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_placeholder(
    hdc: HDC,
    item: &ThumbItemView,
    box_left: i32,
    box_top: i32,
    box_px: i32,
    dir_brush: windows_sys::Win32::Graphics::Gdi::HBRUSH,
    file_brush: windows_sys::Win32::Graphics::Gdi::HBRUSH,
    pal: &ThemePalette,
) {
    let icon_sz = (box_px * 3 / 5).max(24);
    let ix = box_left + (box_px - icon_sz) / 2;
    let iy = box_top + (box_px - icon_sz) / 2;
    let rc = RECT {
        left: ix,
        top: iy,
        right: ix + icon_sz,
        bottom: iy + icon_sz,
    };
    FillRect(hdc, &rc, if item.is_dir { dir_brush } else { file_brush });
    let badge = if item.is_dir {
        "DIR".to_string()
    } else {
        item.name
            .rsplit_once('.')
            .filter(|(s, e)| !s.is_empty() && !e.is_empty())
            .map(|(_, e)| {
                let up = e.to_ascii_uppercase();
                up.chars().take(5).collect::<String>()
            })
            .unwrap_or_else(|| "FILE".to_string())
    };
    SetTextColor(hdc, pal.list_fg);
    let mut trc = rc;
    let wb = wide(&badge);
    DrawTextW(
        hdc,
        wb.as_ptr(),
        (wb.len() - 1) as i32,
        &mut trc,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn grid_layout_math_and_hit_test() {
        let lay = compute_grid_layout(800, 128, 25, 96);
        assert!(lay.cols >= 4);
        assert_eq!(lay.total_rows, 25usize.div_ceil(lay.cols));
        let vis = lay.visible_range(0, 400, 25);
        assert_eq!(vis.start, 0);
        assert!(vis.end > 0 && vis.end <= 25);

        let rc0 = lay.item_rect(0, 0);
        let hit0 = lay.hit_test(rc0.left + 5, rc0.top + 5, 0, 25);
        assert_eq!(hit0, Some(0));

        let rc3 = lay.item_rect(3, 0);
        let hit3 = lay.hit_test(rc3.left + 5, rc3.top + 5, 0, 25);
        assert_eq!(hit3, Some(3));
        assert_eq!(lay.hit_test(0, 0, 0, 25), None);
    }

    #[test]
    fn thumb_lru_eviction_and_reclaim_zeroes_cache() {
        let mut grid = ThumbGrid::new(null_mut(), 128);
        for i in 0..(MAX_THUMB_CACHE + 20) {
            let k = format!("C:\\test\\file_{i}.png");
            grid.insert_cache_entry(
                k,
                128,
                Some(ThumbBgra {
                    width: 4,
                    height: 4,
                    bgra: vec![255u8; 64],
                }),
            );
        }
        assert_eq!(grid.cache_len(), MAX_THUMB_CACHE);
        assert!(!grid.cache.contains_key("C:\\test\\file_0.png"));
        assert!(grid.cache.contains_key(&format!("C:\\test\\file_{}.png", MAX_THUMB_CACHE + 19)));

        grid.clear_and_reclaim();
        assert_eq!(grid.cache_len(), 0);
        assert_eq!(grid.cache.capacity(), 0);
        assert_eq!(grid.lru_order.capacity(), 0);
    }

    #[test]
    fn anchor_scroll_keeps_item_at_same_viewport_y() {
        let mut grid = ThumbGrid::new(null_mut(), 128);
        grid.set_item_count(200, true);
        let client_w = 600;
        let client_h = 400;
        let dpi = 96;
        let old_top = grid
            .item_viewport_top(4, client_w, client_h, dpi)
            .expect("item 4 (row 1) should be visible at initial scroll");

        grid.set_item_count(260, false);
        grid.anchor_scroll_to_row(null_mut(), 42, old_top, client_w, client_h, dpi);
        assert_eq!(grid.item_viewport_top(42, client_w, client_h, dpi), Some(old_top));
    }
}
