use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, Once};

use lighthing_core::{HybridEngine, ProcessMem};
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{DeleteObject, InvalidateRect, HFONT, COLOR_WINDOW};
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
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetMessageW, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, LoadCursorW,
    MessageBoxW, MoveWindow, PostQuitMessage, RegisterClassExW, SendMessageW, SetForegroundWindow,
    SetWindowLongPtrW, ShowWindow, TranslateMessage, BS_PUSHBUTTON, CREATESTRUCTW, CS_HREDRAW,
    CS_VREDRAW, EN_CHANGE, ES_AUTOHSCROLL, GWLP_USERDATA, IDC_ARROW, MB_ICONINFORMATION, MB_OK,
    MSG, SW_SHOW, WNDCLASSEXW, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_DESTROY, WM_KEYDOWN,
    WM_NOTIFY, WM_SETFONT, WM_SIZE, WS_BORDER, WS_CHILD, WS_CLIPCHILDREN, WS_EX_CLIENTEDGE,
    WS_OVERLAPPEDWINDOW, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

use crate::config::AppConfig;
use crate::history::{RunHistory, RunRecord};
use crate::i18n::I18n;
use crate::shell::{open_in_explorer, open_item};
use crate::theme::{
    apply_control_theme, apply_window_dark_mode, create_ui_font, load_app_icon, scale, wide,
    window_dpi,
};

const ID_DLG_EDIT: usize = 201;
const ID_DLG_LIST: usize = 202;
const ID_BTN_OPEN: usize = 203;
const ID_BTN_PATH: usize = 204;
const ID_BTN_REMOVE: usize = 205;
const ID_BTN_CLEAR: usize = 206;
const ID_BTN_CLOSE: usize = 207;
const ID_BTN_IMPORT: usize = 208;

const LVM_GETNEXTITEM: u32 = 0x100C;
const LVNI_SELECTED: usize = 0x0002;
const NM_DBLCLK: u32 = (-3i32) as u32;
const WM_SETREDRAW: u32 = 0x000B;

static REG_HISTORY_CLS: Once = Once::new();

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

pub fn show_index_info_dialog(
    hwnd: HWND,
    engine: &HybridEngine,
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
    let msg = i18n.tf(
        "dlg.index_info.body",
        &[
            ("path", &index_path.display().to_string()),
            ("file_mib", &format!("{:.2}", engine.file_len() as f64 / 1048576.0)),
            ("mode", engine.mode().label()),
            ("entries", &h.num_entries().to_string()),
            ("dirs", &h.num_dirs().to_string()),
            ("blocks", &h.num_blocks().to_string()),
            ("exts", &h.num_exts().to_string()),
            ("trigrams", &h.num_trigrams().to_string()),
            ("raw_mib", &format!("{:.2}", h.raw_names_bytes() as f64 / 1048576.0)),
            ("comp_mib", &format!("{:.2}", h.names_blob_len() as f64 / 1048576.0)),
            ("ratio", &format!("{ratio:.2}")),
            ("pinyin", &py_status),
            ("priv_mib", &format!("{:.2}", mem.private_mib())),
            ("ws_mib", &format!("{:.2}", mem.working_set_mib())),
            ("burst_on", if cfg.sync_throttle.enable_burst_cooldown { "ON" } else { "OFF" }),
            ("burst_ops", &cfg.sync_throttle.burst_ops_per_sec_threshold.to_string()),
            ("burst_sec", &cfg.sync_throttle.burst_settle_secs.to_string()),
            ("disk_on", if cfg.sync_throttle.enable_disk_busy_defer { "ON" } else { "OFF" }),
            ("disk_pct", &cfg.sync_throttle.disk_busy_pct_threshold.to_string()),
            ("disk_sec", &cfg.sync_throttle.disk_settle_secs.to_string()),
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
