use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::Instant;

use lighthing_core::{DeltaSnapshot, HybridEngine, ProcessMem};
use lighthing_ntfs::{SyncPhase, SyncSnapshot, UsnCursorStore};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect,
    RestoreDC, SaveDC, SelectObject, SetBkColor, SetBkMode, SetTextColor, DT_CENTER, DT_LEFT,
    DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HBRUSH, HDC, HFONT, PAINTSTRUCT, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Controls::{
    SetScrollInfo, DRAWITEMSTRUCT, HDF_CENTER, HDF_RIGHT, HDI_FORMAT, HDI_TEXT, HDITEMW,
    HDM_GETITEMW, LVCF_FMT, LVCF_TEXT, LVCF_WIDTH, LVCFMT_LEFT, LVCFMT_RIGHT, LVCOLUMNW, LVIF_TEXT,
    LVITEMW, LVM_DELETEALLITEMS, LVM_INSERTCOLUMNW, LVM_INSERTITEMW, LVM_SETEXTENDEDLISTVIEWSTYLE,
    LVM_SETITEMTEXTW, LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT, LVS_REPORT, LVS_SHOWSELALWAYS,
    NMCUSTOMDRAW, NMHDR, NMLVCUSTOMDRAW, WC_LISTVIEWW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, GetKeyState, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_BACK, VK_CONTROL, VK_DELETE, VK_ESCAPE, VK_MENU, VK_RETURN, VK_SHIFT,
};
use windows_sys::Win32::UI::Shell::{
    DefSubclassProc, GetWindowSubclass, RemoveWindowSubclass, SetWindowSubclass,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, GetAncestor, GetClassNameW,
    GetClientRect, GetParent, GetScrollInfo, GetWindowLongPtrW, GetWindowLongW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, IsDialogMessageW, IsWindow, KillTimer, LoadCursorW,
    MoveWindow, PostMessageW, RegisterClassExW, SendMessageW, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, BS_AUTOCHECKBOX,
    BS_DEFPUSHBUTTON, BS_OWNERDRAW, BS_PUSHBUTTON, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW,
    EN_CHANGE, ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE, ES_NUMBER, ES_READONLY, GA_ROOT,
    GWLP_USERDATA, GWL_STYLE, HICON, IDC_ARROW, MSG, SB_BOTTOM, SB_LINEDOWN, SB_LINEUP,
    SB_PAGEDOWN, SB_PAGEUP, SB_THUMBPOSITION, SB_THUMBTRACK, SB_TOP, SB_VERT, SCROLLINFO, SIF_ALL,
    SIF_PAGE, SIF_POS, SIF_RANGE, SWP_NOSIZE, SWP_NOZORDER, SW_SHOW, WM_APP, WM_CHAR, WM_CLOSE,
    WM_COMMAND, WM_CREATE, WM_DRAWITEM, WM_ERASEBKGND, WM_KEYDOWN, WM_KILLFOCUS, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NOTIFY, WM_PAINT, WM_SETFONT, WM_SETFOCUS, WM_SIZE, WM_TIMER, WM_VSCROLL,
    WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_EX_CLIENTEDGE,
    WS_OVERLAPPEDWINDOW, WS_SYSMENU, WS_TABSTOP, WS_THICKFRAME, WS_VISIBLE, WS_VSCROLL,
};

use crate::config::{AppConfig, HighlightStyle};
use crate::history::{RunHistory, RunRecord};
use crate::i18n::I18n;
use crate::shell::{
    build_wsl_delete_command_preview, copy_text_to_clipboard, open_folder, open_in_explorer,
    open_item, DeleteImpactScan,
};
use crate::theme::{
    apply_control_theme, apply_listview_theme, apply_window_dark_mode, create_dialog_title_font,
    create_micro_font_bold, create_mono_font, create_ui_font, create_ui_font_bold,
    create_ui_font_sized, load_app_icon, rgb, scale, wide, window_dpi, ThemePalette,
};
use crate::ui_draw::{
    draw_card_canvas, draw_card_footer, draw_card_hero, draw_confirm_dialog_chrome,
    draw_progress_dialog_chrome, draw_styled_button, measure_card_canvas_height, CardBadgeTone,
    CardIconKind, CardSection, ConfirmChromeSpec, HBarRow, KpiTile, StackedBar, StackedSegment,
    StyledButtonKind,
};

pub const WM_RUN_HISTORY_CHANGED: u32 = WM_APP + 5;
pub const WM_CONFIRM_SCAN_REBUILD: u32 = WM_APP + 7;
pub const WM_CONFIRM_WSL_DELETE: u32 = WM_APP + 8;
pub const WM_RENAME_APPLY: u32 = WM_APP + 10;
pub const WM_SET_RUN_COUNT: u32 = WM_APP + 22;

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
const EM_GETSEL: u32 = 0x00B0;
const EM_SETSEL: u32 = 0x00B1;
const EM_REPLACESEL: u32 = 0x00C2;
const BM_GETCHECK: u32 = 0x00F0;
const BST_CHECKED: WPARAM = 1;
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
pub(crate) const DM_GETDEFID: u32 = 0x0400;
const DC_HASDEFID: usize = 0x534B;
const IDOK_CMD: usize = 1;
const IDCANCEL_CMD: usize = 2;

#[inline]
pub(crate) const fn def_id_result(btn_id: usize) -> LRESULT {
    ((DC_HASDEFID << 16) | (btn_id & 0xFFFF)) as LRESULT
}

const ID_INFO_EDIT: usize = 101;
const ID_INFO_OK: usize = 102;

const ID_CARD_OK: usize = 120;
const ID_CARD_ACTION_BASE: usize = 121;
const TIMER_CARD_COPIED: usize = 11;
static REG_CARD_CLS: Once = Once::new();
static REG_CARD_CANVAS_CLS: Once = Once::new();

const ID_DLG_EDIT: usize = 201;
const ID_DLG_LIST: usize = 202;
const ID_BTN_OPEN: usize = 203;
const ID_BTN_PATH: usize = 204;
const ID_BTN_REMOVE: usize = 205;
const ID_BTN_CLEAR: usize = 206;
const ID_BTN_CLOSE: usize = 207;
const ID_BTN_IMPORT: usize = 208;

const ID_CONF_YES: usize = 401;
const ID_CONF_NO: usize = 402;
const ID_CONF_RECURSIVE: usize = 403;
const ID_CONF_TARGETS_EDIT: usize = 404;
const ID_CONF_CMD_EDIT: usize = 405;

const ID_REN_EDIT: usize = 501;
const ID_REN_OK: usize = 502;
const ID_REN_CANCEL: usize = 503;

const ID_RC_EDIT: usize = 521;
const ID_RC_OK: usize = 522;
const ID_RC_CANCEL: usize = 523;

const ID_PROG_CANCEL: usize = 601;
const TIMER_PROG_ANIM: usize = 1;
const WM_PROG_UPDATE: u32 = WM_APP + 61;
const WM_DIALOG_REPAINT: u32 = WM_APP + 62;

static REG_INFO_CLS: Once = Once::new();
static REG_CONFIRM_CLS: Once = Once::new();
static REG_PROGRESS_CLS: Once = Once::new();
static REG_HISTORY_CLS: Once = Once::new();
static REG_RENAME_CLS: Once = Once::new();
static REG_RUN_COUNT_CLS: Once = Once::new();

const SUBCLASS_HOVER_BTN: usize = 101;
const SUBCLASS_HIST_LIST: usize = 102;
const SUBCLASS_RENAME_EDIT: usize = 103;

pub(crate) unsafe fn clone_window_rc<T>(hwnd: HWND) -> Option<Rc<T>> {
    if hwnd.is_null() {
        return None;
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const T;
    if ptr.is_null() {
        return None;
    }
    Rc::increment_strong_count(ptr);
    Some(Rc::from_raw(ptr))
}

pub(crate) unsafe fn take_window_rc<T>(hwnd: HWND) -> Option<Rc<T>> {
    if hwnd.is_null() {
        return None;
    }
    let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *const T;
    if ptr.is_null() {
        None
    } else {
        Some(Rc::from_raw(ptr))
    }
}

static OPEN_DIALOGS: Mutex<Option<HashMap<String, isize>>> = Mutex::new(None);
static HOTKEY_CAPTURE_EDITS: Mutex<Vec<isize>> = Mutex::new(Vec::new());

pub(crate) fn register_modeless_hwnd(key: &str, hwnd: HWND) {
    let mut g = OPEN_DIALOGS.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    map.insert(key.to_string(), hwnd as isize);
}

pub(crate) fn unregister_modeless_hwnd(hwnd: HWND) {
    let val = hwnd as isize;
    let mut g = OPEN_DIALOGS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = g.as_mut() {
        map.retain(|_, v| *v != val);
    }
}

pub(crate) fn find_existing_dialog(key: &str) -> Option<HWND> {
    let h_raw = {
        let g = OPEN_DIALOGS.lock().unwrap_or_else(|e| e.into_inner());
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

pub(crate) fn register_hotkey_capture_edit(hwnd: HWND) {
    let mut v = HOTKEY_CAPTURE_EDITS.lock().unwrap_or_else(|e| e.into_inner());
    v.push(hwnd as isize);
}

pub(crate) fn unregister_hotkey_capture_edit(hwnd: HWND) {
    let mut v = HOTKEY_CAPTURE_EDITS.lock().unwrap_or_else(|e| e.into_inner());
    v.retain(|&h| h != hwnd as isize);
}

pub fn close_all_open_dialogs() {
    let hwnds: Vec<HWND> = {
        let mut g = OPEN_DIALOGS.lock().unwrap_or_else(|e| e.into_inner());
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditCharClass {
    Space,
    Word,
    Punct,
}

#[inline]
fn classify_edit_char(c: char) -> EditCharClass {
    if c.is_whitespace() {
        EditCharClass::Space
    } else if c.is_alphanumeric() || c == '_' {
        EditCharClass::Word
    } else {
        EditCharClass::Punct
    }
}

fn char_utf16_spans(text: &str) -> Vec<(usize, usize, char)> {
    let mut spans = Vec::new();
    let mut off = 0usize;
    for ch in text.chars() {
        let len = ch.len_utf16();
        spans.push((off, off + len, ch));
        off += len;
    }
    spans
}

/// Returns the UTF-16 code-unit offset to select back to for `Ctrl+Backspace`.
pub(crate) fn prev_word_delete_start_utf16(text: &str, caret_u16: usize) -> usize {
    let spans = char_utf16_spans(text);
    if spans.is_empty() || caret_u16 == 0 {
        return 0;
    }
    let mut idx = spans.partition_point(|&(start, _, _)| start < caret_u16);
    if idx == 0 {
        return 0;
    }
    // If caret landed inside a surrogate pair, start before that char
    if spans[idx - 1].1 > caret_u16 {
        idx -= 1;
        if idx == 0 {
            return 0;
        }
    }
    while idx > 0 && classify_edit_char(spans[idx - 1].2) == EditCharClass::Space {
        idx -= 1;
    }
    if idx == 0 {
        return 0;
    }
    let target_cls = classify_edit_char(spans[idx - 1].2);
    while idx > 0 && classify_edit_char(spans[idx - 1].2) == target_cls {
        idx -= 1;
    }
    spans[idx].0
}

/// Returns the UTF-16 code-unit offset to select forward to for `Ctrl+Delete`.
pub(crate) fn next_word_delete_end_utf16(text: &str, caret_u16: usize) -> usize {
    let spans = char_utf16_spans(text);
    let total_u16 = spans.last().map_or(0, |&(_, end, _)| end);
    if spans.is_empty() || caret_u16 >= total_u16 {
        return total_u16;
    }
    let mut idx = spans.partition_point(|&(_, end, _)| end <= caret_u16);
    if idx >= spans.len() {
        return total_u16;
    }
    let first_cls = classify_edit_char(spans[idx].2);
    while idx < spans.len() && classify_edit_char(spans[idx].2) == first_cls {
        idx += 1;
    }
    if first_cls != EditCharClass::Space {
        while idx < spans.len() && classify_edit_char(spans[idx].2) == EditCharClass::Space {
            idx += 1;
        }
    }
    if idx >= spans.len() {
        total_u16
    } else {
        spans[idx].0
    }
}

pub(crate) unsafe fn is_editable_edit_control(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let mut cls = [0u16; 32];
    let n = GetClassNameW(hwnd, cls.as_mut_ptr(), cls.len() as i32);
    if n <= 0 {
        return false;
    }
    let name = String::from_utf16_lossy(&cls[..n as usize]);
    if !name.eq_ignore_ascii_case("Edit") {
        return false;
    }
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    (style & ES_READONLY as u32) == 0
}

/// Deletes the previous (`backward = true`) or next (`backward = false`) word in a
/// standard Win32 `EDIT` control while keeping `Ctrl+Z` undo history and `EN_CHANGE` intact.
pub(crate) unsafe fn edit_delete_word(hwnd: HWND, backward: bool) -> bool {
    if !is_editable_edit_control(hwnd) {
        return false;
    }
    let mut sel_start: u32 = 0;
    let mut sel_end: u32 = 0;
    SendMessageW(
        hwnd,
        EM_GETSEL,
        &mut sel_start as *mut u32 as WPARAM,
        &mut sel_end as *mut u32 as LPARAM,
    );
    if sel_start != sel_end {
        SendMessageW(hwnd, EM_REPLACESEL, 1, wide("").as_ptr() as LPARAM);
        return true;
    }
    let text = edit_text(hwnd);
    if backward {
        let new_start = prev_word_delete_start_utf16(&text, sel_start as usize);
        if new_start < sel_start as usize {
            SendMessageW(hwnd, EM_SETSEL, new_start as WPARAM, sel_start as LPARAM);
            SendMessageW(hwnd, EM_REPLACESEL, 1, wide("").as_ptr() as LPARAM);
        }
    } else {
        let new_end = next_word_delete_end_utf16(&text, sel_end as usize);
        if new_end > sel_end as usize {
            SendMessageW(hwnd, EM_SETSEL, sel_end as WPARAM, new_end as LPARAM);
            SendMessageW(hwnd, EM_REPLACESEL, 1, wide("").as_ptr() as LPARAM);
        }
    }
    true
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
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|m| m.values().any(|&v| v == root_id));
    if !is_modeless {
        return false;
    }

    let root_hwnd = root_id as HWND;
    let is_hk_edit = HOTKEY_CAPTURE_EDITS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&(msg.hwnd as isize));
    if is_hk_edit {
        // Hotkey capture edit inspects raw WM_KEYDOWN/WM_SYSKEYDOWN in its own subclass.
        return false;
    }

    if msg.message == WM_KEYDOWN {
        let vk = msg.wParam as u16;
        let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) < 0 };
        let alt = unsafe { GetKeyState(VK_MENU as i32) < 0 };
        let shift = unsafe { GetKeyState(VK_SHIFT as i32) < 0 };
        if ctrl
            && !alt
            && !shift
            && (vk == VK_BACK || vk == VK_DELETE)
            && unsafe { edit_delete_word(msg.hwnd, vk == VK_BACK) }
        {
            return true;
        }
        if vk == VK_ESCAPE {
            unsafe {
                PostMessageW(root_hwnd, WM_CLOSE, 0, 0);
            }
            return true;
        }
    }

    unsafe { IsDialogMessageW(root_hwnd, msg) != 0 }
}

pub(crate) fn center_on_parent(hwnd: HWND, parent: HWND, w: i32, h: i32) {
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

pub(crate) fn edit_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let clamped = (len as usize).min(1024 * 1024);
        let mut buf = vec![0u16; clamped + 1];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if got <= 0 {
            return String::new();
        }
        let take = (got as usize).min(buf.len() - 1);
        String::from_utf16_lossy(&buf[..take])
    }
}

fn format_ts(sec: u64) -> String {
    if sec == 0 {
        return String::new();
    }
    let sec_i64 = i64::try_from(sec).unwrap_or(i64::MAX);
    let local = sec_i64.saturating_add(8 * 3600);
    let days = local.div_euclid(86400);
    let rem = local.rem_euclid(86400);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let z = days.saturating_add(719468);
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

impl Drop for InfoWndState {
    fn drop(&mut self) {
        unsafe {
            for h in [self.font, self.brush_bg, self.brush_edit] {
                if !h.is_null() {
                    DeleteObject(h);
                }
            }
        }
    }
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
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if msg == WM_CREATE {
            let cs = &*(lparam as *const CREATESTRUCTW);
            let slot = cs.lpCreateParams as *mut Option<Rc<RefCell<InfoWndState>>>;
            let Some(rc) = (!slot.is_null()).then(|| (*slot).take()).flatten() else {
                return -1;
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(Rc::clone(&rc)) as isize);
            let (hwnd_edit, hwnd_ok, font, dark, crlf, needs_scroll, ok_label) = {
                let mut st = rc.borrow_mut();
                st.hwnd = hwnd;
                let dpi = window_dpi(hwnd);
                st.font = create_ui_font(dpi);
                (
                    null_mut::<std::ffi::c_void>() as HWND,
                    null_mut::<std::ffi::c_void>() as HWND,
                    st.font,
                    st.dark,
                    normalize_crlf(&st.body_text),
                    st.body_text.lines().count() > 10,
                    st.ok_label.clone(),
                )
            };
            let _ = (hwnd_edit, hwnd_ok);

            apply_window_dark_mode(hwnd, dark);
            let hinst = cs.hInstance;
            let edit_style = WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | if needs_scroll { WS_VSCROLL | ES_AUTOVSCROLL as u32 } else { 0 }
                | ES_MULTILINE as u32
                | ES_READONLY as u32;
            let h_edit = CreateWindowExW(
                0,
                wide("EDIT").as_ptr(),
                wide(&crlf).as_ptr(),
                edit_style,
                0,
                0,
                100,
                100,
                hwnd,
                ID_INFO_EDIT as _,
                hinst,
                null(),
            );
            SendMessageW(h_edit, WM_SETFONT, font as WPARAM, 1);
            apply_control_theme(h_edit, dark);

            let h_ok = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide(&ok_label).as_ptr(),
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
            SendMessageW(h_ok, WM_SETFONT, font as WPARAM, 1);
            apply_control_theme(h_ok, dark);

            if let Ok(mut st) = rc.try_borrow_mut() {
                st.hwnd_edit = h_edit;
                st.hwnd_ok = h_ok;
                layout_info_wnd(&st);
            }
            SetFocus(h_ok);
            return 0;
        }

        let Some(rc) = clone_window_rc::<RefCell<InfoWndState>>(hwnd) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };

        match msg {
            WM_SIZE => {
                if let Ok(st) = rc.try_borrow() {
                    layout_info_wnd(&st);
                }
                0
            }
            WM_ERASEBKGND => {
                if let Ok(st) = rc.try_borrow() {
                    let mut rc_client: RECT = std::mem::zeroed();
                    GetClientRect(hwnd, &mut rc_client);
                    FillRect(wparam as HDC, &rc_client, st.brush_bg);
                    return 1;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLORDLG => {
                if let Ok(st) = rc.try_borrow() {
                    return st.brush_bg as LRESULT;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORBTN => {
                if let Ok(st) = rc.try_borrow() {
                    let hdc = wparam as HDC;
                    SetTextColor(hdc, st.pal.edit_fg);
                    SetBkColor(hdc, st.pal.win_bg);
                    return st.brush_bg as LRESULT;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            DM_GETDEFID => def_id_result(ID_INFO_OK),
            WM_COMMAND => {
                let id = wparam & 0xFFFF;
                if matches!(id, ID_INFO_OK | IDOK_CMD | IDCANCEL_CMD) {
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
                drop(rc);
                drop(take_window_rc::<RefCell<InfoWndState>>(hwnd));
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }))
    .unwrap_or(0)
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
            let hwnd_edit = clone_window_rc::<RefCell<InfoWndState>>(existing).and_then(|rc| {
                let mut st = rc.try_borrow_mut().ok()?;
                st.body_text = body.to_string();
                Some(st.hwnd_edit)
            });
            if let Some(h_ed) = hwnd_edit {
                if !h_ed.is_null() {
                    SetWindowTextW(h_ed, wide(&normalize_crlf(body)).as_ptr());
                }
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

        let mut init_state = Some(Rc::new(RefCell::new(InfoWndState {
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
        })));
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
            (&mut init_state as *mut Option<Rc<RefCell<InfoWndState>>>) as *const _,
        );
        if hwnd.is_null() {
            drop(init_state);
            return;
        }
        register_modeless_hwnd(singleton_key, hwnd);
        center_on_parent(hwnd, parent, w, h);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        InvalidateRect(hwnd, null(), 1);
    }
}

#[inline]
fn bi<'a>(i18n: &I18n, zh: &'a str, en: &'a str) -> &'a str {
    if i18n.lang_code().starts_with("zh") {
        zh
    } else {
        en
    }
}

fn fmt_count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().enumerate() {
        if idx > 0 && (s.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn fmt_mib(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MiB", bytes as f64 / 1048576.0)
    }
}

fn fmt_mib_val(mib: f64) -> String {
    if mib < 1.0 && mib > 0.0 {
        format!("{:.0} KiB", mib * 1024.0)
    } else {
        format!("{mib:.2} MiB")
    }
}

#[derive(Clone)]
enum CardFooterAction {
    OpenUrl(String),
    OpenFolder(PathBuf),
    OpenFile(PathBuf),
    CopyText(String),
}

struct CardButtonSpec {
    label: String,
    action: CardFooterAction,
}

struct CardPageSpec {
    title: String,
    hero_title: String,
    hero_subtitle: String,
    hero_badges: Vec<(String, CardBadgeTone)>,
    sections: Vec<CardSection>,
    footer_buttons: Vec<CardButtonSpec>,
    ok_label: String,
    copied_label: String,
    default_w: i32,
    default_h: i32,
}

struct CardWndState {
    hwnd: HWND,
    hwnd_canvas: HWND,
    hwnd_ok: HWND,
    action_hwnds: Vec<HWND>,
    app_icon: HICON,
    font_title: HFONT,
    font_body: HFONT,
    font_bold: HFONT,
    font_micro: HFONT,
    font_kpi: HFONT,
    font_mono: HFONT,
    brush_bg: HBRUSH,
    brush_surface: HBRUSH,
    dark: bool,
    scroll_y: i32,
    content_h: i32,
    copied_btn_idx: Option<usize>,
    spec: CardPageSpec,
}

impl Drop for CardWndState {
    fn drop(&mut self) {
        unsafe {
            if !self.app_icon.is_null() {
                let _ = DestroyIcon(self.app_icon);
            }
            for f in [
                self.font_title,
                self.font_body,
                self.font_bold,
                self.font_micro,
                self.font_kpi,
                self.font_mono,
            ] {
                if !f.is_null() {
                    DeleteObject(f);
                }
            }
            for b in [self.brush_bg, self.brush_surface] {
                if !b.is_null() {
                    DeleteObject(b);
                }
            }
        }
    }
}

fn card_hero_and_footer_h(dpi: u32) -> (i32, i32) {
    (scale(64, dpi), scale(48, dpi))
}

fn sync_card_scrollbar(st: &mut CardWndState, view_h: i32, dpi: u32) {
    st.content_h = measure_card_canvas_height(&st.spec.sections, dpi);
    let max_scroll = (st.content_h - view_h).max(0);
    st.scroll_y = st.scroll_y.clamp(0, max_scroll);
    unsafe {
        if st.hwnd_canvas.is_null() {
            return;
        }
        let mut si: SCROLLINFO = std::mem::zeroed();
        si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
        si.fMask = SIF_RANGE | SIF_PAGE | SIF_POS;
        si.nMin = 0;
        if max_scroll > 0 {
            si.nMax = (st.content_h - 1).max(0);
            si.nPage = view_h.max(1) as u32;
            si.nPos = st.scroll_y;
        } else {
            si.nMax = 0;
            si.nPage = 0;
            si.nPos = 0;
        }
        SetScrollInfo(st.hwnd_canvas, SB_VERT, &si, 1);
    }
}

fn layout_card_wnd(st: &mut CardWndState) {
    unsafe {
        let dpi = window_dpi(st.hwnd);
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(st.hwnd, &mut rc);
        let w = (rc.right - rc.left).max(scale(320, dpi));
        let h = (rc.bottom - rc.top).max(scale(220, dpi));
        let (hero_h, footer_h) = card_hero_and_footer_h(dpi);
        let view_h = (h - hero_h - footer_h).max(scale(60, dpi));

        if !st.hwnd_canvas.is_null() {
            MoveWindow(st.hwnd_canvas, 0, hero_h, w, view_h, 1);
            sync_card_scrollbar(st, view_h, dpi);
        }

        let pad = scale(14, dpi);
        let btn_h = scale(28, dpi);
        let fy = h - (footer_h + btn_h) / 2;
        let ok_w = scale(90, dpi);
        if !st.hwnd_ok.is_null() {
            MoveWindow(st.hwnd_ok, w - pad - ok_w, fy, ok_w, btn_h, 1);
        }

        let mut bx = pad;
        for (i, bh_wnd) in st.action_hwnds.iter().enumerate() {
            let Some(bspec) = st.spec.footer_buttons.get(i) else {
                continue;
            };
            let lbl = &bspec.label;
            let bw = scale((lbl.chars().count() as i32 * 8 + 26).clamp(96, 178), dpi);
            if bx + bw + scale(10, dpi) < w - pad - ok_w {
                ShowWindow(*bh_wnd, SW_SHOW);
                MoveWindow(*bh_wnd, bx, fy, bw, btn_h, 1);
                bx += bw + scale(8, dpi);
            } else {
                ShowWindow(*bh_wnd, 0);
            }
        }
    }
}

unsafe extern "system" fn card_canvas_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(rc) = clone_window_rc::<RefCell<CardWndState>>(GetParent(hwnd)) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        match msg {
            WM_ERASEBKGND => 1,
            WM_DIALOG_REPAINT => {
                InvalidateRect(hwnd, null(), 0);
                0
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                if let Ok(st) = rc.try_borrow() {
                    let mut cr: RECT = std::mem::zeroed();
                    GetClientRect(hwnd, &mut cr);
                    let dpi = window_dpi(st.hwnd);
                    draw_card_canvas(
                        hdc,
                        cr.right - cr.left,
                        cr.bottom - cr.top,
                        st.scroll_y,
                        dpi,
                        st.dark,
                        &st.spec.sections,
                        st.font_body,
                        st.font_bold,
                        st.font_micro,
                        st.font_kpi,
                        st.font_mono,
                    );
                } else {
                    PostMessageW(hwnd, WM_DIALOG_REPAINT, 0, 0);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_MOUSEWHEEL => {
                if let Ok(mut st) = rc.try_borrow_mut() {
                    let mut cr: RECT = std::mem::zeroed();
                    GetClientRect(hwnd, &mut cr);
                    let view_h = (cr.bottom - cr.top).max(1);
                    let max_scroll = (st.content_h - view_h).max(0);
                    if max_scroll > 0 {
                        let delta = (wparam >> 16) as i16 as i32;
                        let dpi = window_dpi(st.hwnd);
                        let step = scale(42, dpi);
                        let new_y = (st.scroll_y - (delta * step) / 120).clamp(0, max_scroll);
                        if new_y != st.scroll_y {
                            st.scroll_y = new_y;
                            sync_card_scrollbar(&mut st, view_h, dpi);
                            InvalidateRect(hwnd, null(), 0);
                        }
                    }
                }
                0
            }
            WM_VSCROLL => {
                if let Ok(mut st) = rc.try_borrow_mut() {
                    let mut si: SCROLLINFO = std::mem::zeroed();
                    si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
                    si.fMask = SIF_ALL;
                    GetScrollInfo(hwnd, SB_VERT, &mut si);
                    let max_scroll = (si.nMax - si.nPage as i32 + 1).max(0);
                    let dpi = window_dpi(st.hwnd);
                    let line = scale(26, dpi).max(16);
                    let mut new_y = st.scroll_y;
                    match (wparam & 0xFFFF) as i32 {
                        x if x == SB_TOP => new_y = 0,
                        x if x == SB_BOTTOM => new_y = max_scroll,
                        x if x == SB_LINEUP => new_y -= line,
                        x if x == SB_LINEDOWN => new_y += line,
                        x if x == SB_PAGEUP => new_y -= (si.nPage as i32).max(line),
                        x if x == SB_PAGEDOWN => new_y += (si.nPage as i32).max(line),
                        x if x == SB_THUMBTRACK || x == SB_THUMBPOSITION => new_y = si.nTrackPos,
                        _ => {}
                    }
                    new_y = new_y.clamp(0, max_scroll);
                    if new_y != st.scroll_y {
                        st.scroll_y = new_y;
                        let mut cr: RECT = std::mem::zeroed();
                        GetClientRect(hwnd, &mut cr);
                        sync_card_scrollbar(&mut st, (cr.bottom - cr.top).max(1), dpi);
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }))
    .unwrap_or(0)
}

unsafe extern "system" fn card_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if msg == WM_CREATE {
            let cs = &*(lparam as *const CREATESTRUCTW);
            let slot = cs.lpCreateParams as *mut Option<Rc<RefCell<CardWndState>>>;
            let Some(rc) = (!slot.is_null()).then(|| (*slot).take()).flatten() else {
                return -1;
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(Rc::clone(&rc)) as isize);

            let dpi = window_dpi(hwnd);
            let hinst = cs.hInstance;
            let (dark, footer_buttons, ok_label, font_body, font_bold) = {
                let mut st = rc.borrow_mut();
                st.hwnd = hwnd;
                st.app_icon = load_app_icon(hinst, scale(32, dpi));
                st.font_title = create_dialog_title_font(dpi);
                st.font_body = create_ui_font(dpi);
                st.font_bold = create_ui_font_bold(dpi);
                st.font_micro = create_micro_font_bold(dpi);
                st.font_kpi = create_ui_font_sized(dpi, 16);
                st.font_mono = create_mono_font(dpi);
                let labels: Vec<String> =
                    st.spec.footer_buttons.iter().map(|b| b.label.clone()).collect();
                (
                    st.dark,
                    labels,
                    st.spec.ok_label.clone(),
                    st.font_body,
                    st.font_bold,
                )
            };
            apply_window_dark_mode(hwnd, dark);

            let canvas_cls = wide("LighthingCardCanvas");
            REG_CARD_CANVAS_CLS.call_once(|| {
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: CS_HREDRAW | CS_VREDRAW,
                    lpfnWndProc: Some(card_canvas_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: null_mut(),
                    hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                    hbrBackground: null_mut(),
                    lpszMenuName: null(),
                    lpszClassName: canvas_cls.as_ptr(),
                    hIconSm: null_mut(),
                };
                RegisterClassExW(&wc);
            });

            let hwnd_canvas = CreateWindowExW(
                0,
                canvas_cls.as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_VSCROLL,
                0,
                0,
                100,
                100,
                hwnd,
                null_mut(),
                hinst,
                null(),
            );

            let mut action_hwnds = Vec::with_capacity(footer_buttons.len());
            for (i, label) in footer_buttons.iter().enumerate() {
                let hb = CreateWindowExW(
                    0,
                    wide("BUTTON").as_ptr(),
                    wide(label).as_ptr(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
                    0,
                    0,
                    110,
                    28,
                    hwnd,
                    (ID_CARD_ACTION_BASE + i) as _,
                    hinst,
                    null(),
                );
                SendMessageW(hb, WM_SETFONT, font_body as WPARAM, 1);
                attach_hover_btn_subclass(hb);
                action_hwnds.push(hb);
            }

            let hwnd_ok = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide(&ok_label).as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
                0,
                0,
                90,
                28,
                hwnd,
                ID_CARD_OK as _,
                hinst,
                null(),
            );
            SendMessageW(hwnd_ok, WM_SETFONT, font_bold as WPARAM, 1);
            attach_hover_btn_subclass(hwnd_ok);

            if let Ok(mut st) = rc.try_borrow_mut() {
                st.hwnd_canvas = hwnd_canvas;
                st.action_hwnds = action_hwnds;
                st.hwnd_ok = hwnd_ok;
                layout_card_wnd(&mut st);
            }
            SetFocus(hwnd_ok);
            return 0;
        }

        let Some(rc) = clone_window_rc::<RefCell<CardWndState>>(hwnd) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };

        match msg {
            WM_SIZE => {
                let hwnd_canvas = if let Ok(mut st) = rc.try_borrow_mut() {
                    layout_card_wnd(&mut st);
                    st.hwnd_canvas
                } else {
                    null_mut()
                };
                InvalidateRect(hwnd, null(), 0);
                if !hwnd_canvas.is_null() {
                    InvalidateRect(hwnd_canvas, null(), 0);
                }
                0
            }
            WM_ERASEBKGND => 1,
            WM_DIALOG_REPAINT => {
                InvalidateRect(hwnd, null(), 0);
                0
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                if let Ok(st) = rc.try_borrow() {
                    let mut cr: RECT = std::mem::zeroed();
                    GetClientRect(hwnd, &mut cr);
                    let w = (cr.right - cr.left).max(1);
                    let h = (cr.bottom - cr.top).max(1);
                    let dpi = window_dpi(hwnd);
                    let (hero_h, footer_h) = card_hero_and_footer_h(dpi);

                    draw_card_hero(
                        hdc,
                        w,
                        hero_h,
                        dpi,
                        st.dark,
                        st.app_icon,
                        &st.spec.hero_title,
                        &st.spec.hero_subtitle,
                        &st.spec.hero_badges,
                        st.font_title,
                        st.font_body,
                        st.font_micro,
                    );
                    let mem_dc = windows_sys::Win32::Graphics::Gdi::CreateCompatibleDC(hdc);
                    if !mem_dc.is_null() {
                        let bmp = windows_sys::Win32::Graphics::Gdi::CreateCompatibleBitmap(
                            hdc, w, footer_h,
                        );
                        if !bmp.is_null() {
                            let old_b = SelectObject(mem_dc, bmp as _);
                            draw_card_footer(mem_dc, w, footer_h, st.dark);
                            windows_sys::Win32::Graphics::Gdi::BitBlt(
                                hdc,
                                0,
                                (h - footer_h).max(0),
                                w,
                                footer_h,
                                mem_dc,
                                0,
                                0,
                                windows_sys::Win32::Graphics::Gdi::SRCCOPY,
                            );
                            SelectObject(mem_dc, old_b);
                            DeleteObject(bmp as _);
                        }
                        windows_sys::Win32::Graphics::Gdi::DeleteDC(mem_dc);
                    }
                } else {
                    PostMessageW(hwnd, WM_DIALOG_REPAINT, 0, 0);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_DRAWITEM => {
                if let Ok(st) = rc.try_borrow() {
                    let dis = &*(lparam as *const DRAWITEMSTRUCT);
                    let dpi = window_dpi(hwnd);
                    let id = dis.CtlID as usize;
                    let text_buf = if id == ID_CARD_OK {
                        st.spec.ok_label.clone()
                    } else if id >= ID_CARD_ACTION_BASE {
                        let idx = id - ID_CARD_ACTION_BASE;
                        if st.copied_btn_idx == Some(idx) {
                            st.spec.copied_label.clone()
                        } else {
                            st.spec
                                .footer_buttons
                                .get(idx)
                                .map_or_else(String::new, |b| b.label.clone())
                        }
                    } else {
                        String::new()
                    };
                    let kind = if id == ID_CARD_OK {
                        StyledButtonKind::Primary
                    } else {
                        StyledButtonKind::Secondary
                    };
                    let is_hot = hover_btn_is_hot(dis.hwndItem) || (dis.itemState & 0x0040) != 0;
                    let font = if id == ID_CARD_OK { st.font_bold } else { st.font_body };
                    draw_styled_button(dis, &text_buf, kind, st.dark, dpi, font, is_hot);
                    return 1;
                }
                0
            }
            WM_TIMER => {
                if wparam == TIMER_CARD_COPIED {
                    let _ = KillTimer(hwnd, TIMER_CARD_COPIED);
                    let btn_to_inv = rc.try_borrow_mut().ok().and_then(|mut st| {
                        let idx = st.copied_btn_idx.take()?;
                        st.action_hwnds.get(idx).copied()
                    });
                    if let Some(hb) = btn_to_inv {
                        InvalidateRect(hb, null(), 0);
                    }
                }
                0
            }
            WM_MOUSEWHEEL => {
                let hwnd_canvas = rc
                    .try_borrow()
                    .map(|st| st.hwnd_canvas)
                    .unwrap_or(null_mut());
                if !hwnd_canvas.is_null() {
                    SendMessageW(hwnd_canvas, WM_MOUSEWHEEL, wparam, lparam);
                }
                0
            }
            DM_GETDEFID => def_id_result(ID_CARD_OK),
            WM_COMMAND => {
                let id = wparam & 0xFFFF;
                if matches!(id, ID_CARD_OK | IDOK_CMD | IDCANCEL_CMD) {
                    DestroyWindow(hwnd);
                } else if id >= ID_CARD_ACTION_BASE {
                    let idx = id - ID_CARD_ACTION_BASE;
                    let action_opt = rc
                        .try_borrow()
                        .ok()
                        .and_then(|st| st.spec.footer_buttons.get(idx).map(|b| b.action.clone()));
                    if let Some(action) = action_opt {
                        match &action {
                            CardFooterAction::OpenUrl(url) => open_item(hwnd, url),
                            CardFooterAction::OpenFolder(dir) => open_folder(hwnd, dir),
                            CardFooterAction::OpenFile(p) => {
                                open_item(hwnd, &p.to_string_lossy());
                            }
                            CardFooterAction::CopyText(txt) => {
                                copy_text_to_clipboard(hwnd, txt);
                                if IsWindow(hwnd) != 0 {
                                    let btn_opt = rc.try_borrow_mut().ok().and_then(|mut st| {
                                        st.copied_btn_idx = Some(idx);
                                        st.action_hwnds.get(idx).copied()
                                    });
                                    if let Some(hb) = btn_opt {
                                        InvalidateRect(hb, null(), 0);
                                    }
                                    SetTimer(hwnd, TIMER_CARD_COPIED, 1400, None);
                                }
                            }
                        }
                    }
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
                let _ = KillTimer(hwnd, TIMER_CARD_COPIED);
                unregister_modeless_hwnd(hwnd);
                drop(rc);
                drop(take_window_rc::<RefCell<CardWndState>>(hwnd));
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }))
    .unwrap_or(0)
}

fn show_card_page_window(
    parent: HWND,
    singleton_key: &str,
    dark: bool,
    spec: CardPageSpec,
) {
    if let Some(existing) = find_existing_dialog(singleton_key) {
        unsafe {
            SetWindowTextW(existing, wide(&spec.title).as_ptr());
            let _ = KillTimer(existing, TIMER_CARD_COPIED);
            let hwnd_canvas = clone_window_rc::<RefCell<CardWndState>>(existing).and_then(|rc| {
                let mut st = rc.try_borrow_mut().ok()?;
                st.spec = spec;
                st.copied_btn_idx = None;
                layout_card_wnd(&mut st);
                Some(st.hwnd_canvas)
            });
            InvalidateRect(existing, null(), 0);
            if let Some(hc) = hwnd_canvas {
                if !hc.is_null() {
                    InvalidateRect(hc, null(), 0);
                }
            }
            ShowWindow(existing, SW_SHOW);
            SetForegroundWindow(existing);
        }
        return;
    }

    let cls_name = wide("LighthingCardDlg");
    unsafe {
        let hinst = GetModuleHandleW(null());
        REG_CARD_CLS.call_once(|| {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(card_wnd_proc),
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
        let dpi = window_dpi(parent);
        let w = scale(spec.default_w, dpi);
        let h = scale(spec.default_h, dpi);
        let title_w = wide(&spec.title);
        let mut init_state = Some(Rc::new(RefCell::new(CardWndState {
            hwnd: null_mut(),
            hwnd_canvas: null_mut(),
            hwnd_ok: null_mut(),
            action_hwnds: Vec::new(),
            app_icon: null_mut(),
            font_title: null_mut(),
            font_body: null_mut(),
            font_bold: null_mut(),
            font_micro: null_mut(),
            font_kpi: null_mut(),
            font_mono: null_mut(),
            brush_bg: CreateSolidBrush(pal.win_bg),
            brush_surface: CreateSolidBrush(pal.edit_bg),
            dark,
            scroll_y: 0,
            content_h: 0,
            copied_btn_idx: None,
            spec,
        })));
        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            title_w.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            100,
            100,
            w,
            h,
            parent,
            null_mut(),
            hinst,
            (&mut init_state as *mut Option<Rc<RefCell<CardWndState>>>) as *const _,
        );
        if hwnd.is_null() {
            drop(init_state);
            return;
        }
        register_modeless_hwnd(singleton_key, hwnd);
        center_on_parent(hwnd, parent, w, h);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
}

fn format_catchup_and_cursor(
    sync_snap: Option<&SyncSnapshot>,
    index_path: &Path,
    is_zh: bool,
) -> (String, String, bool) {
    let catchup_str = if let Some(c) = sync_snap.map(|s| &s.catchup) {
        let mut drives: Vec<String> = c
            .drives
            .iter()
            .map(|d| format!("{}:{} (+{})", d.drive, d.method, d.changes_applied))
            .collect();
        drives.sort();
        let detail = if drives.is_empty() {
            String::from("-")
        } else {
            drives.join(", ")
        };
        if c.running {
            if is_zh {
                format!("进行中 (已耗时 {} ms, 变更 {}): {detail}", c.elapsed_ms, c.total_changes)
            } else {
                format!("Running ({} ms, {} changes): {detail}", c.elapsed_ms, c.total_changes)
            }
        } else if c.finished {
            if is_zh {
                format!("完成于 {} ms (变更 {}): {detail}", c.elapsed_ms, c.total_changes)
            } else {
                format!("Done in {} ms ({} changes): {detail}", c.elapsed_ms, c.total_changes)
            }
        } else {
            String::from("-")
        }
    } else {
        String::from("-")
    };

    let cpath = UsnCursorStore::default_path_for(index_path);
    if let Some(store) = UsnCursorStore::load(&cpath) {
        if !store.cursors.is_empty() {
            let mut drives: Vec<char> = store.cursors.keys().copied().collect();
            drives.sort_unstable();
            let list: String = drives
                .into_iter()
                .map(|d| format!("{d}:"))
                .collect::<Vec<_>>()
                .join(" ");
            let msg = if is_zh {
                format!("v2 正常 ({list})")
            } else {
                format!("v2 OK ({list})")
            };
            return (catchup_str, msg, true);
        }
    }
    let fallback = if is_zh {
        String::from("无 / 旧版格式")
    } else {
        String::from("None / Legacy")
    };
    (catchup_str, fallback, false)
}

#[allow(clippy::too_many_arguments)]
pub fn show_index_info_window(
    parent: HWND,
    engine: &HybridEngine,
    overlay: &DeltaSnapshot,
    sync_snap: Option<&SyncSnapshot>,
    wal_frames: u64,
    wal_bytes: u64,
    has_bak: bool,
    recovered_from_bak: bool,
    index_path: &Path,
    perf_log_path: &Path,
    cfg: &AppConfig,
    dark: bool,
    i18n: &I18n,
) {
    let report_body = format_index_info_body(
        engine,
        overlay,
        sync_snap,
        wal_frames,
        wal_bytes,
        has_bak,
        recovered_from_bak,
        index_path,
        cfg,
        i18n,
    );

    let h = engine.header();
    let mem = ProcessMem::current();
    let total_entries = h.num_entries();
    let num_dirs = h.num_dirs();
    let num_files = total_entries.saturating_sub(num_dirs);
    let file_bytes = engine.file_len() as u64;
    let file_mib = file_bytes as f64 / 1048576.0;
    let raw_mib = h.raw_names_bytes() as f64 / 1048576.0;
    let comp_mib = h.names_blob_len() as f64 / 1048576.0;
    let ratio = h.raw_names_bytes() as f64 / h.names_blob_len().max(1) as f64;
    let savings_pct = ((1.0 - (comp_mib / raw_mib.max(0.001))) * 100.0).clamp(0.0, 99.9);

    let base_heap_mib = engine.private_heap_estimate_bytes() as f64 / 1048576.0;
    let pinyin_mib = engine.pinyin_memory_bytes() as f64 / 1048576.0;
    let overlay_mib = overlay.memory_bytes() as f64 / 1048576.0;
    let priv_mib = mem.private_mib();
    let ws_mib = mem.working_set_mib();
    let gui_os_mib = (priv_mib - base_heap_mib - pinyin_mib - overlay_mib).max(0.0);

    let crc_ok = HybridEngine::validate_file(index_path).is_ok();
    let sync_phase = sync_snap.map_or(
        if cfg.auto_refresh { SyncPhase::Live } else { SyncPhase::Off },
        |s| s.phase,
    );
    let sync_tone = match sync_phase {
        SyncPhase::Live => CardBadgeTone::Success,
        SyncPhase::BurstCooldown | SyncPhase::Throttled => CardBadgeTone::Warn,
        SyncPhase::DiskBusyDefer | SyncPhase::Paused => CardBadgeTone::Info,
        SyncPhase::CatchingUp | SyncPhase::Compacting | SyncPhase::Rebuilding => CardBadgeTone::Accent,
        SyncPhase::Off => CardBadgeTone::Neutral,
    };
    let phase_lbl = i18n.t(match sync_phase {
        SyncPhase::Live => "status.sync.live",
        SyncPhase::BurstCooldown => "status.sync.cool",
        SyncPhase::Throttled => "status.sync.slow",
        SyncPhase::DiskBusyDefer => "status.sync.io",
        SyncPhase::CatchingUp | SyncPhase::Compacting | SyncPhase::Rebuilding => "status.sync.sync",
        SyncPhase::Paused => "status.sync.pause",
        SyncPhase::Off => "status.sync.off",
    });

    let events = sync_snap.map_or(0, |s| s.events_processed);
    let coalesced = sync_snap.map_or(0, |s| s.coalesced_saved);
    let coal_ratio = if events > 0 {
        (coalesced as f64 / events as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let ops_sec = sync_snap.map_or(0, |s| s.ops_per_sec);
    let mod_ops = sync_snap.map_or(0, |s| s.modify_ops_per_sec);
    let cpu_pct = sync_snap.map_or(0, |s| s.cpu_pct);
    let burst_thresh = cfg.sync_throttle.burst_ops_per_sec_threshold.max(10);
    let ops_ratio = (ops_sec as f64 / burst_thresh as f64).clamp(0.0, 1.0);
    let cpu_tone = if cpu_pct >= 75 {
        CardBadgeTone::Danger
    } else if cpu_pct >= 40 {
        CardBadgeTone::Warn
    } else {
        CardBadgeTone::Success
    };

    let backend_str = sync_snap.map_or("ReadDirectoryChangesW", |s| s.backend.as_str());
    let roots_str = sync_snap
        .map(|s| {
            s.watched_roots
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join("  •  ")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| String::from("-"));

    let ov_add = overlay.live_added_count();
    let ov_del = overlay.deleted_count();
    let mem_bar_scale = priv_mib.max(file_mib * 0.25).max(32.0);
    let storage_scale = raw_mib.max(file_mib).max(1.0);

    let spec = CardPageSpec {
        title: i18n.t("dlg.index_info.title").to_string(),
        hero_title: bi(i18n, "索引统计与健康度", "Index Statistics & Health").to_string(),
        hero_subtitle: format!("{}  ({backend_str})", index_path.display()),
        hero_badges: vec![
            (engine.mode().label().to_string(), CardBadgeTone::Accent),
            (
                if crc_ok { "CRC32C OK".into() } else { "CRC WARN".into() },
                if crc_ok { CardBadgeTone::Success } else { CardBadgeTone::Warn },
            ),
            (phase_lbl.to_string(), sync_tone),
        ],
        sections: vec![
            CardSection::KpiStrip {
                tiles: vec![
                    KpiTile {
                        icon: CardIconKind::Database,
                        label: bi(i18n, "索引总条目", "TOTAL ENTRIES").to_string(),
                        value: fmt_count(total_entries),
                        subtext: format!(
                            "{} {} • {} {}",
                            fmt_count(num_dirs),
                            bi(i18n, "目录", "dirs"),
                            fmt_count(num_files),
                            bi(i18n, "文件", "files"),
                        ),
                        tone: CardBadgeTone::Accent,
                    },
                    KpiTile {
                        icon: CardIconKind::Compression,
                        label: bi(i18n, "索引文件 (.lthg)", "INDEX FILE").to_string(),
                        value: fmt_mib(file_bytes),
                        subtext: format!(
                            "Zstd-3 {ratio:.2}x • .bak {}",
                            if has_bak { "OK" } else { "None" }
                        ),
                        tone: CardBadgeTone::Info,
                    },
                    KpiTile {
                        icon: CardIconKind::Memory,
                        label: bi(i18n, "进程私有内存", "PRIVATE RAM").to_string(),
                        value: fmt_mib_val(priv_mib),
                        subtext: format!(
                            "{} {} • WS {}",
                            bi(i18n, "索引堆", "Index"),
                            fmt_mib_val(base_heap_mib + overlay_mib + pinyin_mib),
                            fmt_mib_val(ws_mib),
                        ),
                        tone: CardBadgeTone::Success,
                    },
                    KpiTile {
                        icon: CardIconKind::Activity,
                        label: bi(i18n, "实时增量与 WAL", "LIVE DELTA & WAL").to_string(),
                        value: format!("+{ov_add} / -{ov_del}"),
                        subtext: format!(
                            "{} frames • {:.1} KiB",
                            fmt_count(wal_frames as usize),
                            wal_bytes as f64 / 1024.0
                        ),
                        tone: sync_tone,
                    },
                ],
            },
            CardSection::BarChart {
                icon: CardIconKind::Memory,
                title: bi(i18n, "内存占用构成分析 (Private RAM vs 磁盘共享缓存)", "Memory Breakdown (Private RAM vs Shared Mmap)").to_string(),
                label_col_w: 156,
                stacked: Some(StackedBar {
                    title: bi(i18n, "进程私有内存构成（任务管理器标准）", "Process Private Commit Composition").to_string(),
                    total_label: format!("{}: {}", bi(i18n, "合计", "Total"), fmt_mib_val(priv_mib)),
                    segments: vec![
                        StackedSegment {
                            label: bi(i18n, "基础索引", "Base Index").to_string(),
                            value: base_heap_mib,
                            value_str: fmt_mib_val(base_heap_mib),
                            tone: CardBadgeTone::Accent,
                        },
                        StackedSegment {
                            label: bi(i18n, "实时增量", "Delta Overlay").to_string(),
                            value: overlay_mib,
                            value_str: fmt_mib_val(overlay_mib),
                            tone: CardBadgeTone::Info,
                        },
                        StackedSegment {
                            label: bi(i18n, "拼音索引", "Pinyin").to_string(),
                            value: pinyin_mib,
                            value_str: fmt_mib_val(pinyin_mib),
                            tone: CardBadgeTone::Warn,
                        },
                        StackedSegment {
                            label: bi(i18n, "GUI / 系统堆", "GUI & OS").to_string(),
                            value: gui_os_mib,
                            value_str: fmt_mib_val(gui_os_mib),
                            tone: CardBadgeTone::Success,
                        },
                    ],
                }),
                bars: vec![
                    HBarRow {
                        label: bi(i18n, "基础索引常驻堆", "Base Index Heap").to_string(),
                        value_text: fmt_mib_val(base_heap_mib),
                        ratio: base_heap_mib / mem_bar_scale,
                        tone: CardBadgeTone::Accent,
                        badge: Some(format!("{:.1}%", (base_heap_mib / priv_mib.max(0.1)) * 100.0)),
                        dimmed: false,
                    },
                    HBarRow {
                        label: bi(i18n, "实时增量 Delta", "Live Delta Overlay").to_string(),
                        value_text: fmt_mib_val(overlay_mib),
                        ratio: (overlay_mib / mem_bar_scale).max(if overlay_mib > 0.01 { 0.02 } else { 0.0 }),
                        tone: CardBadgeTone::Info,
                        badge: Some(format!("+{ov_add}/-{ov_del}")),
                        dimmed: false,
                    },
                    HBarRow {
                        label: bi(i18n, "拼音索引 (惰性)", "Pinyin Index").to_string(),
                        value_text: if engine.pinyin_indexed_entries().is_some() {
                            fmt_mib_val(pinyin_mib)
                        } else {
                            bi(i18n, "0 B（未触发）", "0 B (Lazy)").to_string()
                        },
                        ratio: pinyin_mib / mem_bar_scale,
                        tone: CardBadgeTone::Warn,
                        badge: engine.pinyin_indexed_entries().map(|c| format!("{c}")),
                        dimmed: engine.pinyin_indexed_entries().is_none(),
                    },
                    HBarRow {
                        label: bi(i18n, "进程总私有内存", "Total Private RAM").to_string(),
                        value_text: fmt_mib_val(priv_mib),
                        ratio: (priv_mib / mem_bar_scale).min(1.0),
                        tone: CardBadgeTone::Success,
                        badge: Some(engine.mode().label().to_string()),
                        dimmed: false,
                    },
                    HBarRow {
                        label: bi(i18n, "mmap 文件缓存 (共享)", "Mmap File Cache (OS)").to_string(),
                        value_text: fmt_mib(file_bytes),
                        ratio: (file_mib / (file_mib + priv_mib).max(1.0)).clamp(0.1, 1.0),
                        tone: CardBadgeTone::Neutral,
                        badge: Some(bi(i18n, "OS 共享", "Shared").to_string()),
                        dimmed: true,
                    },
                ],
                kv_rows: Vec::new(),
            },
            CardSection::BarChart {
                icon: CardIconKind::Compression,
                title: bi(i18n, "索引压缩效率与条目分布", "Index Compression & Entry Composition").to_string(),
                label_col_w: 156,
                stacked: Some(StackedBar {
                    title: bi(i18n, "条目类型占比（文件 vs 文件夹）", "Entry Type Distribution").to_string(),
                    total_label: format!(
                        "{:.1}% {}  •  {:.1}% {}",
                        (num_files as f64 / total_entries.max(1) as f64) * 100.0,
                        bi(i18n, "文件", "Files"),
                        (num_dirs as f64 / total_entries.max(1) as f64) * 100.0,
                        bi(i18n, "文件夹", "Folders"),
                    ),
                    segments: vec![
                        StackedSegment {
                            label: bi(i18n, "普通文件", "Files").to_string(),
                            value: num_files as f64,
                            value_str: fmt_count(num_files),
                            tone: CardBadgeTone::Info,
                        },
                        StackedSegment {
                            label: bi(i18n, "文件夹", "Folders").to_string(),
                            value: num_dirs as f64,
                            value_str: fmt_count(num_dirs),
                            tone: CardBadgeTone::Accent,
                        },
                    ],
                }),
                bars: vec![
                    HBarRow {
                        label: bi(i18n, "原始文件名体积", "Raw Filename Data").to_string(),
                        value_text: format!("{raw_mib:.2} MiB"),
                        ratio: raw_mib / storage_scale,
                        tone: CardBadgeTone::Neutral,
                        badge: Some("100%".into()),
                        dimmed: true,
                    },
                    HBarRow {
                        label: bi(i18n, "Zstd-3 压缩后", "Zstd-3 Compressed").to_string(),
                        value_text: format!("{comp_mib:.2} MiB"),
                        ratio: comp_mib / storage_scale,
                        tone: CardBadgeTone::Success,
                        badge: Some(format!("-{savings_pct:.0}% ({ratio:.2}x)")),
                        dimmed: false,
                    },
                    HBarRow {
                        label: bi(i18n, "完整 .lthg 索引盘", "Total .lthg On Disk").to_string(),
                        value_text: format!("{file_mib:.2} MiB"),
                        ratio: file_mib / storage_scale,
                        tone: CardBadgeTone::Info,
                        badge: Some(format!("{} blk", fmt_count(h.num_blocks()))),
                        dimmed: false,
                    },
                ],
                kv_rows: vec![
                    (
                        bi(i18n, "索引布局细节", "Structure Metrics").to_string(),
                        format!(
                            "{} blocks (512/blk)  •  {} exts  •  {} trigrams",
                            fmt_count(h.num_blocks()),
                            fmt_count(h.num_exts()),
                            fmt_count(h.num_trigrams())
                        ),
                        None,
                    ),
                    (
                        bi(i18n, "索引文件路径", "Index File Path").to_string(),
                        format!(
                            "{}{}",
                            index_path.display(),
                            if recovered_from_bak { " (recovered from .bak)" } else { "" }
                        ),
                        None,
                    ),
                ],
            },
            CardSection::BarChart {
                icon: CardIconKind::Activity,
                title: bi(i18n, "实时监控与性能指标", "Live Auto-Refresh Telemetry").to_string(),
                label_col_w: 156,
                stacked: None,
                bars: vec![
                    HBarRow {
                        label: bi(i18n, "事件折叠去重率", "Coalescing Saved").to_string(),
                        value_text: format!("{} / {}", fmt_count(coalesced as usize), fmt_count(events as usize)),
                        ratio: coal_ratio,
                        tone: CardBadgeTone::Success,
                        badge: Some(format!("{:.1}%", coal_ratio * 100.0)),
                        dimmed: false,
                    },
                    HBarRow {
                        label: bi(i18n, "结构变更速率", "Struct Mutation Rate").to_string(),
                        value_text: format!("{ops_sec} / {burst_thresh} ops/s"),
                        ratio: ops_ratio,
                        tone: CardBadgeTone::Info,
                        badge: Some(format!("mod {mod_ops}/s")),
                        dimmed: false,
                    },
                    HBarRow {
                        label: bi(i18n, "系统 CPU 负载", "System CPU Load").to_string(),
                        value_text: format!("{cpu_pct}%"),
                        ratio: (cpu_pct as f64 / 100.0).clamp(0.0, 1.0),
                        tone: cpu_tone,
                        badge: Some(phase_lbl.to_string()),
                        dimmed: false,
                    },
                ],
                kv_rows: {
                    let is_zh = i18n.lang_code().starts_with("zh");
                    let (catchup_str, cursor_str, cursor_ok) =
                        format_catchup_and_cursor(sync_snap, index_path, is_zh);
                    vec![
                        (
                            bi(i18n, "实时监听根目录", "Watched Roots").to_string(),
                            roots_str,
                            None,
                        ),
                        (
                            bi(i18n, "同步引擎后端", "Sync Backend").to_string(),
                            format!("{phase_lbl}  •  {backend_str}"),
                            Some(sync_tone),
                        ),
                        (
                            bi(i18n, "启动增量追赶", "Startup Catch-Up").to_string(),
                            catchup_str,
                            None,
                        ),
                        (
                            bi(i18n, "USN 游标状态", "USN Cursor (v2)").to_string(),
                            cursor_str,
                            Some(if cursor_ok {
                                CardBadgeTone::Success
                            } else {
                                CardBadgeTone::Warn
                            }),
                        ),
                    ]
                },
            },
            CardSection::KeyValue {
                icon: CardIconKind::Shield,
                title: bi(i18n, "I/O 节流与排除策略 (lighthing.ini)", "Sync & Exclude Policy (lighthing.ini)").to_string(),
                label_col_w: 156,
                rows: vec![
                    (
                        bi(i18n, "高频增删改名冷却", "Burst Cooldown").to_string(),
                        format!(
                            "{}  (>{} ops/s -> {}s / max {}s)",
                            if cfg.sync_throttle.enable_burst_cooldown { "ON" } else { "OFF" },
                            cfg.sync_throttle.burst_ops_per_sec_threshold,
                            cfg.sync_throttle.burst_settle_secs,
                            cfg.sync_throttle.burst_max_wait_secs
                        ),
                        None,
                    ),
                    (
                        bi(i18n, "Size 防抖与生命折叠", "Modify Debounce & FRN").to_string(),
                        format!(
                            "Size {} ({} ms)  •  FRN Coalescing {}",
                            if cfg.sync_throttle.track_size_updates { "ON" } else { "OFF" },
                            cfg.sync_throttle.modify_debounce_ms,
                            if cfg.sync_throttle.enable_frn_coalescing { "ON" } else { "OFF" }
                        ),
                        None,
                    ),
                    (
                        bi(i18n, "文件排除规则", "Exclude Rules").to_string(),
                        format!(
                            "{}  ({})",
                            if cfg.exclude.enable_exclude { "ON" } else { "OFF" },
                            cfg.exclude.exclude_files
                        ),
                        None,
                    ),
                ],
            },
        ],
        footer_buttons: vec![
            CardButtonSpec {
                label: bi(i18n, "复制报告", "Copy Report").to_string(),
                action: CardFooterAction::CopyText(report_body),
            },
            CardButtonSpec {
                label: bi(i18n, "打开性能日志", "Open Perf Log").to_string(),
                action: CardFooterAction::OpenFile(perf_log_path.to_path_buf()),
            },
        ],
        ok_label: i18n.t("dlg.btn.ok").to_string(),
        copied_label: bi(i18n, "已复制!", "Copied!").to_string(),
        default_w: 700,
        default_h: 650,
    };

    show_card_page_window(parent, "index_info", dark, spec);
}

pub fn show_shortcuts_window(parent: HWND, cfg: &AppConfig, dark: bool, i18n: &I18n) {
    let sc = &cfg.shortcuts;
    let sort_keys = format!(
        "{} / {} / {} / {}",
        sc.sort_name, sc.sort_path, sc.sort_size, sc.sort_modified
    );
    let hk_global = if cfg.global_hotkey.eq_ignore_ascii_case("none") || cfg.global_hotkey.is_empty() {
        bi(i18n, "未绑定", "Disabled").to_string()
    } else {
        cfg.global_hotkey.clone()
    };
    let hk_app_global =
        if cfg.global_hotkey_app.eq_ignore_ascii_case("none") || cfg.global_hotkey_app.is_empty() {
            bi(i18n, "未绑定", "Disabled").to_string()
        } else {
            cfg.global_hotkey_app.clone()
        };

    let spec = CardPageSpec {
        title: i18n.t("dlg.shortcuts.title").to_string(),
        hero_title: bi(i18n, "快捷键与全局热键一览", "Keyboard Shortcuts").to_string(),
        hero_subtitle: bi(
            i18n,
            "所有快捷方式均可在 工具 -> 选项设置 或 lighthing.ini 中自由定制",
            "All shortcuts are customizable in Tools -> Options or lighthing.ini",
        )
        .to_string(),
        hero_badges: vec![(
            bi(i18n, "可在选项中自定义", "Customizable").to_string(),
            CardBadgeTone::Info,
        )],
        sections: vec![
            CardSection::KeyTable {
                icon: CardIconKind::Sparkle,
                title: bi(i18n, "列表导航与两段回车", "Navigation & Two-Step Enter").to_string(),
                key_col_w: 205,
                rows: vec![
                    ("Up / Down".into(), bi(i18n, "上下移动高亮选区", "Move highlighted selection").into()),
                    ("Enter".into(), bi(i18n, "未选中时定位 Run Count 最高项；已选中直接打开", "Unselected: select highest Run Count; Selected: open").into()),
                    ("Alt+1..9 / Alt+0".into(), bi(i18n, "快选并立即打开前 1..10 项", "Quick-select & open top 1..10 items").into()),
                    (sc.open_path.clone(), bi(i18n, "在资源管理器中打开并定位所在目录", "Open folder in Windows Explorer").into()),
                    (sc.properties.clone(), bi(i18n, "打开文件/目录系统属性页", "Show Windows file properties").into()),
                    (sc.open_terminal.clone(), bi(i18n, "在所在目录打开终端", "Open terminal in directory").into()),
                ],
            },
            CardSection::KeyTable {
                icon: CardIconKind::Keyboard,
                title: bi(i18n, "剪贴板复制（左手快捷键）", "Clipboard Copy").to_string(),
                key_col_w: 205,
                rows: vec![
                    (sc.copy_file.clone(), bi(i18n, "复制文件实体 (CF_HDROP)", "Copy file(s) to clipboard (CF_HDROP)").into()),
                    (sc.copy_path.clone(), bi(i18n, "复制完整 Windows 路径", "Copy full Windows path(s)").into()),
                    (sc.copy_name.clone(), bi(i18n, "仅复制文件名", "Copy file name(s) only").into()),
                    (sc.copy_wsl_path.clone(), bi(i18n, "复制 WSL Linux 路径 (/mnt/...)", "Copy WSL path(s) (/mnt/...)").into()),
                ],
            },
            CardSection::KeyTable {
                icon: CardIconKind::Shield,
                title: bi(i18n, "筛选器与检索修饰符", "Filters & Search Modifiers").to_string(),
                key_col_w: 205,
                rows: vec![
                    (sc.toggle_pinyin.clone(), bi(i18n, "切换中文拼音混搜", "Toggle Chinese Pinyin search").into()),
                    (sc.focus_filter.clone(), bi(i18n, "聚焦并展开筛选下拉框", "Focus Filter dropdown").into()),
                    (sc.open_filter_dropdown.clone(), bi(i18n, "直接下拉展开筛选分类", "Open Filter dropdown menu").into()),
                    ("Search Box ▼ / Wheel".into(), bi(i18n, "搜索框下拉箭头 / 滚轮切换搜索历史（筛选框滚轮切换分类）", "Search history dropdown / mouse wheel over search or filter box").into()),
                    (sc.toggle_folder_only.clone(), bi(i18n, "循环切换 仅文件夹 / 仅文件 / 全部", "Cycle Filter: Folder / File / All").into()),
                    (sc.toggle_media_filter.clone(), bi(i18n, "循环切换 视频 / 图片 / 音频 / 全部", "Cycle Media: Video / Image / Audio / All").into()),
                    (sc.toggle_work_filter.clone(), bi(i18n, "循环切换 文档 / 代码 / 压缩包 / 全部", "Cycle Work: Document / Code / Compressed / All").into()),
                    (sc.toggle_app_filter.clone(), bi(i18n, "切换 APP 应用快速启动筛选（拼音 / 模糊 / 中英互搜）", "Toggle APP Application Quick-Launcher Filter").into()),
                    (sc.toggle_match_path.clone(), bi(i18n, "切换匹配完整路径", "Toggle Match Full Path").into()),
                    (sc.toggle_whole_word.clone(), bi(i18n, "循环切换 普通 / 全词 / 整名匹配", "Cycle Whole Match: Off / Word / Full Name").into()),
                    (sc.toggle_match_case.clone(), bi(i18n, "切换区分大小写", "Toggle Match Case").into()),
                    (sc.toggle_regex.clone(), bi(i18n, "切换正则表达式（普通模式已支持 * 与 ? 通配符）", "Toggle Regex (* and ? wildcards work in Normal mode)").into()),
                    (sc.reset_search.clone(), bi(i18n, "清空搜索框与检索修饰符", "Reset search box and modifiers").into()),
                ],
            },
            CardSection::KeyTable {
                icon: CardIconKind::Database,
                title: bi(i18n, "窗口、面板与左手快捷键", "Window, Panels & Tools").to_string(),
                key_col_w: 205,
                rows: vec![
                    (sc.toggle_preview.clone(), bi(i18n, "展开/收起预览（代码可复制；视频支持 Space 播放 / ← → 逐帧 / M 静音）", "Toggle Preview (Code copy; Video: Space play, ←/→ step, M mute)").into()),
                    (sc.flip_preview_side.clone(), bi(i18n, "切换预览面板停靠方位 (左 / 下 / 右)", "Cycle Preview Dock (Left / Bottom / Right)").into()),
                    (sc.toggle_folders_first.clone(), bi(i18n, "切换文件夹优先排序", "Toggle Folders First sorting").into()),
                    (sc.invert_sort_order.clone(), bi(i18n, "反转当前排序方向 (升序/降序)", "Invert Sort Direction").into()),
                    (sc.cycle_always_on_top.clone(), bi(i18n, "循环切换窗口置顶状态", "Cycle Always on Top").into()),
                    (sc.toggle_menu_bar.clone(), bi(i18n, "显示/隐藏顶部菜单栏", "Toggle Menu Bar").into()),
                    (sc.toggle_storage_mode.clone(), bi(i18n, "切换 混合磁盘 / 全内存 索引模式", "Toggle Hybrid / In-RAM storage mode").into()),
                    (sc.toggle_pause_sync.clone(), bi(i18n, "暂停/恢复实时索引同步", "Pause / Resume live sync").into()),
                    (sc.delete_by_wsl.clone(), bi(i18n, "使用 WSL 强制删除选中项...", "Force Delete selected item(s) via WSL...").into()),
                    (sc.open_options.clone(), bi(i18n, "打开选项设置窗口", "Open Options dialog").into()),
                    (format!("{} / {}", sc.new_window, sc.export_results), bi(i18n, "新建窗口 / 导出搜索结果", "New Window / Export Search Results").into()),
                    (sort_keys, bi(i18n, "按 名称 / 路径 / 大小 / 修改日期 排序", "Sort Name / Path / Size / Modified").into()),
                    (format!("{} / Ctrl+J", sc.run_history), bi(i18n, "运行历史与热度管理器", "Open Run History Manager").into()),
                    (format!("{} / Ctrl+Shift+I", sc.index_info), bi(i18n, "查看索引统计与实时监控健康度", "Index Statistics & Health").into()),
                    (format!("{} / {} / {}", sc.open_index, sc.focus_search, sc.refresh), bi(i18n, "打开索引 / 聚焦搜框 / 刷新列表", "Open Index / Focus Search / Refresh").into()),
                    (hk_global, bi(i18n, "全局呼出 / 隐藏主窗口热键", "Global Show/Hide Window Hotkey").into()),
                    (hk_app_global, bi(i18n, "全局呼出 / 隐藏主窗口（自动切换 APP 应用启动器）", "Global Toggle Window in APP Application Filter").into()),
                ],
            },
        ],
        footer_buttons: vec![CardButtonSpec {
            label: bi(i18n, "编辑 lighthing.ini", "Edit lighthing.ini").to_string(),
            action: CardFooterAction::OpenFile(AppConfig::ini_path()),
        }],
        ok_label: i18n.t("dlg.btn.ok").to_string(),
        copied_label: bi(i18n, "已复制!", "Copied!").to_string(),
        default_w: 660,
        default_h: 610,
    };

    show_card_page_window(parent, "shortcuts", dark, spec);
}

pub fn show_about_window(parent: HWND, dark: bool, i18n: &I18n) {
    let ver = env!("LIGHTHING_APP_VERSION");
    let sha = option_env!("LIGHTHING_GIT_SHA").unwrap_or("dev");
    let spec = CardPageSpec {
        title: i18n.t("dlg.about.title").to_string(),
        hero_title: String::from("Lighthing"),
        hero_subtitle: bi(
            i18n,
            "纯 Win32 + Rust 打造的高并发实时混合文件检索引擎",
            "Ultra-lightweight live NTFS/file search engine in pure Win32 + Rust",
        )
        .to_string(),
        hero_badges: vec![
            (format!("v{ver}"), CardBadgeTone::Accent),
            (format!("git {sha}"), CardBadgeTone::Info),
            ("Win32 + Rust".into(), CardBadgeTone::Neutral),
        ],
        sections: vec![
            CardSection::Highlights {
                icon: CardIconKind::Sparkle,
                title: bi(i18n, "核心特性", "Core Architecture Highlights").to_string(),
                items: vec![
                    (
                        bi(i18n, "零管理员权限实时增量更新", "Zero-Admin Live Auto-Refresh").to_string(),
                        bi(
                            i18n,
                            "内置变更频率自适应冷却、Size 写入防抖与 CRC32C 增量 WAL 日志",
                            "Mutation-rate burst cooldown, size-write debounce & CRC32C WAL journal",
                        )
                        .to_string(),
                    ),
                    (
                        bi(i18n, "原子增量压缩与安全回滚", "Atomic Compaction & Rollback").to_string(),
                        bi(
                            i18n,
                            "单遍流式 Zstd-3 块压缩合并、.bak 断电自动恢复与全局排除规则",
                            "Streaming Zstd-3 block compaction, .bak crash recovery & glob exclusions",
                        )
                        .to_string(),
                    ),
                    (
                        bi(i18n, "双引擎存储 + 原生工作流体验", "Hybrid / In-RAM + Native UX").to_string(),
                        bi(
                            i18n,
                            "支持 Hybrid / In-RAM 切换、全局热键、Run Count 排序与文件预览面板",
                            "Hybrid & In-RAM modes, customizable Global Hotkey, Run History & Preview",
                        )
                        .to_string(),
                    ),
                ],
            },
            CardSection::KeyValue {
                icon: CardIconKind::Info,
                title: bi(i18n, "项目与配置信息", "Project & Environment").to_string(),
                label_col_w: 138,
                rows: vec![
                    (
                        bi(i18n, "项目主页", "Repository").to_string(),
                        String::from("https://github.com/frankfoxy/lighthing"),
                        None,
                    ),
                    (
                        bi(i18n, "配置文件", "Config File").to_string(),
                        AppConfig::ini_path().display().to_string(),
                        None,
                    ),
                    (
                        bi(i18n, "配置与数据目录", "Data Directory").to_string(),
                        AppConfig::config_dir().display().to_string(),
                        None,
                    ),
                    (
                        bi(i18n, "版本与构建", "Version & Commit").to_string(),
                        format!("Lighthing v{ver} ({sha})"),
                        None,
                    ),
                ],
            },
        ],
        footer_buttons: vec![
            CardButtonSpec {
                label: String::from("GitHub"),
                action: CardFooterAction::OpenUrl(String::from("https://github.com/frankfoxy/lighthing")),
            },
            CardButtonSpec {
                label: bi(i18n, "打开配置目录", "Open Config Folder").to_string(),
                action: CardFooterAction::OpenFolder(AppConfig::config_dir()),
            },
        ],
        ok_label: i18n.t("dlg.btn.ok").to_string(),
        copied_label: bi(i18n, "已复制!", "Copied!").to_string(),
        default_w: 556,
        default_h: 410,
    };

    show_card_page_window(parent, "about", dark, spec);
}

// =========================================================================
// 2. Modeless Warning Confirmation & Progress Windows
// =========================================================================

unsafe extern "system" fn hover_btn_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    dw_ref_data: usize,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(hover_btn_subclass_proc), uid_subclass);
            return DefSubclassProc(hwnd, msg, wparam, lparam);
        }
        if msg == WM_MOUSEMOVE {
            if dw_ref_data == 0 {
                let _ = SetWindowSubclass(hwnd, Some(hover_btn_subclass_proc), uid_subclass, 1);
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
            let _ = SetWindowSubclass(hwnd, Some(hover_btn_subclass_proc), uid_subclass, 0);
            InvalidateRect(hwnd, null(), 0);
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }))
    .unwrap_or(0)
}

unsafe fn attach_hover_btn_subclass(hwnd: HWND) {
    let _ = SetWindowSubclass(hwnd, Some(hover_btn_subclass_proc), SUBCLASS_HOVER_BTN, 0);
}

unsafe fn hover_btn_is_hot(hwnd: HWND) -> bool {
    let mut data: usize = 0;
    !hwnd.is_null()
        && GetWindowSubclass(hwnd, Some(hover_btn_subclass_proc), SUBCLASS_HOVER_BTN, &mut data) != 0
        && data != 0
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
    payload: Option<Box<PendingWslDelete>>,
    dark: bool,
}

impl Drop for ConfirmWndState {
    fn drop(&mut self) {
        unsafe {
            for f in [
                self.font,
                self.font_bold,
                self.font_title,
                self.font_mono,
                self.font_micro_bold,
            ] {
                if !f.is_null() {
                    DeleteObject(f);
                }
            }
            for b in [self.brush_bg, self.brush_card, self.brush_cmd] {
                if !b.is_null() {
                    DeleteObject(b);
                }
            }
        }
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
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if msg == WM_CREATE {
            let cs = &*(lparam as *const CREATESTRUCTW);
            let slot = cs.lpCreateParams as *mut Option<Rc<RefCell<ConfirmWndState>>>;
            let Some(rc) = (!slot.is_null()).then(|| (*slot).take()).flatten() else {
                return -1;
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(Rc::clone(&rc)) as isize);

            let dpi = window_dpi(hwnd);
            let hinst = cs.hInstance;
            let (
                dark,
                targets_text,
                show_commands_card,
                cmd_text,
                recursive_label,
                yes_label,
                no_label,
                disable_yes_initial,
                font,
                font_mono,
            ) = {
                let mut st = rc.borrow_mut();
                st.hwnd = hwnd;
                st.font = create_ui_font(dpi);
                st.font_bold = create_ui_font_bold(dpi);
                st.font_title = create_dialog_title_font(dpi);
                st.font_mono = create_mono_font(dpi);
                st.font_micro_bold = create_micro_font_bold(dpi);
                (
                    st.dark,
                    st.targets_text.clone(),
                    st.show_commands_card,
                    st.cmd_text.clone(),
                    st.recursive_label.clone(),
                    st.yes_label.clone(),
                    st.no_label.clone(),
                    st.disable_yes_initial,
                    st.font,
                    st.font_mono,
                )
            };
            apply_window_dark_mode(hwnd, dark);

            let target_vscroll = if targets_text.lines().count() > 4 {
                WS_VSCROLL
            } else {
                0
            };
            let hwnd_targets_edit = CreateWindowExW(
                0,
                wide("EDIT").as_ptr(),
                wide(&normalize_crlf(&targets_text)).as_ptr(),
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
            SendMessageW(hwnd_targets_edit, WM_SETFONT, font as WPARAM, 1);
            apply_control_theme(hwnd_targets_edit, dark);

            let hwnd_cmd_edit = if show_commands_card {
                let cmd_vscroll = if cmd_text.lines().count() > 4 {
                    WS_VSCROLL
                } else {
                    0
                };
                let hc = CreateWindowExW(
                    0,
                    wide("EDIT").as_ptr(),
                    wide(&normalize_crlf(&cmd_text)).as_ptr(),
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
                SendMessageW(hc, WM_SETFONT, font_mono as WPARAM, 1);
                apply_control_theme(hc, dark);
                hc
            } else {
                null_mut()
            };

            let hwnd_recursive = if let Some(ref chk_label) = recursive_label {
                let hr = CreateWindowExW(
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
                SendMessageW(hr, WM_SETFONT, font as WPARAM, 1);
                apply_control_theme(hr, dark);
                hr
            } else {
                null_mut()
            };

            let hwnd_yes = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide(&yes_label).as_ptr(),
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
            attach_hover_btn_subclass(hwnd_yes);
            if disable_yes_initial {
                EnableWindow(hwnd_yes, 0);
            }

            let hwnd_no = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide(&no_label).as_ptr(),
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
            attach_hover_btn_subclass(hwnd_no);

            if let Ok(mut st) = rc.try_borrow_mut() {
                st.hwnd_targets_edit = hwnd_targets_edit;
                st.hwnd_cmd_edit = hwnd_cmd_edit;
                st.hwnd_recursive = hwnd_recursive;
                st.hwnd_yes = hwnd_yes;
                st.hwnd_no = hwnd_no;
                layout_confirm_wnd(&st);
            }
            SetFocus(hwnd_no);
            return 0;
        }

        let Some(rc) = clone_window_rc::<RefCell<ConfirmWndState>>(hwnd) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };

        match msg {
            WM_SIZE => {
                if let Ok(st) = rc.try_borrow() {
                    layout_confirm_wnd(&st);
                }
                InvalidateRect(hwnd, null(), 0);
                0
            }
            WM_ERASEBKGND => 1,
            WM_DIALOG_REPAINT => {
                InvalidateRect(hwnd, null(), 0);
                0
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                if let Ok(st) = rc.try_borrow() {
                    let dpi = window_dpi(hwnd);
                    let mut rc_client: RECT = std::mem::zeroed();
                    GetClientRect(hwnd, &mut rc_client);
                    let w = (rc_client.right - rc_client.left).max(1);
                    let h = (rc_client.bottom - rc_client.top).max(1);
                    let lay = compute_confirm_layout(&st, w, h, dpi);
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
                    draw_confirm_dialog_chrome(hdc, &rc_client, dpi, &spec);
                } else {
                    PostMessageW(hwnd, WM_DIALOG_REPAINT, 0, 0);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_DRAWITEM => {
                if let Ok(st) = rc.try_borrow() {
                    let dis = &*(lparam as *const DRAWITEMSTRUCT);
                    let dpi = window_dpi(hwnd);
                    if dis.CtlID == ID_CONF_YES as u32 {
                        let kind = if st.is_danger {
                            StyledButtonKind::Danger
                        } else {
                            StyledButtonKind::Warning
                        };
                        let hot = hover_btn_is_hot(st.hwnd_yes);
                        draw_styled_button(dis, &st.yes_label, kind, st.dark, dpi, st.font_bold, hot);
                        return 1;
                    }
                    if dis.CtlID == ID_CONF_NO as u32 {
                        let hot = hover_btn_is_hot(st.hwnd_no);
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
                }
                0
            }
            WM_CTLCOLORDLG => {
                if let Ok(st) = rc.try_borrow() {
                    return st.brush_bg as LRESULT;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
                if let Ok(st) = rc.try_borrow() {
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
                    return st.brush_bg as LRESULT;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_COMMAND => {
                let id = wparam & 0xFFFF;
                if id == ID_CONF_RECURSIVE {
                    let hwnd_recursive = rc.try_borrow().map(|st| st.hwnd_recursive).unwrap_or(null_mut());
                    if !hwnd_recursive.is_null() {
                        let checked =
                            SendMessageW(hwnd_recursive, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                        let ui_updates = rc.try_borrow_mut().ok().and_then(|mut st| {
                            let pending = st.payload.as_deref_mut()?;
                            pending.allow_recursive = checked;
                            let (t_txt, c_txt, any_safe, _) =
                                format_wsl_sections(&pending.targets, checked);
                            st.targets_text = t_txt;
                            st.cmd_text = c_txt;
                            st.is_danger = checked || st.has_root_files;
                            st.disable_yes_initial = !any_safe;
                            let next_texts = st.wsl_strings.as_ref().map(|ws| {
                                (
                                    if st.is_danger {
                                        ws.hdr_danger.clone()
                                    } else {
                                        ws.hdr_safe.clone()
                                    },
                                    if st.is_danger {
                                        ws.sub_danger.clone()
                                    } else {
                                        ws.sub_safe.clone()
                                    },
                                    if checked {
                                        ws.btn_delete_rec.clone()
                                    } else {
                                        ws.btn_delete.clone()
                                    },
                                )
                            });
                            if let Some((hdr, sub, yes)) = next_texts {
                                st.header_title = hdr;
                                st.header_subtitle = sub;
                                st.yes_label = yes;
                            }
                            Some((
                                st.hwnd_cmd_edit,
                                normalize_crlf(&st.cmd_text),
                                st.hwnd_yes,
                                any_safe,
                            ))
                        });
                        if let Some((hwnd_cmd_edit, cmd_crlf, hwnd_yes, any_safe)) = ui_updates {
                            if !hwnd_cmd_edit.is_null() {
                                SetWindowTextW(hwnd_cmd_edit, wide(&cmd_crlf).as_ptr());
                            }
                            EnableWindow(hwnd_yes, if any_safe { 1 } else { 0 });
                            InvalidateRect(hwnd, null(), 0);
                            InvalidateRect(hwnd_yes, null(), 0);
                        }
                    }
                } else if id == ID_CONF_YES {
                    let post_info = rc.try_borrow_mut().ok().map(|mut st| {
                        (st.owner, st.confirm_msg, st.payload.take())
                    });
                    if let Some((owner, confirm_msg, payload)) = post_info {
                        let raw_lp = match payload {
                            Some(boxed) => Box::into_raw(boxed) as LPARAM,
                            None => 0,
                        };
                        if PostMessageW(owner, confirm_msg, 1, raw_lp) == 0 && raw_lp != 0 {
                            drop(Box::from_raw(raw_lp as *mut PendingWslDelete));
                        }
                    }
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
                drop(rc);
                drop(take_window_rc::<RefCell<ConfirmWndState>>(hwnd));
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }))
    .unwrap_or(0)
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
    payload: Option<Box<PendingWslDelete>>,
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

        let mut init_state = Some(Rc::new(RefCell::new(ConfirmWndState {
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
            payload,
            dark,
        })));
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
            (&mut init_state as *mut Option<Rc<RefCell<ConfirmWndState>>>) as *const _,
        );
        if hwnd.is_null() {
            drop(init_state);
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

    let payload = Some(Box::new(PendingWslDelete {
        targets,
        allow_recursive: false,
    }));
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

impl Drop for ProgressWndState {
    fn drop(&mut self) {
        unsafe {
            for f in [self.font_title, self.font_body] {
                if !f.is_null() {
                    DeleteObject(f);
                }
            }
        }
    }
}

unsafe extern "system" fn progress_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if msg == WM_CREATE {
            let cs = &*(lparam as *const CREATESTRUCTW);
            let slot = cs.lpCreateParams as *mut Option<Rc<RefCell<ProgressWndState>>>;
            let Some(rc) = (!slot.is_null()).then(|| (*slot).take()).flatten() else {
                return -1;
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(Rc::clone(&rc)) as isize);

            let dpi = window_dpi(hwnd);
            let hinst = cs.hInstance;
            let (dark, cancel_label) = {
                let mut st = rc.borrow_mut();
                st.hwnd = hwnd;
                st.font_title = create_dialog_title_font(dpi);
                st.font_body = create_ui_font(dpi);
                (st.dark, st.cancel_label.clone())
            };
            apply_window_dark_mode(hwnd, dark);

            let hwnd_cancel = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide(&cancel_label).as_ptr(),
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
            attach_hover_btn_subclass(hwnd_cancel);
            SetTimer(hwnd, TIMER_PROG_ANIM, 50, None);

            if let Ok(mut st) = rc.try_borrow_mut() {
                st.hwnd_cancel = hwnd_cancel;
            }

            let mut rc_client: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc_client);
            let pad = scale(18, dpi);
            let bw = scale(96, dpi);
            let bh = scale(28, dpi);
            MoveWindow(
                hwnd_cancel,
                rc_client.right - pad - bw,
                rc_client.bottom - scale(14, dpi) - bh,
                bw,
                bh,
                1,
            );
            return 0;
        }

        let Some(rc) = clone_window_rc::<RefCell<ProgressWndState>>(hwnd) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };

        match msg {
            WM_SIZE => {
                let hwnd_cancel = rc.try_borrow().map(|st| st.hwnd_cancel).unwrap_or(null_mut());
                if !hwnd_cancel.is_null() {
                    let dpi = window_dpi(hwnd);
                    let mut rc_client: RECT = std::mem::zeroed();
                    GetClientRect(hwnd, &mut rc_client);
                    let pad = scale(18, dpi);
                    let bw = scale(96, dpi);
                    let bh = scale(28, dpi);
                    MoveWindow(
                        hwnd_cancel,
                        rc_client.right - pad - bw,
                        rc_client.bottom - scale(14, dpi) - bh,
                        bw,
                        bh,
                        1,
                    );
                }
                InvalidateRect(hwnd, null(), 0);
                0
            }
            WM_TIMER => {
                if wparam == TIMER_PROG_ANIM {
                    if let Ok(mut st) = rc.try_borrow_mut() {
                        st.marquee_phase = (st.marquee_phase + 0.03) % 1.0;
                    }
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_PROG_UPDATE => {
                if lparam != 0 {
                    let p = Box::from_raw(lparam as *mut ProgressUpdatePayload);
                    if let Ok(mut st) = rc.try_borrow_mut() {
                        st.detail = p.detail;
                        st.subtext = p.subtext;
                        st.pct = p.pct;
                    }
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_ERASEBKGND => 1,
            WM_DIALOG_REPAINT => {
                InvalidateRect(hwnd, null(), 0);
                0
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                if let Ok(st) = rc.try_borrow() {
                    let dpi = window_dpi(hwnd);
                    let mut rc_client: RECT = std::mem::zeroed();
                    GetClientRect(hwnd, &mut rc_client);
                    let elapsed_s = st.started_at.elapsed().as_secs_f32();
                    let sub = if st.subtext.is_empty() {
                        format!("{elapsed_s:.1} s")
                    } else {
                        format!("{}  ({elapsed_s:.1} s)", st.subtext)
                    };
                    draw_progress_dialog_chrome(
                        hdc,
                        &rc_client,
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
                } else {
                    PostMessageW(hwnd, WM_DIALOG_REPAINT, 0, 0);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_DRAWITEM => {
                if let Ok(st) = rc.try_borrow() {
                    let dis = &*(lparam as *const DRAWITEMSTRUCT);
                    if dis.CtlID == ID_PROG_CANCEL as u32 {
                        let dpi = window_dpi(hwnd);
                        let hot = hover_btn_is_hot(st.hwnd_cancel);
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
                }
                0
            }
            WM_COMMAND => {
                if (wparam & 0xFFFF) == ID_PROG_CANCEL {
                    let hwnd_cancel = rc.try_borrow().ok().map(|st| {
                        st.cancel_flag.store(true, Ordering::Relaxed);
                        st.hwnd_cancel
                    });
                    if let Some(hc) = hwnd_cancel {
                        EnableWindow(hc, 0);
                        InvalidateRect(hc, null(), 0);
                    }
                }
                0
            }
            WM_CLOSE => {
                let hwnd_cancel = rc.try_borrow().ok().map(|st| {
                    st.cancel_flag.store(true, Ordering::Relaxed);
                    st.hwnd_cancel
                });
                if let Some(hc) = hwnd_cancel {
                    EnableWindow(hc, 0);
                }
                0
            }
            WM_NCDESTROY => {
                KillTimer(hwnd, TIMER_PROG_ANIM);
                unregister_modeless_hwnd(hwnd);
                drop(rc);
                drop(take_window_rc::<RefCell<ProgressWndState>>(hwnd));
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }))
    .unwrap_or(0)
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
        let mut init_st = Some(Rc::new(RefCell::new(ProgressWndState {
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
        })));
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
            (&mut init_st as *mut Option<Rc<RefCell<ProgressWndState>>>) as *const _,
        );
        if hwnd.is_null() {
            drop(init_st);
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
    let raw = Box::into_raw(Box::new(ProgressUpdatePayload {
        detail: detail.to_string(),
        subtext: subtext.to_string(),
        pct,
    }));
    unsafe {
        if PostMessageW(hwnd, WM_PROG_UPDATE, 0, raw as LPARAM) == 0 {
            drop(Box::from_raw(raw));
        }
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

impl Drop for RunHistoryDlgState {
    fn drop(&mut self) {
        unsafe {
            for h in [
                self.font,
                self.brush_bg,
                self.brush_edit,
                self.brush_hdr_bg,
                self.brush_hdr_hot_bg,
                self.brush_hdr_border,
            ] {
                if !h.is_null() {
                    DeleteObject(h);
                }
            }
        }
    }
}

unsafe extern "system" fn hist_list_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    dw_ref_data: usize,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        match msg {
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(hist_list_subclass_proc), uid_subclass);
                return DefSubclassProc(hwnd, msg, wparam, lparam);
            }
            WM_SETFOCUS | WM_KILLFOCUS => {
                InvalidateRect(hwnd, null(), 0);
            }
            WM_NOTIFY => {
                let hdr = &*(lparam as *const NMHDR);
                if hdr.code == NM_CUSTOMDRAW {
                    if let Some(rc) =
                        clone_window_rc::<RefCell<RunHistoryDlgState>>(dw_ref_data as HWND)
                    {
                        if let Ok(st) = rc.try_borrow() {
                            if hdr.hwndFrom == st.hwnd_header
                                && !st.hwnd_header.is_null()
                                && st.dark
                            {
                                let cd = &*(lparam as *const NMCUSTOMDRAW);
                                match cd.dwDrawStage {
                                    CDDS_PREPAINT => return CDRF_NOTIFYITEMDRAW,
                                    CDDS_ITEMPREPAINT => {
                                        let hdc = cd.hdc;
                                        let rc_hdr = cd.rc;
                                        let saved = SaveDC(hdc);
                                        let is_hot = (cd.uItemState & CDIS_HOT) != 0;
                                        FillRect(
                                            hdc,
                                            &rc_hdr,
                                            if is_hot {
                                                st.brush_hdr_hot_bg
                                            } else {
                                                st.brush_hdr_bg
                                            },
                                        );
                                        let border_r = RECT {
                                            left: (rc_hdr.right - 1).max(rc_hdr.left),
                                            top: rc_hdr.top + 3,
                                            right: rc_hdr.right,
                                            bottom: (rc_hdr.bottom - 3).max(rc_hdr.top + 3),
                                        };
                                        FillRect(hdc, &border_r, st.brush_hdr_border);
                                        let border_b = RECT {
                                            left: rc_hdr.left,
                                            top: (rc_hdr.bottom - 1).max(rc_hdr.top),
                                            right: rc_hdr.right,
                                            bottom: rc_hdr.bottom,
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
                                            left: rc_hdr.left + pad_x,
                                            top: rc_hdr.top,
                                            right: (rc_hdr.right - pad_x).max(rc_hdr.left + pad_x),
                                            bottom: rc_hdr.bottom,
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
                                        if saved != 0 {
                                            RestoreDC(hdc, saved);
                                        }
                                        return CDRF_SKIPDEFAULT;
                                    }
                                    _ => return CDRF_DODEFAULT,
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }))
    .unwrap_or(0)
}

fn populate_history_list(rc: &Rc<RefCell<RunHistoryDlgState>>) {
    let (hwnd_edit, hwnd_list, history) = {
        let Ok(st) = rc.try_borrow() else {
            return;
        };
        (st.hwnd_edit, st.hwnd_list, Arc::clone(&st.history))
    };
    if hwnd_list.is_null() {
        return;
    }
    let filter = edit_text(hwnd_edit);
    let rows = history
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sorted_entries(&filter);
    if let Ok(mut st) = rc.try_borrow_mut() {
        st.rows = rows.clone();
    }
    unsafe {
        SendMessageW(hwnd_list, WM_SETREDRAW, 0, 0);
        SendMessageW(hwnd_list, LVM_DELETEALLITEMS, 0, 0);
        for (idx, rec) in rows.iter().enumerate() {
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
            SendMessageW(hwnd_list, LVM_INSERTITEMW, 0, &item as *const _ as LPARAM);

            for (sub, text) in [(1, dir), (2, cnt), (3, dt)] {
                let mut w_sub = wide(&text);
                let mut sub_item: LVITEMW = std::mem::zeroed();
                sub_item.iSubItem = sub;
                sub_item.pszText = w_sub.as_mut_ptr();
                SendMessageW(
                    hwnd_list,
                    LVM_SETITEMTEXTW,
                    idx,
                    &sub_item as *const _ as LPARAM,
                );
            }
        }
        SendMessageW(hwnd_list, WM_SETREDRAW, 1, 0);
        InvalidateRect(hwnd_list, null(), 1);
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
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        match msg {
            WM_CREATE => {
                let cs = &*(lparam as *const CREATESTRUCTW);
                let slot = cs.lpCreateParams as *mut Option<Rc<RefCell<RunHistoryDlgState>>>;
                let Some(rc) = (!slot.is_null()).then(|| (*slot).take()).flatten() else {
                    return -1;
                };
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(Rc::clone(&rc)) as isize);

                let dpi = window_dpi(hwnd);
                let hinst = cs.hInstance;
                let (
                    dark,
                    font,
                    pal,
                    col_defs,
                    btn_labels,
                ) = {
                    let mut st = rc.borrow_mut();
                    st.hwnd = hwnd;
                    st.font = create_ui_font(dpi);
                    (
                        st.dark,
                        st.font,
                        st.pal,
                        [
                            (st.strings.col_name.clone(), scale(200, dpi), LVCFMT_LEFT),
                            (st.strings.col_path.clone(), scale(260, dpi), LVCFMT_LEFT),
                            (st.strings.col_count.clone(), scale(80, dpi), LVCFMT_RIGHT),
                            (st.strings.col_date.clone(), scale(125, dpi), LVCFMT_LEFT),
                        ],
                        [
                            (ID_BTN_OPEN, st.strings.btn_open.clone()),
                            (ID_BTN_PATH, st.strings.btn_path.clone()),
                            (ID_BTN_REMOVE, st.strings.btn_remove.clone()),
                            (ID_BTN_CLEAR, st.strings.btn_clear.clone()),
                            (ID_BTN_IMPORT, st.strings.btn_import.clone()),
                            (ID_BTN_CLOSE, st.strings.btn_close.clone()),
                        ],
                    )
                };
                apply_window_dark_mode(hwnd, dark);

                let hwnd_edit = CreateWindowExW(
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
                SendMessageW(hwnd_edit, WM_SETFONT, font as WPARAM, 1);
                apply_control_theme(hwnd_edit, dark);

                let hwnd_list = CreateWindowExW(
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
                SendMessageW(hwnd_list, WM_SETFONT, font as WPARAM, 1);
                SendMessageW(
                    hwnd_list,
                    LVM_SETEXTENDEDLISTVIEWSTYLE,
                    0,
                    (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as LPARAM,
                );
                apply_listview_theme(hwnd_list, dark, &pal);
                SendMessageW(hwnd_list, LVM_SETBKCOLOR, 0, pal.list_bg as LPARAM);
                SendMessageW(hwnd_list, LVM_SETTEXTBKCOLOR, 0, pal.list_bg as LPARAM);
                SendMessageW(hwnd_list, LVM_SETTEXTCOLOR, 0, pal.list_fg as LPARAM);
                let hwnd_header = SendMessageW(hwnd_list, LVM_GETHEADER, 0, 0) as HWND;
                if !hwnd_header.is_null() {
                    apply_control_theme(hwnd_header, dark);
                }

                for (idx, (title, width, fmt)) in col_defs.iter().enumerate() {
                    let mut wt = wide(title);
                    let mut col: LVCOLUMNW = std::mem::zeroed();
                    col.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_FMT;
                    col.fmt = *fmt;
                    col.cx = *width;
                    col.pszText = wt.as_mut_ptr();
                    SendMessageW(hwnd_list, LVM_INSERTCOLUMNW, idx, &col as *const _ as LPARAM);
                }

                let mut btn_hwnds = [null_mut(); 6];
                for (i, (id, label)) in btn_labels.iter().enumerate() {
                    let h = CreateWindowExW(
                        0,
                        wide("BUTTON").as_ptr(),
                        wide(label).as_ptr(),
                        WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
                        0,
                        0,
                        90,
                        26,
                        hwnd,
                        *id as _,
                        hinst,
                        null(),
                    );
                    SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
                    apply_control_theme(h, dark);
                    btn_hwnds[i] = h;
                }

                if let Ok(mut st) = rc.try_borrow_mut() {
                    st.hwnd_edit = hwnd_edit;
                    st.hwnd_list = hwnd_list;
                    st.hwnd_header = hwnd_header;
                    st.btn_open = btn_hwnds[0];
                    st.btn_path = btn_hwnds[1];
                    st.btn_remove = btn_hwnds[2];
                    st.btn_clear = btn_hwnds[3];
                    st.btn_import = btn_hwnds[4];
                    st.btn_close = btn_hwnds[5];
                    layout_history_dlg(&st);
                }
                let _ = SetWindowSubclass(
                    hwnd_list,
                    Some(hist_list_subclass_proc),
                    SUBCLASS_HIST_LIST,
                    hwnd as usize,
                );
                populate_history_list(&rc);
                SetFocus(hwnd_edit);
                0
            }
            WM_SIZE => {
                if let Some(rc) = clone_window_rc::<RefCell<RunHistoryDlgState>>(hwnd) {
                    if let Ok(st) = rc.try_borrow() {
                        layout_history_dlg(&st);
                    }
                }
                0
            }
            WM_ERASEBKGND => {
                if let Some(rc) = clone_window_rc::<RefCell<RunHistoryDlgState>>(hwnd) {
                    if let Ok(st) = rc.try_borrow() {
                        let mut rc_client: RECT = std::mem::zeroed();
                        GetClientRect(hwnd, &mut rc_client);
                        FillRect(wparam as HDC, &rc_client, st.brush_bg);
                        return 1;
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLORDLG => {
                if let Some(rc) = clone_window_rc::<RefCell<RunHistoryDlgState>>(hwnd) {
                    if let Ok(st) = rc.try_borrow() {
                        return st.brush_bg as LRESULT;
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLOREDIT => {
                if let Some(rc) = clone_window_rc::<RefCell<RunHistoryDlgState>>(hwnd) {
                    if let Ok(st) = rc.try_borrow() {
                        let hdc = wparam as HDC;
                        SetTextColor(hdc, st.pal.edit_fg);
                        SetBkColor(hdc, st.pal.edit_bg);
                        return st.brush_edit as LRESULT;
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLORBTN | WM_CTLCOLORSTATIC => {
                if let Some(rc) = clone_window_rc::<RefCell<RunHistoryDlgState>>(hwnd) {
                    if let Ok(st) = rc.try_borrow() {
                        let hdc = wparam as HDC;
                        SetTextColor(hdc, st.pal.edit_fg);
                        SetBkColor(hdc, st.pal.win_bg);
                        return st.brush_bg as LRESULT;
                    }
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
                if let Some(rc) = clone_window_rc::<RefCell<RunHistoryDlgState>>(hwnd) {
                    let id = wparam & 0xFFFF;
                    let code = ((wparam >> 16) & 0xFFFF) as u32;
                    if id == ID_DLG_EDIT && code == EN_CHANGE {
                        populate_history_list(&rc);
                    } else if id == ID_BTN_OPEN {
                        let open_info = rc.try_borrow().ok().and_then(|st| {
                            let rec = selected_record(&st)?;
                            Some((rec.full_path, Arc::clone(&st.history), st.owner))
                        });
                        if let Some((full_path, history, owner)) = open_info {
                            open_item(hwnd, &full_path);
                            history.lock().unwrap_or_else(|e| e.into_inner()).record_run(&full_path);
                            if IsWindow(hwnd) != 0 {
                                populate_history_list(&rc);
                            }
                            PostMessageW(owner, WM_RUN_HISTORY_CHANGED, 0, 0);
                        }
                    } else if id == ID_BTN_PATH {
                        let path_opt = rc
                            .try_borrow()
                            .ok()
                            .and_then(|st| selected_record(&st).map(|r| r.full_path));
                        if let Some(full_path) = path_opt {
                            open_in_explorer(hwnd, &full_path);
                        }
                    } else if id == ID_BTN_REMOVE {
                        let rem_info = rc.try_borrow().ok().and_then(|st| {
                            let rec = selected_record(&st)?;
                            Some((rec.full_path, Arc::clone(&st.history), st.owner))
                        });
                        if let Some((full_path, history, owner)) = rem_info {
                            history.lock().unwrap_or_else(|e| e.into_inner()).remove(&full_path);
                            populate_history_list(&rc);
                            PostMessageW(owner, WM_RUN_HISTORY_CHANGED, 0, 0);
                        }
                    } else if id == ID_BTN_CLEAR {
                        let clr_info = rc
                            .try_borrow()
                            .ok()
                            .map(|st| (Arc::clone(&st.history), st.owner));
                        if let Some((history, owner)) = clr_info {
                            history.lock().unwrap_or_else(|e| e.into_inner()).clear();
                            populate_history_list(&rc);
                            PostMessageW(owner, WM_RUN_HISTORY_CHANGED, 0, 0);
                        }
                    } else if id == ID_BTN_IMPORT {
                        let imp_info = rc.try_borrow().ok().map(|st| {
                            (
                                st.strings.import_title.clone(),
                                st.strings.import_ok.clone(),
                                st.strings.import_fail.clone(),
                                st.strings.import_msg_title.clone(),
                                st.strings.ok_btn.clone(),
                                st.dark,
                                Arc::clone(&st.history),
                                st.owner,
                            )
                        });
                        if let Some((
                            import_title,
                            import_ok,
                            import_fail,
                            import_msg_title,
                            ok_btn,
                            dark,
                            history,
                            owner,
                        )) = imp_info
                        {
                            let mut filter: Vec<u16> =
                                "Everything Run History (*.csv)\0*.csv\0All Files (*.*)\0*.*\0\0"
                                    .encode_utf16()
                                    .collect();
                            if !filter.ends_with(&[0, 0]) {
                                filter.push(0);
                                filter.push(0);
                            }
                            let title = wide(&import_title);
                            let mut file_buf = vec![0u16; 32768];
                            let mut ofn: OPENFILENAMEW = std::mem::zeroed();
                            ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
                            ofn.hwndOwner = hwnd;
                            ofn.lpstrFilter = filter.as_ptr();
                            ofn.lpstrFile = file_buf.as_mut_ptr();
                            ofn.nMaxFile = file_buf.len() as u32;
                            ofn.lpstrTitle = title.as_ptr();
                            ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
                            if GetOpenFileNameW(&mut ofn) != 0 {
                                let nul = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
                                let p = std::path::PathBuf::from(String::from_utf16_lossy(&file_buf[..nul]));
                                let p_str = p.display().to_string();
                                let msg_txt = match history
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .import_everything_csv(&p)
                                {
                                    Ok(n) => import_ok
                                        .replace("{count}", &n.to_string())
                                        .replace("{path}", &p_str),
                                    Err(e) => import_fail
                                        .replace("{path}", &p_str)
                                        .replace("{err}", &e.to_string()),
                                };
                                if IsWindow(hwnd) != 0 {
                                    populate_history_list(&rc);
                                }
                                PostMessageW(owner, WM_RUN_HISTORY_CHANGED, 0, 0);
                                if IsWindow(hwnd) != 0 {
                                    show_info_window(
                                        hwnd,
                                        "history_import",
                                        &import_msg_title,
                                        &msg_txt,
                                        dark,
                                        &ok_btn,
                                    );
                                }
                            }
                        }
                    } else if id == ID_BTN_CLOSE {
                        DestroyWindow(hwnd);
                    }
                }
                0
            }
            WM_NOTIFY => {
                if let Some(rc) = clone_window_rc::<RefCell<RunHistoryDlgState>>(hwnd) {
                    let hdr = &*(lparam as *const NMHDR);
                    if hdr.idFrom == ID_DLG_LIST && hdr.code == NM_DBLCLK {
                        let open_info = rc.try_borrow().ok().and_then(|st| {
                            let rec = selected_record(&st)?;
                            Some((rec.full_path, Arc::clone(&st.history), st.owner))
                        });
                        if let Some((full_path, history, owner)) = open_info {
                            open_item(hwnd, &full_path);
                            history.lock().unwrap_or_else(|e| e.into_inner()).record_run(&full_path);
                            if IsWindow(hwnd) != 0 {
                                populate_history_list(&rc);
                            }
                            PostMessageW(owner, WM_RUN_HISTORY_CHANGED, 0, 0);
                        }
                        return 0;
                    }
                    if hdr.idFrom == ID_DLG_LIST && hdr.code == NM_CUSTOMDRAW {
                        if let Ok(st) = rc.try_borrow() {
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
                }
                0
            }
            WM_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            WM_NCDESTROY => {
                unregister_modeless_hwnd(hwnd);
                drop(take_window_rc::<RefCell<RunHistoryDlgState>>(hwnd));
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }))
    .unwrap_or(0)
}

pub fn open_run_history_window(
    parent: HWND,
    history: Arc<Mutex<RunHistory>>,
    dark: bool,
    i18n: &I18n,
) {
    if let Some(existing) = find_existing_dialog("run_history") {
        unsafe {
            if let Some(rc) = clone_window_rc::<RefCell<RunHistoryDlgState>>(existing) {
                populate_history_list(&rc);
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

        let mut init_state = Some(Rc::new(RefCell::new(RunHistoryDlgState {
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
        })));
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
            (&mut init_state as *mut Option<Rc<RefCell<RunHistoryDlgState>>>) as *const _,
        );
        if hwnd.is_null() {
            drop(init_state);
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
// 4. Modeless Explorer-Style F2 Rename Window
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
    skip_ext: bool,
    prompt_text: String,
    ok_label: String,
    cancel_label: String,
    dark: bool,
}

impl Drop for RenameWndState {
    fn drop(&mut self) {
        unsafe {
            for h in [self.font, self.brush_bg, self.brush_edit] {
                if !h.is_null() {
                    DeleteObject(h);
                }
            }
        }
    }
}

unsafe extern "system" fn rename_edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    dw_ref_data: usize,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(rename_edit_subclass_proc), uid_subclass);
            return DefSubclassProc(hwnd, msg, wparam, lparam);
        }
        if msg == WM_CHAR && wparam == 0x7F {
            return 0;
        }
        if msg == WM_KEYDOWN {
            let vk = wparam as u16;
            if vk == VK_RETURN {
                let dlg = dw_ref_data as HWND;
                if !dlg.is_null() {
                    PostMessageW(dlg, WM_COMMAND, ID_REN_OK, 0);
                }
                return 0;
            }
            let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
            let alt = GetKeyState(VK_MENU as i32) < 0;
            let shift = GetKeyState(VK_SHIFT as i32) < 0;
            if ctrl && !alt && !shift && (vk == VK_BACK || vk == VK_DELETE) && edit_delete_word(hwnd, vk == VK_BACK) {
                return 0;
            }
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }))
    .unwrap_or(0)
}

unsafe extern "system" fn rename_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if msg == WM_CREATE {
            let cs = &*(lparam as *const CREATESTRUCTW);
            let slot = cs.lpCreateParams as *mut Option<Rc<RefCell<RenameWndState>>>;
            let Some(rc) = (!slot.is_null()).then(|| (*slot).take()).flatten() else {
                return -1;
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(Rc::clone(&rc)) as isize);

            let dpi = window_dpi(hwnd);
            let hinst = cs.hInstance;
            let (dark, font, prompt_text, init_name, ok_label, cancel_label, is_dir, skip_ext) = {
                let mut st = rc.borrow_mut();
                st.hwnd = hwnd;
                st.font = create_ui_font(dpi);
                (
                    st.dark,
                    st.font,
                    st.prompt_text.clone(),
                    st.init_name.clone(),
                    st.ok_label.clone(),
                    st.cancel_label.clone(),
                    st.is_dir,
                    st.skip_ext,
                )
            };
            apply_window_dark_mode(hwnd, dark);

            let pad = scale(14, dpi);
            let cw = scale(420, dpi);
            let lbl = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide(&prompt_text).as_ptr(),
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
            SendMessageW(lbl, WM_SETFONT, font as WPARAM, 1);

            let hwnd_edit = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("EDIT").as_ptr(),
                wide(&init_name).as_ptr(),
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
            SendMessageW(hwnd_edit, WM_SETFONT, font as WPARAM, 1);
            apply_control_theme(hwnd_edit, dark);
            let _ = SetWindowSubclass(
                hwnd_edit,
                Some(rename_edit_subclass_proc),
                SUBCLASS_RENAME_EDIT,
                hwnd as usize,
            );

            let by = scale(78, dpi);
            let bw = scale(90, dpi);
            let bh = scale(28, dpi);
            let hwnd_ok = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide(&ok_label).as_ptr(),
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
            SendMessageW(hwnd_ok, WM_SETFONT, font as WPARAM, 1);
            apply_control_theme(hwnd_ok, dark);

            let hwnd_cancel = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide(&cancel_label).as_ptr(),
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
            SendMessageW(hwnd_cancel, WM_SETFONT, font as WPARAM, 1);
            apply_control_theme(hwnd_cancel, dark);

            if let Ok(mut st) = rc.try_borrow_mut() {
                st.hwnd_edit = hwnd_edit;
                st.hwnd_ok = hwnd_ok;
                st.hwnd_cancel = hwnd_cancel;
            }

            SetFocus(hwnd_edit);
            // Explorer convention: for files with an extension, pre-select stem only when enabled; otherwise select all.
            let sel_end = if !is_dir && skip_ext {
                if let Some(dot) = init_name.rfind('.') {
                    if dot > 0 {
                        init_name[..dot].encode_utf16().count() as isize
                    } else {
                        -1
                    }
                } else {
                    -1
                }
            } else {
                -1
            };
            SendMessageW(hwnd_edit, EM_SETSEL, 0, sel_end);
            return 0;
        }

        let Some(rc) = clone_window_rc::<RefCell<RenameWndState>>(hwnd) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };

        match msg {
            WM_ERASEBKGND => {
                if let Ok(st) = rc.try_borrow() {
                    let mut rc_client: RECT = std::mem::zeroed();
                    GetClientRect(hwnd, &mut rc_client);
                    FillRect(wparam as HDC, &rc_client, st.brush_bg);
                    return 1;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLORDLG => {
                if let Ok(st) = rc.try_borrow() {
                    return st.brush_bg as LRESULT;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
                if let Ok(st) = rc.try_borrow() {
                    let hdc = wparam as HDC;
                    SetTextColor(hdc, st.pal.edit_fg);
                    SetBkColor(hdc, st.pal.win_bg);
                    return st.brush_bg as LRESULT;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLOREDIT => {
                if let Ok(st) = rc.try_borrow() {
                    let hdc = wparam as HDC;
                    SetTextColor(hdc, st.pal.edit_fg);
                    SetBkColor(hdc, st.pal.edit_bg);
                    return st.brush_edit as LRESULT;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            DM_GETDEFID => def_id_result(ID_REN_OK),
            WM_COMMAND => {
                let id = wparam & 0xFFFF;
                if id == ID_REN_OK || id == IDOK_CMD {
                    let apply_info = rc
                        .try_borrow()
                        .ok()
                        .map(|st| (st.hwnd_edit, st.owner, st.old_path.clone(), st.is_dir));
                    if let Some((hwnd_edit, owner, old_path, is_dir)) = apply_info {
                        let new_name = edit_text(hwnd_edit);
                        let payload = Box::into_raw(Box::new(RenameApplyPayload {
                            old_path,
                            new_name,
                            is_dir,
                        }));
                        if PostMessageW(owner, WM_RENAME_APPLY, 1, payload as isize) == 0 {
                            drop(Box::from_raw(payload));
                        }
                    }
                    DestroyWindow(hwnd);
                } else if id == ID_REN_CANCEL || id == IDCANCEL_CMD {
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
                drop(rc);
                drop(take_window_rc::<RefCell<RenameWndState>>(hwnd));
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }))
    .unwrap_or(0)
}

pub fn open_rename_window(
    parent: HWND,
    full_path: &str,
    name: &str,
    is_dir: bool,
    skip_ext: bool,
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
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(rename_wnd_proc),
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
    let mut init_state = Some(Rc::new(RefCell::new(RenameWndState {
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
        skip_ext,
        prompt_text: i18n.t("dlg.rename.prompt").to_string(),
        ok_label: i18n.t("dlg.btn.ok").to_string(),
        cancel_label: i18n.t("dlg.hotkey.btn.cancel").to_string(),
        dark,
    })));

    unsafe {
        let dpi = window_dpi(parent);
        let win_w = scale(466, dpi);
        let win_h = scale(160, dpi);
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
            (&mut init_state as *mut Option<Rc<RefCell<RenameWndState>>>) as *const _,
        );
        if hwnd.is_null() {
            drop(init_state);
            return;
        }
        register_modeless_hwnd("rename", hwnd);
        center_on_parent(hwnd, parent, win_w, win_h);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        InvalidateRect(hwnd, null(), 1);
    }
}

struct RunCountWndState {
    hwnd: HWND,
    owner: HWND,
    hwnd_edit: HWND,
    hwnd_ok: HWND,
    hwnd_cancel: HWND,
    font: HFONT,
    pal: ThemePalette,
    brush_bg: HBRUSH,
    brush_edit: HBRUSH,
    full_path: String,
    init_count: u32,
    prompt_text: String,
    ok_label: String,
    cancel_label: String,
    dark: bool,
}

impl Drop for RunCountWndState {
    fn drop(&mut self) {
        unsafe {
            for h in [self.font, self.brush_bg, self.brush_edit] {
                if !h.is_null() {
                    DeleteObject(h);
                }
            }
        }
    }
}

unsafe extern "system" fn run_count_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if msg == WM_CREATE {
            let cs = &*(lparam as *const CREATESTRUCTW);
            let slot = cs.lpCreateParams as *mut Option<Rc<RefCell<RunCountWndState>>>;
            let Some(rc) = (!slot.is_null()).then(|| (*slot).take()).flatten() else {
                return -1;
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(Rc::clone(&rc)) as isize);

            let dpi = window_dpi(hwnd);
            let hinst = GetModuleHandleW(null());
            let (dark, font, prompt_text, init_count, ok_label, cancel_label) = {
                let mut st = rc.borrow_mut();
                st.hwnd = hwnd;
                st.font = create_ui_font(dpi);
                (
                    st.dark,
                    st.font,
                    st.prompt_text.clone(),
                    st.init_count,
                    st.ok_label.clone(),
                    st.cancel_label.clone(),
                )
            };
            apply_window_dark_mode(hwnd, dark);

            let mut rc_client: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc_client);
            let pad = scale(14, dpi);
            let cw = (rc_client.right - rc_client.left - pad * 2).max(200);

            let lbl = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide(&prompt_text).as_ptr(),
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
            SendMessageW(lbl, WM_SETFONT, font as WPARAM, 1);

            let hwnd_edit = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("EDIT").as_ptr(),
                wide(&init_count.to_string()).as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32 | ES_NUMBER as u32,
                pad,
                scale(40, dpi),
                cw,
                scale(26, dpi),
                hwnd,
                ID_RC_EDIT as _,
                hinst,
                null(),
            );
            SendMessageW(hwnd_edit, WM_SETFONT, font as WPARAM, 1);
            apply_control_theme(hwnd_edit, dark);

            let by = scale(78, dpi);
            let bw = scale(90, dpi);
            let bh = scale(28, dpi);
            let hwnd_ok = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide(&ok_label).as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
                pad + cw - bw * 2 - scale(10, dpi),
                by,
                bw,
                bh,
                hwnd,
                ID_RC_OK as _,
                hinst,
                null(),
            );
            SendMessageW(hwnd_ok, WM_SETFONT, font as WPARAM, 1);
            apply_control_theme(hwnd_ok, dark);

            let hwnd_cancel = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide(&cancel_label).as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
                pad + cw - bw,
                by,
                bw,
                bh,
                hwnd,
                ID_RC_CANCEL as _,
                hinst,
                null(),
            );
            SendMessageW(hwnd_cancel, WM_SETFONT, font as WPARAM, 1);
            apply_control_theme(hwnd_cancel, dark);

            if let Ok(mut st) = rc.try_borrow_mut() {
                st.hwnd_edit = hwnd_edit;
                st.hwnd_ok = hwnd_ok;
                st.hwnd_cancel = hwnd_cancel;
            }

            SetFocus(hwnd_edit);
            SendMessageW(hwnd_edit, EM_SETSEL, 0, -1);
            return 0;
        }

        let Some(rc) = clone_window_rc::<RefCell<RunCountWndState>>(hwnd) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };

        match msg {
            WM_ERASEBKGND => {
                if let Ok(st) = rc.try_borrow() {
                    let mut rc_client: RECT = std::mem::zeroed();
                    GetClientRect(hwnd, &mut rc_client);
                    FillRect(wparam as HDC, &rc_client, st.brush_bg);
                    return 1;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLORDLG | WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
                if let Ok(st) = rc.try_borrow() {
                    let hdc = wparam as HDC;
                    SetTextColor(hdc, st.pal.edit_fg);
                    SetBkColor(hdc, st.pal.win_bg);
                    return st.brush_bg as LRESULT;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLOREDIT => {
                if let Ok(st) = rc.try_borrow() {
                    let hdc = wparam as HDC;
                    SetTextColor(hdc, st.pal.edit_fg);
                    SetBkColor(hdc, st.pal.edit_bg);
                    return st.brush_edit as LRESULT;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            DM_GETDEFID => def_id_result(ID_RC_OK),
            WM_COMMAND => {
                let id = wparam & 0xFFFF;
                if id == ID_RC_OK || id == IDOK_CMD {
                    let apply_info = rc.try_borrow().ok().map(|st| {
                        (st.hwnd_edit, st.owner, st.full_path.clone(), st.init_count)
                    });
                    if let Some((hwnd_edit, owner, full_path, init_count)) = apply_info {
                        let raw_txt = edit_text(hwnd_edit);
                        let count = raw_txt.trim().parse::<u32>().unwrap_or(init_count);
                        let raw = Box::into_raw(Box::new((full_path, count)));
                        if PostMessageW(owner, WM_SET_RUN_COUNT, 1, raw as LPARAM) == 0 {
                            drop(Box::from_raw(raw));
                        }
                    }
                    DestroyWindow(hwnd);
                    return 0;
                }
                if id == ID_RC_CANCEL || id == IDCANCEL_CMD {
                    DestroyWindow(hwnd);
                    return 0;
                }
                0
            }
            WM_KEYDOWN => {
                if wparam as u16 == VK_ESCAPE {
                    DestroyWindow(hwnd);
                    return 0;
                }
                if wparam as u16 == VK_RETURN {
                    PostMessageW(hwnd, WM_COMMAND, ID_RC_OK, 0);
                    return 0;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            WM_NCDESTROY => {
                unregister_modeless_hwnd(hwnd);
                drop(rc);
                drop(take_window_rc::<RefCell<RunCountWndState>>(hwnd));
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }))
    .unwrap_or(0)
}

pub fn open_set_run_count_window(
    parent: HWND,
    full_path: &str,
    current_count: u32,
    dark: bool,
    i18n: &I18n,
) {
    if let Some(existing) = find_existing_dialog("set_run_count") {
        unsafe {
            DestroyWindow(existing);
        }
    }
    let cls_name = wide("LighthingRunCountDlg");
    let hinst = unsafe { GetModuleHandleW(null()) };
    REG_RUN_COUNT_CLS.call_once(|| unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(run_count_wnd_proc),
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

    let name = Path::new(full_path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| full_path.to_string());
    let pal = ThemePalette::for_mode(dark, HighlightStyle::BoldSubtle);
    let mut init_state = Some(Rc::new(RefCell::new(RunCountWndState {
        hwnd: null_mut(),
        owner: parent,
        hwnd_edit: null_mut(),
        hwnd_ok: null_mut(),
        hwnd_cancel: null_mut(),
        font: null_mut(),
        pal,
        brush_bg: unsafe { CreateSolidBrush(pal.win_bg) },
        brush_edit: unsafe { CreateSolidBrush(pal.edit_bg) },
        full_path: full_path.to_string(),
        init_count: current_count,
        prompt_text: i18n.tf("dlg.run_count.prompt", &[("name", &name)]),
        ok_label: i18n.t("dlg.btn.ok").to_string(),
        cancel_label: i18n.t("dlg.hotkey.btn.cancel").to_string(),
        dark,
    })));

    unsafe {
        let dpi = window_dpi(parent);
        let win_w = scale(420, dpi);
        let win_h = scale(160, dpi);
        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            wide(i18n.t("dlg.run_count.title")).as_ptr(),
            WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
            0,
            0,
            win_w,
            win_h,
            parent,
            null_mut(),
            hinst,
            (&mut init_state as *mut Option<Rc<RefCell<RunCountWndState>>>) as *const _,
        );
        if hwnd.is_null() {
            drop(init_state);
            return;
        }
        register_modeless_hwnd("set_run_count", hwnd);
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
        SyncPhase::CatchingUp => "Catching Up",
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

    let mut body = i18n.tf(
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
    );
    let is_zh = i18n.lang_code().starts_with("zh");
    let (catchup_str, cursor_str, _) = format_catchup_and_cursor(sync_snap, index_path, is_zh);
    body.push_str(&format!(
        "\r\n[Startup Catch-Up]\r\nCatch-Up: {catchup_str}\r\nUSN Cursor: {cursor_str}\r\n"
    ));
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply_ctrl_backspace(s: &str) -> String {
        let caret = s.encode_utf16().count();
        let start = prev_word_delete_start_utf16(s, caret);
        let units: Vec<u16> = s.encode_utf16().take(start).collect();
        String::from_utf16_lossy(&units)
    }

    fn apply_ctrl_delete_at(s: &str, caret_u16: usize) -> String {
        let end = next_word_delete_end_utf16(s, caret_u16);
        let mut units: Vec<u16> = s.encode_utf16().take(caret_u16).collect();
        units.extend(s.encode_utf16().skip(end));
        String::from_utf16_lossy(&units)
    }

    #[test]
    fn edit_ctrl_backspace_and_delete_word_boundaries() {
        // Step-by-step Ctrl+Backspace on mixed date/wildcard query
        let s = "yesterday *.MP4";
        let s1 = apply_ctrl_backspace(s);
        assert_eq!(s1, "yesterday *.");
        let s2 = apply_ctrl_backspace(&s1);
        assert_eq!(s2, "yesterday ");
        let s3 = apply_ctrl_backspace(&s2);
        assert_eq!(s3, "");

        // Chinese & trailing whitespace
        assert_eq!(apply_ctrl_backspace("今天 报告"), "今天 ");
        assert_eq!(apply_ctrl_backspace("hello   "), "");
        assert_eq!(apply_ctrl_backspace("   "), "");
        assert_eq!(apply_ctrl_backspace(r"D:\src\main.rs"), r"D:\src\main.");

        // Surrogate pair (non-BMP emoji, 2 UTF-16 code units) + ASCII
        let emo = "hi 😀 world";
        let e1 = apply_ctrl_backspace(emo);
        assert_eq!(e1, "hi 😀 ");
        let e2 = apply_ctrl_backspace(&e1);
        assert_eq!(e2, "hi ");
        let e3 = apply_ctrl_backspace(&e2);
        assert_eq!(e3, "");

        // Forward Ctrl+Delete
        assert_eq!(apply_ctrl_delete_at("yesterday *.MP4", 0), "*.MP4");
        assert_eq!(apply_ctrl_delete_at("   abc", 0), "abc");
    }

    #[test]
    fn dm_getdefid_encodes_dc_hasdefid_and_control_id() {
        let res = def_id_result(ID_REN_OK) as usize;
        assert_eq!((res >> 16) & 0xFFFF, DC_HASDEFID);
        assert_eq!(res & 0xFFFF, ID_REN_OK);
    }
}
