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
                ("Name", scale(200, dpi), LVCFMT_LEFT),
                ("Path", scale(260, dpi), LVCFMT_LEFT),
                ("Run Count", scale(80, dpi), LVCFMT_RIGHT),
                ("Date Run", scale(125, dpi), LVCFMT_LEFT),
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

            for (id, label, slot) in [
                (ID_BTN_OPEN, "Open", &mut st.btn_open),
                (ID_BTN_PATH, "Open Path", &mut st.btn_path),
                (ID_BTN_REMOVE, "Remove", &mut st.btn_remove),
                (ID_BTN_CLEAR, "Remove All", &mut st.btn_clear),
                (ID_BTN_IMPORT, "Import CSV...", &mut st.btn_import),
                (ID_BTN_CLOSE, "Close", &mut st.btn_close),
            ] {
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
                    let title = wide("Import Everything Run History CSV");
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
                        let msg = match st.history.lock().unwrap().import_everything_csv(&p) {
                            Ok(n) => format!("Imported/merged {n} Run History records from:\n{}", p.display()),
                            Err(e) => format!("Failed to import {}:\n{e}", p.display()),
                        };
                        populate_history_list(st);
                        MessageBoxW(hwnd, wide(&msg).as_ptr(), wide("Import Run History").as_ptr(), MB_OK | MB_ICONINFORMATION);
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

pub fn show_run_history_dialog(parent: HWND, history: Arc<Mutex<RunHistory>>, dark: bool) {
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
        });

        EnableWindow(parent, 0);
        let st_ptr = &mut *state as *mut RunHistoryDlgState;
        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            wide("Run History — Lighthing").as_ptr(),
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

pub fn show_shortcuts_dialog(hwnd: HWND, cfg: &AppConfig) {
    let sc = &cfg.shortcuts;
    let text = format!(
        "\
Navigation & Two-Step Enter:
  Up / Down           Move highlighted selection
  Enter               Unselected: select highest Run Count item; Selected: open it
  Alt+1..9 / Alt+0    Quick-select & open top 1..10 items
  {:<19} Open folder in Explorer
  {:<19} Properties
  {:<19} Open terminal in directory (wt -d)

Clipboard Copy (Left-Hand):
  {:<19} Copy file(s) (CF_HDROP)
  {:<19} Copy full Windows path(s)
  {:<19} Copy file name(s)
  {:<19} Copy WSL path(s) (/mnt/...)

Filters & Search Modifiers (Left-Hand):
  {:<19} Toggle Chinese Pinyin + English search
  {:<19} Focus & open Filter dropdown
  {:<19} Toggle Folder-only search
  {:<19} Toggle Match Path
  {:<19} Toggle Match Whole Words
  {:<19} Toggle Match Case
  {:<19} Toggle Regular Expressions

Window & Tools:
  {}/{}/{}/{}  Sort by Name / Path / Size / Date Modified
  {:<19} Run History manager (alias Ctrl+J)
  {:<19} Index Statistics & Health (alias Ctrl+Shift+I)
  {:<19} Open / switch .lthg index file
  {:<19} Focus & select search box (aliases Ctrl+L / Alt+D)
  {} / Esc          Refresh / Clear search or hide to tray
  Alt+Shift+Space     Global show/hide hotkey

Config File: %LOCALAPPDATA%\\Lighthing\\lighthing.ini",
        sc.open_path,
        sc.properties,
        sc.open_terminal,
        sc.copy_file,
        sc.copy_path,
        sc.copy_name,
        sc.copy_wsl_path,
        sc.toggle_pinyin,
        sc.focus_filter,
        sc.toggle_folder_only,
        sc.toggle_match_path,
        sc.toggle_whole_word,
        sc.toggle_match_case,
        sc.toggle_regex,
        sc.sort_name,
        sc.sort_path,
        sc.sort_size,
        sc.sort_modified,
        sc.run_history,
        sc.index_info,
        sc.open_index,
        sc.focus_search,
        sc.refresh,
    );
    unsafe {
        MessageBoxW(
            hwnd,
            wide(&text).as_ptr(),
            wide("Lighthing — Keyboard Shortcuts").as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

pub fn show_index_info_dialog(
    hwnd: HWND,
    engine: &HybridEngine,
    index_path: &Path,
    cfg: &AppConfig,
) {
    let h = engine.header();
    let mem = ProcessMem::current();
    let py_status = match engine.pinyin_indexed_entries() {
        Some(cnt) => format!(
            "Active ({cnt} non-ASCII entries, {:.2} MiB)",
            engine.pinyin_memory_bytes() as f64 / 1048576.0
        ),
        None => String::from("Lazy (0 B until first Pinyin query)"),
    };
    let msg = format!(
        "Index File: {}\nFile Size: {:.2} MiB (.lthg v1, +0 B for Pinyin)\nStorage Mode: {}\nEntries: {} ({} folders)\nBlocks: {} (512 entries/block)\nExtensions: {}  |  Trigrams: {}\nRaw Names: {:.2} MiB -> Zstd-3: {:.2} MiB ({:.2}x)\nPinyin Index: {}\n\nProcess Private RAM: {:.2} MiB\nWorking Set: {:.2} MiB\n\nSync & I/O Policy Defaults (Phase B Ready):\n  Burst Storm Cooldown: {} (>{} ops/s -> wait {}s)\n  Disk-Busy Defer: {} (>{}% busy -> wait {}s)",
        index_path.display(),
        engine.file_len() as f64 / 1048576.0,
        engine.mode().label(),
        h.num_entries(),
        h.num_dirs(),
        h.num_blocks(),
        h.num_exts(),
        h.num_trigrams(),
        h.raw_names_bytes() as f64 / 1048576.0,
        h.names_blob_len() as f64 / 1048576.0,
        h.raw_names_bytes() as f64 / h.names_blob_len().max(1) as f64,
        py_status,
        mem.private_mib(),
        mem.working_set_mib(),
        if cfg.sync_throttle.enable_burst_cooldown { "ON" } else { "OFF" },
        cfg.sync_throttle.burst_ops_per_sec_threshold,
        cfg.sync_throttle.burst_settle_secs,
        if cfg.sync_throttle.enable_disk_busy_defer { "ON" } else { "OFF" },
        cfg.sync_throttle.disk_busy_pct_threshold,
        cfg.sync_throttle.disk_settle_secs,
    );
    unsafe {
        MessageBoxW(
            hwnd,
            wide(&msg).as_ptr(),
            wide("Lighthing — Index & Sync Status").as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

pub fn show_about_dialog(hwnd: HWND) {
    let msg = concat!(
        "Lighthing v0.2.4 (Phase 1)\n\n",
        "Ultra-lightweight hybrid NTFS/file search engine in pure Win32 + Rust.\n",
        "• Zstd-compressed 512-entry blocks + delta-varint trigram & ext pruning\n",
        "• Two-stage progressive Top-K sorting + lazy non-ASCII Pinyin mixed search\n",
        "• Native Windows Explorer IContextMenu + two-step Run Count Enter + Named Pipe IPC\n\n",
        "Repository: https://github.com/frankfoxy/lighthing\n",
        "Config File: %LOCALAPPDATA%\\Lighthing\\lighthing.ini"
    );
    unsafe {
        MessageBoxW(
            hwnd,
            wide(msg).as_ptr(),
            wide("About Lighthing").as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}
