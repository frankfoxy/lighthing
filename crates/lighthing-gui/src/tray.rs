use std::ptr::null;

use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_SHIFT, VK_SPACE,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos, SetForegroundWindow,
    TrackPopupMenu, HICON, MF_STRING, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_APP,
};

use crate::theme::{is_taskbar_dark_mode, load_mono_icon, wide};

pub const WM_TRAY: u32 = WM_APP + 2;
pub const HOTKEY_TOGGLE_ID: i32 = 1;
pub const CMD_TRAY_SHOW: usize = 9001;
pub const CMD_TRAY_EXIT: usize = 9002;

pub struct TrayHandle {
    hwnd: HWND,
    icon: HICON,
    added: bool,
    hotkey_registered: bool,
}

impl TrayHandle {
    pub fn init(hwnd: HWND, enable_hotkey: bool) -> Self {
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        let icon = unsafe { load_mono_icon(GetModuleHandleW(null()), is_taskbar_dark_mode(), 16) };
        nid.hIcon = icon;
        let tip = wide("Lighthing — Hybrid File Search (Alt+Shift+Space)");
        let copy_len = tip.len().min(nid.szTip.len());
        nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);

        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) != 0 };
        let hotkey_registered = if enable_hotkey {
            unsafe { RegisterHotKey(hwnd, HOTKEY_TOGGLE_ID, MOD_ALT | MOD_SHIFT, VK_SPACE as u32) != 0 }
        } else {
            false
        };
        Self {
            hwnd,
            icon,
            added,
            hotkey_registered,
        }
    }

    pub fn show_context_menu(&self) {
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            AppendMenuW(menu, MF_STRING, CMD_TRAY_SHOW, wide("Show / Hide Window").as_ptr());
            AppendMenuW(menu, MF_STRING, CMD_TRAY_EXIT, wide("Exit Lighthing").as_ptr());
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            SetForegroundWindow(self.hwnd);
            TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                std::ptr::null(),
            );
            DestroyMenu(menu);
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        unsafe {
            if self.hotkey_registered {
                let _ = UnregisterHotKey(self.hwnd, HOTKEY_TOGGLE_ID);
            }
            if self.added {
                let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
                nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = self.hwnd;
                nid.uID = 1;
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            if !self.icon.is_null() {
                let _ = DestroyIcon(self.icon);
            }
        }
    }
}
