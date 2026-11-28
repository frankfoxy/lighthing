use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, Once};

use lighthing_core::{DeltaOverlay, HybridEngine, ProcessMem};
use lighthing_ntfs::{SyncPhase, SyncSnapshot};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, InvalidateRect, SetBkColor, SetTextColor,
    COLOR_WINDOW, HBRUSH, HDC, HFONT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Controls::{
    LVCF_FMT, LVCF_TEXT, LVCF_WIDTH, LVCFMT_LEFT, LVCFMT_RIGHT, LVCOLUMNW, LVIF_TEXT, LVITEMW,
    LVM_DELETEALLITEMS, LVM_INSERTCOLUMNW, LVM_INSERTITEMW, LVM_SETEXTENDEDLISTVIEWSTYLE,
    LVM_SETITEMTEXTW, LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT, LVS_REPORT, LVS_SHOWSELALWAYS,
    WC_LISTVIEWW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetKeyState, SetFocus, VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_MENU, VK_RWIN,
    VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetClientRect, GetMessageW, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, LoadCursorW, MessageBoxW, MoveWindow, PostQuitMessage, RegisterClassExW,
    SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SetWindowTextW,
    ShowWindow, TranslateMessage, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_PUSHBUTTON,
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, EN_CHANGE, ES_AUTOHSCROLL, ES_CENTER, ES_READONLY,
    GWLP_USERDATA, GWLP_WNDPROC, IDC_ARROW, MB_ICONINFORMATION, MB_OK, MSG, SWP_NOSIZE,
    SWP_NOZORDER, SW_SHOW, WNDCLASSEXW, WNDPROC, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CREATE,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_NOTIFY, WM_SETFONT, WM_SIZE, WM_SYSCHAR,
    WM_SYSKEYDOWN, WS_BORDER,
    WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME,
    WS_OVERLAPPEDWINDOW, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

use crate::config::{AppConfig, KeyChord};
use crate::history::{RunHistory, RunRecord};
use crate::i18n::I18n;
use crate::shell::{open_in_explorer, open_item};
use crate::theme::{
    apply_control_theme, apply_window_dark_mode, create_ui_font, create_ui_font_bold,
    load_app_icon, rgb, scale, wide, window_dpi,
};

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

const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;
const BST_UNCHECKED: WPARAM = 0;
const BST_CHECKED: WPARAM = 1;
const WM_CTLCOLORBTN: u32 = 0x0135;
const WM_CTLCOLORDLG: u32 = 0x0136;
const WM_CTLCOLOREDIT: u32 = 0x0133;
const WM_CTLCOLORSTATIC: u32 = 0x0138;
const WM_GETDLGCODE: u32 = 0x0087;
const DLGC_WANTALLKEYS: LRESULT = 0x0004;

const LVM_GETNEXTITEM: u32 = 0x100C;
const LVNI_SELECTED: usize = 0x0002;
const NM_DBLCLK: u32 = (-3i32) as u32;
const WM_SETREDRAW: u32 = 0x000B;

static REG_HISTORY_CLS: Once = Once::new();
static REG_HOTKEY_CLS: Once = Once::new();
static ORIG_HK_EDIT_PROC: AtomicIsize = AtomicIsize::new(0);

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
}

struct RunHistoryDlgState {
    hwnd: HWND,
    hwnd_edit: HWND,
    hwnd_list: HWND,
    btn_open: HWND,
    btn_path: HWND,
    btn_remove: HWND,
    btn_clear: HWND,
    btn_import: HWND,
    btn_close: HWND,
    font: HFONT,
    dark: bool,
    history: Arc<Mutex<RunHistory>>,
    rows: Vec<RunRecord>,
    strings: HistoryDlgStrings,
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

fn layout_dlg(st: &RunHistoryDlgState) {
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

            st.hwnd_list = CreateWindowExW(
                0,
                WC_LISTVIEWW,
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_BORDER | WS_VSCROLL | LVS_REPORT | LVS_SHOWSELALWAYS,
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
            apply_control_theme(st.hwnd_list, st.dark);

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
                *slot = h;
            }

            layout_dlg(st);
            populate_history_list(st);
            SetFocus(st.hwnd_edit);
            0
        }
        WM_SIZE => {
            if !ptr.is_null() {
                layout_dlg(&*ptr);
            }
            0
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
                    }
                } else if id == ID_BTN_PATH {
                    if let Some(rec) = selected_record(st) {
                        open_in_explorer(hwnd, &rec.full_path);
                    }
                } else if id == ID_BTN_REMOVE {
                    if let Some(rec) = selected_record(st) {
                        st.history.lock().unwrap().remove(&rec.full_path);
                        populate_history_list(st);
                    }
                } else if id == ID_BTN_CLEAR {
                    st.history.lock().unwrap().clear();
                    populate_history_list(st);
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
                        MessageBoxW(
                            hwnd,
                            wide(&msg).as_ptr(),
                            wide(&st.strings.import_msg_title).as_ptr(),
                            MB_OK | MB_ICONINFORMATION,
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
                let hdr = &*(lparam as *const windows_sys::Win32::UI::Controls::NMHDR);
                if hdr.idFrom == ID_DLG_LIST && hdr.code == NM_DBLCLK {
                    if let Some(rec) = selected_record(st) {
                        open_item(hwnd, &rec.full_path);
                        st.history.lock().unwrap().record_run(&rec.full_path);
                        populate_history_list(st);
                    }
                }
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            if !ptr.is_null() {
                let st = &mut *ptr;
                if !st.font.is_null() {
                    DeleteObject(st.font);
                    st.font = null_mut();
                }
            }
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn show_run_history_dialog(
    parent: HWND,
    history: Arc<Mutex<RunHistory>>,
    dark: bool,
    i18n: &I18n,
) {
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

        let mut state = Box::new(RunHistoryDlgState {
            hwnd: null_mut(),
            hwnd_edit: null_mut(),
            hwnd_list: null_mut(),
            btn_open: null_mut(),
            btn_path: null_mut(),
            btn_remove: null_mut(),
            btn_clear: null_mut(),
            btn_import: null_mut(),
            btn_close: null_mut(),
            font: null_mut(),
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
            },
        });

        EnableWindow(parent, 0);
        let st_ptr = &mut *state as *mut RunHistoryDlgState;
        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            wide(i18n.t("dlg.history.title")).as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_VISIBLE,
            180,
            150,
            780,
            470,
            parent,
            null_mut(),
            hinst,
            st_ptr as *const _,
        );
        if !hwnd.is_null() {
            ShowWindow(hwnd, SW_SHOW);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                if msg.hwnd == hwnd && msg.message == WM_KEYDOWN && msg.wParam as u16 == VK_ESCAPE
                {
                    DestroyWindow(hwnd);
                    continue;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        EnableWindow(parent, 1);
        SetForegroundWindow(parent);
    }
}

pub fn show_shortcuts_dialog(hwnd: HWND, cfg: &AppConfig, i18n: &I18n) {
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
    unsafe {
        MessageBoxW(
            hwnd,
            wide(&text).as_ptr(),
            wide(i18n.t("dlg.shortcuts.title")).as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

struct HotkeyDlgState {
    result: Option<String>,
    closed: bool,
    chord: Option<KeyChord>,
    hwnd: HWND,
    hwnd_edit: HWND,
    hwnd_ctrl: HWND,
    hwnd_alt: HWND,
    hwnd_shift: HWND,
    hwnd_win: HWND,
    font: HFONT,
    font_bold: HFONT,
    bg_color: u32,
    fg_color: u32,
    edit_bg: u32,
    edit_fg: u32,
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
            // Pure modifier key press: let the user combine with a primary key without mutating chord yet.
            if matches!(
                vk,
                0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5
            ) {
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
                        st.closed = true;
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
    let orig_ptr = ORIG_HK_EDIT_PROC.load(Ordering::Acquire);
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
        let orig = SetWindowLongPtrW(
            st.hwnd_edit,
            GWLP_WNDPROC,
            hotkey_edit_wnd_proc as *const () as isize,
        );
        if orig != 0 {
            let _ = ORIG_HK_EDIT_PROC.compare_exchange(
                0,
                orig,
                Ordering::Release,
                Ordering::Relaxed,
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
            SetTextColor(hdc, st.fg_color);
            SetBkColor(hdc, st.bg_color);
            st.brush_bg as LRESULT
        }
        WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            SetTextColor(hdc, st.edit_fg);
            SetBkColor(hdc, st.edit_bg);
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
                    st.result = Some(
                        st.chord
                            .map_or_else(|| String::from("none"), |c| c.format()),
                    );
                    st.closed = true;
                    DestroyWindow(hwnd);
                }
                ID_HK_CANCEL => {
                    st.closed = true;
                    DestroyWindow(hwnd);
                }
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            st.closed = true;
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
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
            st.closed = true;
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn show_global_hotkey_dialog(
    parent: HWND,
    current: &str,
    dark: bool,
    i18n: &I18n,
) -> Option<String> {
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
            hbrBackground: COLOR_WINDOW as _,
            lpszMenuName: null(),
            lpszClassName: cls_name.as_ptr(),
            hIconSm: icon,
        };
        RegisterClassExW(&wc);
    });

    let (bg_color, fg_color, edit_bg, edit_fg) = if dark {
        (
            rgb(30, 34, 42),
            rgb(232, 236, 242),
            rgb(20, 23, 29),
            rgb(245, 247, 250),
        )
    } else {
        (
            rgb(245, 246, 248),
            rgb(24, 30, 41),
            rgb(255, 255, 255),
            rgb(15, 23, 42),
        )
    };

    let mut state = Box::new(HotkeyDlgState {
        result: None,
        closed: false,
        chord: KeyChord::parse(current),
        hwnd: null_mut(),
        hwnd_edit: null_mut(),
        hwnd_ctrl: null_mut(),
        hwnd_alt: null_mut(),
        hwnd_shift: null_mut(),
        hwnd_win: null_mut(),
        font: null_mut(),
        font_bold: null_mut(),
        bg_color,
        fg_color,
        edit_bg,
        edit_fg,
        brush_bg: unsafe { CreateSolidBrush(bg_color) },
        brush_edit: unsafe { CreateSolidBrush(edit_bg) },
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
        let hwnd = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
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
            &mut *state as *mut HotkeyDlgState as *const _,
        );
        if hwnd.is_null() {
            return None;
        }
        let mut prc: RECT = std::mem::zeroed();
        GetWindowRect(parent, &mut prc);
        let x = prc.left + ((prc.right - prc.left - win_w) / 2);
        let y = prc.top + ((prc.bottom - prc.top - win_h) / 2);
        SetWindowPos(hwnd, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER);

        EnableWindow(parent, 0);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        InvalidateRect(hwnd, null(), 1);

        let mut msg: MSG = std::mem::zeroed();
        while !state.closed && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        EnableWindow(parent, 1);
        SetForegroundWindow(parent);
    }

    state.result
}

#[allow(clippy::too_many_arguments)]
pub fn show_index_info_dialog(
    hwnd: HWND,
    engine: &HybridEngine,
    overlay: &DeltaOverlay,
    sync_snap: Option<&SyncSnapshot>,
    wal_frames: u64,
    wal_bytes: u64,
    has_bak: bool,
    recovered_from_bak: bool,
    index_path: &Path,
    cfg: &AppConfig,
    i18n: &I18n,
) {
    let h = engine.header();
    let mem = ProcessMem::current();
    let py_status = match engine.pinyin_indexed_entries() {
        Some(cnt) => i18n.tf(
            "dlg.index_info.py_active",
            &[
                ("count", &cnt.to_string()),
                ("mib", &format!("{:.2}", engine.pinyin_memory_bytes() as f64 / 1048576.0)),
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
        if cfg.auto_refresh { SyncPhase::Live } else { SyncPhase::Off },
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

    let msg = i18n.tf(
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
    unsafe {
        MessageBoxW(
            hwnd,
            wide(&msg).as_ptr(),
            wide(i18n.t("dlg.index_info.title")).as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

pub fn show_about_dialog(hwnd: HWND, i18n: &I18n) {
    unsafe {
        MessageBoxW(
            hwnd,
            wide(i18n.t("dlg.about.body")).as_ptr(),
            wide(i18n.t("dlg.about.title")).as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}
