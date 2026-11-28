#![windows_subsystem = "windows"]

mod shell;
mod theme;
mod tray;

use std::path::PathBuf;
use std::process;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;

use lighthing_core::{
    HybridEngine, ProcessMem, SearchHit, SearchOptions, SortKey, StorageMode, VirtualBacking,
    VirtualSearchResult,
};
use lighthing_ipc::{IpcServer, DEFAULT_PIPE_NAME};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{DeleteObject, HFONT, UpdateWindow};
use windows_sys::Win32::System::Console::{
    AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Controls::{
    InitCommonControlsEx, ICC_BAR_CLASSES, ICC_LISTVIEW_CLASSES, INITCOMMONCONTROLSEX, LVCF_FMT,
    LVCF_TEXT, LVCF_WIDTH, LVCFMT_LEFT, LVCFMT_RIGHT, LVCOLUMNW, LVIF_IMAGE, LVIF_TEXT, LVITEMW,
    LVM_INSERTCOLUMNW, LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMCOUNT, LVN_COLUMNCLICK,
    LVN_GETDISPINFOW, LVN_ITEMCHANGED, LVN_KEYDOWN, LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT,
    LVS_EX_LABELTIP, LVS_OWNERDATA, LVS_REPORT, LVS_SHOWSELALWAYS, NMHDR, NMLISTVIEW,
    NMLVDISPINFOW, NMLVKEYDOWN, NM_DBLCLK, NM_RCLICK, SB_SETTEXTW, STATUSCLASSNAMEW, WC_LISTVIEWW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, VK_CONTROL, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_F5, VK_MENU, VK_RETURN,
    VK_SHIFT, VK_TAB,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallWindowProcW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowW, GetClientRect, GetCursorPos, GetMessageW,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, IsIconic, IsWindowVisible,
    KillTimer, LoadCursorW, LoadIconW, MessageBoxW, MoveWindow, PostMessageW, PostQuitMessage,
    RegisterClassExW, SendMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    SetWindowTextW, ShowWindow, TrackPopupMenu, TranslateMessage, BM_GETCHECK, BS_AUTOCHECKBOX,
    CBS_DROPDOWNLIST, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL, CBN_SELCHANGE, CREATESTRUCTW,
    CS_HREDRAW, CS_VREDRAW, EN_CHANGE, ES_AUTOHSCROLL, GWLP_USERDATA, GWLP_WNDPROC, IDC_ARROW,
    IDI_APPLICATION, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_YESNO, MF_SEPARATOR,
    MF_STRING, MSG, SW_HIDE, SW_RESTORE, SW_SHOW, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_TOPALIGN,
    WM_APP, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_DESTROY, WM_HOTKEY, WM_KEYDOWN, WM_NOTIFY,
    WM_SETFONT, WM_SIZE, WM_TIMER, WNDCLASSEXW, WNDPROC, WS_BORDER, WS_CHILD, WS_CLIPCHILDREN,
    WS_EX_CLIENTEDGE, WS_OVERLAPPEDWINDOW, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

use shell::{
    copy_files_to_clipboard, copy_text_to_clipboard, open_in_explorer, open_item, recycle_files,
    show_properties, IconCache,
};
use theme::{
    apply_control_theme, apply_window_dark_mode, create_ui_font, enable_dpi_awareness,
    is_system_dark_mode, scale, set_header_sort_arrow, wide, window_dpi,
};
use tray::{TrayHandle, CMD_TRAY_EXIT, CMD_TRAY_SHOW, HOTKEY_TOGGLE_ID, WM_TRAY};

const ID_EDIT: usize = 101;
const ID_FILTER: usize = 102;
const ID_CHK_CASE: usize = 103;
const ID_CHK_PATH: usize = 104;
const ID_CHK_REGEX: usize = 105;
const ID_MODE: usize = 106;
const ID_LIST: usize = 107;
const ID_STATUS: usize = 108;

const TIMER_DEBOUNCE: usize = 1;
const WM_QUERY_DONE: u32 = WM_APP + 1;
const FAST_PREVIEW_CAP: usize = 128;
const VIRTUAL_ID_CAP: usize = 250_000;

const LVM_GETNEXTITEM: u32 = 0x100C;
const LVM_SETITEMSTATE: u32 = 0x102B;
const LVNI_SELECTED: usize = 0x0002;
const LVIS_FOCUSED: u32 = 0x0001;
const LVIS_SELECTED: u32 = 0x0002;
const LVSICF_NOINVALIDATEALL: usize = 0x0001;
const LVSICF_NOSCROLL: usize = 0x0002;
const STAGE_RESET: LPARAM = 0;
const STAGE_EXPAND: LPARAM = 1;
const BST_CHECKED: usize = 1;
const ERROR_ALREADY_EXISTS: u32 = 183;

const CTX_OPEN: u32 = 1;
const CTX_EXPLORER: u32 = 2;
const CTX_COPY_PATH: u32 = 3;
const CTX_COPY_NAME: u32 = 4;
const CTX_COPY_FILE: u32 = 5;
const CTX_PROPS: u32 = 6;
const CTX_DELETE: u32 = 7;

static mut ORIG_EDIT_PROC: WNDPROC = None;

struct QueryReq {
    gen: u64,
    mode: StorageMode,
    opts: SearchOptions,
}

struct VirtualSnapshot {
    engine: Arc<RwLock<HybridEngine>>,
    result: VirtualSearchResult,
    cache: Vec<Option<(usize, SearchHit)>>,
    disp_buf: Vec<u16>,
    mode_label: &'static str,
    total_items: usize,
    first_paint_ms: f64,
    is_refining: bool,
    gen: u64,
}

impl VirtualSnapshot {
    fn new(engine: Arc<RwLock<HybridEngine>>) -> Self {
        Self {
            engine,
            result: VirtualSearchResult {
                backing: VirtualBacking::HitIds(Vec::new()),
                total_hits: 0,
                elapsed_ms: 0.0,
                blocks_scanned: 0,
                blocks_total: 0,
                ssd_bytes_read: 0,
            },
            cache: vec![None; 256],
            disp_buf: Vec::with_capacity(512),
            mode_label: "Hybrid: SSD-mmap",
            total_items: 0,
            first_paint_ms: 0.0,
            is_refining: false,
            gen: 0,
        }
    }

    fn get_row(&mut self, row: usize) -> Option<&SearchHit> {
        let slot = row & 255;
        let hit_match = self.cache[slot].as_ref().is_some_and(|(r, _)| *r == row);
        if !hit_match {
            let eid = self.result.entry_id_at(row)?;
            let hit = {
                let eng = self.engine.read().unwrap();
                eng.materialize_entry(eid, None)
            };
            self.cache[slot] = Some((row, hit));
        }
        self.cache[slot].as_ref().map(|(_, h)| h)
    }

    fn clear_cache(&mut self) {
        for slot in &mut self.cache {
            *slot = None;
        }
    }
}

struct GuiState {
    hwnd_main: HWND,
    hwnd_edit: HWND,
    hwnd_filter: HWND,
    hwnd_chk_case: HWND,
    hwnd_chk_path: HWND,
    hwnd_chk_regex: HWND,
    hwnd_mode: HWND,
    hwnd_list: HWND,
    hwnd_status: HWND,
    font: HFONT,
    dark: bool,
    req_tx: Sender<QueryReq>,
    req_gen: Arc<AtomicU64>,
    current_gen: u64,
    initial_query: String,
    mode: StorageMode,
    sort: SortKey,
    ascending: bool,
    smoke_test: bool,
    tray: Option<TrayHandle>,
    icons: Option<IconCache>,
    snap: Arc<Mutex<VirtualSnapshot>>,
}

fn format_size(sz: Option<u64>, is_dir: bool) -> String {
    match sz {
        None => {
            if is_dir {
                String::new()
            } else {
                String::from("-")
            }
        }
        Some(b) if b < 1024 => format!("{b} B"),
        Some(b) if b < 1024 * 1024 => format!("{:.1} KB", b as f64 / 1024.0),
        Some(b) if b < 1024 * 1024 * 1024 => format!("{:.1} MB", b as f64 / 1048576.0),
        Some(b) => format!("{:.2} GB", b as f64 / 1073741824.0),
    }
}

fn format_mtime(sec: u32) -> String {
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

fn get_edit_text(hwnd: HWND) -> String {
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

fn composed_query(st: &GuiState) -> String {
    let raw = get_edit_text(st.hwnd_edit);
    let filter_idx = unsafe { SendMessageW(st.hwnd_filter, CB_GETCURSEL, 0, 0) };
    let prefix = match filter_idx {
        1 => "folder:",
        2 => "file:",
        3 => "ext:v;sv;vhd;c;cpp;h;rs;py;pcbdoc;schdoc;sldprt;sldasm",
        4 => "ext:pdf;doc;docx;xls;xlsx;ppt;pptx;md;txt",
        5 => "ext:png;jpg;jpeg;bmp;gif;webp;svg",
        6 => "ext:zip;7z;rar;tar;gz;xz",
        _ => "",
    };
    if prefix.is_empty() {
        raw
    } else if raw.trim().is_empty() {
        prefix.to_string()
    } else {
        format!("{prefix} {raw}")
    }
}

fn trigger_query(st: &mut GuiState) {
    let match_case = unsafe { SendMessageW(st.hwnd_chk_case, BM_GETCHECK, 0, 0) } == BST_CHECKED as isize;
    let match_path = unsafe { SendMessageW(st.hwnd_chk_path, BM_GETCHECK, 0, 0) } == BST_CHECKED as isize;
    let regex = unsafe { SendMessageW(st.hwnd_chk_regex, BM_GETCHECK, 0, 0) } == BST_CHECKED as isize;
    let q = composed_query(st);
    let gen = st.req_gen.fetch_add(1, Ordering::SeqCst) + 1;
    st.current_gen = gen;
    let _ = st.req_tx.send(QueryReq {
        gen,
        mode: st.mode,
        opts: SearchOptions {
            query: q,
            limit: VIRTUAL_ID_CAP,
            offset: 0,
            sort: st.sort,
            ascending: st.ascending,
            folders_first: true,
            match_case,
            whole_word: false,
            match_path,
            regex,
            compute_total_size: false,
        },
    });
}

fn selected_rows(hwnd_list: HWND) -> Vec<usize> {
    let mut rows = Vec::new();
    let mut pos: isize = -1;
    loop {
        pos = unsafe { SendMessageW(hwnd_list, LVM_GETNEXTITEM, pos as usize, LVNI_SELECTED as LPARAM) };
        if pos < 0 {
            break;
        }
        rows.push(pos as usize);
    }
    rows
}

fn selected_full_paths(st: &GuiState) -> Vec<(String, String)> {
    let rows = selected_rows(st.hwnd_list);
    let mut snap = st.snap.lock().unwrap();
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        if let Some(h) = snap.get_row(r) {
            let full = if h.path.is_empty() {
                h.name.clone()
            } else {
                format!("{}\\{}", h.path, h.name)
            };
            out.push((h.name.clone(), full));
        }
    }
    out
}

fn update_status_bar(st: &GuiState) {
    let sel_rows = selected_rows(st.hwnd_list);
    let sel_info = if sel_rows.is_empty() {
        String::new()
    } else {
        let mut snap = st.snap.lock().unwrap();
        let mut bytes = 0u64;
        for &r in &sel_rows {
            if let Some(h) = snap.get_row(r) {
                if !h.is_dir {
                    bytes = bytes.saturating_add(h.size.unwrap_or(0));
                }
            }
        }
        format!("  |  Selected: {} ({})", sel_rows.len(), format_size(Some(bytes), false))
    };

    let snap = st.snap.lock().unwrap();
    let mem = ProcessMem::current();
    let hit_summary = if snap.is_refining {
        format!(
            "Hits: {} (top {}, sorting...)  |  First: {:.2} ms",
            snap.result.total_hits,
            snap.result.visible_count(),
            snap.first_paint_ms
        )
    } else if snap.result.visible_count() > FAST_PREVIEW_CAP
        && snap.first_paint_ms > 0.0
        && matches!(snap.result.backing, VirtualBacking::HitIds(_))
    {
        format!(
            "Hits: {} (view {})  |  First: {:.2} ms / Full: {:.2} ms",
            snap.result.total_hits,
            snap.result.visible_count(),
            snap.first_paint_ms,
            snap.result.elapsed_ms
        )
    } else {
        format!(
            "Hits: {} (view {})  |  Query: {:.2} ms",
            snap.result.total_hits,
            snap.result.visible_count(),
            snap.result.elapsed_ms
        )
    };
    let text = format!(
        "{}  |  Total: {}  |  {}  |  Blocks: {}/{}  |  RAM: {:.1} MiB (WS {:.1}){}",
        snap.mode_label,
        snap.total_items,
        hit_summary,
        snap.result.blocks_scanned,
        snap.result.blocks_total,
        mem.private_mib(),
        mem.working_set_mib(),
        sel_info
    );
    let ws = wide(&text);
    unsafe {
        SendMessageW(st.hwnd_status, SB_SETTEXTW, 0, ws.as_ptr() as LPARAM);
    }
}

fn focus_search_select_all(st: &GuiState) {
    unsafe {
        SetFocus(st.hwnd_edit);
        SendMessageW(st.hwnd_edit, 0x00B1 /* EM_SETSEL */, 0, -1);
    }
}

fn layout_children(st: &GuiState) {
    unsafe {
        let dpi = window_dpi(st.hwnd_main);
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(st.hwnd_main, &mut rc);
        let w = (rc.right - rc.left).max(scale(420, dpi));
        let h = (rc.bottom - rc.top).max(scale(220, dpi));

        let pad = scale(6, dpi);
        let top_h = scale(26, dpi);
        let status_h = scale(24, dpi);
        let mode_w = scale(140, dpi);
        let chk_w = scale(52, dpi);
        let filter_w = scale(105, dpi);

        let right_controls = filter_w + chk_w * 3 + mode_w + pad * 5;
        let edit_w = (w - right_controls - pad * 2).max(scale(140, dpi));

        let mut x = pad;
        MoveWindow(st.hwnd_edit, x, pad, edit_w, top_h, 1);
        x += edit_w + pad;
        MoveWindow(st.hwnd_filter, x, pad, filter_w, scale(200, dpi), 1);
        x += filter_w + pad;
        MoveWindow(st.hwnd_chk_case, x, pad, chk_w, top_h, 1);
        x += chk_w + pad;
        MoveWindow(st.hwnd_chk_path, x, pad, chk_w, top_h, 1);
        x += chk_w + pad;
        MoveWindow(st.hwnd_chk_regex, x, pad, chk_w, top_h, 1);
        x += chk_w + pad;
        MoveWindow(st.hwnd_mode, x, pad, mode_w, scale(200, dpi), 1);

        let list_y = top_h + pad * 2;
        let list_h = (h - list_y - status_h).max(scale(60, dpi));
        MoveWindow(st.hwnd_list, 0, list_y, w, list_h, 1);
        MoveWindow(st.hwnd_status, 0, h - status_h, w, status_h, 1);
    }
}

fn show_list_context_menu(st: &GuiState) {
    let items = selected_full_paths(st);
    if items.is_empty() {
        return;
    }
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        AppendMenuW(menu, MF_STRING, CTX_OPEN as usize, wide("Open\tEnter").as_ptr());
        AppendMenuW(menu, MF_STRING, CTX_EXPLORER as usize, wide("Open Path in Explorer\tCtrl+Enter").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, CTX_COPY_PATH as usize, wide("Copy Full Path\tCtrl+Shift+C").as_ptr());
        AppendMenuW(menu, MF_STRING, CTX_COPY_NAME as usize, wide("Copy Name").as_ptr());
        AppendMenuW(menu, MF_STRING, CTX_COPY_FILE as usize, wide("Copy File(s)\tCtrl+C").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, CTX_PROPS as usize, wide("Properties\tAlt+Enter").as_ptr());
        AppendMenuW(menu, MF_STRING, CTX_DELETE as usize, wide("Move to Recycle Bin\tDel").as_ptr());

        let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            st.hwnd_main,
            null(),
        );
        DestroyMenu(menu);

        let paths: Vec<String> = items.iter().map(|(_, p)| p.clone()).collect();
        match cmd as u32 {
            CTX_OPEN => {
                if let Some((_, p)) = items.first() {
                    open_item(st.hwnd_main, p);
                }
            }
            CTX_EXPLORER => {
                if let Some((_, p)) = items.first() {
                    open_in_explorer(st.hwnd_main, p);
                }
            }
            CTX_COPY_PATH => copy_text_to_clipboard(st.hwnd_main, &paths.join("\r\n")),
            CTX_COPY_NAME => {
                let names: Vec<String> = items.iter().map(|(n, _)| n.clone()).collect();
                copy_text_to_clipboard(st.hwnd_main, &names.join("\r\n"));
            }
            CTX_COPY_FILE => copy_files_to_clipboard(st.hwnd_main, &paths),
            CTX_PROPS => {
                if let Some((_, p)) = items.first() {
                    show_properties(st.hwnd_main, p);
                }
            }
            CTX_DELETE => recycle_files(st.hwnd_main, &paths),
            _ => {}
        }
    }
}

unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_KEYDOWN {
        let vk = wparam as u16;
        let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
        if vk == VK_DOWN {
            let parent = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const GuiState;
            if !parent.is_null() {
                let st = &*parent;
                SetFocus(st.hwnd_list);
                let lvi = LVITEMW {
                    stateMask: LVIS_SELECTED | LVIS_FOCUSED,
                    state: LVIS_SELECTED | LVIS_FOCUSED,
                    ..std::mem::zeroed()
                };
                SendMessageW(st.hwnd_list, LVM_SETITEMSTATE, 0, &lvi as *const _ as LPARAM);
                return 0;
            }
        } else if vk == VK_RETURN {
            let parent = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const GuiState;
            if !parent.is_null() {
                let st = &*parent;
                let first_path = {
                    let mut snap = st.snap.lock().unwrap();
                    snap.get_row(0).map(|h| {
                        if h.path.is_empty() {
                            h.name.clone()
                        } else {
                            format!("{}\\{}", h.path, h.name)
                        }
                    })
                };
                if let Some(p) = first_path {
                    if ctrl {
                        open_in_explorer(st.hwnd_main, &p);
                    } else {
                        open_item(st.hwnd_main, &p);
                    }
                }
                return 0;
            }
        } else if vk == VK_ESCAPE {
            let parent = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const GuiState;
            if !parent.is_null() {
                let st = &*parent;
                if GetWindowTextLengthW(hwnd) > 0 {
                    SetWindowTextW(hwnd, wide("").as_ptr());
                } else if st.tray.is_some() {
                    ShowWindow(st.hwnd_main, SW_HIDE);
                }
                return 0;
            }
        } else if ctrl && (vk == b'F' as u16 || vk == b'L' as u16) {
            SendMessageW(hwnd, 0x00B1 /* EM_SETSEL */, 0, -1);
            return 0;
        }
    }
    CallWindowProcW(ORIG_EDIT_PROC, hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut GuiState;

    match msg {
        WM_CREATE => {
            let cs = &*(lparam as *const CREATESTRUCTW);
            let st_ptr = cs.lpCreateParams as *mut GuiState;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);
            let st = &mut *st_ptr;
            st.hwnd_main = hwnd;

            let dpi = window_dpi(hwnd);
            st.font = create_ui_font(dpi);
            apply_window_dark_mode(hwnd, st.dark);
            let hinst = cs.hInstance;

            st.hwnd_edit = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("EDIT").as_ptr(),
                wide(&st.initial_query).as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
                0,
                0,
                100,
                26,
                hwnd,
                ID_EDIT as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_edit, WM_SETFONT, st.font as WPARAM, 1);
            SetWindowLongPtrW(st.hwnd_edit, GWLP_USERDATA, st_ptr as isize);
            let old_proc = SetWindowLongPtrW(
                st.hwnd_edit,
                GWLP_WNDPROC,
                edit_subclass_proc as *const () as isize,
            );
            ORIG_EDIT_PROC = std::mem::transmute::<isize, WNDPROC>(old_proc);

            st.hwnd_filter = CreateWindowExW(
                0,
                wide("COMBOBOX").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST as u32,
                0,
                0,
                100,
                200,
                hwnd,
                ID_FILTER as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_filter, WM_SETFONT, st.font as WPARAM, 1);
            for label in ["All", "Folders", "Files", "Code/EDA", "Docs", "Images", "Archives"] {
                SendMessageW(st.hwnd_filter, CB_ADDSTRING, 0, wide(label).as_ptr() as LPARAM);
            }
            SendMessageW(st.hwnd_filter, CB_SETCURSEL, 0, 0);

            for (id, label, slot) in [
                (ID_CHK_CASE, "Aa", &mut st.hwnd_chk_case),
                (ID_CHK_PATH, "Path", &mut st.hwnd_chk_path),
                (ID_CHK_REGEX, ".*", &mut st.hwnd_chk_regex),
            ] {
                let h = CreateWindowExW(
                    0,
                    wide("BUTTON").as_ptr(),
                    wide(label).as_ptr(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX as u32,
                    0,
                    0,
                    50,
                    24,
                    hwnd,
                    id as _,
                    hinst,
                    null(),
                );
                SendMessageW(h, WM_SETFONT, st.font as WPARAM, 1);
                *slot = h;
            }

            st.hwnd_mode = CreateWindowExW(
                0,
                wide("COMBOBOX").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST as u32,
                0,
                0,
                140,
                200,
                hwnd,
                ID_MODE as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_mode, WM_SETFONT, st.font as WPARAM, 1);
            for label in ["Hybrid: SSD-mmap", "Hybrid: In-Memory"] {
                SendMessageW(st.hwnd_mode, CB_ADDSTRING, 0, wide(label).as_ptr() as LPARAM);
            }
            let sel = usize::from(st.mode == StorageMode::InMemory);
            SendMessageW(st.hwnd_mode, CB_SETCURSEL, sel, 0);

            st.hwnd_list = CreateWindowExW(
                0,
                WC_LISTVIEWW,
                wide("").as_ptr(),
                WS_CHILD
                    | WS_VISIBLE
                    | WS_BORDER
                    | WS_VSCROLL
                    | LVS_REPORT
                    | LVS_OWNERDATA
                    | LVS_SHOWSELALWAYS,
                0,
                0,
                100,
                100,
                hwnd,
                ID_LIST as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_list, WM_SETFONT, st.font as WPARAM, 1);
            SendMessageW(
                st.hwnd_list,
                LVM_SETEXTENDEDLISTVIEWSTYLE,
                0,
                (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER | LVS_EX_LABELTIP) as LPARAM,
            );
            apply_control_theme(st.hwnd_list, st.dark);
            st.icons = Some(IconCache::attach(st.hwnd_list));

            let cols = [
                ("Name", scale(260, dpi), LVCFMT_LEFT),
                ("Path", scale(520, dpi), LVCFMT_LEFT),
                ("Size", scale(100, dpi), LVCFMT_RIGHT),
                ("Date Modified", scale(150, dpi), LVCFMT_LEFT),
            ];
            for (idx, (title, width, fmt)) in cols.iter().enumerate() {
                let mut wt = wide(title);
                let mut col: LVCOLUMNW = std::mem::zeroed();
                col.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_FMT;
                col.fmt = *fmt;
                col.cx = *width;
                col.pszText = wt.as_mut_ptr();
                SendMessageW(st.hwnd_list, LVM_INSERTCOLUMNW, idx, &col as *const _ as LPARAM);
            }
            let init_col = match st.sort {
                SortKey::Name => 0,
                SortKey::Path => 1,
                SortKey::Size => 2,
                SortKey::Modified => 3,
            };
            set_header_sort_arrow(st.hwnd_list, init_col, st.ascending);

            st.hwnd_status = CreateWindowExW(
                0,
                STATUSCLASSNAMEW,
                wide("Initializing...").as_ptr(),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                100,
                24,
                hwnd,
                ID_STATUS as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_status, WM_SETFONT, st.font as WPARAM, 1);

            if !st.smoke_test {
                st.tray = Some(TrayHandle::init(hwnd, true));
            }

            layout_children(st);
            SetFocus(st.hwnd_edit);
            0
        }
        WM_SIZE => {
            if !ptr.is_null() {
                layout_children(&*ptr);
            }
            0
        }
        WM_COMMAND => {
            if !ptr.is_null() {
                let st = &mut *ptr;
                let id = wparam & 0xFFFF;
                let code = ((wparam >> 16) & 0xFFFF) as u32;
                if id == ID_EDIT && code == EN_CHANGE {
                    SetTimer(hwnd, TIMER_DEBOUNCE, 30, None);
                } else if id == ID_MODE && code == CBN_SELCHANGE {
                    let sel = SendMessageW(st.hwnd_mode, CB_GETCURSEL, 0, 0);
                    st.mode = if sel == 1 {
                        StorageMode::InMemory
                    } else {
                        StorageMode::SsdMmap
                    };
                    trigger_query(st);
                } else if (id == ID_FILTER && code == CBN_SELCHANGE)
                    || matches!(id, ID_CHK_CASE | ID_CHK_PATH | ID_CHK_REGEX)
                {
                    trigger_query(st);
                } else if id == CMD_TRAY_SHOW {
                    activate_window(hwnd);
                    focus_search_select_all(st);
                } else if id == CMD_TRAY_EXIT {
                    DestroyWindow(hwnd);
                }
            }
            0
        }
        WM_TIMER => {
            if !ptr.is_null() && wparam == TIMER_DEBOUNCE {
                KillTimer(hwnd, TIMER_DEBOUNCE);
                trigger_query(&mut *ptr);
            }
            0
        }
        WM_HOTKEY => {
            if !ptr.is_null() && wparam as i32 == HOTKEY_TOGGLE_ID {
                let st = &*ptr;
                if IsWindowVisible(hwnd) != 0 {
                    ShowWindow(hwnd, SW_HIDE);
                } else {
                    activate_window(hwnd);
                    focus_search_select_all(st);
                }
            }
            0
        }
        WM_TRAY => {
            if !ptr.is_null() {
                let st = &*ptr;
                let ev = lparam as u32;
                if ev == 0x0203 /* WM_LBUTTONDBLCLK */ || ev == 0x0202 /* WM_LBUTTONUP */ {
                    activate_window(hwnd);
                    focus_search_select_all(st);
                } else if ev == 0x0205 /* WM_RBUTTONUP */ {
                    if let Some(t) = &st.tray {
                        t.show_context_menu();
                    }
                }
            }
            0
        }
        WM_NOTIFY => {
            if !ptr.is_null() {
                let st = &mut *ptr;
                let hdr = &*(lparam as *const NMHDR);
                if hdr.idFrom == ID_LIST {
                    match hdr.code {
                        LVN_GETDISPINFOW => {
                            let di = &mut *(lparam as *mut NMLVDISPINFOW);
                            let row = di.item.iItem as usize;
                            let col = di.item.iSubItem;
                            let mut snap = st.snap.lock().unwrap();
                            if let Some(hit) = snap.get_row(row).cloned() {
                                if col == 0 && (di.item.mask & LVIF_IMAGE) != 0 {
                                    if let Some(icons) = st.icons.as_mut() {
                                        di.item.iImage = icons.icon_for(&hit.name, hit.is_dir);
                                    }
                                }
                                if (di.item.mask & LVIF_TEXT) != 0 {
                                    let text = match col {
                                        0 => hit.name,
                                        1 => hit.path,
                                        2 => format_size(hit.size, hit.is_dir),
                                        3 => format_mtime(hit.mtime_sec),
                                        _ => String::new(),
                                    };
                                    snap.disp_buf.clear();
                                    snap.disp_buf.extend(text.encode_utf16());
                                    snap.disp_buf.push(0);
                                    let max_ch =
                                        (di.item.cchTextMax as usize).min(snap.disp_buf.len());
                                    if max_ch > 0 {
                                        std::ptr::copy_nonoverlapping(
                                            snap.disp_buf.as_ptr(),
                                            di.item.pszText,
                                            max_ch - 1,
                                        );
                                        *di.item.pszText.add(max_ch - 1) = 0;
                                    }
                                }
                            }
                        }
                        LVN_COLUMNCLICK => {
                            let nmv = &*(lparam as *const NMLISTVIEW);
                            let new_sort = match nmv.iSubItem {
                                0 => SortKey::Name,
                                1 => SortKey::Path,
                                2 => SortKey::Size,
                                _ => SortKey::Modified,
                            };
                            if st.sort == new_sort {
                                st.ascending = !st.ascending;
                            } else {
                                st.sort = new_sort;
                                st.ascending = matches!(new_sort, SortKey::Name | SortKey::Path);
                            }
                            set_header_sort_arrow(st.hwnd_list, nmv.iSubItem, st.ascending);
                            trigger_query(st);
                        }
                        NM_DBLCLK => {
                            let items = selected_full_paths(st);
                            if let Some((_, p)) = items.first() {
                                open_item(hwnd, p);
                            }
                        }
                        NM_RCLICK => show_list_context_menu(st),
                        LVN_ITEMCHANGED => update_status_bar(st),
                        LVN_KEYDOWN => {
                            let kd = &*(lparam as *const NMLVKEYDOWN);
                            let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                            let shift = GetKeyState(VK_SHIFT as i32) < 0;
                            let alt = GetKeyState(VK_MENU as i32) < 0;
                            let vk = kd.wVKey;
                            if vk == VK_RETURN {
                                let items = selected_full_paths(st);
                                if let Some((_, p)) = items.first() {
                                    if alt {
                                        show_properties(hwnd, p);
                                    } else if ctrl {
                                        open_in_explorer(hwnd, p);
                                    } else {
                                        open_item(hwnd, p);
                                    }
                                }
                            } else if vk == VK_DELETE {
                                let paths: Vec<String> =
                                    selected_full_paths(st).into_iter().map(|(_, p)| p).collect();
                                recycle_files(hwnd, &paths);
                            } else if ctrl && shift && vk == b'C' as u16 {
                                let paths: Vec<String> =
                                    selected_full_paths(st).into_iter().map(|(_, p)| p).collect();
                                copy_text_to_clipboard(hwnd, &paths.join("\r\n"));
                            } else if ctrl && vk == b'C' as u16 {
                                let paths: Vec<String> =
                                    selected_full_paths(st).into_iter().map(|(_, p)| p).collect();
                                copy_files_to_clipboard(hwnd, &paths);
                            } else if vk == VK_TAB
                                || vk == VK_ESCAPE
                                || (ctrl && (vk == b'F' as u16 || vk == b'L' as u16))
                            {
                                focus_search_select_all(st);
                            } else if vk == VK_F5 {
                                trigger_query(st);
                            }
                        }
                        _ => {}
                    }
                }
            }
            0
        }
        WM_QUERY_DONE => {
            if !ptr.is_null() {
                let st = &*ptr;
                if (wparam as u64) != st.current_gen {
                    return 0;
                }
                let (show_n, is_refining) = {
                    let snap = st.snap.lock().unwrap();
                    (snap.result.visible_count(), snap.is_refining)
                };
                let flags = if lparam == STAGE_EXPAND {
                    (LVSICF_NOSCROLL | LVSICF_NOINVALIDATEALL) as LPARAM
                } else {
                    0
                };
                SendMessageW(st.hwnd_list, LVM_SETITEMCOUNT, show_n, flags);
                update_status_bar(st);
                if st.smoke_test && !is_refining {
                    let snap = st.snap.lock().unwrap();
                    let mem = ProcessMem::current();
                    println!(
                        "GUI_SMOKE_OK|{}|sort={:?}|asc={}|total={}|hits={}|view={}|first_ms={:.2}|full_ms={:.2}|priv_mib={:.1}|ws_mib={:.1}",
                        snap.mode_label,
                        st.sort,
                        st.ascending,
                        snap.total_items,
                        snap.result.total_hits,
                        show_n,
                        snap.first_paint_ms,
                        snap.result.elapsed_ms,
                        mem.private_mib(),
                        mem.working_set_mib(),
                    );
                    drop(snap);
                    DestroyWindow(hwnd);
                }
            }
            0
        }
        WM_CLOSE => {
            if !ptr.is_null() {
                let st = &*ptr;
                if st.tray.is_some() && !st.smoke_test {
                    ShowWindow(hwnd, SW_HIDE);
                    return 0;
                }
            }
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            if !ptr.is_null() {
                let st = &mut *ptr;
                st.tray = None;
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

fn attach_parent_console_if_needed() {
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        if out.is_null() || out == INVALID_HANDLE_VALUE {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn show_error_box(title: &str, text: &str) {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(text).as_ptr(),
            wide(title).as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn pick_index_file_dialog() -> Option<PathBuf> {
    let mut filter: Vec<u16> = "Lighthing Index (*.lthg)\0*.lthg\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    if !filter.ends_with(&[0, 0]) {
        filter.push(0);
        filter.push(0);
    }
    let title = wide("Select Lighthing Index (.lthg)");
    let mut file_buf = vec![0u16; 32768];
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST;
    if unsafe { GetOpenFileNameW(&mut ofn) } != 0 {
        let nul = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
        Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..nul])))
    } else {
        None
    }
}

unsafe fn activate_window(hwnd: HWND) {
    ShowWindow(hwnd, SW_SHOW);
    if IsIconic(hwnd) != 0 {
        ShowWindow(hwnd, SW_RESTORE);
    }
    SetForegroundWindow(hwnd);
}

fn main() {
    enable_dpi_awareness();

    let args: Vec<String> = std::env::args().collect();
    let mut explicit_index: Option<PathBuf> = None;
    let mut mode = StorageMode::SsdMmap;
    let mut sort = SortKey::Name;
    let mut ascending = true;
    let mut initial_query = String::new();
    let mut smoke_test = false;
    let mut enable_ipc = true;

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--index" => {
                i += 1;
                if i < args.len() {
                    explicit_index = Some(PathBuf::from(&args[i]));
                }
            }
            "--mode" => {
                i += 1;
                if i < args.len() && args[i] == "memory" {
                    mode = StorageMode::InMemory;
                }
            }
            "--sort" => {
                i += 1;
                if i < args.len() {
                    sort = match args[i].to_ascii_lowercase().as_str() {
                        "path" => SortKey::Path,
                        "size" => SortKey::Size,
                        "modified" | "dm" => SortKey::Modified,
                        _ => SortKey::Name,
                    };
                }
            }
            "--desc" => ascending = false,
            "--query" => {
                i += 1;
                if i < args.len() {
                    initial_query = args[i].clone();
                }
            }
            "--smoke-test" => smoke_test = true,
            "--no-ipc" => enable_ipc = false,
            _ => {}
        }
        i += 1;
    }

    if smoke_test {
        attach_parent_console_if_needed();
    }

    let cls_name = wide("LighthingWnd");
    let mutex_handle = if !smoke_test {
        unsafe {
            let h = CreateMutexW(null(), 0, wide("Local\\LighthingGuiSingleInstance").as_ptr());
            if !h.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
                let existing = FindWindowW(cls_name.as_ptr(), null());
                if !existing.is_null() {
                    activate_window(existing);
                }
                CloseHandle(h);
                return;
            }
            h
        }
    } else {
        null_mut()
    };

    let index_path = if let Some(p) = explicit_index {
        p
    } else if let Some(p) = lighthing_core::discover_index_path() {
        p
    } else if smoke_test {
        eprintln!("No .lthg index found. Pass --index <file.lthg>.");
        process::exit(1);
    } else {
        let msg = "No Lighthing index (.lthg) was found in %LOCALAPPDATA%\\Lighthing\\.\n\nClick YES to select an existing .lthg index file, or NO to exit.\n\nTip: Build an index first with:\n  lighthing-cli index --dir C:\\path --out %LOCALAPPDATA%\\Lighthing\\index.lthg\n  lighthing-cli index-ntfs --drives C,D --out %LOCALAPPDATA%\\Lighthing\\index.lthg";
        let choice = unsafe {
            MessageBoxW(
                null_mut(),
                wide(msg).as_ptr(),
                wide("Lighthing — No Index Found").as_ptr(),
                MB_YESNO | MB_ICONINFORMATION,
            )
        };
        if choice == IDYES {
            if let Some(p) = pick_index_file_dialog() {
                p
            } else {
                if !mutex_handle.is_null() {
                    unsafe {
                        CloseHandle(mutex_handle);
                    }
                }
                return;
            }
        } else {
            if !mutex_handle.is_null() {
                unsafe {
                    CloseHandle(mutex_handle);
                }
            }
            return;
        }
    };

    let engine = HybridEngine::open(&index_path, mode).unwrap_or_else(|e| {
        if smoke_test {
            eprintln!("Failed to open {}: {e}", index_path.display());
        } else {
            show_error_box(
                "Lighthing — Failed to Open Index",
                &format!("Failed to open index:\n{}\n\n{e}", index_path.display()),
            );
        }
        process::exit(1);
    });
    let shared_engine = Arc::new(RwLock::new(engine));

    let mut ipc_server = if enable_ipc && !smoke_test {
        IpcServer::start(
            DEFAULT_PIPE_NAME,
            Arc::clone(&shared_engine),
            index_path.to_string_lossy().into_owned(),
        )
        .ok()
    } else {
        None
    };

    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_BAR_CLASSES,
        };
        InitCommonControlsEx(&icc);
    }

    let (req_tx, req_rx) = mpsc::channel::<QueryReq>();
    let req_gen = Arc::new(AtomicU64::new(0));
    let req_gen_bg = Arc::clone(&req_gen);
    let snap = Arc::new(Mutex::new(VirtualSnapshot::new(Arc::clone(&shared_engine))));
    let snap_bg = Arc::clone(&snap);
    let eng_bg = Arc::clone(&shared_engine);
    let hwnd_slot = Arc::new(Mutex::new(0isize));
    let hwnd_bg = Arc::clone(&hwnd_slot);

    let worker = thread::spawn(move || {
        while let Ok(mut req) = req_rx.recv() {
            while let Ok(newer) = req_rx.try_recv() {
                req = newer;
            }
            if req.gen != req_gen_bg.load(Ordering::Acquire) {
                continue;
            }
            {
                let mut eng = eng_bg.write().unwrap();
                if eng.mode() != req.mode {
                    if let Err(e) = eng.switch_mode(req.mode) {
                        eprintln!("Mode switch failed: {e}");
                        continue;
                    }
                }
            }

            // Stage 1: Instant Top-128 preview first paint
            let (res1, mode_label, total_items) = {
                let eng = eng_bg.read().unwrap();
                (
                    eng.search_virtual(&req.opts, FAST_PREVIEW_CAP, None),
                    eng.mode().label(),
                    eng.total_entries(),
                )
            };
            if req.gen != req_gen_bg.load(Ordering::Acquire) {
                continue;
            }
            let first_ms = res1.elapsed_ms;
            let needs_stage2 = res1.total_hits > FAST_PREVIEW_CAP
                && matches!(res1.backing, VirtualBacking::HitIds(_))
                && res1.visible_count() == FAST_PREVIEW_CAP;
            {
                let mut s = snap_bg.lock().unwrap();
                s.result = res1;
                s.mode_label = mode_label;
                s.total_items = total_items;
                s.first_paint_ms = first_ms;
                s.is_refining = needs_stage2;
                s.gen = req.gen;
                s.clear_cache();
            }
            let hwnd_val = *hwnd_bg.lock().unwrap();
            if hwnd_val != 0 {
                unsafe {
                    PostMessageW(hwnd_val as HWND, WM_QUERY_DONE, req.gen as WPARAM, STAGE_RESET);
                }
            }

            // Stage 2: Expand to 250k virtual backing in background if not superseded
            if needs_stage2 {
                if req.gen != req_gen_bg.load(Ordering::Acquire) {
                    continue;
                }
                let res2 = {
                    let eng = eng_bg.read().unwrap();
                    eng.search_virtual(&req.opts, VIRTUAL_ID_CAP, None)
                };
                if req.gen != req_gen_bg.load(Ordering::Acquire) {
                    continue;
                }
                {
                    let mut s = snap_bg.lock().unwrap();
                    s.result = res2;
                    s.first_paint_ms = first_ms;
                    s.is_refining = false;
                    s.gen = req.gen;
                    s.clear_cache();
                }
                let hwnd_val2 = *hwnd_bg.lock().unwrap();
                if hwnd_val2 != 0 {
                    unsafe {
                        PostMessageW(
                            hwnd_val2 as HWND,
                            WM_QUERY_DONE,
                            req.gen as WPARAM,
                            STAGE_EXPAND,
                        );
                    }
                }
            }
        }
    });

    let mut state = Box::new(GuiState {
        hwnd_main: null_mut(),
        hwnd_edit: null_mut(),
        hwnd_filter: null_mut(),
        hwnd_chk_case: null_mut(),
        hwnd_chk_path: null_mut(),
        hwnd_chk_regex: null_mut(),
        hwnd_mode: null_mut(),
        hwnd_list: null_mut(),
        hwnd_status: null_mut(),
        font: null_mut(),
        dark: is_system_dark_mode(),
        req_tx,
        req_gen,
        current_gen: 0,
        initial_query,
        mode,
        sort,
        ascending,
        smoke_test,
        tray: None,
        icons: None,
        snap,
    });

    unsafe {
        let hinst = GetModuleHandleW(null());
        let app_icon = LoadIconW(null_mut(), IDI_APPLICATION);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: app_icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (windows_sys::Win32::Graphics::Gdi::COLOR_WINDOW + 1) as _,
            lpszMenuName: null(),
            lpszClassName: cls_name.as_ptr(),
            hIconSm: app_icon,
        };
        RegisterClassExW(&wc);

        let title = wide("Lighthing");
        let st_ptr = &mut *state as *mut GuiState;
        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            120,
            100,
            1160,
            740,
            null_mut(),
            null_mut(),
            hinst,
            st_ptr as *const _,
        );
        if hwnd.is_null() {
            let err = std::io::Error::last_os_error();
            if smoke_test {
                eprintln!("CreateWindowExW failed: {err}");
            } else {
                show_error_box(
                    "Lighthing — Window Error",
                    &format!("CreateWindowExW failed: {err}"),
                );
            }
            process::exit(1);
        }
        *hwnd_slot.lock().unwrap() = hwnd as isize;

        if !smoke_test {
            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
        }
        trigger_query(&mut state);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    if let Some(mut srv) = ipc_server.take() {
        srv.stop();
    }
    drop(state);
    let _ = worker.join();
    if !mutex_handle.is_null() {
        unsafe {
            CloseHandle(mutex_handle);
        }
    }
}
