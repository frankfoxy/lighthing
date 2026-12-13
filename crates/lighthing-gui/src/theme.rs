use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{HINSTANCE, HWND};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontW, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, FF_DONTCARE, FW_BOLD,
    FW_NORMAL, HFONT, OUT_DEFAULT_PRECIS,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows_sys::Win32::UI::Controls::{
    SetWindowTheme, HDF_SORTDOWN, HDF_SORTUP, HDI_FORMAT, HDITEMW, HDM_GETITEMW, HDM_SETITEMW,
    LVM_GETHEADER, LVM_SETBKCOLOR, LVM_SETTEXTBKCOLOR, LVM_SETTEXTCOLOR,
};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::Ime::{ImmGetContext, ImmReleaseContext, ImmSetOpenStatus};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CopyIcon, LoadIconW, LoadImageW, SendMessageW, SetWindowPos, HICON, HWND_NOTOPMOST,
    HWND_TOPMOST, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTCOLOR, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE,
};

use crate::config::HighlightStyle;

pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

#[derive(Clone, Copy, Debug)]
pub struct ThemePalette {
    pub win_bg: u32,
    pub edit_bg: u32,
    pub edit_fg: u32,
    pub list_bg: u32,
    pub list_alt_bg: u32,
    pub list_fg: u32,
    pub cut_fg: u32,
    pub sel_bg: u32,
    pub sel_unfocused_bg: u32,
    pub sel_fg: u32,
    pub sel_key_fg: u32,
    pub key_fg: u32,
    pub hl_fg: u32,
    pub hl_bg: u32,
    pub hl_use_bg: bool,
    pub header_bg: u32,
    pub header_hot_bg: u32,
    pub header_fg: u32,
    pub header_border: u32,
}

impl ThemePalette {
    pub fn for_mode(dark: bool, hl_style: HighlightStyle) -> Self {
        if dark {
            let (hl_fg, hl_bg) = match hl_style {
                HighlightStyle::BoldSubtle => (rgb(255, 255, 255), rgb(30, 58, 95)),
                HighlightStyle::AmberBlock => (rgb(11, 11, 11), rgb(251, 191, 36)),
            };
            Self {
                win_bg: rgb(30, 30, 30),
                edit_bg: rgb(17, 17, 17),
                edit_fg: rgb(255, 255, 255),
                list_bg: rgb(0, 0, 0),
                list_alt_bg: rgb(28, 31, 38),
                list_fg: rgb(212, 212, 212),
                cut_fg: rgb(118, 122, 130),
                sel_bg: rgb(38, 92, 168),
                sel_unfocused_bg: rgb(34, 62, 102),
                sel_fg: rgb(255, 255, 255),
                sel_key_fg: rgb(208, 232, 255),
                key_fg: rgb(140, 140, 140),
                hl_fg,
                hl_bg,
                hl_use_bg: true,
                header_bg: rgb(32, 32, 32),
                header_hot_bg: rgb(48, 48, 48),
                header_fg: rgb(232, 232, 232),
                header_border: rgb(56, 56, 56),
            }
        } else {
            Self {
                win_bg: rgb(243, 243, 243),
                edit_bg: rgb(255, 255, 255),
                edit_fg: rgb(0, 0, 0),
                list_bg: rgb(255, 255, 255),
                list_alt_bg: rgb(236, 240, 246),
                list_fg: rgb(34, 34, 34),
                cut_fg: rgb(150, 154, 162),
                sel_bg: rgb(204, 232, 255),
                sel_unfocused_bg: rgb(225, 234, 244),
                sel_fg: rgb(0, 0, 0),
                sel_key_fg: rgb(40, 75, 120),
                key_fg: rgb(105, 105, 105),
                hl_fg: rgb(0, 0, 0),
                hl_bg: rgb(253, 230, 138),
                hl_use_bg: true,
                header_bg: rgb(243, 243, 243),
                header_hot_bg: rgb(229, 243, 255),
                header_fg: rgb(30, 30, 30),
                header_border: rgb(212, 212, 212),
            }
        }
    }

    pub fn for_config(dark: bool, cfg: &crate::config::AppConfig) -> Self {
        let mut pal = Self::for_mode(dark, cfg.highlight_style);
        if let Some(c) = cfg.color_list_bg {
            pal.list_bg = c;
            let r = c & 0xFF;
            let g = (c >> 8) & 0xFF;
            let b = (c >> 16) & 0xFF;
            let lum = r * 299 + g * 587 + b * 114;
            let shift = |ch: u32, delta: i32| -> u8 {
                (ch as i32 + delta).clamp(0, 255) as u8
            };
            let delta = if lum < 128_000 { 26 } else { -18 };
            pal.list_alt_bg = rgb(shift(r, delta), shift(g, delta), shift(b, delta));
        }
        if let Some(c) = cfg.color_list_fg {
            pal.list_fg = c;
        }
        if let Some(c) = cfg.color_sel_bg {
            pal.sel_bg = c;
        }
        if let Some(c) = cfg.color_sel_fg {
            pal.sel_fg = c;
        }
        if let Some(c) = cfg.color_hl_bg {
            pal.hl_bg = c;
            pal.hl_use_bg = true;
        }
        if let Some(c) = cfg.color_hl_fg {
            pal.hl_fg = c;
        }
        if let Some(c) = cfg.color_edit_bg {
            pal.edit_bg = c;
        }
        if let Some(c) = cfg.color_edit_fg {
            pal.edit_fg = c;
        }
        pal
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let mut v: Vec<u16> = std::ffi::OsStr::new(s).encode_wide().collect();
    v.push(0);
    v
}

pub fn enable_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub fn window_dpi(hwnd: HWND) -> u32 {
    let d = unsafe { GetDpiForWindow(hwnd) };
    if d == 0 { 96 } else { d }
}

pub fn scale(px: i32, dpi: u32) -> i32 {
    (px * dpi as i32 + 48) / 96
}

pub fn is_system_dark_mode() -> bool {
    let subkey = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value_name = wide("AppsUseLightTheme");
    let mut val: u32 = 1;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value_name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut val as *mut _ as *mut _,
            &mut size,
        )
    };
    status == 0 && val == 0
}

#[allow(dead_code)]
pub fn is_taskbar_dark_mode() -> bool {
    let subkey = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value_name = wide("SystemUsesLightTheme");
    let mut val: u32 = 1;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value_name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut val as *mut _ as *mut _,
            &mut size,
        )
    };
    if status == 0 {
        val == 0
    } else {
        is_system_dark_mode()
    }
}

pub fn apply_combobox_theme(hwnd: HWND, dark: bool) {
    let theme = if dark {
        wide("DarkMode_CFD")
    } else {
        wide("Explorer")
    };
    unsafe {
        let _ = SetWindowTheme(hwnd, theme.as_ptr(), null());
    }
}

pub const DWMWA_BORDER_COLOR: u32 = 34;
pub const DWMWA_CAPTION_COLOR: u32 = 35;
pub const DWMWA_TEXT_COLOR: u32 = 36;
pub const DWMWA_COLOR_DEFAULT: u32 = 0xFFFF_FFFF;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TitleUpdateAccent {
    pub caption_bg: u32,
    pub text_fg: u32,
    pub border_col: u32,
}

pub fn title_update_accent_colors(dark: bool) -> TitleUpdateAccent {
    if dark {
        TitleUpdateAccent {
            caption_bg: rgb(15, 45, 36),   // Deep emerald-slate (#0F2D24)
            text_fg: rgb(110, 231, 183),   // Luminous mint (#6EE7B7)
            border_col: rgb(16, 185, 129), // Crisp emerald (#10B981)
        }
    } else {
        TitleUpdateAccent {
            caption_bg: rgb(220, 252, 231), // Soft mint tint (#DCFCE7)
            text_fg: rgb(21, 128, 61),      // Forest emerald (#15803D)
            border_col: rgb(22, 163, 74),   // Clean emerald (#16A34A)
        }
    }
}

pub fn apply_window_dark_mode(hwnd: HWND, dark: bool) {
    let val: i32 = i32::from(dark);
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            20,
            &val as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

/// Applies (or resets) themed DWM title bar & border colors on Windows 11 when an update is ready.
pub fn apply_window_title_update_accent(hwnd: HWND, dark: bool, has_update: bool) {
    apply_window_dark_mode(hwnd, dark);
    if hwnd.is_null() {
        return;
    }
    let (cap, fg, brd) = if has_update {
        let acc = title_update_accent_colors(dark);
        (acc.caption_bg, acc.text_fg, acc.border_col)
    } else {
        (DWMWA_COLOR_DEFAULT, DWMWA_COLOR_DEFAULT, DWMWA_COLOR_DEFAULT)
    };
    unsafe {
        for (attr, val) in [
            (DWMWA_CAPTION_COLOR, cap),
            (DWMWA_TEXT_COLOR, fg),
            (DWMWA_BORDER_COLOR, brd),
        ] {
            let _ = DwmSetWindowAttribute(
                hwnd,
                attr,
                (&val as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

pub fn apply_control_theme(hwnd: HWND, dark: bool) {
    let theme = if dark {
        wide("DarkMode_Explorer")
    } else {
        wide("Explorer")
    };
    unsafe {
        let _ = SetWindowTheme(hwnd, theme.as_ptr(), null());
    }
}

pub fn apply_listview_theme(hwnd_list: HWND, dark: bool, pal: &ThemePalette) {
    apply_control_theme(hwnd_list, dark);
    unsafe {
        let hdr = SendMessageW(hwnd_list, LVM_GETHEADER, 0, 0) as HWND;
        if !hdr.is_null() {
            let hdr_theme = if dark {
                wide("DarkMode_ItemsView")
            } else {
                wide("Explorer")
            };
            let _ = SetWindowTheme(hdr, hdr_theme.as_ptr(), null());
        }
        SendMessageW(hwnd_list, LVM_SETBKCOLOR, 0, pal.list_bg as isize);
        SendMessageW(hwnd_list, LVM_SETTEXTBKCOLOR, 0, pal.list_bg as isize);
        SendMessageW(hwnd_list, LVM_SETTEXTCOLOR, 0, pal.list_fg as isize);
    }
}

fn create_font_with_weight(dpi: u32, px: i32, weight: i32) -> HFONT {
    let clamped = px.clamp(9, 16);
    let height = -((clamped * dpi as i32 + 48) / 96);
    let face = wide("Segoe UI");
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            FF_DONTCARE as u32,
            face.as_ptr(),
        )
    }
}

pub fn create_ui_font_sized(dpi: u32, px: i32) -> HFONT {
    create_font_with_weight(dpi, px, FW_NORMAL as i32)
}

pub fn create_ui_font_bold_sized(dpi: u32, px: i32) -> HFONT {
    create_font_with_weight(dpi, px, FW_BOLD as i32)
}

pub fn create_ui_font_family_sized(dpi: u32, px: i32, family: &str) -> HFONT {
    let f = family.trim();
    let face = if f.is_empty() { "Segoe UI" } else { f };
    create_font_custom(dpi, px.clamp(9, 16), FW_NORMAL as i32, face)
}

pub fn create_ui_font_family_bold_sized(dpi: u32, px: i32, family: &str) -> HFONT {
    let f = family.trim();
    let face = if f.is_empty() { "Segoe UI" } else { f };
    create_font_custom(dpi, px.clamp(9, 16), FW_BOLD as i32, face)
}

pub fn create_ui_font(dpi: u32) -> HFONT {
    create_ui_font_sized(dpi, 11)
}

pub fn create_ui_font_bold(dpi: u32) -> HFONT {
    create_ui_font_bold_sized(dpi, 11)
}

fn create_font_custom(dpi: u32, pt_px: i32, weight: i32, face_name: &str) -> HFONT {
    let height = -((pt_px * dpi as i32 + 48) / 96);
    let face = wide(face_name);
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            FF_DONTCARE as u32,
            face.as_ptr(),
        )
    }
}

pub fn create_micro_font_bold(dpi: u32) -> HFONT {
    create_font_custom(dpi, 10, FW_BOLD as i32, "Segoe UI")
}

pub fn create_pinyin_font(dpi: u32) -> HFONT {
    create_font_custom(dpi, 10, FW_BOLD as i32, "Microsoft YaHei UI")
}

pub fn create_dialog_title_font(dpi: u32) -> HFONT {
    create_font_custom(dpi, 14, FW_BOLD as i32, "Segoe UI")
}

pub fn create_mono_font(dpi: u32) -> HFONT {
    create_font_custom(dpi, 11, FW_NORMAL as i32, "Consolas")
}

pub fn set_header_sort_arrow(hwnd_list: HWND, active_col: i32, ascending: bool, num_cols: i32) {
    unsafe {
        let hdr = SendMessageW(hwnd_list, LVM_GETHEADER, 0, 0) as HWND;
        if hdr.is_null() {
            return;
        }
        for col in 0..num_cols {
            let mut item: HDITEMW = std::mem::zeroed();
            item.mask = HDI_FORMAT;
            if SendMessageW(hdr, HDM_GETITEMW, col as usize, &mut item as *mut _ as _) != 0 {
                item.fmt &= !(HDF_SORTUP | HDF_SORTDOWN);
                if col == active_col {
                    item.fmt |= if ascending { HDF_SORTUP } else { HDF_SORTDOWN };
                }
                SendMessageW(hdr, HDM_SETITEMW, col as usize, &item as *const _ as _);
            }
        }
    }
}

pub fn disable_ime_for_window(hwnd: HWND) {
    unsafe {
        let himc = ImmGetContext(hwnd);
        if !himc.is_null() {
            let _ = ImmSetOpenStatus(himc, 0);
            let _ = ImmReleaseContext(hwnd, himc);
        }
    }
}

pub fn set_window_topmost(hwnd: HWND, topmost: bool) {
    unsafe {
        let insert_after = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
        let _ = SetWindowPos(
            hwnd,
            insert_after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// Loads an embedded `RT_GROUP_ICON` resource at the requested pixel size.
pub fn load_icon_res(hinst: HINSTANCE, res_id: usize, size_px: i32) -> HICON {
    unsafe {
        let h = LoadImageW(
            hinst,
            std::ptr::without_provenance::<u16>(res_id),
            IMAGE_ICON,
            size_px,
            size_px,
            LR_DEFAULTCOLOR,
        );
        if !h.is_null() {
            return h as HICON;
        }
        let shared = LoadIconW(null_mut(), IDI_APPLICATION);
        if shared.is_null() {
            null_mut()
        } else {
            CopyIcon(shared)
        }
    }
}

/// Loads embedded main application icon (resource ID 1).
pub fn load_app_icon(hinst: HINSTANCE, size_px: i32) -> HICON {
    load_icon_res(hinst, 1, size_px)
}

/// Loads monochrome black/white icon (ID 2 = white glyph for dark UI, ID 3 = black glyph for light UI).
pub fn load_mono_icon(hinst: HINSTANCE, light_glyph: bool, size_px: i32) -> HICON {
    load_icon_res(hinst, if light_glyph { 2 } else { 3 }, size_px)
}

fn nt_build_number() -> Option<(u32, u32)> {
    static BUILD: std::sync::OnceLock<Option<(u32, u32)>> = std::sync::OnceLock::new();
    *BUILD.get_or_init(|| unsafe {
        let ntdll = GetModuleHandleW(wide("ntdll.dll").as_ptr());
        if ntdll.is_null() {
            return None;
        }
        let p = GetProcAddress(ntdll, c"RtlGetNtVersionNumbers".as_ptr() as *const u8)?;
        let get_ver: unsafe extern "system" fn(*mut u32, *mut u32, *mut u32) =
            std::mem::transmute(p);
        let (mut major, mut minor, mut build) = (0u32, 0u32, 0u32);
        get_ver(&mut major, &mut minor, &mut build);
        Some((major, build & 0xFFFF))
    })
}

/// Configures Windows 10/11 undocumented `uxtheme.dll` dark popup menu mode so both Lighthing
/// and Windows Explorer Shell `IContextMenu` render with native dark backgrounds.
pub fn enable_dark_menus(dark: bool) {
    let Some((major, build)) = nt_build_number() else {
        return;
    };
    if major < 10 || build < 17763 {
        return;
    }
    static UXTHEME: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let hmod = *UXTHEME.get_or_init(|| unsafe {
        let h = GetModuleHandleW(wide("uxtheme.dll").as_ptr());
        if !h.is_null() {
            h as usize
        } else {
            LoadLibraryExW(
                wide("uxtheme.dll").as_ptr(),
                null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            ) as usize
        }
    }) as windows_sys::Win32::Foundation::HMODULE;
    if hmod.is_null() {
        return;
    }
    unsafe {
        if let Some(proc_135) = GetProcAddress(hmod, std::ptr::without_provenance::<u8>(135)) {
            if build < 18362 {
                // Ordinal 135 on 1809: AllowDarkModeForApp(BOOL) -> BOOL
                let allow_dark: unsafe extern "system" fn(u8) -> u8 =
                    std::mem::transmute(proc_135);
                let _ = allow_dark(u8::from(dark));
            } else {
                // Ordinal 135 on 1903+: SetPreferredAppMode(i32) -> i32 (2 = ForceDark, 3 = ForceLight)
                let set_mode: unsafe extern "system" fn(i32) -> i32 =
                    std::mem::transmute(proc_135);
                let _ = set_mode(if dark { 2 } else { 3 });
            }
        }
        // Ordinal 136: FlushMenuThemes()
        if let Some(proc_136) = GetProcAddress(hmod, std::ptr::without_provenance::<u8>(136)) {
            let flush: unsafe extern "system" fn() = std::mem::transmute(proc_136);
            flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    fn unpack_rgb(c: u32) -> (u8, u8, u8) {
        ((c & 0xFF) as u8, ((c >> 8) & 0xFF) as u8, ((c >> 16) & 0xFF) as u8)
    }

    #[test]
    fn alternate_row_colors_have_visible_contrast() {
        let dark = ThemePalette::for_mode(true, HighlightStyle::BoldSubtle);
        let (dr0, dg0, db0) = unpack_rgb(dark.list_bg);
        let (dr1, dg1, db1) = unpack_rgb(dark.list_alt_bg);
        assert!(dr1.abs_diff(dr0) >= 24 && dg1.abs_diff(dg0) >= 24 && db1.abs_diff(db0) >= 24);
        assert_ne!(dark.list_alt_bg, dark.sel_bg);
        assert_ne!(dark.list_alt_bg, dark.sel_unfocused_bg);

        let light = ThemePalette::for_mode(false, HighlightStyle::BoldSubtle);
        let (lr0, lg0, lb0) = unpack_rgb(light.list_bg);
        let (lr1, lg1, lb1) = unpack_rgb(light.list_alt_bg);
        assert!(lr0.abs_diff(lr1) >= 15 || lg0.abs_diff(lg1) >= 15 || lb0.abs_diff(lb1) >= 15);
        assert_ne!(light.list_alt_bg, light.sel_bg);

        let custom_dark = ThemePalette::for_config(
            true,
            &AppConfig {
                color_list_bg: Some(rgb(20, 22, 26)),
                ..Default::default()
            },
        );
        assert_eq!(unpack_rgb(custom_dark.list_alt_bg), (46, 48, 52));

        let custom_light = ThemePalette::for_config(
            false,
            &AppConfig {
                color_list_bg: Some(rgb(240, 242, 244)),
                ..Default::default()
            },
        );
        assert_eq!(unpack_rgb(custom_light.list_alt_bg), (222, 224, 226));
    }

    #[test]
    fn title_update_accent_colors_have_visible_contrast() {
        for dark in [true, false] {
            let acc = title_update_accent_colors(dark);
            let (bg_r, bg_g, bg_b) = unpack_rgb(acc.caption_bg);
            let (fg_r, fg_g, fg_b) = unpack_rgb(acc.text_fg);
            let diff = u16::from(bg_r.abs_diff(fg_r))
                + u16::from(bg_g.abs_diff(fg_g))
                + u16::from(bg_b.abs_diff(fg_b));
            assert!(diff >= 180);
            assert_ne!(acc.caption_bg, DWMWA_COLOR_DEFAULT);
            assert_ne!(acc.text_fg, DWMWA_COLOR_DEFAULT);
            assert_ne!(acc.border_col, DWMWA_COLOR_DEFAULT);
        }
    }
}
