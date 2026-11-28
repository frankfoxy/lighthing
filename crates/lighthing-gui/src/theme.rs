use std::ptr::null;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontW, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_QUALITY, FF_DONTCARE, FW_NORMAL,
    HFONT, OUT_DEFAULT_PRECIS,
};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows_sys::Win32::UI::Controls::{
    SetWindowTheme, HDF_SORTDOWN, HDF_SORTUP, HDI_FORMAT, HDITEMW, HDM_GETITEMW, HDM_SETITEMW,
    LVM_GETHEADER,
};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW;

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
        // DWMWA_USE_IMMERSIVE_DARK_MODE = 20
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

pub fn create_ui_font(dpi: u32) -> HFONT {
    let height = -((12 * dpi as i32) / 96);
    let face = wide("Segoe UI");
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            FW_NORMAL as i32,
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

pub fn set_header_sort_arrow(hwnd_list: HWND, active_col: i32, ascending: bool) {
    unsafe {
        let hdr = SendMessageW(hwnd_list, LVM_GETHEADER, 0, 0) as HWND;
        if hdr.is_null() {
            return;
        }
        for col in 0..4 {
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
