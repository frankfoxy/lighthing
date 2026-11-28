use std::ptr::null;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontW, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_QUALITY, FF_DONTCARE, FW_BOLD,
    FW_NORMAL, HFONT, OUT_DEFAULT_PRECIS,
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
    SendMessageW, SetWindowPos, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE,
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
    pub list_fg: u32,
    pub sel_bg: u32,
    pub sel_fg: u32,
    pub key_fg: u32,
    pub hl_fg: u32,
    pub hl_bg: u32,
    pub hl_use_bg: bool,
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
                list_fg: rgb(212, 212, 212),
                sel_bg: rgb(58, 58, 58),
                sel_fg: rgb(255, 255, 255),
                key_fg: rgb(140, 140, 140),
                hl_fg,
                hl_bg,
                hl_use_bg: true,
            }
        } else {
            Self {
                win_bg: rgb(243, 243, 243),
                edit_bg: rgb(255, 255, 255),
                edit_fg: rgb(0, 0, 0),
                list_bg: rgb(255, 255, 255),
                list_fg: rgb(34, 34, 34),
                sel_bg: rgb(204, 232, 255),
                sel_fg: rgb(0, 0, 0),
                key_fg: rgb(105, 105, 105),
                hl_fg: rgb(0, 0, 0),
                hl_bg: rgb(253, 230, 138),
                hl_use_bg: true,
            }
        }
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

fn create_font_with_weight(dpi: u32, weight: i32) -> HFONT {
    let height = -((13 * dpi as i32) / 96);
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
            DEFAULT_QUALITY as u32,
            FF_DONTCARE as u32,
            face.as_ptr(),
        )
    }
}

pub fn create_ui_font(dpi: u32) -> HFONT {
    create_font_with_weight(dpi, FW_NORMAL as i32)
}

pub fn create_ui_font_bold(dpi: u32) -> HFONT {
    create_font_with_weight(dpi, FW_BOLD as i32)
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
