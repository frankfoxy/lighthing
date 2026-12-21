use std::ptr::null;

use windows_sys::Win32::Foundation::{GetLastError, HWND, POINT};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, ChangeWindowMessageFilterEx, CreatePopupMenu, DestroyIcon, DestroyMenu,
    GetCursorPos, KillTimer, RegisterWindowMessageW, SetForegroundWindow, SetTimer,
    TrackPopupMenu, HICON, MF_STRING, MSGFLT_ALLOW, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_APP,
};

use crate::config::KeyChord;
use crate::theme::{load_app_icon, wide};

const MOD_NOREPEAT: u32 = 0x4000;

pub const WM_TRAY: u32 = WM_APP + 2;
pub const HOTKEY_TOGGLE_ID: i32 = 1;
pub const HOTKEY_SHOW_ID: i32 = 2;
pub const HOTKEY_NEW_ID: i32 = 3;
pub const HOTKEY_APP_TOGGLE_ID: i32 = 4;
pub const CMD_TRAY_SHOW: usize = 9001;
pub const CMD_TRAY_EXIT: usize = 9002;

pub fn taskbar_created_message() -> u32 {
    static MESSAGE: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) })
}

pub struct TrayHandle {
    hwnd: HWND,
    icon: HICON,
    added: bool,
    hotkey_toggle_reg: bool,
    hotkey_show_reg: bool,
    hotkey_new_reg: bool,
    hotkey_app_reg: bool,
}

fn format_tray_tip(hotkey_spec: &str, update_tag: Option<&str>) -> String {
    let mut tip = match KeyChord::parse(hotkey_spec) {
        Some(ch) => format!("Lighthing — Live File Search ({})", ch.format()),
        None => String::from("Lighthing — Live File Search"),
    };
    if let Some(tag) = update_tag {
        tip.push_str(&format!(" · ↑ {tag}"));
    }
    tip
}

fn fill_tip(nid: &mut NOTIFYICONDATAW, text: &str) {
    let tip = wide(text);
    let copy_len = tip.len().min(nid.szTip.len());
    nid.szTip.fill(0);
    nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);
    if copy_len == nid.szTip.len() {
        nid.szTip[nid.szTip.len() - 1] = 0;
    }
}

fn register_single_hotkey(hwnd: HWND, id: i32, spec: &str) -> Result<bool, u32> {
    let Some(chord) = KeyChord::parse(spec) else {
        return Ok(false);
    };
    let mut mods = MOD_NOREPEAT;
    if chord.ctrl {
        mods |= MOD_CONTROL;
    }
    if chord.alt {
        mods |= MOD_ALT;
    }
    if chord.shift {
        mods |= MOD_SHIFT;
    }
    if chord.win {
        mods |= MOD_WIN;
    }
    let ok = unsafe { RegisterHotKey(hwnd, id, mods, chord.vk as u32) != 0 };
    if ok {
        Ok(true)
    } else {
        Err(unsafe { GetLastError() })
    }
}

impl TrayHandle {
    pub fn init(
        hwnd: HWND,
        toggle_spec: &str,
        show_spec: &str,
        new_spec: &str,
        app_spec: &str,
        show_icon: bool,
    ) -> Self {
        // Explorer normally runs at lower integrity than the elevated search window.
        let msg = taskbar_created_message();
        if msg != 0 {
            unsafe { ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, std::ptr::null_mut()) };
        }
        let mut handle = Self {
            hwnd,
            icon: unsafe { load_app_icon(GetModuleHandleW(null()), 16) },
            added: false,
            hotkey_toggle_reg: false,
            hotkey_show_reg: false,
            hotkey_new_reg: false,
            hotkey_app_reg: false,
        };
        let _ = handle.update_all_hotkeys(toggle_spec, show_spec, new_spec, app_spec);
        handle.set_icon_visible(show_icon, toggle_spec);
        handle
    }

    pub fn set_update_tooltip(&self, toggle_spec: &str, update_tag: Option<&str>) {
        if !self.added {
            return;
        }
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_TIP;
        fill_tip(&mut nid, &format_tray_tip(toggle_spec, update_tag));
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn restore_icon(&mut self, toggle_spec: &str, update_tag: Option<&str>) {
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = self.icon;
        fill_tip(&mut nid, &format_tray_tip(toggle_spec, update_tag));
        unsafe {
            // The shell may have lost our icon, or only refreshed the taskbar (e.g. DPI change).
            self.added = Shell_NotifyIconW(NIM_MODIFY, &nid) != 0
                || Shell_NotifyIconW(NIM_ADD, &nid) != 0;
            if !self.added {
                SetTimer(self.hwnd, crate::TIMER_TRAY_RESTORE, 2000, None);
            }
        }
    }

    pub fn set_icon_visible(&mut self, visible: bool, toggle_spec: &str) {
        if visible {
            self.restore_icon(toggle_spec, None);
            return;
        }
        unsafe {
            KillTimer(self.hwnd, crate::TIMER_TRAY_RESTORE);
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = 1;
            if self.added {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            self.added = false;
        }
    }

    pub fn suspend_all_hotkeys(&mut self) {
        unsafe {
            if self.hotkey_toggle_reg {
                let _ = UnregisterHotKey(self.hwnd, HOTKEY_TOGGLE_ID);
                self.hotkey_toggle_reg = false;
            }
            if self.hotkey_show_reg {
                let _ = UnregisterHotKey(self.hwnd, HOTKEY_SHOW_ID);
                self.hotkey_show_reg = false;
            }
            if self.hotkey_new_reg {
                let _ = UnregisterHotKey(self.hwnd, HOTKEY_NEW_ID);
                self.hotkey_new_reg = false;
            }
            if self.hotkey_app_reg {
                let _ = UnregisterHotKey(self.hwnd, HOTKEY_APP_TOGGLE_ID);
                self.hotkey_app_reg = false;
            }
        }
    }

    pub fn update_all_hotkeys(
        &mut self,
        toggle_spec: &str,
        show_spec: &str,
        new_spec: &str,
        app_spec: &str,
    ) -> Vec<(&'static str, String, u32)> {
        self.suspend_all_hotkeys();

        self.set_update_tooltip(toggle_spec, None);

        let mut failures = Vec::new();
        match register_single_hotkey(self.hwnd, HOTKEY_TOGGLE_ID, toggle_spec) {
            Ok(reg) => self.hotkey_toggle_reg = reg,
            Err(err) => failures.push(("toggle", toggle_spec.to_string(), err)),
        }
        match register_single_hotkey(self.hwnd, HOTKEY_SHOW_ID, show_spec) {
            Ok(reg) => self.hotkey_show_reg = reg,
            Err(err) => failures.push(("show", show_spec.to_string(), err)),
        }
        match register_single_hotkey(self.hwnd, HOTKEY_NEW_ID, new_spec) {
            Ok(reg) => self.hotkey_new_reg = reg,
            Err(err) => failures.push(("new", new_spec.to_string(), err)),
        }
        match register_single_hotkey(self.hwnd, HOTKEY_APP_TOGGLE_ID, app_spec) {
            Ok(reg) => self.hotkey_app_reg = reg,
            Err(err) => failures.push(("app", app_spec.to_string(), err)),
        }
        failures
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn show_context_menu_for_hwnd(hwnd: HWND, show_label: &str, exit_label: &str) {
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            AppendMenuW(menu, MF_STRING, CMD_TRAY_SHOW, wide(show_label).as_ptr());
            AppendMenuW(menu, MF_STRING, CMD_TRAY_EXIT, wide(exit_label).as_ptr());
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            SetForegroundWindow(hwnd);
            TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                hwnd,
                std::ptr::null(),
            );
            let _ = windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                hwnd,
                windows_sys::Win32::UI::WindowsAndMessaging::WM_NULL,
                0,
                0,
            );
            DestroyMenu(menu);
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.suspend_all_hotkeys();
        unsafe {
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
