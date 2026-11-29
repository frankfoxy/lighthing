use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::Once;

use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, DrawTextW, GetMonitorInfoW,
    MonitorFromWindow, SelectObject, SetBkColor, SetBkMode, SetTextColor, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, DT_CALCRECT,
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HBITMAP, HDC,
    HFONT, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, OPAQUE,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowRect, LoadCursorW,
    RegisterClassExW, ShowWindow, UpdateLayeredWindow, IDC_ARROW, SW_HIDE, SW_SHOWNOACTIVATE,
    ULW_ALPHA, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    WS_POPUP,
};

use crate::config::ShortcutConfig;
use crate::theme::{rgb, scale, wide};

const CLS_SHORTCUT_OSD: &str = "LighthingShortcutOsd";
static REG_OSD_CLS: Once = Once::new();

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OsdModifier {
    Alt,
    AltShift,
    Ctrl,
    CtrlShift,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OsdShortcutItem {
    pub keycap: String,
    pub desc: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OsdColumn {
    pub title: String,
    pub items: Vec<OsdShortcutItem>,
}

pub struct OsdPayload {
    pub badge: String,
    pub hint: String,
    pub columns: Vec<OsdColumn>,
}

/// Premultiplied 32-bit BGRA layered canvas (`src-over` compositing onto independent alpha).
struct LayeredCanvas {
    mem_dc: HDC,
    hbmp: HBITMAP,
    old_bmp: HGDIOBJ,
    pixels: *mut u8,
    w: i32,
    h: i32,
    scratch_dc: HDC,
    scratch_bmp: HBITMAP,
    scratch_old: HGDIOBJ,
    scratch_px: *mut u8,
    scratch_w: i32,
    scratch_h: i32,
}

impl LayeredCanvas {
    unsafe fn alloc_dib(ref_dc: HDC, w: i32, h: i32) -> Option<(HDC, HBITMAP, HGDIOBJ, *mut u8)> {
        if w <= 0 || h <= 0 {
            return None;
        }
        let dc = CreateCompatibleDC(ref_dc);
        if dc.is_null() {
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
        let mut bits: *mut c_void = null_mut();
        let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            if !bmp.is_null() {
                DeleteObject(bmp as _);
            }
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bmp as _);
        Some((dc, bmp, old, bits as *mut u8))
    }

    unsafe fn new(ref_dc: HDC, w: i32, h: i32) -> Option<Self> {
        let (mem_dc, hbmp, old_bmp, pixels) = Self::alloc_dib(ref_dc, w, h)?;
        std::ptr::write_bytes(pixels, 0, (w as usize) * (h as usize) * 4);
        let sw = w.clamp(64, 512);
        let sh = 48;
        let (scratch_dc, scratch_bmp, scratch_old, scratch_px) =
            match Self::alloc_dib(ref_dc, sw, sh) {
                Some(t) => t,
                None => {
                    SelectObject(mem_dc, old_bmp);
                    DeleteObject(hbmp as _);
                    DeleteDC(mem_dc);
                    return None;
                }
            };
        Some(Self {
            mem_dc,
            hbmp,
            old_bmp,
            pixels,
            w,
            h,
            scratch_dc,
            scratch_bmp,
            scratch_old,
            scratch_px,
            scratch_w: sw,
            scratch_h: sh,
        })
    }

    #[inline]
    fn src_over_premul(&mut self, x: i32, y: i32, r: u8, g: u8, b: u8, alpha: f32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || alpha <= 0.001 {
            return;
        }
        let a = alpha.clamp(0.0, 1.0);
        let idx = ((y as usize) * (self.w as usize) + (x as usize)) * 4;
        unsafe {
            let p = self.pixels.add(idx);
            let inv = 1.0 - a;
            let sr = r as f32 * a;
            let sg = g as f32 * a;
            let sb = b as f32 * a;
            let sa = 255.0 * a;
            *p.add(0) = (sb + (*p.add(0) as f32) * inv).round().min(255.0) as u8;
            *p.add(1) = (sg + (*p.add(1) as f32) * inv).round().min(255.0) as u8;
            *p.add(2) = (sr + (*p.add(2) as f32) * inv).round().min(255.0) as u8;
            *p.add(3) = (sa + (*p.add(3) as f32) * inv).round().min(255.0) as u8;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_round_rect_premul(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        radius: f32,
        color: u32,
        alpha: f32,
    ) {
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
                    self.src_over_premul(px, py, r, g, b, alpha * cov);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn stroke_round_rect_premul(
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
                    self.src_over_premul(px, py, r, g, b, alpha * cov);
                }
            }
        }
    }

    fn fill_rect_premul(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: u32, alpha: f32) {
        let (r, g, b) = unpack_rgb(color);
        let ix0 = x0.max(0);
        let iy0 = y0.max(0);
        let ix1 = x1.min(self.w);
        let iy1 = y1.min(self.h);
        for py in iy0..iy1 {
            for px in ix0..ix1 {
                self.src_over_premul(px, py, r, g, b, alpha);
            }
        }
    }

    /// Rasterize anti-aliased GDI text onto black scratch DIB and composite with crisp premultiplied alpha.
    unsafe fn draw_text_premul(
        &mut self,
        text: &str,
        rc: &RECT,
        font: HFONT,
        color: u32,
        center: bool,
    ) {
        let bw = (rc.right - rc.left).min(self.scratch_w).max(0);
        let bh = (rc.bottom - rc.top).min(self.scratch_h).max(0);
        if bw <= 0 || bh <= 0 || text.is_empty() {
            return;
        }
        for py in 0..bh {
            let row_ptr = self.scratch_px.add((py as usize) * (self.scratch_w as usize) * 4);
            std::ptr::write_bytes(row_ptr, 0, (bw as usize) * 4);
        }
        SetBkMode(self.scratch_dc, OPAQUE as i32);
        SetBkColor(self.scratch_dc, 0);
        SetTextColor(self.scratch_dc, rgb(255, 255, 255));
        let old_f = if !font.is_null() {
            SelectObject(self.scratch_dc, font as _)
        } else {
            null_mut()
        };
        let mut r_loc = RECT { left: 0, top: 0, right: bw, bottom: bh };
        let flags = if center {
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS
        } else {
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS
        };
        let wt = wide(text);
        DrawTextW(self.scratch_dc, wt.as_ptr(), (wt.len() - 1) as i32, &mut r_loc, flags);
        if !old_f.is_null() {
            SelectObject(self.scratch_dc, old_f);
        }

        let (tr, tg, tb) = unpack_rgb(color);
        for sy in 0..bh {
            let row = self.scratch_px.add((sy as usize) * (self.scratch_w as usize) * 4);
            let dy = rc.top + sy;
            if dy < 0 || dy >= self.h {
                continue;
            }
            for sx in 0..bw {
                let p = row.add((sx as usize) * 4);
                let sb = *p.add(0);
                let sg = *p.add(1);
                let sr = *p.add(2);
                let cov = sr.max(sg).max(sb);
                if cov > 0 {
                    let a = (cov as f32 / 255.0).powf(0.85);
                    self.src_over_premul(rc.left + sx, dy, tr, tg, tb, a);
                }
            }
        }
    }
}

impl Drop for LayeredCanvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.scratch_dc, self.scratch_old);
            DeleteObject(self.scratch_bmp as _);
            DeleteDC(self.scratch_dc);
            SelectObject(self.mem_dc, self.old_bmp);
            DeleteObject(self.hbmp as _);
            DeleteDC(self.mem_dc);
        }
    }
}

fn unpack_rgb(c: u32) -> (u8, u8, u8) {
    ((c & 0xFF) as u8, ((c >> 8) & 0xFF) as u8, ((c >> 16) & 0xFF) as u8)
}

fn classify_spec(spec: &str) -> Option<(OsdModifier, String)> {
    let s = spec.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("none") || s.eq_ignore_ascii_case("disabled") {
        return None;
    }
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut rest = Vec::new();
    for tok in s.split('+') {
        let t = tok.trim();
        let low = t.to_ascii_lowercase();
        if matches!(low.as_str(), "ctrl" | "control") {
            ctrl = true;
        } else if matches!(low.as_str(), "alt" | "menu") {
            alt = true;
        } else if low == "shift" {
            shift = true;
        } else if matches!(low.as_str(), "win" | "super" | "meta") {
            return None;
        } else {
            rest.push(t);
        }
    }
    if rest.is_empty() || (ctrl && alt) {
        return None;
    }
    let cap = rest.join("+");
    if alt && !ctrl {
        Some((if shift { OsdModifier::AltShift } else { OsdModifier::Alt }, cap))
    } else if ctrl && !alt {
        Some((if shift { OsdModifier::CtrlShift } else { OsdModifier::Ctrl }, cap))
    } else {
        None
    }
}

pub fn build_osd_payload(
    mod_kind: OsdModifier,
    sc: &ShortcutConfig,
    is_zh: bool,
    quick_select_mode: u8,
) -> OsdPayload {
    let lbl = |zh: &'static str, en: &'static str| -> String {
        String::from(if is_zh { zh } else { en })
    };

    let (badge, hint) = match mod_kind {
        OsdModifier::Alt => (
            lbl("ALT 快捷键导览", "ALT Shortcuts"),
            lbl("按 Shift 查看 Alt+Shift · 松开即隐", "Hold Shift for Alt+Shift · Release to hide"),
        ),
        OsdModifier::AltShift => (
            lbl("ALT + SHIFT 扩展快捷键", "ALT + SHIFT Shortcuts"),
            lbl("当前按住 Alt + Shift · 松开即隐", "Alt + Shift held · Release to hide"),
        ),
        OsdModifier::Ctrl => (
            lbl("CTRL 快捷键导览", "CTRL Shortcuts"),
            lbl("按 Shift 查看 Ctrl+Shift · 松开即隐", "Hold Shift for Ctrl+Shift · Release to hide"),
        ),
        OsdModifier::CtrlShift => (
            lbl("CTRL + SHIFT 扩展快捷键", "CTRL + SHIFT Shortcuts"),
            lbl("当前按住 Ctrl + Shift · 松开即隐", "Ctrl + Shift held · Release to hide"),
        ),
    };

    let entries: Vec<(&str, &str, String)> = match mod_kind {
        OsdModifier::Alt | OsdModifier::AltShift => vec![
            (sc.toggle_folder_only.as_str(), "filter", lbl("全部/文件夹/文件", "All / Folder / File")),
            (sc.toggle_media_filter.as_str(), "filter", lbl("视频 / 图片 / 音频", "Video / Image / Audio")),
            (sc.toggle_work_filter.as_str(), "filter", lbl("文档 / 代码 / 压缩包", "Doc / Code / Zip")),
            (sc.toggle_match_case.as_str(), "search", lbl("区分大小写 (Aa)", "Match Case (Aa)")),
            (sc.toggle_whole_word.as_str(), "search", lbl("词匹配 (ab / [ab])", "Word Match (ab)")),
            (sc.toggle_match_path.as_str(), "search", lbl("匹配完整路径", "Match Full Path")),
            (sc.toggle_regex.as_str(), "search", lbl("正则表达式", "Regex")),
            (sc.toggle_pinyin.as_str(), "search", lbl("中文拼音搜索", "Pinyin Search")),
            (sc.reset_search.as_str(), "search", lbl("重置搜索条件", "Reset Search & Filters")),
            (sc.open_filter_dropdown.as_str(), "filter", lbl("展开筛选下拉框", "Open Filter Dropdown")),
            (sc.toggle_preview.as_str(), "win", lbl("显示/隐藏预览面板", "Toggle Preview Panel")),
            (sc.flip_preview_side.as_str(), "win", lbl("切换预览位置(左/下/右)", "Cycle Preview Dock")),
            (sc.toggle_storage_mode.as_str(), "win", lbl("Hybrid / In-RAM 切换", "Switch Hybrid / RAM")),
            (sc.toggle_pause_sync.as_str(), "win", lbl("暂停/恢复 Live 同步", "Pause / Resume Sync")),
            (sc.toggle_folders_first.as_str(), "win", lbl("文件夹置顶", "Folders First")),
            (sc.invert_sort_order.as_str(), "win", lbl("反转排序方向", "Invert Sort Order")),
            (sc.cycle_always_on_top.as_str(), "win", lbl("窗口置顶循环", "Cycle On-Top")),
            (sc.toggle_menu_bar.as_str(), "win", lbl("显示/隐藏菜单栏", "Toggle Menu Bar")),
            (sc.copy_wsl_path.as_str(), "win", lbl("复制 WSL 路径", "Copy WSL Path")),
            (sc.delete_by_wsl.as_str(), "win", lbl("通过 WSL 删除", "Delete by WSL")),
            (sc.properties.as_str(), "win", lbl("文件属性", "Properties")),
        ],
        OsdModifier::Ctrl | OsdModifier::CtrlShift => vec![
            (sc.copy_file.as_str(), "edit", lbl("复制文件(或预览选中文本)", "Copy File / Selection")),
            (sc.copy_path.as_str(), "edit", lbl("复制完整路径", "Copy Full Path")),
            (sc.open_path.as_str(), "edit", lbl("打开所在文件夹", "Open Containing Path")),
            (sc.open_terminal.as_str(), "edit", lbl("在此处打开终端", "Open Terminal Here")),
            (sc.focus_search.as_str(), "nav", lbl("聚焦并全选搜索框", "Focus Search Box")),
            (sc.focus_filter.as_str(), "nav", lbl("切至类型筛选", "Focus Filter")),
            (sc.run_history.as_str(), "nav", lbl("运行历史 (Run History)", "Run History")),
            (sc.sort_name.as_str(), "nav", lbl("按名称排序", "Sort by Name")),
            (sc.sort_path.as_str(), "nav", lbl("按路径排序", "Sort by Path")),
            (sc.sort_size.as_str(), "nav", lbl("按大小排序", "Sort by Size")),
            (sc.sort_modified.as_str(), "nav", lbl("按修改时间排序", "Sort by Modified")),
            (sc.index_info.as_str(), "app", lbl("索引统计与内存分析", "Index Stats & RAM")),
            (sc.open_options.as_str(), "app", lbl("打开设置 (Options)", "Open Options")),
            (sc.open_index.as_str(), "app", lbl("打开索引文件", "Open Index File")),
            (sc.export_results.as_str(), "app", lbl("导出结果列表", "Export Results")),
            (sc.new_window.as_str(), "app", lbl("新建搜索窗口", "New Window")),
            (sc.close_window.as_str(), "app", lbl("关闭当前窗口", "Close Window")),
            (sc.exit_app.as_str(), "app", lbl("彻底退出 Lighthing", "Exit Lighthing")),
        ],
    };

    let mut col1 = Vec::new();
    let mut col2 = Vec::new();
    let mut col3 = Vec::new();

    for (spec, group, desc) in entries {
        let Some((target_mod, cap)) = classify_spec(spec) else {
            continue;
        };
        if target_mod != mod_kind {
            continue;
        }
        let item = OsdShortcutItem { keycap: cap, desc };
        match group {
            "filter" | "edit" => col1.push(item),
            "search" | "nav" => col2.push(item),
            _ => col3.push(item),
        }
    }

    // Add well-known fixed aliases so the cheat-sheet stays complete
    match mod_kind {
        OsdModifier::Alt => {
            if quick_select_mode >= 36 {
                col1.push(OsdShortcutItem {
                    keycap: String::from("1..0 / A..Z"),
                    desc: lbl("快速打开高亮行", "Quick-Open Slot"),
                });
            } else if quick_select_mode >= 10 {
                col1.push(OsdShortcutItem {
                    keycap: String::from("1..9 / 0"),
                    desc: lbl("快速打开第 1~10 项", "Quick-Open Row 1..10"),
                });
            }
            col2.push(OsdShortcutItem {
                keycap: String::from("D"),
                desc: lbl("聚焦搜索框", "Focus Search"),
            });
        }
        OsdModifier::Ctrl => {
            col1.push(OsdShortcutItem {
                keycap: String::from("Alt+C"),
                desc: lbl("仅复制文件名", "Copy File Name"),
            });
            col2.push(OsdShortcutItem {
                keycap: String::from("L / J"),
                desc: lbl("聚焦搜索 / 运行历史", "Focus Search / History"),
            });
        }
        OsdModifier::AltShift => {
            col3.push(OsdShortcutItem {
                keycap: String::from("Space"),
                desc: lbl("全局呼出 / 隐藏", "Global Hotkey"),
            });
        }
        OsdModifier::CtrlShift => {
            col3.push(OsdShortcutItem {
                keycap: String::from("I"),
                desc: lbl("索引统计与内存分析", "Index Stats & RAM"),
            });
        }
    }

    let mut columns = Vec::new();
    let titles = match mod_kind {
        OsdModifier::Alt | OsdModifier::AltShift => (
            lbl("快速筛选 / 打开", "Filters & Quick-Open"),
            lbl("检索条件", "Search Options"),
            lbl("窗口与系统", "Layout & Index"),
        ),
        OsdModifier::Ctrl | OsdModifier::CtrlShift => (
            lbl("文件操作", "Files & Paths"),
            lbl("导航与排序", "Navigation & Sort"),
            lbl("索引与窗口", "Index & App"),
        ),
    };
    if !col1.is_empty() {
        columns.push(OsdColumn { title: titles.0, items: col1 });
    }
    if !col2.is_empty() {
        columns.push(OsdColumn { title: titles.1, items: col2 });
    }
    if !col3.is_empty() {
        columns.push(OsdColumn { title: titles.2, items: col3 });
    }

    OsdPayload { badge, hint, columns }
}

pub struct ShortcutOsd {
    hwnd: HWND,
    visible: bool,
    active_mod: Option<OsdModifier>,
    last_render_key: String,
}

impl ShortcutOsd {
    pub fn create(owner: HWND) -> Option<Self> {
        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = wide(CLS_SHORTCUT_OSD);
            REG_OSD_CLS.call_once(|| {
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfnWndProc: Some(DefWindowProcW),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: null_mut(),
                    hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                    hbrBackground: null_mut(),
                    lpszMenuName: null(),
                    lpszClassName: cls.as_ptr(),
                    hIconSm: null_mut(),
                };
                RegisterClassExW(&wc);
            });
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                cls.as_ptr(),
                wide("").as_ptr(),
                WS_POPUP,
                0,
                0,
                100,
                100,
                owner,
                null_mut(),
                hinst,
                null(),
            );
            if hwnd.is_null() {
                return None;
            }
            Some(Self {
                hwnd,
                visible: false,
                active_mod: None,
                last_render_key: String::new(),
            })
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn hide(&mut self) {
        if self.visible && !self.hwnd.is_null() {
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        self.visible = false;
        self.active_mod = None;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_for(
        &mut self,
        owner: HWND,
        mod_kind: OsdModifier,
        sc: &ShortcutConfig,
        dark: bool,
        is_zh: bool,
        quick_select_mode: u8,
        dpi: u32,
        status_h: i32,
        font_body: HFONT,
        font_bold: HFONT,
    ) {
        if self.hwnd.is_null() || owner.is_null() {
            return;
        }
        let payload = build_osd_payload(mod_kind, sc, is_zh, quick_select_mode);
        if payload.columns.is_empty() {
            self.hide();
            return;
        }

        let mut owner_wr: RECT = unsafe { std::mem::zeroed() };
        let mut owner_cr: RECT = unsafe { std::mem::zeroed() };
        unsafe {
            if GetWindowRect(owner, &mut owner_wr) == 0 || GetClientRect(owner, &mut owner_cr) == 0 {
                return;
            }
        }
        let owner_w = (owner_wr.right - owner_wr.left).max(320);
        let max_rows = payload.columns.iter().map(|c| c.items.len()).max().unwrap_or(1);

        let pad_x = scale(16, dpi);
        let pad_y = scale(12, dpi);
        let hdr_h = scale(26, dpi);
        let hdr_gap = scale(8, dpi);
        let col_hdr_h = scale(20, dpi);
        let row_h = scale(22, dpi);
        let col_gap = scale(16, dpi);
        let ncols = payload.columns.len() as i32;

        let desired_w = match ncols {
            1 => scale(320, dpi),
            2 => scale(520, dpi),
            _ => scale(760, dpi),
        };
        let osd_w = desired_w.min((owner_w - scale(32, dpi)).max(scale(260, dpi)));
        let osd_h = pad_y * 2 + hdr_h + hdr_gap + col_hdr_h + (max_rows as i32) * row_h + scale(4, dpi);

        // Anchor centered near the bottom of the main window, right above the status bar
        let bottom_margin = status_h + scale(14, dpi);
        let mut ox = owner_wr.left + (owner_w - osd_w) / 2;
        let mut oy = owner_wr.bottom - bottom_margin - osd_h;

        unsafe {
            let mon = MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST);
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(mon, &mut mi) != 0 {
                let mw = mi.rcWork;
                ox = ox.clamp(mw.left + 8, (mw.right - osd_w - 8).max(mw.left + 8));
                oy = oy.clamp(mw.top + 8, (mw.bottom - osd_h - 8).max(mw.top + 8));
            }
        }

        let key = format!(
            "{:?}|{}|{}|{}|{}|{}|{}|{}|{}",
            mod_kind, dark, is_zh, osd_w, osd_h, ox, oy, payload.columns.len(), max_rows
        );
        if self.visible && self.last_render_key == key {
            return;
        }
        self.last_render_key = key;

        unsafe {
            let screen_dc = windows_sys::Win32::Graphics::Gdi::GetDC(null_mut());
            let Some(mut cv) = LayeredCanvas::new(screen_dc, osd_w, osd_h) else {
                windows_sys::Win32::Graphics::Gdi::ReleaseDC(null_mut(), screen_dc);
                return;
            };

            let (glass_bg, glass_alpha, rim_col, rim_alpha, accent, fg_main, fg_sub, key_bg, key_alpha) =
                match (dark, mod_kind) {
                    (true, OsdModifier::Alt) => (
                        rgb(14, 19, 28), 0.56f32, rgb(255, 255, 255), 0.24f32,
                        rgb(56, 189, 248), rgb(248, 250, 252), rgb(203, 213, 225), rgb(18, 28, 44), 0.78f32,
                    ),
                    (true, OsdModifier::AltShift) => (
                        rgb(16, 18, 30), 0.58f32, rgb(255, 255, 255), 0.24f32,
                        rgb(129, 140, 248), rgb(248, 250, 252), rgb(203, 213, 225), rgb(24, 24, 52), 0.78f32,
                    ),
                    (true, OsdModifier::Ctrl) => (
                        rgb(14, 22, 24), 0.56f32, rgb(255, 255, 255), 0.24f32,
                        rgb(52, 211, 153), rgb(248, 250, 252), rgb(203, 213, 225), rgb(16, 36, 32), 0.78f32,
                    ),
                    (true, OsdModifier::CtrlShift) => (
                        rgb(24, 20, 14), 0.58f32, rgb(255, 255, 255), 0.24f32,
                        rgb(251, 191, 36), rgb(248, 250, 252), rgb(203, 213, 225), rgb(40, 30, 16), 0.78f32,
                    ),
                    (false, _) => (
                        rgb(244, 247, 252), 0.70f32, rgb(15, 23, 42), 0.20f32,
                        rgb(37, 99, 235), rgb(15, 23, 42), rgb(71, 85, 105), rgb(255, 255, 255), 0.88f32,
                    ),
                };

            let rad = scale(12, dpi).max(8) as f32;
            cv.fill_round_rect_premul(0.5, 0.5, osd_w as f32 - 1.0, osd_h as f32 - 1.0, rad, glass_bg, glass_alpha);
            cv.stroke_round_rect_premul(0.5, 0.5, osd_w as f32 - 1.0, osd_h as f32 - 1.0, rad, 1.0, rim_col, rim_alpha);

            // Header badge + hint
            let badge_w = scale(172, dpi).min(osd_w / 2);
            let badge_rc = RECT { left: pad_x, top: pad_y, right: pad_x + badge_w, bottom: pad_y + hdr_h };
            cv.fill_round_rect_premul(
                badge_rc.left as f32,
                badge_rc.top as f32 + 1.0,
                badge_rc.right as f32,
                badge_rc.bottom as f32 - 1.0,
                scale(5, dpi) as f32,
                accent,
                0.24,
            );
            cv.stroke_round_rect_premul(
                badge_rc.left as f32,
                badge_rc.top as f32 + 1.0,
                badge_rc.right as f32,
                badge_rc.bottom as f32 - 1.0,
                scale(5, dpi) as f32,
                1.0,
                accent,
                0.65,
            );
            cv.draw_text_premul(&payload.badge, &badge_rc, font_bold, if dark { rgb(240, 249, 255) } else { accent }, true);

            let hint_rc = RECT {
                left: badge_rc.right + scale(10, dpi),
                top: pad_y,
                right: osd_w - pad_x,
                bottom: pad_y + hdr_h,
            };
            cv.draw_text_premul(&payload.hint, &hint_rc, font_body, fg_sub, false);

            let sep_y = pad_y + hdr_h + scale(4, dpi);
            cv.fill_rect_premul(pad_x, sep_y, osd_w - pad_x, sep_y + 1, rim_col, 0.16);

            let content_top = pad_y + hdr_h + hdr_gap;
            let total_col_w = osd_w - pad_x * 2 - col_gap * (ncols - 1);
            let col_w = (total_col_w / ncols).max(80);
            let mut key_buf_dc = CreateCompatibleDC(screen_dc);
            if key_buf_dc.is_null() {
                key_buf_dc = null_mut();
            }

            for (ci, col) in payload.columns.iter().enumerate() {
                let cx0 = pad_x + (ci as i32) * (col_w + col_gap);
                let cx1 = cx0 + col_w;
                let r_ch = RECT { left: cx0, top: content_top, right: cx1, bottom: content_top + col_hdr_h };
                cv.draw_text_premul(&col.title, &r_ch, font_bold, fg_sub, false);
                cv.fill_rect_premul(cx0, content_top + col_hdr_h - 1, cx1, content_top + col_hdr_h, rim_col, 0.14);

                let mut ry = content_top + col_hdr_h + scale(3, dpi);
                for it in &col.items {
                    let cap_w = measure_keycap_w(key_buf_dc, &it.keycap, font_bold, dpi).min(col_w / 2);
                    let r_key = RECT {
                        left: cx0,
                        top: ry + scale(2, dpi),
                        right: cx0 + cap_w,
                        bottom: ry + row_h - scale(2, dpi),
                    };
                    cv.fill_round_rect_premul(
                        r_key.left as f32,
                        r_key.top as f32,
                        r_key.right as f32,
                        r_key.bottom as f32,
                        scale(4, dpi) as f32,
                        key_bg,
                        key_alpha,
                    );
                    cv.stroke_round_rect_premul(
                        r_key.left as f32,
                        r_key.top as f32,
                        r_key.right as f32,
                        r_key.bottom as f32,
                        scale(4, dpi) as f32,
                        1.0,
                        accent,
                        0.55,
                    );
                    cv.draw_text_premul(&it.keycap, &r_key, font_bold, if dark { rgb(248, 250, 252) } else { fg_main }, true);

                    let r_desc = RECT {
                        left: r_key.right + scale(7, dpi),
                        top: ry,
                        right: cx1,
                        bottom: ry + row_h,
                    };
                    cv.draw_text_premul(&it.desc, &r_desc, font_body, fg_main, false);
                    ry += row_h;
                }
            }

            if !key_buf_dc.is_null() {
                DeleteDC(key_buf_dc);
            }

            let dst_pt = POINT { x: ox, y: oy };
            let win_sz = SIZE { cx: osd_w, cy: osd_h };
            let src_pt = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                self.hwnd,
                screen_dc,
                &dst_pt,
                &win_sz,
                cv.mem_dc,
                &src_pt,
                0,
                &blend,
                ULW_ALPHA,
            );
            ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            windows_sys::Win32::Graphics::Gdi::ReleaseDC(null_mut(), screen_dc);
            self.visible = true;
            self.active_mod = Some(mod_kind);
        }
    }
}

impl Drop for ShortcutOsd {
    fn drop(&mut self) {
        if !self.hwnd.is_null() {
            unsafe {
                DestroyWindow(self.hwnd);
            }
            self.hwnd = null_mut();
        }
    }
}

unsafe fn measure_keycap_w(dc: HDC, cap: &str, font: HFONT, dpi: u32) -> i32 {
    let min_w = scale(22, dpi);
    if dc.is_null() {
        return scale((cap.chars().count() as i32 * 7 + 10).max(22), dpi);
    }
    let old_f = if !font.is_null() {
        SelectObject(dc, font as _)
    } else {
        null_mut()
    };
    let wt = wide(cap);
    let mut rc = RECT { left: 0, top: 0, right: scale(160, dpi), bottom: scale(24, dpi) };
    DrawTextW(dc, wt.as_ptr(), (wt.len() - 1) as i32, &mut rc, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
    if !old_f.is_null() {
        SelectObject(dc, old_f);
    }
    ((rc.right - rc.left) + scale(12, dpi)).max(min_w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osd_payload_builds_for_all_modifiers_and_respects_custom_shortcuts() {
        let sc = ShortcutConfig {
            toggle_media_filter: String::from("Alt+M"),
            ..Default::default()
        };

        let alt_en = build_osd_payload(OsdModifier::Alt, &sc, false, 10);
        assert_eq!(alt_en.badge, "ALT Shortcuts");
        let caps: Vec<&str> = alt_en.columns.iter().flat_map(|c| c.items.iter().map(|i| i.keycap.as_str())).collect();
        assert!(caps.contains(&"M"));
        assert!(caps.contains(&"F"));
        assert!(caps.contains(&"1..9 / 0"));

        let alt_shift_zh = build_osd_payload(OsdModifier::AltShift, &sc, true, 10);
        assert!(alt_shift_zh.badge.contains("ALT + SHIFT"));
        let as_caps: Vec<&str> = alt_shift_zh.columns.iter().flat_map(|c| c.items.iter().map(|i| i.keycap.as_str())).collect();
        assert!(as_caps.contains(&"Q"));
        assert!(as_caps.contains(&"A"));

        let ctrl_en = build_osd_payload(OsdModifier::Ctrl, &sc, false, 10);
        let c_caps: Vec<&str> = ctrl_en.columns.iter().flat_map(|c| c.items.iter().map(|i| i.keycap.as_str())).collect();
        assert!(c_caps.contains(&"F"));
        assert!(c_caps.contains(&"P"));

        let cs_zh = build_osd_payload(OsdModifier::CtrlShift, &sc, true, 10);
        let cs_caps: Vec<&str> = cs_zh.columns.iter().flat_map(|c| c.items.iter().map(|i| i.keycap.as_str())).collect();
        assert!(cs_caps.contains(&"D"));
        assert!(cs_caps.contains(&"T"));
    }

    #[test]
    fn layered_canvas_premul_glass_keeps_alpha_translucent() {
        unsafe {
            let dc = windows_sys::Win32::Graphics::Gdi::GetDC(null_mut());
            let mut cv = LayeredCanvas::new(dc, 32, 32).unwrap();
            cv.fill_round_rect_premul(0.0, 0.0, 32.0, 32.0, 4.0, rgb(14, 19, 28), 0.56);
            let center_idx = (16 * 32 + 16) * 4;
            let a = *cv.pixels.add(center_idx + 3);
            assert!((135..=150).contains(&a), "expected ~143 (56% of 255), got {a}");
            windows_sys::Win32::Graphics::Gdi::ReleaseDC(null_mut(), dc);
        }
    }
}
