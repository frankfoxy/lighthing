use std::path::PathBuf;
use std::process;
use std::ptr::{null, null_mut};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use lighthing_core::{HybridEngine, ProcessMem, SearchHit, SearchOptions, SortKey, StorageMode};
use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{GetStockObject, UpdateWindow, COLOR_WINDOW, DEFAULT_GUI_FONT};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{
    InitCommonControlsEx, ICC_BAR_CLASSES, ICC_LISTVIEW_CLASSES, INITCOMMONCONTROLSEX, LVCF_FMT,
    LVCF_TEXT, LVCF_WIDTH, LVCFMT_LEFT, LVCFMT_RIGHT, LVCOLUMNW, LVIF_TEXT, LVM_INSERTCOLUMNW,
    LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMCOUNT, LVN_COLUMNCLICK, LVN_GETDISPINFOW,
    LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT, LVS_OWNERDATA, LVS_REPORT, LVS_SHOWSELALWAYS,
    LVS_SINGLESEL, NMHDR, NMLISTVIEW, NMLVDISPINFOW, SB_SETTEXTW, STATUSCLASSNAMEW, WC_LISTVIEWW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, KillTimer, LoadCursorW, MoveWindow,
    PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageW, SetTimer, SetWindowLongPtrW,
    ShowWindow, TranslateMessage, CBS_DROPDOWNLIST, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL,
    CBN_SELCHANGE, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, EN_CHANGE, ES_AUTOHSCROLL,
    GWLP_USERDATA, IDC_ARROW, MSG, SW_SHOW, WM_APP, WM_COMMAND, WM_CREATE, WM_DESTROY, WM_NOTIFY,
    WM_SETFONT, WM_SIZE, WM_TIMER, WNDCLASSEXW, WS_BORDER, WS_CHILD, WS_CLIPCHILDREN,
    WS_EX_CLIENTEDGE, WS_OVERLAPPEDWINDOW, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

const ID_EDIT: usize = 101;
const ID_COMBO: usize = 102;
const ID_LIST: usize = 103;
const ID_STATUS: usize = 104;
const TIMER_DEBOUNCE: usize = 1;
const WM_QUERY_DONE: u32 = WM_APP + 1;

struct QueryReq {
    mode: StorageMode,
    opts: SearchOptions,
}

#[derive(Default)]
struct ResultSnapshot {
    mode_label: &'static str,
    total_items: usize,
    total_hits: usize,
    elapsed_ms: f64,
    blocks_scanned: usize,
    blocks_total: usize,
    hits: Vec<SearchHit>,
    disp_buf: Vec<u16>,
}

struct GuiState {
    hwnd_main: HWND,
    hwnd_edit: HWND,
    hwnd_combo: HWND,
    hwnd_list: HWND,
    hwnd_status: HWND,
    req_tx: Sender<QueryReq>,
    mode: StorageMode,
    sort: SortKey,
    ascending: bool,
    smoke_test: bool,
    shared_result: Arc<Mutex<ResultSnapshot>>,
}

fn wide(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let mut v: Vec<u16> = std::ffi::OsStr::new(s).encode_wide().collect();
    v.push(0);
    v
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

fn trigger_query(st: &GuiState) {
    let q = get_edit_text(st.hwnd_edit);
    let _ = st.req_tx.send(QueryReq {
        mode: st.mode,
        opts: SearchOptions {
            query: q,
            limit: 5000,
            sort: st.sort,
            ascending: st.ascending,
            folders_first: true,
        },
    });
}

fn layout_children(st: &GuiState) {
    unsafe {
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(st.hwnd_main, &mut rc);
        let w = (rc.right - rc.left).max(200);
        let h = (rc.bottom - rc.top).max(160);
        let top_h = 28;
        let status_h = 24;
        let combo_w = 190;
        let pad = 6;
        MoveWindow(st.hwnd_edit, pad, pad, w - combo_w - pad * 3, top_h, 1);
        MoveWindow(st.hwnd_combo, w - combo_w - pad, pad, combo_w, 200, 1);
        let list_y = top_h + pad * 2;
        let list_h = (h - list_y - status_h).max(40);
        MoveWindow(st.hwnd_list, 0, list_y, w, list_h, 1);
        MoveWindow(st.hwnd_status, 0, h - status_h, w, status_h, 1);
    }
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

            let font = GetStockObject(DEFAULT_GUI_FONT);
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
                ID_EDIT as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_edit, WM_SETFONT, font as WPARAM, 1);

            st.hwnd_combo = CreateWindowExW(
                0,
                wide("COMBOBOX").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST as u32,
                0,
                0,
                190,
                200,
                hwnd,
                ID_COMBO as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_combo, WM_SETFONT, font as WPARAM, 1);
            for label in ["Hybrid: SSD-mmap", "Hybrid: In-Memory"] {
                let wl = wide(label);
                SendMessageW(st.hwnd_combo, CB_ADDSTRING, 0, wl.as_ptr() as LPARAM);
            }
            let sel = if st.mode == StorageMode::InMemory { 1 } else { 0 };
            SendMessageW(st.hwnd_combo, CB_SETCURSEL, sel, 0);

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
                    | LVS_SHOWSELALWAYS
                    | LVS_SINGLESEL,
                0,
                0,
                100,
                100,
                hwnd,
                ID_LIST as _,
                hinst,
                null(),
            );
            SendMessageW(
                st.hwnd_list,
                LVM_SETEXTENDEDLISTVIEWSTYLE,
                0,
                (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as LPARAM,
            );

            let cols = [
                ("Name", 260, LVCFMT_LEFT),
                ("Path", 520, LVCFMT_LEFT),
                ("Size", 100, LVCFMT_RIGHT),
                ("Date Modified", 150, LVCFMT_LEFT),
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

            st.hwnd_status = CreateWindowExW(
                0,
                STATUSCLASSNAMEW,
                wide("Loading index...").as_ptr(),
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

            layout_children(st);
            SetFocus(st.hwnd_edit);
            trigger_query(st);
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
                } else if id == ID_COMBO && code == CBN_SELCHANGE {
                    let sel = SendMessageW(st.hwnd_combo, CB_GETCURSEL, 0, 0);
                    st.mode = if sel == 1 {
                        StorageMode::InMemory
                    } else {
                        StorageMode::SsdMmap
                    };
                    trigger_query(st);
                }
            }
            0
        }
        WM_TIMER => {
            if !ptr.is_null() && wparam == TIMER_DEBOUNCE {
                KillTimer(hwnd, TIMER_DEBOUNCE);
                trigger_query(&*ptr);
            }
            0
        }
        WM_NOTIFY => {
            if !ptr.is_null() {
                let st = &mut *ptr;
                let hdr = &*(lparam as *const NMHDR);
                if hdr.idFrom == ID_LIST {
                    if hdr.code == LVN_GETDISPINFOW {
                        let di = &mut *(lparam as *mut NMLVDISPINFOW);
                        let row = di.item.iItem as usize;
                        let col = di.item.iSubItem;
                        if (di.item.mask & LVIF_TEXT) != 0 {
                            let mut snap = st.shared_result.lock().unwrap();
                            if row < snap.hits.len() {
                                let text = match col {
                                    0 => snap.hits[row].name.clone(),
                                    1 => snap.hits[row].path.clone(),
                                    2 => format_size(snap.hits[row].size, snap.hits[row].is_dir),
                                    3 => format_mtime(snap.hits[row].mtime_sec),
                                    _ => String::new(),
                                };
                                snap.disp_buf.clear();
                                snap.disp_buf.extend(text.encode_utf16());
                                snap.disp_buf.push(0);
                                let max_ch = (di.item.cchTextMax as usize).min(snap.disp_buf.len());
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
                    } else if hdr.code == LVN_COLUMNCLICK {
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
                        trigger_query(st);
                    }
                }
            }
            0
        }
        WM_QUERY_DONE => {
            if !ptr.is_null() {
                let st = &*ptr;
                let snap = st.shared_result.lock().unwrap();
                let show_n = snap.hits.len();
                SendMessageW(st.hwnd_list, LVM_SETITEMCOUNT, show_n, 0);
                let mem = ProcessMem::current();
                let status_str = format!(
                    "{}  |  Total: {}  |  Hits: {} (showing {})  |  Query: {:.2} ms  |  Blocks: {}/{}  |  Private RAM: {:.1} MiB  |  WS: {:.1} MiB",
                    snap.mode_label,
                    snap.total_items,
                    snap.total_hits,
                    show_n,
                    snap.elapsed_ms,
                    snap.blocks_scanned,
                    snap.blocks_total,
                    mem.private_mib(),
                    mem.working_set_mib()
                );
                let ws = wide(&status_str);
                SendMessageW(st.hwnd_status, SB_SETTEXTW, 0, ws.as_ptr() as LPARAM);
                if st.smoke_test {
                    println!("GUI_SMOKE_OK|{status_str}");
                    DestroyWindow(hwnd);
                }
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut index_path = PathBuf::from("index.lthg");
    let mut mode = StorageMode::SsdMmap;
    let mut smoke_test = false;

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--index" => {
                i += 1;
                if i < args.len() {
                    index_path = PathBuf::from(&args[i]);
                }
            }
            "--mode" => {
                i += 1;
                if i < args.len() && args[i] == "memory" {
                    mode = StorageMode::InMemory;
                }
            }
            "--smoke-test" => smoke_test = true,
            _ => {}
        }
        i += 1;
    }

    let mut engine = HybridEngine::open(&index_path, mode).unwrap_or_else(|e| {
        eprintln!("Failed to open {}: {e}", index_path.display());
        process::exit(1);
    });

    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_BAR_CLASSES,
        };
        InitCommonControlsEx(&icc);
    }

    let (req_tx, req_rx) = mpsc::channel::<QueryReq>();
    let shared_result = Arc::new(Mutex::new(ResultSnapshot::default()));
    let shared_bg = Arc::clone(&shared_result);
    let hwnd_slot = Arc::new(Mutex::new(0isize));
    let hwnd_bg = Arc::clone(&hwnd_slot);

    let worker = thread::spawn(move || {
        while let Ok(mut req) = req_rx.recv() {
            while let Ok(newer) = req_rx.try_recv() {
                req = newer;
            }
            if engine.mode() != req.mode {
                if let Err(e) = engine.switch_mode(req.mode) {
                    eprintln!("Mode switch failed: {e}");
                    continue;
                }
            }
            let stats = engine.search(&req.opts, None);
            {
                let mut snap = shared_bg.lock().unwrap();
                snap.mode_label = engine.mode().label();
                snap.total_items = engine.total_entries();
                snap.total_hits = stats.total_hits;
                snap.elapsed_ms = stats.elapsed_ms;
                snap.blocks_scanned = stats.blocks_scanned;
                snap.blocks_total = stats.blocks_total;
                snap.hits = stats.hits;
            }
            let hwnd_val = *hwnd_bg.lock().unwrap();
            if hwnd_val != 0 {
                unsafe {
                    PostMessageW(hwnd_val as HWND, WM_QUERY_DONE, 0, 0);
                }
            }
        }
    });

    let mut state = Box::new(GuiState {
        hwnd_main: null_mut(),
        hwnd_edit: null_mut(),
        hwnd_combo: null_mut(),
        hwnd_list: null_mut(),
        hwnd_status: null_mut(),
        req_tx,
        mode,
        sort: SortKey::Name,
        ascending: true,
        smoke_test,
        shared_result,
    });

    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(null());
        let cls_name = wide("LighthingWnd");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_WINDOW + 1) as _,
            lpszMenuName: null(),
            lpszClassName: cls_name.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);

        let title = wide("Lighthing — Hybrid File Search");
        let st_ptr = &mut *state as *mut GuiState;
        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            120,
            100,
            1120,
            720,
            null_mut(),
            null_mut(),
            hinst,
            st_ptr as *const _,
        );
        if hwnd.is_null() {
            eprintln!("CreateWindowExW failed: {}", std::io::Error::last_os_error());
            process::exit(1);
        }
        *hwnd_slot.lock().unwrap() = hwnd as isize;

        if !smoke_test {
            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    drop(state);
    let _ = worker.join();
}
