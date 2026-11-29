use std::collections::HashMap;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::Instant;

use lighthing_core::{DeltaSnapshot, HybridEngine, ProcessMem};
use lighthing_ntfs::{SyncPhase, SyncSnapshot};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect,
    RestoreDC, SaveDC, SelectObject, SetBkColor, SetBkMode, SetTextColor, DT_CENTER, DT_LEFT,
    DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HBRUSH, HDC, HFONT, PAINTSTRUCT, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Controls::{
    DRAWITEMSTRUCT, HDF_CENTER, HDF_RIGHT, HDI_FORMAT, HDI_TEXT, HDITEMW, HDM_GETITEMW, LVCF_FMT,
    LVCF_TEXT, LVCF_WIDTH, LVCFMT_LEFT, LVCFMT_RIGHT, LVCOLUMNW, LVIF_TEXT, LVITEMW,
    LVM_DELETEALLITEMS, LVM_INSERTCOLUMNW, LVM_INSERTITEMW, LVM_SETEXTENDEDLISTVIEWSTYLE,
    LVM_SETITEMTEXTW, LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT, LVS_REPORT, LVS_SHOWSELALWAYS,
    NMCUSTOMDRAW, NMHDR, NMLVCUSTOMDRAW, WC_LISTVIEWW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, GetKeyState, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_MENU, VK_RETURN, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, GetAncestor, GetClientRect,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, IsDialogMessageW,
    IsWindow, KillTimer, LoadCursorW, MoveWindow, PostMessageW, RegisterClassExW, SendMessageW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
    BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_OWNERDRAW, BS_PUSHBUTTON, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, EN_CHANGE,
    ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_CENTER, ES_MULTILINE, ES_READONLY, GA_ROOT, GWLP_USERDATA,
    GWLP_WNDPROC, IDC_ARROW, MSG, SWP_NOSIZE, SWP_NOZORDER, SW_SHOW, WM_APP, WM_CHAR, WM_CLOSE,
    WM_COMMAND, WM_CREATE, WM_DRAWITEM, WM_ERASEBKGND, WM_KEYDOWN, WM_KILLFOCUS, WM_MOUSEMOVE,
    WM_NOTIFY, WM_PAINT, WM_SETFONT, WM_SETFOCUS, WM_SIZE, WM_SYSCHAR, WM_SYSKEYDOWN, WM_TIMER,
    WNDCLASSEXW, WNDPROC, WS_BORDER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_EX_CLIENTEDGE,
    WS_OVERLAPPEDWINDOW, WS_SYSMENU, WS_TABSTOP, WS_THICKFRAME, WS_VISIBLE, WS_VSCROLL,
};

use crate::config::{AppConfig, HighlightStyle, KeyChord};
use crate::history::{RunHistory, RunRecord};
use crate::i18n::I18n;
use crate::shell::{build_wsl_delete_command_preview, open_in_explorer, open_item, DeleteImpactScan};
use crate::theme::{
    apply_control_theme, apply_listview_theme, apply_window_dark_mode, create_dialog_title_font,
    create_micro_font_bold, create_mono_font, create_ui_font, create_ui_font_bold, load_app_icon,
    rgb, scale, wide, window_dpi, ThemePalette,
};
use crate::ui_draw::{
    draw_confirm_dialog_chrome, draw_progress_dialog_chrome, draw_styled_button, ConfirmChromeSpec,
    StyledButtonKind,
};

pub const WM_RUN_HISTORY_CHANGED: u32 = WM_APP + 5;
pub const WM_HOTKEY_DIALOG_DONE: u32 = WM_APP + 6;
pub const WM_CONFIRM_SCAN_REBUILD: u32 = WM_APP + 7;
pub const WM_CONFIRM_WSL_DELETE: u32 = WM_APP + 8;
pub const WM_RENAME_APPLY: u32 = WM_APP + 10;

pub struct PendingWslDelete {
    pub targets: Vec<(String, bool)>,
    pub allow_recursive: bool,
}

pub struct RenameApplyPayload {
    pub old_path: String,
    pub new_name: String,
    pub is_dir: bool,
}

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_NCDESTROY: u32 = 0x0082;
const WM_CTLCOLOREDIT: u32 = 0x0133;
const WM_CTLCOLORBTN: u32 = 0x0135;
const WM_CTLCOLORDLG: u32 = 0x0136;
const WM_CTLCOLORSTATIC: u32 = 0x0138;
const WM_GETDLGCODE: u32 = 0x0087;
const DLGC_WANTALLKEYS: LRESULT = 0x0004;
const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;
const BST_UNCHECKED: WPARAM = 0;
const BST_CHECKED: WPARAM = 1;
const EM_SETSEL: u32 = 0x00B1;
const LVM_SETBKCOLOR: u32 = 0x1001;
const LVM_GETNEXTITEM: u32 = 0x100C;
const LVM_GETHEADER: u32 = 0x101F;
const LVM_SETTEXTCOLOR: u32 = 0x1024;
const LVM_SETTEXTBKCOLOR: u32 = 0x1026;
const LVM_GETITEMSTATE: u32 = 0x102C;
const LVIS_SELECTED: u32 = 0x0002;
const LVNI_SELECTED: usize = 0x0002;
const NM_DBLCLK: u32 = (-3i32) as u32;
const NM_CUSTOMDRAW: u32 = (-12i32) as u32;
const CDDS_PREPAINT: u32 = 0x0000_0001;
const CDDS_ITEM: u32 = 0x0001_0000;
const CDDS_SUBITEM: u32 = 0x0002_0000;
const CDDS_ITEMPREPAINT: u32 = CDDS_ITEM | CDDS_PREPAINT;
const CDRF_DODEFAULT: LRESULT = 0x0000_0000;
const CDRF_NOTIFYITEMDRAW: LRESULT = 0x0000_0020;
const CDRF_NOTIFYSUBITEMDRAW: LRESULT = 0x0000_0020;
const CDIS_SELECTED: u32 = 0x0001;
const CDIS_HOT: u32 = 0x0040;
const CDRF_SKIPDEFAULT: LRESULT = 0x0000_0004;
const WM_SETREDRAW: u32 = 0x000B;
const COLOR_WINDOW: i32 = 5;

const ID_INFO_EDIT: usize = 101;
const ID_INFO_OK: usize = 102;

const ID_DLG_EDIT: usize = 201;
const ID_DLG_LIST: usize = 202;
const ID_BTN_OPEN: usize = 203;
const ID_BTN_PATH: usize = 204;
const ID_BTN_REMOVE: usize = 205;
const ID_BTN_CLEAR: usize = 206;
const ID_BTN_CLOSE: usize = 207;
const ID_BTN_IMPORT: usize = 208;

const ID_HK_EDIT: usize = 301;
const ID_HK_CTRL: usize = 302;
const ID_HK_ALT: usize = 303;
const ID_HK_SHIFT: usize = 304;
const ID_HK_WIN: usize = 305;
const ID_HK_DISABLE: usize = 306;
const ID_HK_DEFAULT: usize = 307;
const ID_HK_OK: usize = 308;
const ID_HK_CANCEL: usize = 309;

const ID_CONF_YES: usize = 401;
const ID_CONF_NO: usize = 402;
const ID_CONF_RECURSIVE: usize = 403;
const ID_CONF_TARGETS_EDIT: usize = 404;
const ID_CONF_CMD_EDIT: usize = 405;

const ID_REN_EDIT: usize = 501;
const ID_REN_OK: usize = 502;
const ID_REN_CANCEL: usize = 503;

const ID_PROG_CANCEL: usize = 601;
const TIMER_PROG_ANIM: usize = 1;
const WM_PROG_UPDATE: u32 = WM_APP + 61;

static REG_INFO_CLS: Once = Once::new();
static REG_CONFIRM_CLS: Once = Once::new();
static REG_PROGRESS_CLS: Once = Once::new();
static REG_HISTORY_CLS: Once = Once::new();
static REG_HOTKEY_CLS: Once = Once::new();
static REG_RENAME_CLS: Once = Once::new();

static ORIG_HK_EDIT_PROC: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static ORIG_HIST_LIST_PROC: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static ORIG_REN_EDIT_PROC: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static ORIG_HOVER_BTN_PROC: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

static OPEN_DIALOGS: Mutex<Option<HashMap<String, isize>>> = Mutex::new(None);
static HOTKEY_CAPTURE_EDITS: Mutex<Vec<isize>> = Mutex::new(Vec::new());

fn register_modeless_hwnd(key: &str, hwnd: HWND) {
    if let Ok(mut g) = OPEN_DIALOGS.lock() {
        let map = g.get_or_insert_with(HashMap::new);
        map.insert(key.to_string(), hwnd as isize);
    }
}

fn unregister_modeless_hwnd(hwnd: HWND) {
    let val = hwnd as isize;
    if let Ok(mut g) = OPEN_DIALOGS.lock() {
        if let Some(map) = g.as_mut() {
            map.retain(|_, v| *v != val);
        }
    }
}

fn find_existing_dialog(key: &str) -> Option<HWND> {
    let h_raw = {
        let g = OPEN_DIALOGS.lock().ok()?;
        g.as_ref()?.get(key).copied()?
    };
    let h = h_raw as HWND;
    if !h.is_null() && unsafe { IsWindow(h) != 0 } {
        Some(h)
    } else {
        unregister_modeless_hwnd(h);
        None
    }
}

pub fn close_all_open_dialogs() {
    let hwnds: Vec<HWND> = {
        let Ok(mut g) = OPEN_DIALOGS.lock() else {
            return;
        };
        g.as_mut()
            .map(|m| m.drain().map(|(_, v)| v as HWND).collect())
            .unwrap_or_default()
    };
    for h in hwnds {
        if !h.is_null() && unsafe { IsWindow(h) != 0 } {
            unsafe {
                DestroyWindow(h);
            }
        }
    }
}

/// Dispatch keyboard navigation (`Esc`, `Tab`, `Enter`) for any active modeless window
/// without using nested modal loops or disabling the main Lighthing window.
pub fn handle_modeless_key(msg: &MSG) -> bool {
    if msg.hwnd.is_null() {
        return false;
    }
    let root = unsafe { GetAncestor(msg.hwnd, GA_ROOT) };
    let root_id = if !root.is_null() {
        root as isize
    } else {
        msg.hwnd as isize
    };
    let is_modeless = OPEN_DIALOGS
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|m| m.values().any(|&v| v == root_id)))
        .unwrap_or(false);
    if !is_modeless {
        return false;
    }

    let root_hwnd = root_id as HWND;
    let is_hk_edit = HOTKEY_CAPTURE_EDITS
        .lock()
        .map(|v| v.contains(&(msg.hwnd as isize)))
        .unwrap_or(false);
    if is_hk_edit {
        // Hotkey capture edit inspects raw WM_KEYDOWN/WM_SYSKEYDOWN in its own subclass.
        return false;
    }

    if msg.message == WM_KEYDOWN && msg.wParam as u16 == VK_ESCAPE {
        unsafe {
            PostMessageW(root_hwnd, WM_CLOSE, 0, 0);
        }
        return true;
    }

    unsafe { IsDialogMessageW(root_hwnd, msg) != 0 }
}

fn center_on_parent(hwnd: HWND, parent: HWND, w: i32, h: i32) {
    unsafe {
        if !parent.is_null() && IsWindow(parent) != 0 {
            let mut prc: RECT = std::mem::zeroed();
            if GetWindowRect(parent, &mut prc) != 0 {
                let x = prc.left + ((prc.right - prc.left - w) / 2);
                let y = prc.top + ((prc.bottom - prc.top - h) / 2);
                SetWindowPos(hwnd, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
            }
        }
    }
}

fn edit_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), len + 1);
        String::from_utf16_lossy(&buf[..got as usize])
    }
}

fn format_ts(sec: u64) -> String {
    if sec == 0 {
        return String::new();
    }
    let local = sec as i64 + 8 * 3600;
    let days = local.div_euclid(86400);
    let rem = local.rem_euclid(86400);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let yr = y + if m <= 2 { 1 } else { 0 };
    format!("{yr:04}-{m:02}-{d:02} {hh:02}:{mm:02}")
}

fn normalize_crlf(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut prev_cr = false;
    for ch in text.chars() {
        if ch == '\n' && !prev_cr {
            out.push('\r');
        }
        out.push(ch);
        prev_cr = ch == '\r';
    }
    out
}

// =========================================================================
// 1. Modeless Dark/Light Info Window (Index Info, Shortcuts, About, Notices)
// =========================================================================

struct InfoWndState {
    hwnd: HWND,
    hwnd_edit: HWND,
    hwnd_ok: HWND,
    font: HFONT,
    pal: ThemePalette,
    brush_bg: HBRUSH,
    brush_edit: HBRUSH,
    body_text: String,
    ok_label: String,
    dark: bool,
}

fn layout_info_wnd(st: &InfoWndState) {
    unsafe {
        let dpi = window_dpi(st.hwnd);
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(st.hwnd, &mut rc);
        let w = (rc.right - rc.left).max(scale(280, dpi));
        let h = (rc.bottom - rc.top).max(scale(140, dpi));
        let pad = scale(12, dpi);
        let btn_w = scale(92, dpi);
        let btn_h = scale(28, dpi);

        let edit_h = (h - pad * 3 - btn_h).max(scale(60, dpi));
        MoveWindow(st.hwnd_edit, pad, pad, w - pad * 2, edit_h, 1);
        MoveWindow(
            st.hwnd_ok,
            w - pad - btn_w,
            h - pad - btn_h,
            btn_w,
            btn_h,
            1,
        );
    }
}

unsafe extern "system" fn info_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        let st_ptr = cs.lpCreateParams as *mut InfoWndState;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);
        let st = &mut *st_ptr;
        st.hwnd = hwnd;

        let dpi = window_dpi(hwnd);
        let hinst = cs.hInstance;
        st.font = create_ui_font(dpi);
        apply_window_dark_mode(hwnd, st.dark);

        let crlf = normalize_crlf(&st.body_text);
        st.hwnd_edit = CreateWindowExW(
            0,
            wide("EDIT").as_ptr(),
            wide(&crlf).as_ptr(),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WS_VSCROLL
                | ES_MULTILINE as u32
                | ES_READONLY as u32
                | ES_AUTOVSCROLL as u32,
            0,
            0,
            100,
            100,
            hwnd,
            ID_INFO_EDIT as _,
            hinst,
            null(),
        );
        SendMessageW(st.hwnd_edit, WM_SETFONT, st.font as WPARAM, 1);
        apply_control_theme(st.hwnd_edit, st.dark);

        st.hwnd_ok = CreateWindowExW(
            0,
            wide("BUTTON").as_ptr(),
            wide(&st.ok_label).as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            0,
            0,
            90,
            28,
            hwnd,
            ID_INFO_OK as _,
            hinst,
            null(),
        );
        SendMessageW(st.hwnd_ok, WM_SETFONT, st.font as WPARAM, 1);
        apply_control_theme(st.hwnd_ok, st.dark);

        layout_info_wnd(st);
        SetFocus(st.hwnd_ok);
        return 0;
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut InfoWndState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_SIZE => {
            layout_info_wnd(st);
            0
        }
        WM_ERASEBKGND => {
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            FillRect(wparam as HDC, &rc, st.brush_bg);
            1
        }
        WM_CTLCOLORDLG => st.brush_bg as LRESULT,
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            SetTextColor(hdc, st.pal.edit_fg);
            SetBkColor(hdc, st.pal.win_bg);
            st.brush_bg as LRESULT
        }
        WM_CTLCOLORBTN => {
            let hdc = wparam as HDC;
            SetTextColor(hdc, st.pal.edit_fg);
            SetBkColor(hdc, st.pal.win_bg);
            st.brush_bg as LRESULT
        }
        WM_COMMAND => {
            if (wparam & 0xFFFF) == ID_INFO_OK {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE || wparam as u16 == VK_RETURN {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_NCDESTROY => {
            unregister_modeless_hwnd(hwnd);
            if !st.font.is_null() {
                DeleteObject(st.font);
            }
            if !st.brush_bg.is_null() {
                DeleteObject(st.brush_bg);
            }
            if !st.brush_edit.is_null() {
                DeleteObject(st.brush_edit);
            }
            let _ = Box::from_raw(ptr);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn show_info_window(
    parent: HWND,
    singleton_key: &str,
    title: &str,
    body: &str,
    dark: bool,
    ok_label: &str,
) {
    if let Some(existing) = find_existing_dialog(singleton_key) {
        unsafe {
            SetWindowTextW(existing, wide(title).as_ptr());
            let ptr = GetWindowLongPtrW(existing, GWLP_USERDATA) as *mut InfoWndState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                st.body_text = body.to_string();
                SetWindowTextW(st.hwnd_edit, wide(&normalize_crlf(body)).as_ptr());
            }
            ShowWindow(existing, SW_SHOW);
            SetForegroundWindow(existing);
        }
        return;
    }

    let cls_name = wide("LighthingInfoWnd");
    unsafe {
        let hinst = GetModuleHandleW(null());
        REG_INFO_CLS.call_once(|| {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(info_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: load_app_icon(hinst, 32),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: (COLOR_WINDOW + 1) as _,
                lpszMenuName: null(),
                lpszClassName: cls_name.as_ptr(),
                hIconSm: load_app_icon(hinst, 16),
            };
            RegisterClassExW(&wc);
        });

        let pal = ThemePalette::for_mode(dark, HighlightStyle::BoldSubtle);
        let dpi = window_dpi(parent);
        let lines = body.lines().count().clamp(6, 28) as i32;
        let max_line = body
            .lines()
            .map(|l| l.chars().count())
            .max()
            .unwrap_or(48)
            .clamp(48, 96) as i32;
        let w = scale((max_line * 8 + 70).clamp(440, 740), dpi);
        let h = scale((lines * 19 + 108).clamp(220, 600), dpi);

        let state = Box::new(InfoWndState {
            hwnd: null_mut(),
            hwnd_edit: null_mut(),
            hwnd_ok: null_mut(),
            font: null_mut(),
            pal,
            brush_bg: CreateSolidBrush(pal.win_bg),
            brush_edit: CreateSolidBrush(pal.edit_bg),
            body_text: body.to_string(),
            ok_label: ok_label.to_string(),
            dark,
        });
        let raw = Box::into_raw(state);
        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            wide(title).as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            100,
            100,
            w,
            h,
            parent,
            null_mut(),
            hinst,
            raw as *const _,
        );
        if hwnd.is_null() {
            let boxed = Box::from_raw(raw);
            if !boxed.brush_bg.is_null() {
                DeleteObject(boxed.brush_bg);
            }
            if !boxed.brush_edit.is_null() {
                DeleteObject(boxed.brush_edit);
            }
            return;
        }
        register_modeless_hwnd(singleton_key, hwnd);
        center_on_parent(hwnd, parent, w, h);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        InvalidateRect(hwnd, null(), 1);
    }
}

pub fn show_shortcuts_window(parent: HWND, cfg: &AppConfig, dark: bool, i18n: &I18n) {
    let sc = &cfg.shortcuts;
    let sort_keys = format!(
        "{}/{}/{}/{}",
        sc.sort_name, sc.sort_path, sc.sort_size, sc.sort_modified
    );
    let pad = |s: &str| format!("{s:<19}");
    let text = i18n.tf(
        "dlg.shortcuts.body",
        &[
            ("open_path", &pad(&sc.open_path)),
            ("properties", &pad(&sc.properties)),
            ("open_terminal", &pad(&sc.open_terminal)),
            ("copy_file", &pad(&sc.copy_file)),
            ("copy_path", &pad(&sc.copy_path)),
            ("copy_name", &pad(&sc.copy_name)),
            ("copy_wsl_path", &pad(&sc.copy_wsl_path)),
            ("toggle_pinyin", &pad(&sc.toggle_pinyin)),
            ("focus_filter", &pad(&sc.focus_filter)),
            ("toggle_folder_only", &pad(&sc.toggle_folder_only)),
            ("toggle_match_path", &pad(&sc.toggle_match_path)),
            ("toggle_whole_word", &pad(&sc.toggle_whole_word)),
            ("toggle_match_case", &pad(&sc.toggle_match_case)),
            ("toggle_regex", &pad(&sc.toggle_regex)),
            ("new_window", &sc.new_window),
            ("export_results", &sc.export_results),
            ("close_window", &sc.close_window),
            ("exit_app", &sc.exit_app),
            ("sort_keys", &sort_keys),
            ("run_history", &sc.run_history),
            ("index_info", &sc.index_info),
            ("open_index", &sc.open_index),
            ("focus_search", &sc.focus_search),
            ("refresh", &sc.refresh),
            ("global_hotkey", &pad(&cfg.global_hotkey)),
        ],
    );
    show_info_window(
        parent,
        "shortcuts",
        i18n.t("dlg.shortcuts.title"),
        &text,
        dark,
        i18n.t("dlg.btn.ok"),
    );
}

pub fn show_about_window(parent: HWND, dark: bool, i18n: &I18n) {
    show_info_window(
        parent,
        "about",
        i18n.t("dlg.about.title"),
        i18n.t("dlg.about.body"),
        dark,
        i18n.t("dlg.btn.ok"),
    );
}

// =========================================================================
// 2. Modeless Warning Confirmation & Progress Windows
// =========================================================================

unsafe extern "system" fn hover_btn_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_MOUSEMOVE {
        if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 1);
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut tme);
            InvalidateRect(hwnd, null(), 0);
        }
    } else if msg == WM_MOUSELEAVE {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        InvalidateRect(hwnd, null(), 0);
    }
    let orig = ORIG_HOVER_BTN_PROC.load(Ordering::Relaxed);
    if orig != 0 {
        let f: WNDPROC = std::mem::transmute(orig);
        CallWindowProcW(f, hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

unsafe fn attach_hover_btn_subclass(hwnd: HWND) {
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, hover_btn_subclass_proc as *const () as isize);
    let _ = ORIG_HOVER_BTN_PROC.compare_exchange(0, prev, Ordering::Relaxed, Ordering::Relaxed);
}

#[derive(Clone)]
struct WslUiStrings {
    hdr_safe: String,
    hdr_danger: String,
    sub_safe: String,
    sub_danger: String,
    btn_delete: String,
    btn_delete_rec: String,
}

struct ConfirmWndState {
    hwnd: HWND,
    owner: HWND,
    hwnd_targets_edit: HWND,
    hwnd_cmd_edit: HWND,
    hwnd_recursive: HWND,
    hwnd_yes: HWND,
    hwnd_no: HWND,
    font: HFONT,
    font_bold: HFONT,
    font_title: HFONT,
    font_mono: HFONT,
    font_micro_bold: HFONT,
    pal: ThemePalette,
    brush_bg: HBRUSH,
    brush_card: HBRUSH,
    brush_cmd: HBRUSH,
    header_title: String,
    header_subtitle: String,
    impact_text: String,
    sec_targets: String,
    sec_commands: String,
    targets_text: String,
    cmd_text: String,
    show_commands_card: bool,
    is_danger: bool,
    has_root_files: bool,
    wsl_strings: Option<WslUiStrings>,
    recursive_label: Option<String>,
    yes_label: String,
    no_label: String,
    disable_yes_initial: bool,
    confirm_msg: u32,
    payload_raw: isize,
    payload_drop: Option<unsafe fn(isize)>,
    dark: bool,
}

unsafe fn drop_pending_wsl_delete(raw: isize) {
    if raw != 0 {
        let _ = Box::from_raw(raw as *mut PendingWslDelete);
    }
}

fn format_bytes_human(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / 1048576.0)
    } else {
        format!("{:.2} GB", bytes as f64 / 1073741824.0)
    }
}

fn format_wsl_sections(targets: &[(String, bool)], allow_recursive: bool) -> (String, String, bool, bool) {
    let has_dirs = targets.iter().any(|(_, d)| *d);
    let mut path_lines = Vec::new();
    let mut cmd_lines = Vec::new();
    let mut any_safe = false;

    for (i, (p, is_dir)) in targets.iter().enumerate() {
        let kind = if *is_dir { "[DIR]" } else { "[FILE]" };
        if i < 6 {
            path_lines.push(format!("{kind} «{p}»"));
        }
        match build_wsl_delete_command_preview(p, *is_dir, allow_recursive) {
            Ok(cmd) => {
                any_safe = true;
                if i < 6 {
                    cmd_lines.push(format!("$ {cmd}"));
                }
            }
            Err(err) => {
                if i < 6 {
                    cmd_lines.push(format!("[BLOCKED] «{p}» ({err})"));
                }
            }
        }
    }
    if targets.len() > 6 {
        let more = targets.len() - 6;
        path_lines.push(format!("... (+{more} more paths)"));
        cmd_lines.push(format!("... (+{more} more commands)"));
    }
    (path_lines.join("\n"), cmd_lines.join("\n"), any_safe, has_dirs)
}

struct ConfirmLayout {
    header_bottom: i32,
    pill_rect: RECT,
    targets_label_y: i32,
    rc_targets_card: RECT,
    cmd_label_y: i32,
    rc_cmd_card: RECT,
    chk_rect: RECT,
    footer_top: i32,
    rc_yes: RECT,
    rc_no: RECT,
}

fn compute_confirm_layout(st: &ConfirmWndState, w: i32, h: i32, dpi: u32) -> ConfirmLayout {
    let pad = scale(16, dpi);
    let header_bottom = scale(68, dpi);
    let pill_h = if !st.impact_text.is_empty() {
        scale(28, dpi)
    } else {
        0
    };
    let pill_top = header_bottom + scale(10, dpi);
    let pill_rect = RECT {
        left: pad,
        top: pill_top,
        right: w - pad,
        bottom: pill_top + pill_h,
    };

    let footer_h = scale(52, dpi);
    let footer_top = (h - footer_h).max(header_bottom + scale(120, dpi));
    let chk_h = if !st.hwnd_recursive.is_null() {
        scale(24, dpi)
    } else {
        0
    };
    let chk_gap = if chk_h > 0 { scale(8, dpi) } else { 0 };
    let chk_rect = RECT {
        left: pad,
        top: footer_top - chk_h - scale(8, dpi),
        right: w - pad,
        bottom: footer_top - scale(8, dpi),
    };

    let content_top = if pill_h > 0 {
        pill_rect.bottom + scale(10, dpi)
    } else {
        header_bottom + scale(12, dpi)
    };
    let content_bottom = if chk_h > 0 {
        chk_rect.top - chk_gap
    } else {
        footer_top - scale(12, dpi)
    };

    let sec_lbl_h = scale(18, dpi);
    let targets_label_y = content_top;
    if st.show_commands_card {
        let card_gap = scale(10, dpi);
        let avail = (content_bottom - content_top - sec_lbl_h * 2 - card_gap).max(scale(110, dpi));
        let targets_h = (avail * 48 / 100).max(scale(56, dpi));
        let cmd_h = (avail - targets_h).max(scale(54, dpi));
        let rc_targets_card = RECT {
            left: pad,
            top: targets_label_y + sec_lbl_h + scale(2, dpi),
            right: w - pad,
            bottom: targets_label_y + sec_lbl_h + scale(2, dpi) + targets_h,
        };
        let cmd_label_y = rc_targets_card.bottom + card_gap;
        let rc_cmd_card = RECT {
            left: pad,
            top: cmd_label_y + sec_lbl_h + scale(2, dpi),
            right: w - pad,
            bottom: cmd_label_y + sec_lbl_h + scale(2, dpi) + cmd_h,
        };
        let btn_w = scale(136, dpi);
        let btn_no_w = scale(96, dpi);
        let btn_h = scale(30, dpi);
        let btn_y = footer_top + (footer_h - btn_h) / 2;
        let rc_no = RECT {
            left: w - pad - btn_no_w,
            top: btn_y,
            right: w - pad,
            bottom: btn_y + btn_h,
        };
        let rc_yes = RECT {
            left: rc_no.left - scale(10, dpi) - btn_w,
            top: btn_y,
            right: rc_no.left - scale(10, dpi),
            bottom: btn_y + btn_h,
        };
        ConfirmLayout {
            header_bottom,
            pill_rect,
            targets_label_y,
            rc_targets_card,
            cmd_label_y,
            rc_cmd_card,
            chk_rect,
            footer_top,
            rc_yes,
            rc_no,
        }
    } else {
        let rc_targets_card = RECT {
            left: pad,
            top: targets_label_y + sec_lbl_h + scale(2, dpi),
            right: w - pad,
            bottom: content_bottom.max(targets_label_y + sec_lbl_h + scale(70, dpi)),
        };
        let btn_w = scale(104, dpi);
        let btn_h = scale(30, dpi);
        let btn_y = footer_top + (footer_h - btn_h) / 2;
        let rc_no = RECT {
            left: w - pad - btn_w,
            top: btn_y,
            right: w - pad,
            bottom: btn_y + btn_h,
        };
        let rc_yes = RECT {
            left: rc_no.left - scale(10, dpi) - btn_w,
            top: btn_y,
            right: rc_no.left - scale(10, dpi),
            bottom: btn_y + btn_h,
        };
        ConfirmLayout {
            header_bottom,
            pill_rect,
            targets_label_y,
            rc_targets_card,
            cmd_label_y: 0,
            rc_cmd_card: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            chk_rect,
            footer_top,
            rc_yes,
            rc_no,
        }
    }
}

fn layout_confirm_wnd(st: &ConfirmWndState) {
    unsafe {
        let dpi = window_dpi(st.hwnd);
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(st.hwnd, &mut rc);
        let w = (rc.right - rc.left).max(scale(420, dpi));
        let h = (rc.bottom - rc.top).max(scale(260, dpi));
        let lay = compute_confirm_layout(st, w, h, dpi);

        let inset_x = scale(10, dpi);
        let inset_y = scale(7, dpi);
        MoveWindow(
            st.hwnd_targets_edit,
            lay.rc_targets_card.left + inset_x,
            lay.rc_targets_card.top + inset_y,
            (lay.rc_targets_card.right - lay.rc_targets_card.left - inset_x * 2).max(40),
            (lay.rc_targets_card.bottom - lay.rc_targets_card.top - inset_y * 2).max(24),
            1,
        );
        if !st.hwnd_cmd_edit.is_null() {
            let cmd_left = lay.rc_cmd_card.left + scale(12, dpi);
            MoveWindow(
                st.hwnd_cmd_edit,
                cmd_left,
                lay.rc_cmd_card.top + inset_y,
                (lay.rc_cmd_card.right - cmd_left - inset_x).max(40),
                (lay.rc_cmd_card.bottom - lay.rc_cmd_card.top - inset_y * 2).max(24),
                1,
            );
        }
        if !st.hwnd_recursive.is_null() {
            MoveWindow(
                st.hwnd_recursive,
                lay.chk_rect.left,
                lay.chk_rect.top,
                lay.chk_rect.right - lay.chk_rect.left,
                lay.chk_rect.bottom - lay.chk_rect.top,
                1,
            );
        }
        MoveWindow(
            st.hwnd_yes,
            lay.rc_yes.left,
            lay.rc_yes.top,
            lay.rc_yes.right - lay.rc_yes.left,
            lay.rc_yes.bottom - lay.rc_yes.top,
            1,
        );
        MoveWindow(
            st.hwnd_no,
            lay.rc_no.left,
            lay.rc_no.top,
            lay.rc_no.right - lay.rc_no.left,
            lay.rc_no.bottom - lay.rc_no.top,
            1,
        );
    }
}

unsafe extern "system" fn confirm_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        let st_ptr = cs.lpCreateParams as *mut ConfirmWndState;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);
        let st = &mut *st_ptr;
        st.hwnd = hwnd;

        let dpi = window_dpi(hwnd);
        let hinst = cs.hInstance;
        st.font = create_ui_font(dpi);
        st.font_bold = create_ui_font_bold(dpi);
        st.font_title = create_dialog_title_font(dpi);
        st.font_mono = create_mono_font(dpi);
        st.font_micro_bold = create_micro_font_bold(dpi);
        apply_window_dark_mode(hwnd, st.dark);

        let target_vscroll = if st.targets_text.lines().count() > 4 {
            WS_VSCROLL
        } else {
            0
        };
        st.hwnd_targets_edit = CreateWindowExW(
            0,
            wide("EDIT").as_ptr(),
            wide(&normalize_crlf(&st.targets_text)).as_ptr(),
            WS_CHILD
                | WS_VISIBLE
                | target_vscroll
                | ES_MULTILINE as u32
                | ES_READONLY as u32
                | ES_AUTOVSCROLL as u32,
            0,
            0,
            100,
            60,
            hwnd,
            ID_CONF_TARGETS_EDIT as _,
            hinst,
            null(),
        );
        SendMessageW(st.hwnd_targets_edit, WM_SETFONT, st.font as WPARAM, 1);
        apply_control_theme(st.hwnd_targets_edit, st.dark);

        if st.show_commands_card {
            let cmd_vscroll = if st.cmd_text.lines().count() > 4 {
                WS_VSCROLL
            } else {
                0
            };
            st.hwnd_cmd_edit = CreateWindowExW(
                0,
                wide("EDIT").as_ptr(),
                wide(&normalize_crlf(&st.cmd_text)).as_ptr(),
                WS_CHILD
                    | WS_VISIBLE
                    | cmd_vscroll
                    | ES_MULTILINE as u32
                    | ES_READONLY as u32
                    | ES_AUTOVSCROLL as u32,
                0,
                0,
                100,
                60,
                hwnd,
                ID_CONF_CMD_EDIT as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_cmd_edit, WM_SETFONT, st.font_mono as WPARAM, 1);
            apply_control_theme(st.hwnd_cmd_edit, st.dark);
        }

        if let Some(ref chk_label) = st.recursive_label {
            st.hwnd_recursive = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide(chk_label).as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX as u32,
                0,
                0,
                100,
                24,
                hwnd,
                ID_CONF_RECURSIVE as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_recursive, WM_SETFONT, st.font as WPARAM, 1);
            apply_control_theme(st.hwnd_recursive, st.dark);
        }

        st.hwnd_yes = CreateWindowExW(
            0,
            wide("BUTTON").as_ptr(),
            wide(&st.yes_label).as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
            0,
            0,
            120,
            30,
            hwnd,
            ID_CONF_YES as _,
            hinst,
            null(),
        );
        attach_hover_btn_subclass(st.hwnd_yes);
        if st.disable_yes_initial {
            EnableWindow(st.hwnd_yes, 0);
        }

        st.hwnd_no = CreateWindowExW(
            0,
            wide("BUTTON").as_ptr(),
            wide(&st.no_label).as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
            0,
            0,
            96,
            30,
            hwnd,
            ID_CONF_NO as _,
            hinst,
            null(),
        );
        attach_hover_btn_subclass(st.hwnd_no);

        layout_confirm_wnd(st);
        SetFocus(st.hwnd_no);
        return 0;
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ConfirmWndState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_SIZE => {
            layout_confirm_wnd(st);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let dpi = window_dpi(hwnd);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let w = (rc.right - rc.left).max(1);
            let h = (rc.bottom - rc.top).max(1);
            let lay = compute_confirm_layout(st, w, h, dpi);
            let spec = ConfirmChromeSpec {
                dark: st.dark,
                is_danger: st.is_danger,
                header_title: &st.header_title,
                header_subtitle: &st.header_subtitle,
                impact_text: &st.impact_text,
                sec_targets: &st.sec_targets,
                sec_commands: &st.sec_commands,
                header_bottom: lay.header_bottom,
                pill_rect: lay.pill_rect,
                targets_label_y: lay.targets_label_y,
                rc_targets_card: lay.rc_targets_card,
                show_commands_card: st.show_commands_card,
                cmd_label_y: lay.cmd_label_y,
                rc_cmd_card: lay.rc_cmd_card,
                footer_top: lay.footer_top,
                font_title: st.font_title,
                font_body: st.font,
                font_bold: st.font_bold,
                font_micro_bold: st.font_micro_bold,
            };
            draw_confirm_dialog_chrome(hdc, &rc, dpi, &spec);
            EndPaint(hwnd, &ps);
            0
        }
        WM_DRAWITEM => {
            let dis = &*(lparam as *const DRAWITEMSTRUCT);
            let dpi = window_dpi(hwnd);
            if dis.CtlID == ID_CONF_YES as u32 {
                let kind = if st.is_danger {
                    StyledButtonKind::Danger
                } else {
                    StyledButtonKind::Warning
                };
                let hot = GetWindowLongPtrW(st.hwnd_yes, GWLP_USERDATA) != 0;
                draw_styled_button(dis, &st.yes_label, kind, st.dark, dpi, st.font_bold, hot);
                return 1;
            }
            if dis.CtlID == ID_CONF_NO as u32 {
                let hot = GetWindowLongPtrW(st.hwnd_no, GWLP_USERDATA) != 0;
                draw_styled_button(
                    dis,
                    &st.no_label,
                    StyledButtonKind::Secondary,
                    st.dark,
                    dpi,
                    st.font,
                    hot,
                );
                return 1;
            }
            0
        }
        WM_CTLCOLORDLG => st.brush_bg as LRESULT,
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            let ctl = lparam as HWND;
            if ctl == st.hwnd_cmd_edit && !st.hwnd_cmd_edit.is_null() {
                let bg = if st.dark { rgb(14, 16, 20) } else { rgb(240, 242, 246) };
                let fg = if st.disable_yes_initial {
                    if st.dark { rgb(248, 113, 113) } else { rgb(185, 28, 28) }
                } else if st.is_danger {
                    if st.dark { rgb(252, 165, 165) } else { rgb(153, 27, 27) }
                } else if st.dark {
                    rgb(253, 224, 148)
                } else {
                    rgb(120, 53, 15)
                };
                SetTextColor(hdc, fg);
                SetBkColor(hdc, bg);
                return st.brush_cmd as LRESULT;
            }
            if ctl == st.hwnd_targets_edit {
                let bg = if st.dark { rgb(20, 20, 24) } else { rgb(255, 255, 255) };
                let fg = if st.dark { rgb(236, 238, 242) } else { rgb(28, 30, 34) };
                SetTextColor(hdc, fg);
                SetBkColor(hdc, bg);
                return st.brush_card as LRESULT;
            }
            SetTextColor(hdc, st.pal.edit_fg);
            SetBkColor(hdc, if st.dark { rgb(27, 27, 31) } else { rgb(245, 246, 249) });
            st.brush_bg as LRESULT
        }
        WM_COMMAND => {
            let id = wparam & 0xFFFF;
            if id == ID_CONF_RECURSIVE && !st.hwnd_recursive.is_null() && st.payload_raw != 0 {
                let checked =
                    SendMessageW(st.hwnd_recursive, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                let pending = &mut *(st.payload_raw as *mut PendingWslDelete);
                pending.allow_recursive = checked;
                let (t_txt, c_txt, any_safe, _) = format_wsl_sections(&pending.targets, checked);
                st.targets_text = t_txt;
                st.cmd_text = c_txt;
                st.is_danger = checked || st.has_root_files;
                st.disable_yes_initial = !any_safe;
                if let Some(ref ws) = st.wsl_strings {
                    st.header_title = if st.is_danger {
                        ws.hdr_danger.clone()
                    } else {
                        ws.hdr_safe.clone()
                    };
                    st.header_subtitle = if st.is_danger {
                        ws.sub_danger.clone()
                    } else {
                        ws.sub_safe.clone()
                    };
                    st.yes_label = if checked {
                        ws.btn_delete_rec.clone()
                    } else {
                        ws.btn_delete.clone()
                    };
                }
                if !st.hwnd_cmd_edit.is_null() {
                    SetWindowTextW(st.hwnd_cmd_edit, wide(&normalize_crlf(&st.cmd_text)).as_ptr());
                }
                EnableWindow(st.hwnd_yes, if any_safe { 1 } else { 0 });
                InvalidateRect(hwnd, null(), 0);
                InvalidateRect(st.hwnd_yes, null(), 0);
            } else if id == ID_CONF_YES {
                let p = st.payload_raw;
                st.payload_raw = 0;
                PostMessageW(st.owner, st.confirm_msg, 1, p);
                DestroyWindow(hwnd);
            } else if id == ID_CONF_NO {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_NCDESTROY => {
            unregister_modeless_hwnd(hwnd);
            if st.payload_raw != 0 {
                if let Some(drop_fn) = st.payload_drop {
                    drop_fn(st.payload_raw);
                }
                st.payload_raw = 0;
            }
            for f in [st.font, st.font_bold, st.font_title, st.font_mono, st.font_micro_bold] {
                if !f.is_null() {
                    DeleteObject(f);
                }
            }
            for b in [st.brush_bg, st.brush_card, st.brush_cmd] {
                if !b.is_null() {
                    DeleteObject(b);
                }
            }
            let _ = Box::from_raw(ptr);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[allow(clippy::too_many_arguments)]
fn open_confirm_window_internal(
    owner: HWND,
    singleton_key: &str,
    win_title: &str,
    header_title: &str,
    header_subtitle: &str,
    impact_text: String,
    sec_targets: &str,
    sec_commands: &str,
    targets_text: String,
    cmd_text: String,
    show_commands_card: bool,
    is_danger: bool,
    has_root_files: bool,
    wsl_strings: Option<WslUiStrings>,
    recursive_label: Option<String>,
    disable_yes_initial: bool,
    dark: bool,
    yes_label: &str,
    no_label: &str,
    confirm_msg: u32,
    payload_raw: isize,
    payload_drop: Option<unsafe fn(isize)>,
) {
    if let Some(existing) = find_existing_dialog(singleton_key) {
        unsafe {
            DestroyWindow(existing);
        }
    }
    let cls_name = wide("LighthingConfirmWnd");
    unsafe {
        let hinst = GetModuleHandleW(null());
        REG_CONFIRM_CLS.call_once(|| {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(confirm_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: load_app_icon(hinst, 32),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: cls_name.as_ptr(),
                hIconSm: load_app_icon(hinst, 16),
            };
            RegisterClassExW(&wc);
        });

        let pal = ThemePalette::for_mode(dark, HighlightStyle::BoldSubtle);
        let dpi = window_dpi(owner);
        let w = scale(if show_commands_card { 720 } else { 540 }, dpi);
        let t_vis = targets_text
            .lines()
            .map(|l| l.chars().count().div_ceil(86).max(1))
            .sum::<usize>()
            .clamp(2, 6) as i32;
        let c_vis = if show_commands_card {
            cmd_text
                .lines()
                .map(|l| l.chars().count().div_ceil(80).max(1))
                .sum::<usize>()
                .clamp(2, 6) as i32
        } else {
            0
        };
        let extra_chk = if recursive_label.is_some() { 32 } else { 0 };
        let extra_cmd = if show_commands_card { 56 + c_vis * 20 } else { 20 };
        let h = scale((226 + t_vis * 20 + extra_cmd + extra_chk).clamp(290, 560), dpi);

        let win_bg = if dark { rgb(27, 27, 31) } else { rgb(245, 246, 249) };
        let card_bg = if dark { rgb(20, 20, 24) } else { rgb(255, 255, 255) };
        let cmd_bg = if dark { rgb(14, 16, 20) } else { rgb(240, 242, 246) };

        let state = Box::new(ConfirmWndState {
            hwnd: null_mut(),
            owner,
            hwnd_targets_edit: null_mut(),
            hwnd_cmd_edit: null_mut(),
            hwnd_recursive: null_mut(),
            hwnd_yes: null_mut(),
            hwnd_no: null_mut(),
            font: null_mut(),
            font_bold: null_mut(),
            font_title: null_mut(),
            font_mono: null_mut(),
            font_micro_bold: null_mut(),
            pal,
            brush_bg: CreateSolidBrush(win_bg),
            brush_card: CreateSolidBrush(card_bg),
            brush_cmd: CreateSolidBrush(cmd_bg),
            header_title: header_title.to_string(),
            header_subtitle: header_subtitle.to_string(),
            impact_text,
            sec_targets: sec_targets.to_string(),
            sec_commands: sec_commands.to_string(),
            targets_text,
            cmd_text,
            show_commands_card,
            is_danger,
            has_root_files,
            wsl_strings,
            recursive_label,
            yes_label: yes_label.to_string(),
            no_label: no_label.to_string(),
            disable_yes_initial,
            confirm_msg,
            payload_raw,
            payload_drop,
            dark,
        });
        let raw = Box::into_raw(state);
        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            wide(win_title).as_ptr(),
            WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_CLIPCHILDREN,
            120,
            120,
            w,
            h,
            owner,
            null_mut(),
            hinst,
            raw as *const _,
        );
        if hwnd.is_null() {
            let mut boxed = Box::from_raw(raw);
            if boxed.payload_raw != 0 {
                if let Some(df) = boxed.payload_drop {
                    df(boxed.payload_raw);
                }
                boxed.payload_raw = 0;
            }
            for b in [boxed.brush_bg, boxed.brush_card, boxed.brush_cmd] {
                if !b.is_null() {
                    DeleteObject(b);
                }
            }
            return;
        }
        register_modeless_hwnd(singleton_key, hwnd);
        center_on_parent(hwnd, owner, w, h);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        InvalidateRect(hwnd, null(), 1);
    }
}

pub fn open_scan_rebuild_confirm(owner: HWND, dark: bool, i18n: &I18n) {
    let body = i18n.t("dlg.rebuild.confirm_scan");
    open_confirm_window_internal(
        owner,
        "scan_confirm",
        i18n.t("dlg.rebuild.confirm_title"),
        i18n.t("dlg.rebuild.confirm_title"),
        i18n.t("dlg.rebuild.confirm_title"),
        String::new(),
        i18n.t("dlg.rebuild.confirm_title"),
        "",
        body.to_string(),
        String::new(),
        false,
        false,
        false,
        None,
        None,
        false,
        dark,
        i18n.t("dlg.btn.yes"),
        i18n.t("dlg.btn.no"),
        WM_CONFIRM_SCAN_REBUILD,
        0,
        None,
    );
}

pub fn open_wsl_delete_confirm(
    owner: HWND,
    targets: Vec<(String, bool)>,
    scan: &DeleteImpactScan,
    dark: bool,
    i18n: &I18n,
) {
    if targets.is_empty() {
        return;
    }
    let (targets_text, cmd_text, any_safe, has_dirs) = format_wsl_sections(&targets, false);
    let rec_label = if has_dirs {
        Some(i18n.t("dlg.wsl_delete.chk_recursive").to_string())
    } else {
        None
    };

    let total_dirs = scan.root_dirs + scan.nested_dirs;
    let total_files = scan.root_files + scan.nested_files;
    let size_str = format_bytes_human(scan.total_bytes);
    let mut impact_text = if scan.blocked_count > 0 && !any_safe {
        i18n.tf(
            "dlg.wsl_delete.impact_blocked",
            &[("blocked", &scan.blocked_count.to_string())],
        )
    } else if scan.capped {
        i18n.tf(
            "dlg.wsl_delete.impact_capped",
            &[
                ("dirs", &total_dirs.to_string()),
                ("files", &total_files.to_string()),
                ("size", &size_str),
            ],
        )
    } else {
        i18n.tf(
            "dlg.wsl_delete.impact_files",
            &[
                ("dirs", &total_dirs.to_string()),
                ("files", &total_files.to_string()),
                ("size", &size_str),
            ],
        )
    };
    if scan.blocked_count > 0 && any_safe {
        impact_text.push_str("  |  ");
        impact_text.push_str(&i18n.tf(
            "dlg.wsl_delete.impact_blocked",
            &[("blocked", &scan.blocked_count.to_string())],
        ));
    }

    let wsl_strings = WslUiStrings {
        hdr_safe: i18n.t("dlg.wsl_delete.hdr_safe").to_string(),
        hdr_danger: i18n.t("dlg.wsl_delete.hdr_danger").to_string(),
        sub_safe: i18n.t("dlg.wsl_delete.sub_safe").to_string(),
        sub_danger: i18n.t("dlg.wsl_delete.sub_danger").to_string(),
        btn_delete: i18n.t("dlg.wsl_delete.btn_delete").to_string(),
        btn_delete_rec: i18n.t("dlg.wsl_delete.btn_delete_rec").to_string(),
    };
    let has_root_files = scan.root_files > 0;
    let header_title = if has_root_files {
        &wsl_strings.hdr_danger
    } else {
        &wsl_strings.hdr_safe
    };
    let header_sub = if has_root_files {
        &wsl_strings.sub_danger
    } else {
        &wsl_strings.sub_safe
    };

    let payload = Box::into_raw(Box::new(PendingWslDelete {
        targets,
        allow_recursive: false,
    })) as isize;
    open_confirm_window_internal(
        owner,
        "wsl_delete_confirm",
        i18n.t("dlg.wsl_delete.title"),
        header_title,
        header_sub,
        impact_text,
        i18n.t("dlg.wsl_delete.sec_targets"),
        i18n.t("dlg.wsl_delete.sec_commands"),
        targets_text,
        cmd_text,
        true,
        has_root_files,
        has_root_files,
        Some(wsl_strings.clone()),
        rec_label,
        !any_safe,
        dark,
        &wsl_strings.btn_delete,
        i18n.t("dlg.wsl_delete.btn_cancel"),
        WM_CONFIRM_WSL_DELETE,
        payload,
        Some(drop_pending_wsl_delete),
    );
}

// --- Modeless Async Progress Window ---

struct ProgressUpdatePayload {
    detail: String,
    subtext: String,
    pct: Option<f32>,
}

struct ProgressWndState {
    hwnd: HWND,
    hwnd_cancel: HWND,
    font_title: HFONT,
    font_body: HFONT,
    title: String,
    detail: String,
    subtext: String,
    pct: Option<f32>,
    marquee_phase: f32,
    started_at: Instant,
    cancel_flag: Arc<AtomicBool>,
    cancel_label: String,
    cancelling_label: String,
    dark: bool,
}

unsafe extern "system" fn progress_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        let st_ptr = cs.lpCreateParams as *mut ProgressWndState;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);
        let st = &mut *st_ptr;
        st.hwnd = hwnd;

        let dpi = window_dpi(hwnd);
        let hinst = cs.hInstance;
        st.font_title = create_dialog_title_font(dpi);
        st.font_body = create_ui_font(dpi);
        apply_window_dark_mode(hwnd, st.dark);

        st.hwnd_cancel = CreateWindowExW(
            0,
            wide("BUTTON").as_ptr(),
            wide(&st.cancel_label).as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
            0,
            0,
            96,
            28,
            hwnd,
            ID_PROG_CANCEL as _,
            hinst,
            null(),
        );
        attach_hover_btn_subclass(st.hwnd_cancel);
        SetTimer(hwnd, TIMER_PROG_ANIM, 50, None);

        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        let pad = scale(18, dpi);
        let bw = scale(96, dpi);
        let bh = scale(28, dpi);
        MoveWindow(
            st.hwnd_cancel,
            rc.right - pad - bw,
            rc.bottom - scale(14, dpi) - bh,
            bw,
            bh,
            1,
        );
        return 0;
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ProgressWndState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_SIZE => {
            let dpi = window_dpi(hwnd);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let pad = scale(18, dpi);
            let bw = scale(96, dpi);
            let bh = scale(28, dpi);
            MoveWindow(
                st.hwnd_cancel,
                rc.right - pad - bw,
                rc.bottom - scale(14, dpi) - bh,
                bw,
                bh,
                1,
            );
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_TIMER => {
            if wparam == TIMER_PROG_ANIM {
                st.marquee_phase = (st.marquee_phase + 0.03) % 1.0;
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_PROG_UPDATE => {
            if lparam != 0 {
                let p = Box::from_raw(lparam as *mut ProgressUpdatePayload);
                st.detail = p.detail;
                st.subtext = p.subtext;
                st.pct = p.pct;
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let dpi = window_dpi(hwnd);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let elapsed_s = st.started_at.elapsed().as_secs_f32();
            let sub = if st.subtext.is_empty() {
                format!("{elapsed_s:.1} s")
            } else {
                format!("{}  ({elapsed_s:.1} s)", st.subtext)
            };
            draw_progress_dialog_chrome(
                hdc,
                &rc,
                st.dark,
                &st.title,
                &st.detail,
                &sub,
                st.pct,
                st.marquee_phase,
                dpi,
                st.font_title,
                st.font_body,
            );
            EndPaint(hwnd, &ps);
            0
        }
        WM_DRAWITEM => {
            let dis = &*(lparam as *const DRAWITEMSTRUCT);
            if dis.CtlID == ID_PROG_CANCEL as u32 {
                let dpi = window_dpi(hwnd);
                let hot = GetWindowLongPtrW(st.hwnd_cancel, GWLP_USERDATA) != 0;
                let lbl = if st.cancel_flag.load(Ordering::Relaxed) {
                    &st.cancelling_label
                } else {
                    &st.cancel_label
                };
                draw_styled_button(
                    dis,
                    lbl,
                    StyledButtonKind::Secondary,
                    st.dark,
                    dpi,
                    st.font_body,
                    hot,
                );
                return 1;
            }
            0
        }
        WM_COMMAND => {
            if (wparam & 0xFFFF) == ID_PROG_CANCEL {
                st.cancel_flag.store(true, Ordering::Relaxed);
                EnableWindow(st.hwnd_cancel, 0);
                InvalidateRect(st.hwnd_cancel, null(), 0);
            }
            0
        }
        WM_CLOSE => {
            st.cancel_flag.store(true, Ordering::Relaxed);
            EnableWindow(st.hwnd_cancel, 0);
            0
        }
        WM_NCDESTROY => {
            KillTimer(hwnd, TIMER_PROG_ANIM);
            unregister_modeless_hwnd(hwnd);
            for f in [st.font_title, st.font_body] {
                if !f.is_null() {
                    DeleteObject(f);
                }
            }
            let _ = Box::from_raw(ptr);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn open_progress_window(
    owner: HWND,
    title: &str,
    detail: &str,
    subtext: &str,
    cancel_flag: Arc<AtomicBool>,
    dark: bool,
    cancel_label: &str,
    cancelling_label: &str,
) -> HWND {
    if let Some(existing) = find_existing_dialog("wsl_delete_progress") {
        unsafe {
            DestroyWindow(existing);
        }
    }
    let cls_name = wide("LighthingProgressWnd");
    unsafe {
        let hinst = GetModuleHandleW(null());
        REG_PROGRESS_CLS.call_once(|| {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(progress_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: load_app_icon(hinst, 32),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: cls_name.as_ptr(),
                hIconSm: load_app_icon(hinst, 16),
            };
            RegisterClassExW(&wc);
        });

        let dpi = window_dpi(owner);
        let w = scale(480, dpi);
        let h = scale(172, dpi);
        let st = Box::new(ProgressWndState {
            hwnd: null_mut(),
            hwnd_cancel: null_mut(),
            font_title: null_mut(),
            font_body: null_mut(),
            title: title.to_string(),
            detail: detail.to_string(),
            subtext: subtext.to_string(),
            pct: None,
            marquee_phase: 0.0,
            started_at: Instant::now(),
            cancel_flag,
            cancel_label: cancel_label.to_string(),
            cancelling_label: cancelling_label.to_string(),
            dark,
        });
        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            wide(title).as_ptr(),
            WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
            120,
            120,
            w,
            h,
            owner,
            null_mut(),
            hinst,
            Box::into_raw(st) as *const _,
        );
        if hwnd.is_null() {
            return null_mut();
        }
        register_modeless_hwnd("wsl_delete_progress", hwnd);
        center_on_parent(hwnd, owner, w, h);
        ShowWindow(hwnd, SW_SHOW);
        InvalidateRect(hwnd, null(), 0);
        hwnd
    }
}

pub fn update_progress_window(hwnd: HWND, detail: &str, subtext: &str, pct: Option<f32>) {
    if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
        return;
    }
    let payload = Box::new(ProgressUpdatePayload {
        detail: detail.to_string(),
        subtext: subtext.to_string(),
        pct,
    });
    unsafe {
        PostMessageW(hwnd, WM_PROG_UPDATE, 0, Box::into_raw(payload) as LPARAM);
    }
}

pub fn close_progress_window(hwnd: HWND) {
    if !hwnd.is_null() && unsafe { IsWindow(hwnd) } != 0 {
        unsafe {
            DestroyWindow(hwnd);
        }
    }
}

// =========================================================================
// 3. Modeless Full-Dark-Theme Run History Window
// =========================================================================

struct HistoryDlgStrings {
    col_name: String,
    col_path: String,
    col_count: String,
    col_date: String,
    btn_open: String,
    btn_path: String,
    btn_remove: String,
    btn_clear: String,
    btn_import: String,
    btn_close: String,
    import_title: String,
    import_ok: String,
    import_fail: String,
    import_msg_title: String,
    ok_btn: String,
}

struct RunHistoryDlgState {
    hwnd: HWND,
    owner: HWND,
    hwnd_edit: HWND,
    hwnd_list: HWND,
    hwnd_header: HWND,
    btn_open: HWND,
    btn_path: HWND,
    btn_remove: HWND,
    btn_clear: HWND,
    btn_import: HWND,
    btn_close: HWND,
    font: HFONT,
    pal: ThemePalette,
    brush_bg: HBRUSH,
    brush_edit: HBRUSH,
    brush_hdr_bg: HBRUSH,
    brush_hdr_hot_bg: HBRUSH,
    brush_hdr_border: HBRUSH,
    dark: bool,
    history: Arc<Mutex<RunHistory>>,
    rows: Vec<RunRecord>,
    strings: HistoryDlgStrings,
}

unsafe extern "system" fn hist_list_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SETFOCUS | WM_KILLFOCUS => {
            InvalidateRect(hwnd, null(), 0);
        }
        WM_NOTIFY => {
            let st_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RunHistoryDlgState;
            if !st_ptr.is_null() {
                let st = &*st_ptr;
                let hdr = &*(lparam as *const NMHDR);
                if hdr.hwndFrom == st.hwnd_header
                    && !st.hwnd_header.is_null()
                    && hdr.code == NM_CUSTOMDRAW
                    && st.dark
                {
                    let cd = &*(lparam as *const NMCUSTOMDRAW);
                    match cd.dwDrawStage {
                        CDDS_PREPAINT => return CDRF_NOTIFYITEMDRAW,
                        CDDS_ITEMPREPAINT => {
                            let hdc = cd.hdc;
                            let rc = cd.rc;
                            let saved = SaveDC(hdc);
                            let is_hot = (cd.uItemState & CDIS_HOT) != 0;
                            FillRect(
                                hdc,
                                &rc,
                                if is_hot { st.brush_hdr_hot_bg } else { st.brush_hdr_bg },
                            );
                            let border_r = RECT {
                                left: (rc.right - 1).max(rc.left),
                                top: rc.top + 3,
                                right: rc.right,
                                bottom: (rc.bottom - 3).max(rc.top + 3),
                            };
                            FillRect(hdc, &border_r, st.brush_hdr_border);
                            let border_b = RECT {
                                left: rc.left,
                                top: (rc.bottom - 1).max(rc.top),
                                right: rc.right,
                                bottom: rc.bottom,
                            };
                            FillRect(hdc, &border_b, st.brush_hdr_border);

                            let mut text_buf = [0u16; 128];
                            let mut item: HDITEMW = std::mem::zeroed();
                            item.mask = HDI_TEXT | HDI_FORMAT;
                            item.pszText = text_buf.as_mut_ptr();
                            item.cchTextMax = text_buf.len() as i32;
                            SendMessageW(
                                st.hwnd_header,
                                HDM_GETITEMW,
                                cd.dwItemSpec,
                                &mut item as *mut _ as LPARAM,
                            );
                            let text_len = text_buf
                                .iter()
                                .position(|&c| c == 0)
                                .unwrap_or(text_buf.len());

                            SelectObject(hdc, st.font);
                            SetBkMode(hdc, TRANSPARENT as i32);
                            SetTextColor(hdc, st.pal.header_fg);

                            let pad_x = scale(6, window_dpi(st.hwnd));
                            let mut text_rc = RECT {
                                left: rc.left + pad_x,
                                top: rc.top,
                                right: (rc.right - pad_x).max(rc.left + pad_x),
                                bottom: rc.bottom,
                            };
                            let align = if (item.fmt & HDF_CENTER) != 0 {
                                DT_CENTER
                            } else if (item.fmt & HDF_RIGHT) != 0 {
                                DT_RIGHT
                            } else {
                                DT_LEFT
                            };
                            if text_len > 0 {
                                DrawTextW(
                                    hdc,
                                    text_buf.as_ptr(),
                                    text_len as i32,
                                    &mut text_rc,
                                    align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                                );
                            }
                            RestoreDC(hdc, saved);
                            return CDRF_SKIPDEFAULT;
                        }
                        _ => return CDRF_DODEFAULT,
                    }
                }
            }
        }
        _ => {}
    }
    let orig_ptr = ORIG_HIST_LIST_PROC.load(std::sync::atomic::Ordering::Acquire);
    if orig_ptr != 0 {
        let orig = std::mem::transmute::<isize, WNDPROC>(orig_ptr);
        CallWindowProcW(orig, hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

fn populate_history_list(st: &mut RunHistoryDlgState) {
    let filter = edit_text(st.hwnd_edit);
    st.rows = st.history.lock().unwrap().sorted_entries(&filter);
    unsafe {
        SendMessageW(st.hwnd_list, WM_SETREDRAW, 0, 0);
        SendMessageW(st.hwnd_list, LVM_DELETEALLITEMS, 0, 0);
        for (idx, rec) in st.rows.iter().enumerate() {
            let p = Path::new(&rec.full_path);
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| rec.full_path.clone());
            let dir = p
                .parent()
                .map(|d| d.to_string_lossy().into_owned())
                .unwrap_or_default();
            let cnt = rec.run_count.to_string();
            let dt = format_ts(rec.last_run_unix);

            let mut w_name = wide(&name);
            let mut item: LVITEMW = std::mem::zeroed();
            item.mask = LVIF_TEXT;
            item.iItem = idx as i32;
            item.iSubItem = 0;
            item.pszText = w_name.as_mut_ptr();
            SendMessageW(st.hwnd_list, LVM_INSERTITEMW, 0, &item as *const _ as LPARAM);

            for (sub, text) in [(1, dir), (2, cnt), (3, dt)] {
                let mut w_sub = wide(&text);
                let mut sub_item: LVITEMW = std::mem::zeroed();
                sub_item.iSubItem = sub;
                sub_item.pszText = w_sub.as_mut_ptr();
                SendMessageW(
                    st.hwnd_list,
                    LVM_SETITEMTEXTW,
                    idx,
                    &sub_item as *const _ as LPARAM,
                );
            }
        }
        SendMessageW(st.hwnd_list, WM_SETREDRAW, 1, 0);
        InvalidateRect(st.hwnd_list, null(), 1);
    }
}

fn selected_record(st: &RunHistoryDlgState) -> Option<RunRecord> {
    let idx = unsafe { SendMessageW(st.hwnd_list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as LPARAM) };
    if idx < 0 {
        return None;
    }
    st.rows.get(idx as usize).cloned()
}

fn layout_history_dlg(st: &RunHistoryDlgState) {
    unsafe {
        let dpi = window_dpi(st.hwnd);
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(st.hwnd, &mut rc);
        let w = (rc.right - rc.left).max(scale(420, dpi));
        let h = (rc.bottom - rc.top).max(scale(260, dpi));
        let pad = scale(8, dpi);
        let edit_h = scale(26, dpi);
        let btn_w = scale(96, dpi);
        let btn_h = scale(28, dpi);

        MoveWindow(st.hwnd_edit, pad, pad, w - pad * 2, edit_h, 1);
        let body_y = edit_h + pad * 2;
        let list_w = (w - btn_w - pad * 3).max(scale(200, dpi));
        let list_h = (h - body_y - pad).max(scale(100, dpi));
        MoveWindow(st.hwnd_list, pad, body_y, list_w, list_h, 1);

        let bx = pad * 2 + list_w;
        let mut by = body_y;
        for b in [
            st.btn_open,
            st.btn_path,
            st.btn_remove,
            st.btn_clear,
            st.btn_import,
            st.btn_close,
        ] {
            MoveWindow(b, bx, by, btn_w, btn_h, 1);
            by += btn_h + pad;
        }
    }
}

unsafe extern "system" fn run_history_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RunHistoryDlgState;
    match msg {
        WM_CREATE => {
            let cs = &*(lparam as *const CREATESTRUCTW);
            let st_ptr = cs.lpCreateParams as *mut RunHistoryDlgState;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);
            let st = &mut *st_ptr;
            st.hwnd = hwnd;

            let dpi = window_dpi(hwnd);
            st.font = create_ui_font(dpi);
            apply_window_dark_mode(hwnd, st.dark);
            let hinst = cs.hInstance;

            st.hwnd_edit = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("EDIT").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
                0,
                0,
                100,
                26,
                hwnd,
                ID_DLG_EDIT as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_edit, WM_SETFONT, st.font as WPARAM, 1);
            apply_control_theme(st.hwnd_edit, st.dark);

            st.hwnd_list = CreateWindowExW(
                0,
                WC_LISTVIEWW,
                wide("").as_ptr(),
                WS_CHILD
                    | WS_VISIBLE
                    | WS_TABSTOP
                    | WS_BORDER
                    | WS_VSCROLL
                    | LVS_REPORT
                    | LVS_SHOWSELALWAYS,
                0,
                0,
                100,
                100,
                hwnd,
                ID_DLG_LIST as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_list, WM_SETFONT, st.font as WPARAM, 1);
            SendMessageW(
                st.hwnd_list,
                LVM_SETEXTENDEDLISTVIEWSTYLE,
                0,
                (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as LPARAM,
            );
            apply_listview_theme(st.hwnd_list, st.dark, &st.pal);
            SendMessageW(st.hwnd_list, LVM_SETBKCOLOR, 0, st.pal.list_bg as LPARAM);
            SendMessageW(st.hwnd_list, LVM_SETTEXTBKCOLOR, 0, st.pal.list_bg as LPARAM);
            SendMessageW(st.hwnd_list, LVM_SETTEXTCOLOR, 0, st.pal.list_fg as LPARAM);
            st.hwnd_header = SendMessageW(st.hwnd_list, LVM_GETHEADER, 0, 0) as HWND;
            if !st.hwnd_header.is_null() {
                apply_control_theme(st.hwnd_header, st.dark);
            }
            SetWindowLongPtrW(st.hwnd_list, GWLP_USERDATA, st_ptr as isize);
            let old_lp = SetWindowLongPtrW(
                st.hwnd_list,
                GWLP_WNDPROC,
                hist_list_subclass_proc as *const () as isize,
            );
            if old_lp != 0 {
                let _ = ORIG_HIST_LIST_PROC.compare_exchange(
                    0,
                    old_lp,
                    std::sync::atomic::Ordering::Release,
                    std::sync::atomic::Ordering::Relaxed,
                );
            }

            for (idx, (title, width, fmt)) in [
                (st.strings.col_name.as_str(), scale(200, dpi), LVCFMT_LEFT),
                (st.strings.col_path.as_str(), scale(260, dpi), LVCFMT_LEFT),
                (st.strings.col_count.as_str(), scale(80, dpi), LVCFMT_RIGHT),
                (st.strings.col_date.as_str(), scale(125, dpi), LVCFMT_LEFT),
            ]
            .iter()
            .enumerate()
            {
                let mut wt = wide(title);
                let mut col: LVCOLUMNW = std::mem::zeroed();
                col.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_FMT;
                col.fmt = *fmt;
                col.cx = *width;
                col.pszText = wt.as_mut_ptr();
                SendMessageW(st.hwnd_list, LVM_INSERTCOLUMNW, idx, &col as *const _ as LPARAM);
            }

            let btn_defs: [(usize, String, &mut HWND); 6] = [
                (ID_BTN_OPEN, st.strings.btn_open.clone(), &mut st.btn_open),
                (ID_BTN_PATH, st.strings.btn_path.clone(), &mut st.btn_path),
                (ID_BTN_REMOVE, st.strings.btn_remove.clone(), &mut st.btn_remove),
                (ID_BTN_CLEAR, st.strings.btn_clear.clone(), &mut st.btn_clear),
                (ID_BTN_IMPORT, st.strings.btn_import.clone(), &mut st.btn_import),
                (ID_BTN_CLOSE, st.strings.btn_close.clone(), &mut st.btn_close),
            ];
            for (id, label, slot) in btn_defs {
                let h = CreateWindowExW(
                    0,
                    wide("BUTTON").as_ptr(),
                    wide(&label).as_ptr(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
                    0,
                    0,
                    90,
                    26,
                    hwnd,
                    id as _,
                    hinst,
                    null(),
                );
                SendMessageW(h, WM_SETFONT, st.font as WPARAM, 1);
                apply_control_theme(h, st.dark);
                *slot = h;
            }

            layout_history_dlg(st);
            populate_history_list(st);
            SetFocus(st.hwnd_edit);
            0
        }
        WM_SIZE => {
            if !ptr.is_null() {
                layout_history_dlg(&*ptr);
            }
            0
        }
        WM_ERASEBKGND => {
            if !ptr.is_null() {
                let st = &*ptr;
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                FillRect(wparam as HDC, &rc, st.brush_bg);
                return 1;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CTLCOLORDLG => {
            if !ptr.is_null() {
                return (*ptr).brush_bg as LRESULT;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CTLCOLOREDIT => {
            if !ptr.is_null() {
                let st = &*ptr;
                let hdc = wparam as HDC;
                SetTextColor(hdc, st.pal.edit_fg);
                SetBkColor(hdc, st.pal.edit_bg);
                return st.brush_edit as LRESULT;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CTLCOLORBTN | WM_CTLCOLORSTATIC => {
            if !ptr.is_null() {
                let st = &*ptr;
                let hdc = wparam as HDC;
                SetTextColor(hdc, st.pal.edit_fg);
                SetBkColor(hdc, st.pal.win_bg);
                return st.brush_bg as LRESULT;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_COMMAND => {
            if !ptr.is_null() {
                let st = &mut *ptr;
                let id = wparam & 0xFFFF;
                let code = ((wparam >> 16) & 0xFFFF) as u32;
                if id == ID_DLG_EDIT && code == EN_CHANGE {
                    populate_history_list(st);
                } else if id == ID_BTN_OPEN {
                    if let Some(rec) = selected_record(st) {
                        open_item(hwnd, &rec.full_path);
                        st.history.lock().unwrap().record_run(&rec.full_path);
                        populate_history_list(st);
                        PostMessageW(st.owner, WM_RUN_HISTORY_CHANGED, 0, 0);
                    }
                } else if id == ID_BTN_PATH {
                    if let Some(rec) = selected_record(st) {
                        open_in_explorer(hwnd, &rec.full_path);
                    }
                } else if id == ID_BTN_REMOVE {
                    if let Some(rec) = selected_record(st) {
                        st.history.lock().unwrap().remove(&rec.full_path);
                        populate_history_list(st);
                        PostMessageW(st.owner, WM_RUN_HISTORY_CHANGED, 0, 0);
                    }
                } else if id == ID_BTN_CLEAR {
                    st.history.lock().unwrap().clear();
                    populate_history_list(st);
                    PostMessageW(st.owner, WM_RUN_HISTORY_CHANGED, 0, 0);
                } else if id == ID_BTN_IMPORT {
                    let mut filter: Vec<u16> =
                        "Everything Run History (*.csv)\0*.csv\0All Files (*.*)\0*.*\0\0"
                            .encode_utf16()
                            .collect();
                    if !filter.ends_with(&[0, 0]) {
                        filter.push(0);
                        filter.push(0);
                    }
                    let title = wide(&st.strings.import_title);
                    let mut file_buf = vec![0u16; 32768];
                    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
                    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
                    ofn.hwndOwner = hwnd;
                    ofn.lpstrFilter = filter.as_ptr();
                    ofn.lpstrFile = file_buf.as_mut_ptr();
                    ofn.nMaxFile = file_buf.len() as u32;
                    ofn.lpstrTitle = title.as_ptr();
                    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST;
                    if GetOpenFileNameW(&mut ofn) != 0 {
                        let nul = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
                        let p = std::path::PathBuf::from(String::from_utf16_lossy(&file_buf[..nul]));
                        let p_str = p.display().to_string();
                        let msg = match st.history.lock().unwrap().import_everything_csv(&p) {
                            Ok(n) => st
                                .strings
                                .import_ok
                                .replace("{count}", &n.to_string())
                                .replace("{path}", &p_str),
                            Err(e) => st
                                .strings
                                .import_fail
                                .replace("{path}", &p_str)
                                .replace("{err}", &e.to_string()),
                        };
                        populate_history_list(st);
                        PostMessageW(st.owner, WM_RUN_HISTORY_CHANGED, 0, 0);
                        show_info_window(
                            hwnd,
                            "history_import",
                            &st.strings.import_msg_title,
                            &msg,
                            st.dark,
                            &st.strings.ok_btn,
                        );
                    }
                } else if id == ID_BTN_CLOSE {
                    DestroyWindow(hwnd);
                }
            }
            0
        }
        WM_NOTIFY => {
            if !ptr.is_null() {
                let st = &mut *ptr;
                let hdr = &*(lparam as *const NMHDR);
                if hdr.idFrom == ID_DLG_LIST && hdr.code == NM_DBLCLK {
                    if let Some(rec) = selected_record(st) {
                        open_item(hwnd, &rec.full_path);
                        st.history.lock().unwrap().record_run(&rec.full_path);
                        populate_history_list(st);
                        PostMessageW(st.owner, WM_RUN_HISTORY_CHANGED, 0, 0);
                    }
                    return 0;
                }
                if hdr.idFrom == ID_DLG_LIST && hdr.code == NM_CUSTOMDRAW {
                    let cd = &mut *(lparam as *mut NMLVCUSTOMDRAW);
                    match cd.nmcd.dwDrawStage {
                        CDDS_PREPAINT => return CDRF_NOTIFYITEMDRAW,
                        CDDS_ITEMPREPAINT => {
                            let selected = SendMessageW(
                                st.hwnd_list,
                                LVM_GETITEMSTATE,
                                cd.nmcd.dwItemSpec,
                                LVIS_SELECTED as LPARAM,
                            ) != 0;
                            let hot = (cd.nmcd.uItemState & CDIS_HOT) != 0;
                            cd.nmcd.uItemState &= !(CDIS_SELECTED | CDIS_HOT);
                            if selected {
                                cd.clrTextBk = if GetFocus() == st.hwnd_list {
                                    st.pal.sel_bg
                                } else {
                                    st.pal.sel_unfocused_bg
                                };
                                cd.clrText = st.pal.sel_fg;
                            } else {
                                cd.clrTextBk = if hot && st.dark {
                                    crate::theme::rgb(26, 36, 54)
                                } else if hot {
                                    crate::theme::rgb(235, 243, 252)
                                } else {
                                    st.pal.list_bg
                                };
                                cd.clrText = st.pal.list_fg;
                            }
                            return CDRF_NOTIFYSUBITEMDRAW;
                        }
                        s if s == (CDDS_ITEMPREPAINT | CDDS_SUBITEM) => {
                            let selected = SendMessageW(
                                st.hwnd_list,
                                LVM_GETITEMSTATE,
                                cd.nmcd.dwItemSpec,
                                LVIS_SELECTED as LPARAM,
                            ) != 0;
                            let hot = (cd.nmcd.uItemState & CDIS_HOT) != 0;
                            cd.nmcd.uItemState &= !(CDIS_SELECTED | CDIS_HOT);
                            if selected {
                                cd.clrTextBk = if GetFocus() == st.hwnd_list {
                                    st.pal.sel_bg
                                } else {
                                    st.pal.sel_unfocused_bg
                                };
                                cd.clrText = st.pal.sel_fg;
                            } else {
                                cd.clrTextBk = if hot && st.dark {
                                    crate::theme::rgb(26, 36, 54)
                                } else if hot {
                                    crate::theme::rgb(235, 243, 252)
                                } else {
                                    st.pal.list_bg
                                };
                                cd.clrText = st.pal.list_fg;
                            }
                            return CDRF_DODEFAULT;
                        }
                        _ => {}
                    }
                }
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_NCDESTROY => {
            unregister_modeless_hwnd(hwnd);
            if !ptr.is_null() {
                let st = &mut *ptr;
                if !st.font.is_null() {
                    DeleteObject(st.font);
                }
                if !st.brush_bg.is_null() {
                    DeleteObject(st.brush_bg);
                }
                if !st.brush_edit.is_null() {
                    DeleteObject(st.brush_edit);
                }
                if !st.brush_hdr_bg.is_null() {
                    DeleteObject(st.brush_hdr_bg);
                }
                if !st.brush_hdr_hot_bg.is_null() {
                    DeleteObject(st.brush_hdr_hot_bg);
                }
                if !st.brush_hdr_border.is_null() {
                    DeleteObject(st.brush_hdr_border);
                }
                let _ = Box::from_raw(ptr);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn open_run_history_window(
    parent: HWND,
    history: Arc<Mutex<RunHistory>>,
    dark: bool,
    i18n: &I18n,
) {
    if let Some(existing) = find_existing_dialog("run_history") {
        unsafe {
            let ptr = GetWindowLongPtrW(existing, GWLP_USERDATA) as *mut RunHistoryDlgState;
            if !ptr.is_null() {
                populate_history_list(&mut *ptr);
            }
            ShowWindow(existing, SW_SHOW);
            SetForegroundWindow(existing);
        }
        return;
    }

    let cls_name = wide("LighthingRunHistoryDlg");
    unsafe {
        let hinst = GetModuleHandleW(null());
        REG_HISTORY_CLS.call_once(|| {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(run_history_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: load_app_icon(hinst, 32),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: (COLOR_WINDOW + 1) as _,
                lpszMenuName: null(),
                lpszClassName: cls_name.as_ptr(),
                hIconSm: load_app_icon(hinst, 16),
            };
            RegisterClassExW(&wc);
        });

        let pal = ThemePalette::for_mode(dark, HighlightStyle::BoldSubtle);
        let dpi = window_dpi(parent);
        let w = scale(780, dpi);
        let h = scale(470, dpi);

        let state = Box::new(RunHistoryDlgState {
            hwnd: null_mut(),
            owner: parent,
            hwnd_edit: null_mut(),
            hwnd_list: null_mut(),
            hwnd_header: null_mut(),
            btn_open: null_mut(),
            btn_path: null_mut(),
            btn_remove: null_mut(),
            btn_clear: null_mut(),
            btn_import: null_mut(),
            btn_close: null_mut(),
            font: null_mut(),
            pal,
            brush_bg: CreateSolidBrush(pal.win_bg),
            brush_edit: CreateSolidBrush(pal.edit_bg),
            brush_hdr_bg: CreateSolidBrush(pal.header_bg),
            brush_hdr_hot_bg: CreateSolidBrush(pal.header_hot_bg),
            brush_hdr_border: CreateSolidBrush(pal.header_border),
            dark,
            history,
            rows: Vec::new(),
            strings: HistoryDlgStrings {
                col_name: i18n.t("dlg.history.col.name").to_string(),
                col_path: i18n.t("dlg.history.col.path").to_string(),
                col_count: i18n.t("dlg.history.col.count").to_string(),
                col_date: i18n.t("dlg.history.col.date").to_string(),
                btn_open: i18n.t("dlg.history.btn.open").to_string(),
                btn_path: i18n.t("dlg.history.btn.path").to_string(),
                btn_remove: i18n.t("dlg.history.btn.remove").to_string(),
                btn_clear: i18n.t("dlg.history.btn.clear").to_string(),
                btn_import: i18n.t("dlg.history.btn.import").to_string(),
                btn_close: i18n.t("dlg.history.btn.close").to_string(),
                import_title: i18n.t("dlg.history.import_title").to_string(),
                import_ok: i18n.t("dlg.history.import_ok").to_string(),
                import_fail: i18n.t("dlg.history.import_fail").to_string(),
                import_msg_title: i18n.t("dlg.history.import_msg_title").to_string(),
                ok_btn: i18n.t("dlg.btn.ok").to_string(),
            },
        });
        let raw = Box::into_raw(state);
        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            wide(i18n.t("dlg.history.title")).as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            180,
            150,
            w,
            h,
            parent,
            null_mut(),
            hinst,
            raw as *const _,
        );
        if hwnd.is_null() {
            let boxed = Box::from_raw(raw);
            if !boxed.brush_bg.is_null() {
                DeleteObject(boxed.brush_bg);
            }
            if !boxed.brush_edit.is_null() {
                DeleteObject(boxed.brush_edit);
            }
            if !boxed.brush_hdr_bg.is_null() {
                DeleteObject(boxed.brush_hdr_bg);
            }
            if !boxed.brush_hdr_hot_bg.is_null() {
                DeleteObject(boxed.brush_hdr_hot_bg);
            }
            if !boxed.brush_hdr_border.is_null() {
                DeleteObject(boxed.brush_hdr_border);
            }
            return;
        }
        register_modeless_hwnd("run_history", hwnd);
        center_on_parent(hwnd, parent, w, h);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        InvalidateRect(hwnd, null(), 1);
    }
}

// =========================================================================
// 4. Modeless Global Hotkey Window
// =========================================================================

struct HotkeyDlgState {
    submitted: bool,
    chord: Option<KeyChord>,
    hwnd: HWND,
    owner: HWND,
    hwnd_edit: HWND,
    hwnd_ctrl: HWND,
    hwnd_alt: HWND,
    hwnd_shift: HWND,
    hwnd_win: HWND,
    font: HFONT,
    font_bold: HFONT,
    pal: ThemePalette,
    brush_bg: HBRUSH,
    brush_edit: HBRUSH,
    prompt_text: String,
    btn_disable: String,
    btn_default: String,
    btn_ok: String,
    btn_cancel: String,
    dark: bool,
}

fn sync_hotkey_dlg_controls(st: &HotkeyDlgState) {
    let text = st
        .chord
        .map_or_else(|| String::from("None (Disabled)"), |c| c.format());
    let (c, a, s, w) = st
        .chord
        .map_or((false, false, false, false), |k| (k.ctrl, k.alt, k.shift, k.win));
    unsafe {
        SetWindowTextW(st.hwnd_edit, wide(&text).as_ptr());
        SendMessageW(st.hwnd_ctrl, BM_SETCHECK, if c { BST_CHECKED } else { BST_UNCHECKED }, 0);
        SendMessageW(st.hwnd_alt, BM_SETCHECK, if a { BST_CHECKED } else { BST_UNCHECKED }, 0);
        SendMessageW(st.hwnd_shift, BM_SETCHECK, if s { BST_CHECKED } else { BST_UNCHECKED }, 0);
        SendMessageW(st.hwnd_win, BM_SETCHECK, if w { BST_CHECKED } else { BST_UNCHECKED }, 0);
    }
}

unsafe extern "system" fn hotkey_edit_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_GETDLGCODE => return DLGC_WANTALLKEYS,
        WM_CHAR | WM_SYSCHAR => return 0,
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam as u16;
            if matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5) {
                return 0;
            }
            let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
            let alt = GetKeyState(VK_MENU as i32) < 0;
            let shift = GetKeyState(VK_SHIFT as i32) < 0;
            let win = GetKeyState(VK_LWIN as i32) < 0 || GetKeyState(VK_RWIN as i32) < 0;
            let dlg_hwnd = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as HWND;
            if !dlg_hwnd.is_null() {
                let st_ptr = GetWindowLongPtrW(dlg_hwnd, GWLP_USERDATA) as *mut HotkeyDlgState;
                if !st_ptr.is_null() {
                    let st = &mut *st_ptr;
                    if vk == VK_ESCAPE && !ctrl && !alt && !shift && !win {
                        DestroyWindow(dlg_hwnd);
                        return 0;
                    }
                    st.chord = Some(KeyChord {
                        ctrl,
                        alt,
                        shift,
                        win,
                        vk,
                    });
                    sync_hotkey_dlg_controls(st);
                }
            }
            return 0;
        }
        _ => {}
    }
    let orig_ptr = ORIG_HK_EDIT_PROC.load(std::sync::atomic::Ordering::Acquire);
    if orig_ptr != 0 {
        let orig = std::mem::transmute::<isize, WNDPROC>(orig_ptr);
        CallWindowProcW(orig, hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

unsafe extern "system" fn hotkey_dlg_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        let st_ptr = cs.lpCreateParams as *mut HotkeyDlgState;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);
        let st = &mut *st_ptr;
        st.hwnd = hwnd;

        let dpi = window_dpi(hwnd);
        let hinst = GetModuleHandleW(null());
        apply_window_dark_mode(hwnd, st.dark);
        st.font = create_ui_font(dpi);
        st.font_bold = create_ui_font_bold(dpi);

        let pad = scale(14, dpi);
        let cw = scale(400, dpi);
        let lbl = CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide(&st.prompt_text).as_ptr(),
            WS_CHILD | WS_VISIBLE,
            pad,
            pad,
            cw,
            scale(36, dpi),
            hwnd,
            null_mut(),
            hinst,
            null(),
        );
        SendMessageW(lbl, WM_SETFONT, st.font as WPARAM, 1);

        st.hwnd_edit = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            wide("EDIT").as_ptr(),
            wide("").as_ptr(),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | ES_AUTOHSCROLL as u32
                | ES_CENTER as u32
                | ES_READONLY as u32,
            pad,
            scale(56, dpi),
            cw,
            scale(30, dpi),
            hwnd,
            ID_HK_EDIT as _,
            hinst,
            null(),
        );
        SendMessageW(st.hwnd_edit, WM_SETFONT, st.font_bold as WPARAM, 1);
        apply_control_theme(st.hwnd_edit, st.dark);
        SetWindowLongPtrW(st.hwnd_edit, GWLP_USERDATA, hwnd as isize);
        if let Ok(mut v) = HOTKEY_CAPTURE_EDITS.lock() {
            v.push(st.hwnd_edit as isize);
        }
        let orig = SetWindowLongPtrW(
            st.hwnd_edit,
            GWLP_WNDPROC,
            hotkey_edit_wnd_proc as *const () as isize,
        );
        if orig != 0 {
            let _ = ORIG_HK_EDIT_PROC.compare_exchange(
                0,
                orig,
                std::sync::atomic::Ordering::Release,
                std::sync::atomic::Ordering::Relaxed,
            );
        }

        let cy = scale(96, dpi);
        let chk_w = scale(74, dpi);
        let make_chk = |id: usize, title: &str, x: i32| -> HWND {
            let h = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide(title).as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX as u32,
                x,
                cy,
                chk_w,
                scale(22, dpi),
                hwnd,
                id as _,
                hinst,
                null(),
            );
            SendMessageW(h, WM_SETFONT, st.font as WPARAM, 1);
            apply_control_theme(h, st.dark);
            h
        };
        st.hwnd_ctrl = make_chk(ID_HK_CTRL, "Ctrl", pad);
        st.hwnd_alt = make_chk(ID_HK_ALT, "Alt", pad + chk_w + scale(10, dpi));
        st.hwnd_shift = make_chk(ID_HK_SHIFT, "Shift", pad + (chk_w + scale(10, dpi)) * 2);
        st.hwnd_win = make_chk(ID_HK_WIN, "Win", pad + (chk_w + scale(10, dpi)) * 3);

        let by = scale(134, dpi);
        let bw = scale(88, dpi);
        let bh = scale(28, dpi);
        let make_btn = |id: usize, title: &str, x: i32, is_default: bool| -> HWND {
            let style = WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | if is_default {
                    BS_DEFPUSHBUTTON as u32
                } else {
                    BS_PUSHBUTTON as u32
                };
            let h = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide(title).as_ptr(),
                style,
                x,
                by,
                bw,
                bh,
                hwnd,
                id as _,
                hinst,
                null(),
            );
            SendMessageW(h, WM_SETFONT, st.font as WPARAM, 1);
            apply_control_theme(h, st.dark);
            h
        };
        let _ = make_btn(ID_HK_DISABLE, &st.btn_disable, pad, false);
        let _ = make_btn(ID_HK_DEFAULT, &st.btn_default, pad + bw + scale(8, dpi), false);
        let _ = make_btn(ID_HK_CANCEL, &st.btn_cancel, pad + cw - bw, false);
        let _ = make_btn(ID_HK_OK, &st.btn_ok, pad + cw - bw * 2 - scale(8, dpi), true);

        sync_hotkey_dlg_controls(st);
        SetFocus(st.hwnd_edit);
        return 0;
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HotkeyDlgState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_ERASEBKGND => {
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            FillRect(wparam as HDC, &rc, st.brush_bg);
            1
        }
        WM_CTLCOLORDLG => st.brush_bg as LRESULT,
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = wparam as HDC;
            SetTextColor(hdc, st.pal.edit_fg);
            SetBkColor(hdc, st.pal.win_bg);
            st.brush_bg as LRESULT
        }
        WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            SetTextColor(hdc, st.pal.edit_fg);
            SetBkColor(hdc, st.pal.edit_bg);
            st.brush_edit as LRESULT
        }
        WM_COMMAND => {
            let id = wparam & 0xFFFF;
            match id {
                ID_HK_CTRL | ID_HK_ALT | ID_HK_SHIFT | ID_HK_WIN => {
                    let c = SendMessageW(st.hwnd_ctrl, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                    let a = SendMessageW(st.hwnd_alt, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                    let s = SendMessageW(st.hwnd_shift, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                    let w = SendMessageW(st.hwnd_win, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                    let vk = st.chord.map_or(0x20, |k| k.vk);
                    st.chord = Some(KeyChord {
                        ctrl: c,
                        alt: a,
                        shift: s,
                        win: w,
                        vk,
                    });
                    sync_hotkey_dlg_controls(st);
                    SetFocus(st.hwnd_edit);
                }
                ID_HK_DISABLE => {
                    st.chord = None;
                    sync_hotkey_dlg_controls(st);
                    SetFocus(st.hwnd_edit);
                }
                ID_HK_DEFAULT => {
                    st.chord = KeyChord::parse("Alt+Shift+Space");
                    sync_hotkey_dlg_controls(st);
                    SetFocus(st.hwnd_edit);
                }
                ID_HK_OK => {
                    st.submitted = true;
                    let chosen = st
                        .chord
                        .map_or_else(|| String::from("none"), |c| c.format());
                    let boxed = Box::into_raw(Box::new(chosen)) as isize;
                    PostMessageW(st.owner, WM_HOTKEY_DIALOG_DONE, 1, boxed);
                    DestroyWindow(hwnd);
                }
                ID_HK_CANCEL => {
                    DestroyWindow(hwnd);
                }
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_NCDESTROY => {
            unregister_modeless_hwnd(hwnd);
            if !st.submitted {
                PostMessageW(st.owner, WM_HOTKEY_DIALOG_DONE, 0, 0);
            }
            if let Ok(mut v) = HOTKEY_CAPTURE_EDITS.lock() {
                v.retain(|&h| h != st.hwnd_edit as isize);
            }
            if !st.font.is_null() {
                DeleteObject(st.font);
            }
            if !st.font_bold.is_null() {
                DeleteObject(st.font_bold);
            }
            if !st.brush_bg.is_null() {
                DeleteObject(st.brush_bg);
            }
            if !st.brush_edit.is_null() {
                DeleteObject(st.brush_edit);
            }
            let _ = Box::from_raw(ptr);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn open_global_hotkey_window(parent: HWND, current: &str, dark: bool, i18n: &I18n) {
    if let Some(existing) = find_existing_dialog("hotkey") {
        unsafe {
            ShowWindow(existing, SW_SHOW);
            SetForegroundWindow(existing);
        }
        return;
    }

    let cls_name = wide("LighthingHotkeyDlg");
    let hinst = unsafe { GetModuleHandleW(null()) };
    REG_HOTKEY_CLS.call_once(|| unsafe {
        let icon = load_app_icon(hinst, 16);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(hotkey_dlg_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_WINDOW + 1) as _,
            lpszMenuName: null(),
            lpszClassName: cls_name.as_ptr(),
            hIconSm: icon,
        };
        RegisterClassExW(&wc);
    });

    let pal = ThemePalette::for_mode(dark, HighlightStyle::BoldSubtle);
    let state = Box::new(HotkeyDlgState {
        submitted: false,
        chord: KeyChord::parse(current),
        hwnd: null_mut(),
        owner: parent,
        hwnd_edit: null_mut(),
        hwnd_ctrl: null_mut(),
        hwnd_alt: null_mut(),
        hwnd_shift: null_mut(),
        hwnd_win: null_mut(),
        font: null_mut(),
        font_bold: null_mut(),
        pal,
        brush_bg: unsafe { CreateSolidBrush(pal.win_bg) },
        brush_edit: unsafe { CreateSolidBrush(pal.edit_bg) },
        prompt_text: i18n.t("dlg.hotkey.prompt").to_string(),
        btn_disable: i18n.t("dlg.hotkey.btn.clear").to_string(),
        btn_default: i18n.t("dlg.hotkey.btn.reset").to_string(),
        btn_ok: i18n.t("dlg.hotkey.btn.ok").to_string(),
        btn_cancel: i18n.t("dlg.hotkey.btn.cancel").to_string(),
        dark,
    });

    unsafe {
        let dpi = window_dpi(parent);
        let win_w = scale(446, dpi);
        let win_h = scale(214, dpi);
        let raw = Box::into_raw(state);
        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            wide(i18n.t("dlg.hotkey.title")).as_ptr(),
            WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
            0,
            0,
            win_w,
            win_h,
            parent,
            null_mut(),
            hinst,
            raw as *const _,
        );
        if hwnd.is_null() {
            let boxed = Box::from_raw(raw);
            if !boxed.brush_bg.is_null() {
                DeleteObject(boxed.brush_bg);
            }
            if !boxed.brush_edit.is_null() {
                DeleteObject(boxed.brush_edit);
            }
            return;
        }
        register_modeless_hwnd("hotkey", hwnd);
        center_on_parent(hwnd, parent, win_w, win_h);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        InvalidateRect(hwnd, null(), 1);
    }
}

// =========================================================================
// 5. Modeless Explorer-Style F2 Rename Window
// =========================================================================

struct RenameWndState {
    hwnd: HWND,
    owner: HWND,
    hwnd_edit: HWND,
    hwnd_ok: HWND,
    hwnd_cancel: HWND,
    font: HFONT,
    pal: ThemePalette,
    brush_bg: HBRUSH,
    brush_edit: HBRUSH,
    old_path: String,
    init_name: String,
    is_dir: bool,
    prompt_text: String,
    ok_label: String,
    cancel_label: String,
    dark: bool,
}

unsafe extern "system" fn rename_edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_KEYDOWN && wparam as u16 == VK_RETURN {
        let dlg = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as HWND;
        if !dlg.is_null() {
            SendMessageW(dlg, WM_COMMAND, ID_REN_OK, 0);
        }
        return 0;
    }
    let orig_ptr = ORIG_REN_EDIT_PROC.load(std::sync::atomic::Ordering::Acquire);
    if orig_ptr != 0 {
        let orig = std::mem::transmute::<isize, WNDPROC>(orig_ptr);
        CallWindowProcW(orig, hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

unsafe extern "system" fn rename_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        let st_ptr = cs.lpCreateParams as *mut RenameWndState;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);
        let st = &mut *st_ptr;
        st.hwnd = hwnd;

        let dpi = window_dpi(hwnd);
        let hinst = cs.hInstance;
        st.font = create_ui_font(dpi);
        apply_window_dark_mode(hwnd, st.dark);

        let pad = scale(14, dpi);
        let cw = scale(420, dpi);
        let lbl = CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide(&st.prompt_text).as_ptr(),
            WS_CHILD | WS_VISIBLE,
            pad,
            pad,
            cw,
            scale(20, dpi),
            hwnd,
            null_mut(),
            hinst,
            null(),
        );
        SendMessageW(lbl, WM_SETFONT, st.font as WPARAM, 1);

        st.hwnd_edit = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            wide("EDIT").as_ptr(),
            wide(&st.init_name).as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            pad,
            scale(38, dpi),
            cw,
            scale(28, dpi),
            hwnd,
            ID_REN_EDIT as _,
            hinst,
            null(),
        );
        SendMessageW(st.hwnd_edit, WM_SETFONT, st.font as WPARAM, 1);
        apply_control_theme(st.hwnd_edit, st.dark);
        SetWindowLongPtrW(st.hwnd_edit, GWLP_USERDATA, hwnd as isize);
        let orig = SetWindowLongPtrW(
            st.hwnd_edit,
            GWLP_WNDPROC,
            rename_edit_subclass_proc as *const () as isize,
        );
        if orig != 0 {
            let _ = ORIG_REN_EDIT_PROC.compare_exchange(
                0,
                orig,
                std::sync::atomic::Ordering::Release,
                std::sync::atomic::Ordering::Relaxed,
            );
        }

        let by = scale(78, dpi);
        let bw = scale(90, dpi);
        let bh = scale(28, dpi);
        st.hwnd_ok = CreateWindowExW(
            0,
            wide("BUTTON").as_ptr(),
            wide(&st.ok_label).as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            pad + cw - bw * 2 - scale(10, dpi),
            by,
            bw,
            bh,
            hwnd,
            ID_REN_OK as _,
            hinst,
            null(),
        );
        SendMessageW(st.hwnd_ok, WM_SETFONT, st.font as WPARAM, 1);
        apply_control_theme(st.hwnd_ok, st.dark);

        st.hwnd_cancel = CreateWindowExW(
            0,
            wide("BUTTON").as_ptr(),
            wide(&st.cancel_label).as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
            pad + cw - bw,
            by,
            bw,
            bh,
            hwnd,
            ID_REN_CANCEL as _,
            hinst,
            null(),
        );
        SendMessageW(st.hwnd_cancel, WM_SETFONT, st.font as WPARAM, 1);
        apply_control_theme(st.hwnd_cancel, st.dark);

        SetFocus(st.hwnd_edit);
        // Explorer convention: for files with an extension, pre-select stem only; for dirs, select all.
        let sel_end = if !st.is_dir {
            if let Some(dot) = st.init_name.rfind('.') {
                if dot > 0 {
                    st.init_name[..dot].encode_utf16().count() as isize
                } else {
                    -1
                }
            } else {
                -1
            }
        } else {
            -1
        };
        SendMessageW(st.hwnd_edit, EM_SETSEL, 0, sel_end);
        return 0;
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RenameWndState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_ERASEBKGND => {
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            FillRect(wparam as HDC, &rc, st.brush_bg);
            1
        }
        WM_CTLCOLORDLG => st.brush_bg as LRESULT,
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = wparam as HDC;
            SetTextColor(hdc, st.pal.edit_fg);
            SetBkColor(hdc, st.pal.win_bg);
            st.brush_bg as LRESULT
        }
        WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            SetTextColor(hdc, st.pal.edit_fg);
            SetBkColor(hdc, st.pal.edit_bg);
            st.brush_edit as LRESULT
        }
        WM_COMMAND => {
            let id = wparam & 0xFFFF;
            if id == ID_REN_OK {
                let new_name = edit_text(st.hwnd_edit);
                let payload = Box::into_raw(Box::new(RenameApplyPayload {
                    old_path: st.old_path.clone(),
                    new_name,
                    is_dir: st.is_dir,
                })) as isize;
                PostMessageW(st.owner, WM_RENAME_APPLY, 1, payload);
                DestroyWindow(hwnd);
            } else if id == ID_REN_CANCEL {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_NCDESTROY => {
            unregister_modeless_hwnd(hwnd);
            if !st.font.is_null() {
                DeleteObject(st.font);
            }
            if !st.brush_bg.is_null() {
                DeleteObject(st.brush_bg);
            }
            if !st.brush_edit.is_null() {
                DeleteObject(st.brush_edit);
            }
            let _ = Box::from_raw(ptr);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn open_rename_window(
    parent: HWND,
    full_path: &str,
    name: &str,
    is_dir: bool,
    dark: bool,
    i18n: &I18n,
) {
    if let Some(existing) = find_existing_dialog("rename") {
        unsafe {
            DestroyWindow(existing);
        }
    }
    let cls_name = wide("LighthingRenameDlg");
    let hinst = unsafe { GetModuleHandleW(null()) };
    REG_RENAME_CLS.call_once(|| unsafe {
        let icon = load_app_icon(hinst, 16);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(rename_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_WINDOW + 1) as _,
            lpszMenuName: null(),
            lpszClassName: cls_name.as_ptr(),
            hIconSm: icon,
        };
        RegisterClassExW(&wc);
    });

    let pal = ThemePalette::for_mode(dark, HighlightStyle::BoldSubtle);
    let state = Box::new(RenameWndState {
        hwnd: null_mut(),
        owner: parent,
        hwnd_edit: null_mut(),
        hwnd_ok: null_mut(),
        hwnd_cancel: null_mut(),
        font: null_mut(),
        pal,
        brush_bg: unsafe { CreateSolidBrush(pal.win_bg) },
        brush_edit: unsafe { CreateSolidBrush(pal.edit_bg) },
        old_path: full_path.to_string(),
        init_name: name.to_string(),
        is_dir,
        prompt_text: i18n.t("dlg.rename.prompt").to_string(),
        ok_label: i18n.t("dlg.btn.ok").to_string(),
        cancel_label: i18n.t("dlg.hotkey.btn.cancel").to_string(),
        dark,
    });

    unsafe {
        let dpi = window_dpi(parent);
        let win_w = scale(466, dpi);
        let win_h = scale(160, dpi);
        let raw = Box::into_raw(state);
        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            wide(i18n.t("dlg.rename.title")).as_ptr(),
            WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
            0,
            0,
            win_w,
            win_h,
            parent,
            null_mut(),
            hinst,
            raw as *const _,
        );
        if hwnd.is_null() {
            let boxed = Box::from_raw(raw);
            if !boxed.brush_bg.is_null() {
                DeleteObject(boxed.brush_bg);
            }
            if !boxed.brush_edit.is_null() {
                DeleteObject(boxed.brush_edit);
            }
            return;
        }
        register_modeless_hwnd("rename", hwnd);
        center_on_parent(hwnd, parent, win_w, win_h);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        InvalidateRect(hwnd, null(), 1);
    }
}

// =========================================================================
// 6. Pure Lock-Free Index Stats Formatter
// =========================================================================

#[allow(clippy::too_many_arguments)]
pub fn format_index_info_body(
    engine: &HybridEngine,
    overlay: &DeltaSnapshot,
    sync_snap: Option<&SyncSnapshot>,
    wal_frames: u64,
    wal_bytes: u64,
    has_bak: bool,
    recovered_from_bak: bool,
    index_path: &Path,
    cfg: &AppConfig,
    i18n: &I18n,
) -> String {
    let h = engine.header();
    let mem = ProcessMem::current();
    let py_status = match engine.pinyin_indexed_entries() {
        Some(cnt) => i18n.tf(
            "dlg.index_info.py_active",
            &[
                ("count", &cnt.to_string()),
                (
                    "mib",
                    &format!("{:.2}", engine.pinyin_memory_bytes() as f64 / 1048576.0),
                ),
            ],
        ),
        None => i18n.t("dlg.index_info.py_lazy").to_string(),
    };
    let ratio = h.raw_names_bytes() as f64 / h.names_blob_len().max(1) as f64;
    let crc_ok = if HybridEngine::validate_file(index_path).is_ok() {
        "OK"
    } else {
        "LEGACY/WARN"
    };
    let bak_ok = if has_bak { "OK" } else { "None" };
    let recovered = if recovered_from_bak {
        " (recovered from .bak)"
    } else {
        ""
    };
    let phase_str = match sync_snap.map_or(
        if cfg.auto_refresh {
            SyncPhase::Live
        } else {
            SyncPhase::Off
        },
        |s| s.phase,
    ) {
        SyncPhase::Live => "Live",
        SyncPhase::BurstCooldown => "Burst Cooldown",
        SyncPhase::Throttled => "Throttled",
        SyncPhase::DiskBusyDefer => "Deferred",
        SyncPhase::Compacting => "Compacting",
        SyncPhase::Rebuilding => "Rebuilding",
        SyncPhase::Paused => "Paused",
        SyncPhase::Off => "Off",
    };
    let backend_str = sync_snap.map_or("ReadDirectoryChangesW", |s| s.backend.as_str());
    let roots_str = sync_snap
        .map(|s| {
            s.watched_roots
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| String::from("-"));

    i18n.tf(
        "dlg.index_info.body",
        &[
            ("path", &index_path.display().to_string()),
            ("file_mib", &format!("{:.2}", engine.file_len() as f64 / 1048576.0)),
            ("crc_ok", crc_ok),
            ("bak_ok", bak_ok),
            ("recovered", recovered),
            ("mode", engine.mode().label()),
            ("entries", &h.num_entries().to_string()),
            ("dirs", &h.num_dirs().to_string()),
            ("ov_add", &overlay.live_added_count().to_string()),
            ("ov_del", &overlay.deleted_count().to_string()),
            ("blocks", &h.num_blocks().to_string()),
            ("exts", &h.num_exts().to_string()),
            ("trigrams", &h.num_trigrams().to_string()),
            ("raw_mib", &format!("{:.2}", h.raw_names_bytes() as f64 / 1048576.0)),
            ("comp_mib", &format!("{:.2}", h.names_blob_len() as f64 / 1048576.0)),
            ("ratio", &format!("{ratio:.2}")),
            ("pinyin", &py_status),
            ("priv_mib", &format!("{:.2}", mem.private_mib())),
            ("ws_mib", &format!("{:.2}", mem.working_set_mib())),
            ("sync_phase", phase_str),
            ("sync_backend", backend_str),
            ("watched_roots", &roots_str),
            ("events", &sync_snap.map_or(0, |s| s.events_processed).to_string()),
            ("coalesced", &sync_snap.map_or(0, |s| s.coalesced_saved).to_string()),
            ("ops_sec", &sync_snap.map_or(0, |s| s.ops_per_sec).to_string()),
            ("mod_ops", &sync_snap.map_or(0, |s| s.modify_ops_per_sec).to_string()),
            ("cpu_pct", &sync_snap.map_or(0, |s| s.cpu_pct).to_string()),
            ("wal_frames", &wal_frames.to_string()),
            ("wal_kb", &format!("{:.1}", wal_bytes as f64 / 1024.0)),
            ("burst_on", if cfg.sync_throttle.enable_burst_cooldown { "ON" } else { "OFF" }),
            ("burst_ops", &cfg.sync_throttle.burst_ops_per_sec_threshold.to_string()),
            ("burst_sec", &cfg.sync_throttle.burst_settle_secs.to_string()),
            ("burst_max", &cfg.sync_throttle.burst_max_wait_secs.to_string()),
            ("track_sz", if cfg.sync_throttle.track_size_updates { "ON" } else { "OFF" }),
            ("mod_ms", &cfg.sync_throttle.modify_debounce_ms.to_string()),
            ("coal_on", if cfg.sync_throttle.enable_frn_coalescing { "ON" } else { "OFF" }),
            ("excl_on", if cfg.exclude.enable_exclude { "ON" } else { "OFF" }),
            ("excl_files", &cfg.exclude.exclude_files),
        ],
    )
}
