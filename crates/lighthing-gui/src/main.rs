#![windows_subsystem = "windows"]

mod config;
mod dialogs;
mod highlight;
mod history;
mod shell;
mod shell_menu;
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
    CloseHandle, GetLastError, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT, POINT, RECT, SIZE,
    WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, DrawTextW, FillRect, GetTextExtentPoint32W, IntersectClipRect,
    InvalidateRect, RestoreDC, SaveDC, SelectObject, SetBkColor, SetBkMode, SetTextColor,
    UpdateWindow, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HBRUSH,
    HDC, HFONT, TRANSPARENT,
};
use windows_sys::Win32::System::Console::{
    AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Controls::{
    InitCommonControlsEx, CDDS_ITEMPOSTPAINT, CDDS_ITEMPREPAINT, CDDS_PREPAINT, CDDS_SUBITEM,
    CDIS_HOT, CDRF_DODEFAULT, CDRF_NOTIFYITEMDRAW, CDRF_NOTIFYPOSTPAINT, CDRF_NOTIFYSUBITEMDRAW,
    CDRF_SKIPDEFAULT, HDF_CENTER, HDF_RIGHT, HDF_SORTDOWN, HDF_SORTUP, HDI_FORMAT, HDI_TEXT,
    HDITEMW, HDM_GETITEMW, ICC_BAR_CLASSES, ICC_LISTVIEW_CLASSES, INITCOMMONCONTROLSEX, LVCF_FMT,
    LVCF_TEXT, LVCF_WIDTH, LVCFMT_CENTER, LVCFMT_LEFT, LVCFMT_RIGHT, LVCOLUMNW, LVIF_IMAGE,
    LVIF_TEXT, LVIR_LABEL, LVITEMW, LVM_ENSUREVISIBLE, LVM_GETHEADER, LVM_GETITEMRECT,
    LVM_GETITEMSTATE, LVM_GETSUBITEMRECT, LVM_GETTOPINDEX, LVM_INSERTCOLUMNW,
    LVM_SETCOLUMNORDERARRAY, LVM_SETCOLUMNWIDTH, LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMCOUNT,
    LVM_SETSELECTIONMARK, LVN_COLUMNCLICK, LVN_ENDSCROLL, LVN_GETDISPINFOW, LVN_ITEMCHANGED,
    LVN_KEYDOWN, LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT, LVS_EX_HEADERDRAGDROP, LVS_EX_LABELTIP,
    LVS_OWNERDATA, LVS_REPORT, LVS_SHOWSELALWAYS, NMCUSTOMDRAW, NMHDR, NMLISTVIEW, NMLVCUSTOMDRAW,
    NMLVDISPINFOW, NMLVKEYDOWN, NMMOUSE, NM_CLICK, NM_CUSTOMDRAW, NM_DBLCLK, NM_RCLICK, SB_SETICON,
    SB_SETPARTS, SB_SETTEXTW, STATUSCLASSNAMEW, WC_LISTVIEWW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, SetFocus, VK_CONTROL, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_F1,
    VK_MENU, VK_RETURN, VK_SHIFT, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallWindowProcW, CheckMenuItem, CheckMenuRadioItem, CreateMenu, CreatePopupMenu,
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, DrawMenuBar,
    FindWindowW, GetAncestor, GetClientRect, GetCursorPos, GetMessageW, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowTextW, IsIconic, IsWindowVisible, KillTimer, LoadCursorW,
    MessageBoxW, MoveWindow, PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageW,
    SetForegroundWindow, SetMenu, SetTimer, SetWindowLongPtrW, SetWindowTextW, ShowWindow,
    TrackPopupMenu, TranslateMessage, CBS_DROPDOWNLIST, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL,
    CB_SHOWDROPDOWN, CBN_SELCHANGE, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, EN_CHANGE,
    ES_AUTOHSCROLL, GA_ROOT, GWLP_USERDATA, GWLP_WNDPROC, HICON, HMENU, IDC_ARROW, IDYES, MB_ICONERROR,
    MB_ICONINFORMATION, MB_OK, MB_YESNO, MF_BYCOMMAND, MF_CHECKED, MF_POPUP, MF_SEPARATOR,
    MF_STRING, MF_UNCHECKED, MSG, SW_HIDE, SW_RESTORE, SW_SHOW, TPM_LEFTALIGN, TPM_RETURNCMD,
    TPM_TOPALIGN, WM_APP, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX,
    WM_CTLCOLORSTATIC, WM_DESTROY, WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN, WM_NOTIFY, WM_SETFOCUS,
    WM_SETFONT, WM_SIZE, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSEXW, WNDPROC, WS_BORDER, WS_CHILD, WS_CLIPCHILDREN,
    WS_EX_CLIENTEDGE, WS_OVERLAPPEDWINDOW, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

use config::{AppConfig, HighlightStyle, OnTopMode, ThemeMode};
use highlight::HighlightMatcher;
use history::{RunHistory, RunRecord};
use shell::{
    copy_files_to_clipboard, copy_text_to_clipboard, format_copy_paths, open_folder,
    open_in_explorer, open_in_terminal, open_item, recycle_files, show_properties, to_wsl_path,
    IconCache,
};
use shell_menu::{
    forward_menu_message, show_explorer_context_menu, ShellMenuOutcome, CTX_TOP_COPY_NAME,
    CTX_TOP_COPY_PATH, CTX_TOP_COPY_WSL, CTX_TOP_OPEN_PATH, CTX_TOP_TERMINAL,
};
use theme::{
    apply_combobox_theme, apply_control_theme, apply_listview_theme, apply_window_dark_mode,
    create_ui_font, create_ui_font_bold, disable_ime_for_window, enable_dark_menus,
    enable_dpi_awareness, is_system_dark_mode, load_app_icon, load_mono_icon, scale,
    set_header_sort_arrow, set_window_topmost, wide, window_dpi, ThemePalette,
};
use tray::{TrayHandle, CMD_TRAY_EXIT, CMD_TRAY_SHOW, HOTKEY_TOGGLE_ID, WM_TRAY};

const ID_EDIT: usize = 101;
const ID_FILTER: usize = 102;
const ID_LIST: usize = 107;
const ID_STATUS: usize = 108;

// Menu & Accelerator Command IDs
const CMD_FILE_OPEN_ITEM: usize = 2001;
const CMD_FILE_OPEN_PATH: usize = 2002;
const CMD_FILE_TERMINAL: usize = 2003;
const CMD_FILE_PROPS: usize = 2004;
const CMD_FILE_OPEN_INDEX: usize = 2005;
const CMD_FILE_CLOSE: usize = 2006;

const CMD_EDIT_COPY_FILE: usize = 2101;
const CMD_EDIT_COPY_PATH: usize = 2102;
const CMD_EDIT_COPY_NAME: usize = 2103;
const CMD_EDIT_COPY_WSL: usize = 2104;
const CMD_EDIT_FIND: usize = 2105;

const CMD_VIEW_MENU_BAR: usize = 2201;
const CMD_VIEW_FILTER_BAR: usize = 2202;
const CMD_VIEW_STATUS_BAR: usize = 2203;
const CMD_VIEW_QUICK_COL: usize = 2204;
const CMD_VIEW_THEME_SYSTEM: usize = 2210;
const CMD_VIEW_THEME_DARK: usize = 2211;
const CMD_VIEW_THEME_LIGHT: usize = 2212;
const CMD_VIEW_HL_SUBTLE: usize = 2220;
const CMD_VIEW_HL_AMBER: usize = 2221;
const CMD_VIEW_ONTOP_NEVER: usize = 2230;
const CMD_VIEW_ONTOP_ALWAYS: usize = 2231;
const CMD_VIEW_ONTOP_SEARCH: usize = 2232;
const CMD_VIEW_SORT_NAME: usize = 2240;
const CMD_VIEW_SORT_PATH: usize = 2241;
const CMD_VIEW_SORT_SIZE: usize = 2242;
const CMD_VIEW_SORT_MOD: usize = 2243;
const CMD_VIEW_REFRESH: usize = 2244;

const CMD_SEARCH_CASE: usize = 2301;
const CMD_SEARCH_WHOLE: usize = 2302;
const CMD_SEARCH_PATH: usize = 2303;
const CMD_SEARCH_REGEX: usize = 2304;
const CMD_SEARCH_PINYIN: usize = 2305;
const CMD_FOCUS_FILTER: usize = 2306;
const CMD_SEARCH_FILTER_BASE: usize = 2310; // 2310..2319

const CMD_INDEX_INFO: usize = 2401;
const CMD_INDEX_MODE_MMAP: usize = 2402;
const CMD_INDEX_MODE_MEM: usize = 2403;

const CMD_TOOLS_RUN_HISTORY: usize = 2501;
const CMD_TOOLS_IME_OFF: usize = 2502;
const CMD_TOOLS_CLOSE_ON_EXEC: usize = 2503;
const CMD_TOOLS_QUOTE_PATHS: usize = 2504;
const CMD_TOOLS_RUN_ENTER_TOP: usize = 2505;
const CMD_TOOLS_QUICK_10: usize = 2506;
const CMD_TOOLS_QUICK_36: usize = 2507;
const CMD_TOOLS_OPEN_CFG_DIR: usize = 2508;
const CMD_TOOLS_EDIT_CONFIG: usize = 2509;

const CMD_HELP_SHORTCUTS: usize = 2601;
const CMD_HELP_ABOUT: usize = 2602;

const CTX_OPEN: u32 = 1;
const CTX_EXPLORER: u32 = 2;
const CTX_TERMINAL: u32 = 3;
const CTX_COPY_PATH: u32 = 4;
const CTX_COPY_NAME: u32 = 5;
const CTX_COPY_WSL: u32 = 6;
const CTX_COPY_FILE: u32 = 7;
const CTX_PROPS: u32 = 8;
const CTX_DELETE: u32 = 9;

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
const ERROR_ALREADY_EXISTS: u32 = 183;

const EM_GETSEL: u32 = 0x00B0;
const EM_SETSEL: u32 = 0x00B1;

const FILTERS: [(&str, &str); 10] = [
    ("Everything", ""),
    ("Folder", "folder:"),
    ("Files", "file:"),
    ("Audio", "ext:mp3;wav;flac;aac;ogg;m4a;wma"),
    ("Compressed", "ext:zip;7z;rar;tar;gz;xz;bz2;zst"),
    ("Document", "ext:pdf;doc;docx;xls;xlsx;ppt;pptx;md;txt;rtf;csv"),
    ("Executable", "ext:exe;msi;bat;cmd;ps1;com;scr"),
    ("Image", "ext:png;jpg;jpeg;bmp;gif;webp;svg;ico;tif;tiff"),
    ("Video", "ext:mp4;mkv;avi;mov;wmv;flv;webm;m4v"),
    ("Code / EDA", "ext:v;sv;vhd;c;cpp;h;hpp;rs;py;js;ts;pcbdoc;schdoc;sldprt;sldasm"),
];

const QUICK_KEY_CHARS: &[u8] = b"1234567890ABCDEFGHIJKLMNOPQRSTUVWXYZ";

static mut ORIG_EDIT_PROC: WNDPROC = None;
static mut ORIG_LIST_PROC: WNDPROC = None;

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
    hwnd_list: HWND,
    hwnd_header: HWND,
    hwnd_status: HWND,
    status_icon: HICON,
    hmenu_main: HMENU,
    font: HFONT,
    font_bold: HFONT,
    dark: bool,
    pal: ThemePalette,
    brush_win_bg: HBRUSH,
    brush_edit_bg: HBRUSH,
    brush_sel_bg: HBRUSH,
    brush_list_bg: HBRUSH,
    brush_hl_bg: HBRUSH,
    brush_hdr_bg: HBRUSH,
    brush_hdr_hot_bg: HBRUSH,
    brush_hdr_border: HBRUSH,
    cfg: AppConfig,
    run_history: Arc<Mutex<RunHistory>>,
    engine: Arc<RwLock<HybridEngine>>,
    index_path: PathBuf,
    req_tx: Sender<QueryReq>,
    req_gen: Arc<AtomicU64>,
    current_gen: u64,
    initial_query: String,
    mode: StorageMode,
    sort: SortKey,
    ascending: bool,
    filter_idx: usize,
    prev_non_folder_filter: usize,
    match_case: bool,
    whole_word: bool,
    match_path: bool,
    regex: bool,
    pinyin: bool,
    debounce_pending: bool,
    pending_select_on_done: bool,
    matcher: HighlightMatcher,
    active_opts: SearchOptions,
    best_run_hit: Option<RunRecord>,
    manual_selection: bool,
    smoke_test: bool,
    tray: Option<TrayHandle>,
    icons: Option<IconCache>,
    snap: Arc<Mutex<VirtualSnapshot>>,
}

impl GuiState {
    fn save_config(&self) {
        if !self.smoke_test {
            self.cfg.save();
        }
    }

    fn effective_dark(&self) -> bool {
        match self.cfg.theme {
            ThemeMode::System => is_system_dark_mode(),
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
        }
    }

    fn rebuild_brushes_and_theme(&mut self) {
        self.dark = self.effective_dark();
        enable_dark_menus(self.dark);
        self.pal = ThemePalette::for_mode(self.dark, self.cfg.highlight_style);
        unsafe {
            for b in [
                self.brush_win_bg,
                self.brush_edit_bg,
                self.brush_sel_bg,
                self.brush_list_bg,
                self.brush_hl_bg,
                self.brush_hdr_bg,
                self.brush_hdr_hot_bg,
                self.brush_hdr_border,
            ] {
                if !b.is_null() {
                    DeleteObject(b);
                }
            }
            self.brush_win_bg = CreateSolidBrush(self.pal.win_bg);
            self.brush_edit_bg = CreateSolidBrush(self.pal.edit_bg);
            self.brush_sel_bg = CreateSolidBrush(self.pal.sel_bg);
            self.brush_list_bg = CreateSolidBrush(self.pal.list_bg);
            self.brush_hl_bg = CreateSolidBrush(self.pal.hl_bg);
            self.brush_hdr_bg = CreateSolidBrush(self.pal.header_bg);
            self.brush_hdr_hot_bg = CreateSolidBrush(self.pal.header_hot_bg);
            self.brush_hdr_border = CreateSolidBrush(self.pal.header_border);
        }
        apply_window_dark_mode(self.hwnd_main, self.dark);
        apply_listview_theme(self.hwnd_list, self.dark, &self.pal);
        apply_control_theme(self.hwnd_edit, self.dark);
        apply_combobox_theme(self.hwnd_filter, self.dark);
        apply_control_theme(self.hwnd_status, self.dark);
        update_status_bar_icon(self);
        unsafe {
            InvalidateRect(self.hwnd_main, null(), 1);
            InvalidateRect(self.hwnd_list, null(), 1);
            if !self.hwnd_header.is_null() {
                InvalidateRect(self.hwnd_header, null(), 1);
            }
        }
    }

    fn sync_topmost(&self) {
        let on_top = match self.cfg.always_on_top {
            OnTopMode::Always => true,
            OnTopMode::Never => false,
            OnTopMode::WhileSearching => !get_edit_text(self.hwnd_edit).trim().is_empty(),
        };
        set_window_topmost(self.hwnd_main, on_top);
    }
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

fn composed_query_parts(st: &GuiState) -> (String, String) {
    let raw = get_edit_text(st.hwnd_edit);
    let prefix = FILTERS.get(st.filter_idx).map_or("", |f| f.1);
    let full = if prefix.is_empty() {
        raw.clone()
    } else if raw.trim().is_empty() {
        prefix.to_string()
    } else {
        format!("{prefix} {raw}")
    };
    (raw, full)
}

fn update_window_title(st: &GuiState) {
    let raw = get_edit_text(st.hwnd_edit);
    let q = raw.trim();
    let filter_name = FILTERS.get(st.filter_idx).map_or("Everything", |f| f.0);
    let title = if q.is_empty() && st.filter_idx == 0 {
        String::from("Lighthing")
    } else if q.is_empty() {
        format!("{filter_name} - Lighthing")
    } else if st.filter_idx == 0 {
        format!("{q} - Lighthing")
    } else {
        format!("{q} - {filter_name} - Lighthing")
    };
    unsafe {
        SetWindowTextW(st.hwnd_main, wide(&title).as_ptr());
    }
}

fn trigger_query(st: &mut GuiState) {
    st.debounce_pending = false;
    let (raw, full_q) = composed_query_parts(st);
    st.matcher = HighlightMatcher::from_query(
        &raw,
        st.match_case,
        st.whole_word,
        st.match_path,
        st.regex,
        st.pinyin,
    );
    let opts = SearchOptions {
        query: full_q,
        limit: VIRTUAL_ID_CAP,
        offset: 0,
        sort: st.sort,
        ascending: st.ascending,
        folders_first: true,
        match_case: st.match_case,
        whole_word: st.whole_word,
        match_path: st.match_path,
        regex: st.regex,
        pinyin: st.pinyin,
        compute_total_size: false,
    };
    st.active_opts = opts.clone();
    st.best_run_hit = if st.cfg.run_count_enter_top
        && st.cfg.enable_run_history
        && !raw.trim().is_empty()
    {
        st.run_history.lock().unwrap().best_match_for_query(&opts)
    } else {
        None
    };

    let gen = st.req_gen.fetch_add(1, Ordering::SeqCst) + 1;
    st.current_gen = gen;
    update_window_title(st);
    sync_menu_checks(st);
    st.sync_topmost();
    let _ = st.req_tx.send(QueryReq {
        gen,
        mode: st.mode,
        opts,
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

fn row_full_path_and_meta(st: &GuiState, row: usize) -> Option<(String, String, bool)> {
    let mut snap = st.snap.lock().unwrap();
    let h = snap.get_row(row)?;
    let full = if h.path.is_empty() {
        h.name.clone()
    } else {
        format!("{}\\{}", h.path, h.name)
    };
    Some((h.name.clone(), full, h.is_dir))
}

fn selected_items_info(st: &GuiState) -> Vec<(String, String, bool)> {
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
            out.push((h.name.clone(), full, h.is_dir));
        }
    }
    out
}

/// Returns active selected items, or falls back to smart Enter target (`best_run_hit` or row 0).
fn action_targets(st: &GuiState, prefer_smart_enter: bool) -> Vec<(String, String, bool)> {
    let sel = selected_items_info(st);
    if !sel.is_empty() && (!prefer_smart_enter || st.manual_selection) {
        return sel;
    }
    if prefer_smart_enter {
        if let Some(best) = &st.best_run_hit {
            let p = std::path::Path::new(&best.full_path);
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| best.full_path.clone());
            let is_dir = std::fs::metadata(&best.full_path).is_ok_and(|m| m.is_dir());
            return vec![(name, best.full_path.clone(), is_dir)];
        }
    }
    if !sel.is_empty() {
        return sel;
    }
    row_full_path_and_meta(st, 0).into_iter().collect()
}

fn execute_open_path(st: &GuiState, full_path: &str, mode: OpenMode) {
    match mode {
        OpenMode::Open => open_item(st.hwnd_main, full_path),
        OpenMode::Explorer => open_in_explorer(st.hwnd_main, full_path),
        OpenMode::Properties => show_properties(st.hwnd_main, full_path),
        OpenMode::Terminal(is_dir) => {
            open_in_terminal(st.hwnd_main, full_path, is_dir, &st.cfg.terminal_cmd);
        }
    }
    if matches!(mode, OpenMode::Open | OpenMode::Explorer | OpenMode::Terminal(_))
        && st.cfg.enable_run_history
        && !st.smoke_test
    {
        st.run_history.lock().unwrap().record_run(full_path);
    }
    if st.cfg.close_window_on_execute && !st.smoke_test && st.tray.is_some() {
        unsafe {
            ShowWindow(st.hwnd_main, SW_HIDE);
        }
    }
}

#[derive(Clone, Copy)]
enum OpenMode {
    Open,
    Explorer,
    Properties,
    Terminal(bool),
}

fn update_status_bar(st: &GuiState) {
    let sel_rows = selected_rows(st.hwnd_list);
    let sel_info = if sel_rows.is_empty() {
        if let Some(best) = &st.best_run_hit {
            let name = std::path::Path::new(&best.full_path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| best.full_path.clone());
            format!("  |  Enter→Select ★{}: {}", best.run_count, name)
        } else {
            String::new()
        }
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
        format!("  |  Sel: {} ({})", sel_rows.len(), format_size(Some(bytes), false))
    };

    let (left_text, ram_text) = {
        let snap = st.snap.lock().unwrap();
        let mem = ProcessMem::current();
        let timing = if snap.is_refining {
            format!(
                "{} items (top {}, sorting...)  |  First: {:.2} ms",
                snap.result.total_hits,
                snap.result.visible_count(),
                snap.first_paint_ms
            )
        } else if snap.result.visible_count() > FAST_PREVIEW_CAP
            && snap.first_paint_ms > 0.0
            && matches!(snap.result.backing, VirtualBacking::HitIds(_))
        {
            format!(
                "{} items (view {})  |  First: {:.2} ms / Full: {:.2} ms",
                snap.result.total_hits,
                snap.result.visible_count(),
                snap.first_paint_ms,
                snap.result.elapsed_ms
            )
        } else {
            format!(
                "{} items  |  Query: {:.2} ms",
                snap.result.total_hits, snap.result.elapsed_ms
            )
        };
        (
            format!("{timing}{sel_info}"),
            format!("RAM {:.1}M", mem.private_mib()),
        )
    };

    let filter_lbl = FILTERS.get(st.filter_idx).map_or("All", |f| f.0);
    let mode_lbl = if st.mode == StorageMode::InMemory {
        "In-Mem"
    } else {
        "SSD-mmap"
    };
    let parts = [
        left_text,
        if st.match_case { "[CASE]".into() } else { "CASE".into() },
        if st.whole_word { "[WHOLE]".into() } else { "WHOLE".into() },
        if st.match_path { "[PATH]".into() } else { "PATH".into() },
        if st.regex { "[REGEX]".into() } else { "REGEX".into() },
        if st.pinyin { "[PINYIN]".into() } else { "PINYIN".into() },
        if st.filter_idx == 1 {
            "[Folder]".into()
        } else {
            filter_lbl.to_string()
        },
        mode_lbl.to_string(),
        ram_text,
    ];
    unsafe {
        for (idx, text) in parts.iter().enumerate() {
            let ws = wide(text);
            SendMessageW(st.hwnd_status, SB_SETTEXTW, idx, ws.as_ptr() as LPARAM);
        }
    }
}

fn update_status_bar_icon(st: &mut GuiState) {
    if st.hwnd_status.is_null() {
        return;
    }
    unsafe {
        let icon_sz = scale(16, window_dpi(st.hwnd_main));
        let new_icon = load_mono_icon(GetModuleHandleW(null()), st.dark, icon_sz);
        SendMessageW(st.hwnd_status, SB_SETICON, 0, new_icon as LPARAM);
        if !st.status_icon.is_null() {
            let _ = DestroyIcon(st.status_icon);
        }
        st.status_icon = new_icon;
    }
}

fn focus_search_select_all(st: &GuiState) {
    unsafe {
        SetFocus(st.hwnd_edit);
        SendMessageW(st.hwnd_edit, EM_SETSEL, 0, -1);
    }
}

fn layout_children(st: &GuiState) {
    unsafe {
        let dpi = window_dpi(st.hwnd_main);
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(st.hwnd_main, &mut rc);
        let w = (rc.right - rc.left).max(scale(420, dpi));
        let h = (rc.bottom - rc.top).max(scale(220, dpi));

        let pad = scale(5, dpi);
        let top_h = scale(23, dpi);
        let status_h = if st.cfg.show_status_bar { scale(22, dpi) } else { 0 };
        let filter_w = if st.cfg.show_filter_bar {
            scale(124, dpi)
        } else {
            0
        };

        let edit_w = if filter_w > 0 {
            (w - filter_w - pad * 3).max(scale(160, dpi))
        } else {
            (w - pad * 2).max(scale(160, dpi))
        };

        MoveWindow(st.hwnd_edit, pad, pad, edit_w, top_h, 1);
        if st.cfg.show_filter_bar {
            ShowWindow(st.hwnd_filter, SW_SHOW);
            MoveWindow(
                st.hwnd_filter,
                pad * 2 + edit_w,
                pad,
                filter_w,
                scale(240, dpi),
                1,
            );
        } else {
            ShowWindow(st.hwnd_filter, SW_HIDE);
        }

        let list_y = top_h + pad * 2;
        let list_h = (h - list_y - status_h).max(scale(60, dpi));
        MoveWindow(st.hwnd_list, 0, list_y, w, list_h, 1);

        if st.cfg.show_status_bar {
            ShowWindow(st.hwnd_status, SW_SHOW);
            MoveWindow(st.hwnd_status, 0, h - status_h, w, status_h, 1);

            let p_case = scale(54, dpi);
            let p_whole = scale(60, dpi);
            let p_path = scale(52, dpi);
            let p_regex = scale(58, dpi);
            let p_pinyin = scale(62, dpi);
            let p_filter = scale(80, dpi);
            let p_mode = scale(72, dpi);
            let p_ram = scale(82, dpi);
            let right_sum = p_case + p_whole + p_path + p_regex + p_pinyin + p_filter + p_mode + p_ram;
            let p0 = (w - right_sum).max(scale(120, dpi));
            let rights = [
                p0,
                p0 + p_case,
                p0 + p_case + p_whole,
                p0 + p_case + p_whole + p_path,
                p0 + p_case + p_whole + p_path + p_regex,
                p0 + p_case + p_whole + p_path + p_regex + p_pinyin,
                p0 + p_case + p_whole + p_path + p_regex + p_pinyin + p_filter,
                p0 + p_case + p_whole + p_path + p_regex + p_pinyin + p_filter + p_mode,
                -1,
            ];
            SendMessageW(
                st.hwnd_status,
                SB_SETPARTS,
                rights.len(),
                rights.as_ptr() as LPARAM,
            );
        } else {
            ShowWindow(st.hwnd_status, SW_HIDE);
        }
    }
}

fn menu_label(base: &str, key: &str) -> String {
    let k = key.trim();
    if k.is_empty() || k.eq_ignore_ascii_case("none") || k.eq_ignore_ascii_case("disabled") {
        base.to_string()
    } else {
        format!("{base}\t{k}")
    }
}

fn build_main_menu(cfg: &AppConfig) -> HMENU {
    let sc = &cfg.shortcuts;
    unsafe {
        let menu = CreateMenu();

        let m_file = CreatePopupMenu();
        AppendMenuW(m_file, MF_STRING, CMD_FILE_OPEN_ITEM, wide("&Open\tEnter").as_ptr());
        AppendMenuW(m_file, MF_STRING, CMD_FILE_OPEN_PATH, wide(&menu_label("Open &Path", &sc.open_path)).as_ptr());
        AppendMenuW(m_file, MF_STRING, CMD_FILE_TERMINAL, wide(&menu_label("Open in &Terminal", &sc.open_terminal)).as_ptr());
        AppendMenuW(m_file, MF_SEPARATOR, 0, null());
        AppendMenuW(m_file, MF_STRING, CMD_FILE_OPEN_INDEX, wide(&menu_label("Open &Index File...", &sc.open_index)).as_ptr());
        AppendMenuW(m_file, MF_STRING, CMD_FILE_PROPS, wide(&menu_label("P&roperties", &sc.properties)).as_ptr());
        AppendMenuW(m_file, MF_SEPARATOR, 0, null());
        AppendMenuW(m_file, MF_STRING, CMD_FILE_CLOSE, wide("E&xit").as_ptr());
        AppendMenuW(menu, MF_POPUP, m_file as usize, wide("&File").as_ptr());

        let m_edit = CreatePopupMenu();
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_COPY_FILE, wide(&menu_label("&Copy File(s)", &sc.copy_file)).as_ptr());
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_COPY_PATH, wide(&menu_label("Copy Full &Path", &sc.copy_path)).as_ptr());
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_COPY_NAME, wide(&menu_label("Copy &Name", &sc.copy_name)).as_ptr());
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_COPY_WSL, wide(&menu_label("Copy &WSL Path", &sc.copy_wsl_path)).as_ptr());
        AppendMenuW(m_edit, MF_SEPARATOR, 0, null());
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_FIND, wide(&menu_label("&Focus Search", &sc.focus_search)).as_ptr());
        AppendMenuW(menu, MF_POPUP, m_edit as usize, wide("&Edit").as_ptr());

        let m_view = CreatePopupMenu();
        AppendMenuW(m_view, MF_STRING, CMD_VIEW_MENU_BAR, wide("&Menu Bar").as_ptr());
        AppendMenuW(m_view, MF_STRING, CMD_VIEW_FILTER_BAR, wide("&Filter Bar").as_ptr());
        AppendMenuW(m_view, MF_STRING, CMD_VIEW_STATUS_BAR, wide("&Status Bar").as_ptr());
        AppendMenuW(m_view, MF_STRING, CMD_VIEW_QUICK_COL, wide("&Quick Select Column (键)").as_ptr());
        AppendMenuW(m_view, MF_SEPARATOR, 0, null());
        let m_sort = CreatePopupMenu();
        AppendMenuW(m_sort, MF_STRING, CMD_VIEW_SORT_NAME, wide(&menu_label("&Name", &sc.sort_name)).as_ptr());
        AppendMenuW(m_sort, MF_STRING, CMD_VIEW_SORT_PATH, wide(&menu_label("&Path", &sc.sort_path)).as_ptr());
        AppendMenuW(m_sort, MF_STRING, CMD_VIEW_SORT_SIZE, wide(&menu_label("&Size", &sc.sort_size)).as_ptr());
        AppendMenuW(m_sort, MF_STRING, CMD_VIEW_SORT_MOD, wide(&menu_label("Date &Modified", &sc.sort_modified)).as_ptr());
        AppendMenuW(m_view, MF_POPUP, m_sort as usize, wide("Sort &By").as_ptr());
        AppendMenuW(m_view, MF_STRING, CMD_VIEW_REFRESH, wide(&menu_label("&Refresh", &sc.refresh)).as_ptr());
        AppendMenuW(m_view, MF_SEPARATOR, 0, null());
        let m_theme = CreatePopupMenu();
        AppendMenuW(m_theme, MF_STRING, CMD_VIEW_THEME_SYSTEM, wide("Follow &System").as_ptr());
        AppendMenuW(m_theme, MF_STRING, CMD_VIEW_THEME_DARK, wide("&Dark").as_ptr());
        AppendMenuW(m_theme, MF_STRING, CMD_VIEW_THEME_LIGHT, wide("&Light").as_ptr());
        AppendMenuW(m_theme, MF_SEPARATOR, 0, null());
        AppendMenuW(m_theme, MF_STRING, CMD_VIEW_HL_SUBTLE, wide("Highlight: Bold &Subtle").as_ptr());
        AppendMenuW(m_theme, MF_STRING, CMD_VIEW_HL_AMBER, wide("Highlight: &Amber Ink Block").as_ptr());
        AppendMenuW(m_view, MF_POPUP, m_theme as usize, wide("&Theme").as_ptr());
        let m_top = CreatePopupMenu();
        AppendMenuW(m_top, MF_STRING, CMD_VIEW_ONTOP_NEVER, wide("&Never").as_ptr());
        AppendMenuW(m_top, MF_STRING, CMD_VIEW_ONTOP_ALWAYS, wide("&Always").as_ptr());
        AppendMenuW(m_top, MF_STRING, CMD_VIEW_ONTOP_SEARCH, wide("&While Searching").as_ptr());
        AppendMenuW(m_view, MF_POPUP, m_top as usize, wide("On &Top").as_ptr());
        AppendMenuW(menu, MF_POPUP, m_view as usize, wide("&View").as_ptr());

        let m_search = CreatePopupMenu();
        AppendMenuW(m_search, MF_STRING, CMD_SEARCH_CASE, wide(&menu_label("Match &Case", &sc.toggle_match_case)).as_ptr());
        AppendMenuW(m_search, MF_STRING, CMD_SEARCH_WHOLE, wide(&menu_label("Match &Whole Words", &sc.toggle_whole_word)).as_ptr());
        AppendMenuW(m_search, MF_STRING, CMD_SEARCH_PATH, wide(&menu_label("Match &Path", &sc.toggle_match_path)).as_ptr());
        AppendMenuW(m_search, MF_STRING, CMD_SEARCH_REGEX, wide(&menu_label("&Regular Expressions", &sc.toggle_regex)).as_ptr());
        AppendMenuW(m_search, MF_STRING, CMD_SEARCH_PINYIN, wide(&menu_label("Chinese &Pinyin Search", &sc.toggle_pinyin)).as_ptr());
        AppendMenuW(m_search, MF_SEPARATOR, 0, null());
        AppendMenuW(m_search, MF_STRING, CMD_FOCUS_FILTER, wide(&menu_label("Select F&ilter", &sc.focus_filter)).as_ptr());
        AppendMenuW(m_search, MF_SEPARATOR, 0, null());
        for (i, (name, _)) in FILTERS.iter().enumerate() {
            let label = if i == 1 {
                menu_label(&format!("&{name}"), &sc.toggle_folder_only)
            } else {
                (*name).to_string()
            };
            AppendMenuW(
                m_search,
                MF_STRING,
                CMD_SEARCH_FILTER_BASE + i,
                wide(&label).as_ptr(),
            );
        }
        AppendMenuW(menu, MF_POPUP, m_search as usize, wide("&Search").as_ptr());

        let m_index = CreatePopupMenu();
        AppendMenuW(m_index, MF_STRING, CMD_INDEX_INFO, wide(&menu_label("&Index Statistics & Health...", &sc.index_info)).as_ptr());
        AppendMenuW(m_index, MF_SEPARATOR, 0, null());
        AppendMenuW(m_index, MF_STRING, CMD_INDEX_MODE_MMAP, wide("Mode: &SSD-mmap (~12 MiB)").as_ptr());
        AppendMenuW(m_index, MF_STRING, CMD_INDEX_MODE_MEM, wide("Mode: In-&Memory (~345 MiB)").as_ptr());
        AppendMenuW(menu, MF_POPUP, m_index as usize, wide("&Index").as_ptr());

        let m_hist = CreatePopupMenu();
        AppendMenuW(m_hist, MF_STRING, CMD_TOOLS_RUN_HISTORY, wide(&menu_label("&Run History...", &sc.run_history)).as_ptr());
        AppendMenuW(m_hist, MF_STRING, CMD_TOOLS_RUN_ENTER_TOP, wide("Enter Selects &Top Run Count").as_ptr());
        AppendMenuW(menu, MF_POPUP, m_hist as usize, wide("&History").as_ptr());

        let m_tools = CreatePopupMenu();
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_RUN_HISTORY, wide(&menu_label("&Run History...", &sc.run_history)).as_ptr());
        AppendMenuW(m_tools, MF_SEPARATOR, 0, null());
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_IME_OFF, wide("Auto Turn Off &IME in Search Box").as_ptr());
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_CLOSE_ON_EXEC, wide("&Hide Window on Execute").as_ptr());
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_QUOTE_PATHS, wide("Double-&Quote Copied Paths").as_ptr());
        AppendMenuW(m_tools, MF_SEPARATOR, 0, null());
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_QUICK_10, wide("Quick Select: Alt+&0..9 (Top 10)").as_ptr());
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_QUICK_36, wide("Quick Select: Alt+0..9, &A..Z (Top 36)").as_ptr());
        AppendMenuW(m_tools, MF_SEPARATOR, 0, null());
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_EDIT_CONFIG, wide("&Edit Config (lighthing.ini)").as_ptr());
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_OPEN_CFG_DIR, wide("Open Config &Folder").as_ptr());
        AppendMenuW(menu, MF_POPUP, m_tools as usize, wide("&Tools").as_ptr());

        let m_help = CreatePopupMenu();
        AppendMenuW(m_help, MF_STRING, CMD_HELP_SHORTCUTS, wide("&Keyboard Shortcuts\tF1").as_ptr());
        AppendMenuW(m_help, MF_STRING, CMD_HELP_ABOUT, wide("&About Lighthing").as_ptr());
        AppendMenuW(menu, MF_POPUP, m_help as usize, wide("Hel&p").as_ptr());

        menu
    }
}

fn check_flag(b: bool) -> u32 {
    if b { MF_CHECKED } else { MF_UNCHECKED }
}

fn sync_menu_checks(st: &GuiState) {
    if st.hmenu_main.is_null() {
        return;
    }
    unsafe {
        let m = st.hmenu_main;
        CheckMenuItem(m, CMD_VIEW_MENU_BAR as u32, MF_BYCOMMAND | check_flag(st.cfg.show_menu_bar));
        CheckMenuItem(m, CMD_VIEW_FILTER_BAR as u32, MF_BYCOMMAND | check_flag(st.cfg.show_filter_bar));
        CheckMenuItem(m, CMD_VIEW_STATUS_BAR as u32, MF_BYCOMMAND | check_flag(st.cfg.show_status_bar));
        CheckMenuItem(m, CMD_VIEW_QUICK_COL as u32, MF_BYCOMMAND | check_flag(st.cfg.show_quick_select_col));

        let theme_id = match st.cfg.theme {
            ThemeMode::System => CMD_VIEW_THEME_SYSTEM,
            ThemeMode::Dark => CMD_VIEW_THEME_DARK,
            ThemeMode::Light => CMD_VIEW_THEME_LIGHT,
        };
        CheckMenuRadioItem(m, CMD_VIEW_THEME_SYSTEM as u32, CMD_VIEW_THEME_LIGHT as u32, theme_id as u32, MF_BYCOMMAND);

        let hl_id = match st.cfg.highlight_style {
            HighlightStyle::BoldSubtle => CMD_VIEW_HL_SUBTLE,
            HighlightStyle::AmberBlock => CMD_VIEW_HL_AMBER,
        };
        CheckMenuRadioItem(m, CMD_VIEW_HL_SUBTLE as u32, CMD_VIEW_HL_AMBER as u32, hl_id as u32, MF_BYCOMMAND);

        let top_id = match st.cfg.always_on_top {
            OnTopMode::Never => CMD_VIEW_ONTOP_NEVER,
            OnTopMode::Always => CMD_VIEW_ONTOP_ALWAYS,
            OnTopMode::WhileSearching => CMD_VIEW_ONTOP_SEARCH,
        };
        CheckMenuRadioItem(m, CMD_VIEW_ONTOP_NEVER as u32, CMD_VIEW_ONTOP_SEARCH as u32, top_id as u32, MF_BYCOMMAND);

        let sort_id = match st.sort {
            SortKey::Name => CMD_VIEW_SORT_NAME,
            SortKey::Path => CMD_VIEW_SORT_PATH,
            SortKey::Size => CMD_VIEW_SORT_SIZE,
            SortKey::Modified => CMD_VIEW_SORT_MOD,
        };
        CheckMenuRadioItem(m, CMD_VIEW_SORT_NAME as u32, CMD_VIEW_SORT_MOD as u32, sort_id as u32, MF_BYCOMMAND);

        CheckMenuItem(m, CMD_SEARCH_CASE as u32, MF_BYCOMMAND | check_flag(st.match_case));
        CheckMenuItem(m, CMD_SEARCH_WHOLE as u32, MF_BYCOMMAND | check_flag(st.whole_word));
        CheckMenuItem(m, CMD_SEARCH_PATH as u32, MF_BYCOMMAND | check_flag(st.match_path));
        CheckMenuItem(m, CMD_SEARCH_REGEX as u32, MF_BYCOMMAND | check_flag(st.regex));
        CheckMenuItem(m, CMD_SEARCH_PINYIN as u32, MF_BYCOMMAND | check_flag(st.pinyin));
        CheckMenuRadioItem(
            m,
            CMD_SEARCH_FILTER_BASE as u32,
            (CMD_SEARCH_FILTER_BASE + FILTERS.len() - 1) as u32,
            (CMD_SEARCH_FILTER_BASE + st.filter_idx) as u32,
            MF_BYCOMMAND,
        );

        let mode_id = if st.mode == StorageMode::InMemory {
            CMD_INDEX_MODE_MEM
        } else {
            CMD_INDEX_MODE_MMAP
        };
        CheckMenuRadioItem(m, CMD_INDEX_MODE_MMAP as u32, CMD_INDEX_MODE_MEM as u32, mode_id as u32, MF_BYCOMMAND);

        CheckMenuItem(m, CMD_TOOLS_RUN_ENTER_TOP as u32, MF_BYCOMMAND | check_flag(st.cfg.run_count_enter_top));
        CheckMenuItem(m, CMD_TOOLS_IME_OFF as u32, MF_BYCOMMAND | check_flag(st.cfg.ime_default_off));
        CheckMenuItem(m, CMD_TOOLS_CLOSE_ON_EXEC as u32, MF_BYCOMMAND | check_flag(st.cfg.close_window_on_execute));
        CheckMenuItem(m, CMD_TOOLS_QUOTE_PATHS as u32, MF_BYCOMMAND | check_flag(st.cfg.double_quote_copy_path));
        CheckMenuRadioItem(
            m,
            CMD_TOOLS_QUICK_10 as u32,
            CMD_TOOLS_QUICK_36 as u32,
            if st.cfg.quick_select_alt_mode >= 36 {
                CMD_TOOLS_QUICK_36 as u32
            } else {
                CMD_TOOLS_QUICK_10 as u32
            },
            MF_BYCOMMAND,
        );
    }
}

fn show_list_context_menu(st: &GuiState) {
    let items = action_targets(st, false);
    if items.is_empty() {
        return;
    }
    let paths: Vec<String> = items.iter().map(|(_, p, _)| p.clone()).collect();
    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut pt);
        SetForegroundWindow(st.hwnd_main);
    }

    match show_explorer_context_menu(st.hwnd_main, &paths, pt) {
        ShellMenuOutcome::Cancelled | ShellMenuOutcome::ShellInvoked => return,
        ShellMenuOutcome::Custom(cmd) => {
            match cmd {
                CTX_TOP_OPEN_PATH => {
                    if let Some((_, p, _)) = items.first() {
                        execute_open_path(st, p, OpenMode::Explorer);
                    }
                }
                CTX_TOP_TERMINAL => {
                    if let Some((_, p, is_dir)) = items.first() {
                        execute_open_path(st, p, OpenMode::Terminal(*is_dir));
                    }
                }
                CTX_TOP_COPY_NAME => {
                    let names: Vec<String> = items.iter().map(|(n, _, _)| n.clone()).collect();
                    copy_text_to_clipboard(st.hwnd_main, &names.join("\r\n"));
                }
                CTX_TOP_COPY_PATH => copy_text_to_clipboard(
                    st.hwnd_main,
                    &format_copy_paths(&paths, st.cfg.double_quote_copy_path),
                ),
                CTX_TOP_COPY_WSL => {
                    let wsl: Vec<String> = paths.iter().map(|p| to_wsl_path(p)).collect();
                    copy_text_to_clipboard(
                        st.hwnd_main,
                        &format_copy_paths(&wsl, st.cfg.double_quote_copy_path),
                    );
                }
                _ => {}
            }
            return;
        }
        ShellMenuOutcome::FallbackNeeded => {}
    }

    show_fallback_context_menu(st, &items, &paths, pt);
}

fn show_fallback_context_menu(
    st: &GuiState,
    items: &[(String, String, bool)],
    paths: &[String],
    pt: POINT,
) {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        AppendMenuW(menu, MF_STRING, CTX_OPEN as usize, wide("Open\tEnter").as_ptr());
        AppendMenuW(menu, MF_STRING, CTX_EXPLORER as usize, wide("Open Path in Explorer\tCtrl+Enter").as_ptr());
        AppendMenuW(menu, MF_STRING, CTX_TERMINAL as usize, wide("Open Terminal Here\tCtrl+Shift+T").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, CTX_COPY_PATH as usize, wide("Copy Full Path\tCtrl+Shift+C").as_ptr());
        AppendMenuW(menu, MF_STRING, CTX_COPY_NAME as usize, wide("Copy Name\tCtrl+Alt+C").as_ptr());
        AppendMenuW(menu, MF_STRING, CTX_COPY_WSL as usize, wide("Copy WSL Path (/mnt/...)\tAlt+Shift+C").as_ptr());
        AppendMenuW(menu, MF_STRING, CTX_COPY_FILE as usize, wide("Copy File(s)\tCtrl+C").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, CTX_PROPS as usize, wide("Properties\tAlt+Enter").as_ptr());
        AppendMenuW(menu, MF_STRING, CTX_DELETE as usize, wide("Move to Recycle Bin\tDel").as_ptr());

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

        match cmd as u32 {
            CTX_OPEN => {
                if let Some((_, p, _)) = items.first() {
                    execute_open_path(st, p, OpenMode::Open);
                }
            }
            CTX_EXPLORER => {
                if let Some((_, p, _)) = items.first() {
                    execute_open_path(st, p, OpenMode::Explorer);
                }
            }
            CTX_TERMINAL => {
                if let Some((_, p, is_dir)) = items.first() {
                    execute_open_path(st, p, OpenMode::Terminal(*is_dir));
                }
            }
            CTX_COPY_PATH => copy_text_to_clipboard(
                st.hwnd_main,
                &format_copy_paths(paths, st.cfg.double_quote_copy_path),
            ),
            CTX_COPY_NAME => {
                let names: Vec<String> = items.iter().map(|(n, _, _)| n.clone()).collect();
                copy_text_to_clipboard(st.hwnd_main, &names.join("\r\n"));
            }
            CTX_COPY_WSL => {
                let wsl: Vec<String> = paths.iter().map(|p| to_wsl_path(p)).collect();
                copy_text_to_clipboard(
                    st.hwnd_main,
                    &format_copy_paths(&wsl, st.cfg.double_quote_copy_path),
                );
            }
            CTX_COPY_FILE => copy_files_to_clipboard(st.hwnd_main, paths),
            CTX_PROPS => {
                if let Some((_, p, _)) = items.first() {
                    execute_open_path(st, p, OpenMode::Properties);
                }
            }
            CTX_DELETE => recycle_files(st.hwnd_main, paths),
            _ => {}
        }
    }
}

fn draw_highlighted_subitem(
    st: &mut GuiState,
    hdc: HDC,
    row: usize,
    col: i32,
    text: &str,
) {
    let is_path_col = col == 4;
    let spans = st.matcher.find_utf16_spans(text, is_path_col);
    if spans.is_empty() {
        return;
    }

    unsafe {
        let dpi = window_dpi(st.hwnd_main);
        let mut rc: RECT = std::mem::zeroed();
        rc.left = LVIR_LABEL as i32;
        if col == 0 {
            if SendMessageW(st.hwnd_list, LVM_GETITEMRECT, row, &mut rc as *mut _ as LPARAM) == 0 {
                return;
            }
        } else {
            rc.top = col;
            if SendMessageW(st.hwnd_list, LVM_GETSUBITEMRECT, row, &mut rc as *mut _ as LPARAM) == 0
            {
                return;
            }
            rc.left += scale(6, dpi);
        }
        rc.right -= scale(4, dpi);
        if rc.right <= rc.left {
            return;
        }

        let is_selected =
            SendMessageW(st.hwnd_list, LVM_GETITEMSTATE, row, LVIS_SELECTED as LPARAM) != 0;
        let bg_brush = if is_selected {
            st.brush_sel_bg
        } else {
            st.brush_list_bg
        };
        let norm_fg = if is_selected {
            st.pal.sel_fg
        } else {
            st.pal.list_fg
        };

        let saved = SaveDC(hdc);
        IntersectClipRect(hdc, rc.left, rc.top, rc.right, rc.bottom);
        FillRect(hdc, &rc, bg_brush);
        SetBkMode(hdc, TRANSPARENT as i32);

        let u16s: Vec<u16> = text.encode_utf16().collect();
        let mut x = rc.left + scale(2, dpi);
        let mut cursor = 0usize;
        let mut sz = SIZE { cx: 0, cy: 0 };

        for (ms, me) in spans {
            let ms = ms.min(u16s.len());
            let me = me.min(u16s.len());
            if cursor < ms && x < rc.right {
                let seg = &u16s[cursor..ms];
                SelectObject(hdc, st.font);
                SetTextColor(hdc, norm_fg);
                GetTextExtentPoint32W(hdc, seg.as_ptr(), seg.len() as i32, &mut sz);
                let mut draw_rc = RECT {
                    left: x,
                    top: rc.top,
                    right: (x + sz.cx + 2).min(rc.right),
                    bottom: rc.bottom,
                };
                DrawTextW(
                    hdc,
                    seg.as_ptr(),
                    seg.len() as i32,
                    &mut draw_rc,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                x += sz.cx;
            }
            if ms < me && x < rc.right {
                let seg = &u16s[ms..me];
                SelectObject(hdc, st.font_bold);
                GetTextExtentPoint32W(hdc, seg.as_ptr(), seg.len() as i32, &mut sz);
                let pill_right = (x + sz.cx).min(rc.right);
                let mut draw_rc = RECT {
                    left: x,
                    top: rc.top + scale(1, dpi),
                    right: pill_right,
                    bottom: rc.bottom - scale(1, dpi),
                };
                if st.pal.hl_use_bg {
                    FillRect(hdc, &draw_rc, st.brush_hl_bg);
                }
                draw_rc.top = rc.top;
                draw_rc.bottom = rc.bottom;
                draw_rc.right = (x + sz.cx + 2).min(rc.right);
                SetTextColor(hdc, st.pal.hl_fg);
                DrawTextW(
                    hdc,
                    seg.as_ptr(),
                    seg.len() as i32,
                    &mut draw_rc,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                x += sz.cx;
            }
            cursor = me;
        }
        if cursor < u16s.len() && x < rc.right {
            let seg = &u16s[cursor..];
            SelectObject(hdc, st.font);
            SetTextColor(hdc, norm_fg);
            let mut draw_rc = RECT {
                left: x,
                top: rc.top,
                right: rc.right,
                bottom: rc.bottom,
            };
            DrawTextW(
                hdc,
                seg.as_ptr(),
                seg.len() as i32,
                &mut draw_rc,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        RestoreDC(hdc, saved);
    }
}

fn set_filter_index(st: &mut GuiState, idx: usize) {
    let clamped = idx.min(FILTERS.len() - 1);
    if clamped != 1 {
        st.prev_non_folder_filter = clamped;
    }
    st.filter_idx = clamped;
    unsafe {
        SendMessageW(st.hwnd_filter, CB_SETCURSEL, clamped, 0);
    }
    trigger_query(st);
}

fn set_sort_column(st: &mut GuiState, col: SortKey) {
    if st.sort == col {
        st.ascending = !st.ascending;
    } else {
        st.sort = col;
        st.ascending = matches!(col, SortKey::Name | SortKey::Path);
    }
    let col_idx = match st.sort {
        SortKey::Name => 0,
        SortKey::Path => 4,
        SortKey::Size => 2,
        SortKey::Modified => 3,
    };
    set_header_sort_arrow(st.hwnd_list, col_idx, st.ascending, 5);
    trigger_query(st);
}

fn clear_list_selection(hwnd_list: HWND) {
    unsafe {
        let clear = LVITEMW {
            stateMask: LVIS_SELECTED | LVIS_FOCUSED,
            state: 0,
            ..std::mem::zeroed()
        };
        SendMessageW(hwnd_list, LVM_SETITEMSTATE, usize::MAX, &clear as *const _ as LPARAM);
    }
}

fn select_list_row(st: &mut GuiState, row: usize) {
    clear_list_selection(st.hwnd_list);
    unsafe {
        let set = LVITEMW {
            stateMask: LVIS_SELECTED | LVIS_FOCUSED,
            state: LVIS_SELECTED | LVIS_FOCUSED,
            ..std::mem::zeroed()
        };
        SendMessageW(st.hwnd_list, LVM_SETITEMSTATE, row, &set as *const _ as LPARAM);
        SendMessageW(st.hwnd_list, LVM_SETSELECTIONMARK, 0, row as LPARAM);
        SendMessageW(st.hwnd_list, LVM_ENSUREVISIBLE, row, 0);
        SetFocus(st.hwnd_list);
    }
    st.manual_selection = true;
    update_status_bar(st);
}

fn find_best_run_count_row(st: &GuiState) -> Option<usize> {
    let mut candidates: Vec<String> = Vec::new();
    if st.cfg.run_count_enter_top && st.cfg.enable_run_history {
        if !st.active_opts.query.trim().is_empty() {
            for rec in st
                .run_history
                .lock()
                .unwrap()
                .matching_records_for_query(&st.active_opts, 16)
            {
                candidates.push(rec.full_path);
            }
        } else if let Some(b) = &st.best_run_hit {
            candidates.push(b.full_path.clone());
        }
    }

    let mut target_eids = Vec::new();
    if !candidates.is_empty() {
        let eng = st.engine.read().unwrap();
        for p in &candidates {
            if let Some(eid) = eng.find_entry_id_by_path(p) {
                target_eids.push(eid);
                break;
            }
        }
    }

    let snap = st.snap.lock().unwrap();
    let visible = snap.result.visible_count();
    if visible == 0 {
        return None;
    }
    if let Some(&eid) = target_eids.first() {
        match &snap.result.backing {
            VirtualBacking::AllById { total, ascending } => {
                let idx = eid as usize;
                if idx < *total {
                    let row = if *ascending { idx } else { *total - 1 - idx };
                    return Some(row);
                }
            }
            VirtualBacking::HitIds(ids) => {
                if let Some(pos) = ids.iter().position(|&id| id == eid) {
                    return Some(pos);
                }
            }
        }
    }
    Some(0)
}

fn select_list_row_relative(st: &mut GuiState, delta: isize) {
    let count = {
        let snap = st.snap.lock().unwrap();
        snap.result.visible_count()
    };
    if count == 0 {
        return;
    }
    let cur = unsafe { SendMessageW(st.hwnd_list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as LPARAM) };
    let next = if cur < 0 {
        if delta >= 0 { 0 } else { count - 1 }
    } else {
        (cur + delta).clamp(0, (count - 1) as isize) as usize
    };
    clear_list_selection(st.hwnd_list);
    unsafe {
        let set = LVITEMW {
            stateMask: LVIS_SELECTED | LVIS_FOCUSED,
            state: LVIS_SELECTED | LVIS_FOCUSED,
            ..std::mem::zeroed()
        };
        SendMessageW(st.hwnd_list, LVM_SETITEMSTATE, next, &set as *const _ as LPARAM);
        SendMessageW(st.hwnd_list, LVM_SETSELECTIONMARK, 0, next as LPARAM);
        SendMessageW(st.hwnd_list, LVM_ENSUREVISIBLE, next, 0);
    }
    st.manual_selection = true;
    update_status_bar(st);
}

fn handle_command(st: &mut GuiState, cmd_id: usize) {
    if (CMD_SEARCH_FILTER_BASE..CMD_SEARCH_FILTER_BASE + FILTERS.len()).contains(&cmd_id) {
        set_filter_index(st, cmd_id - CMD_SEARCH_FILTER_BASE);
        return;
    }
    match cmd_id {
        CMD_FILE_OPEN_ITEM => {
            if let Some((_, p, _)) = action_targets(st, true).first() {
                execute_open_path(st, p, OpenMode::Open);
            }
        }
        CMD_FILE_OPEN_PATH => {
            if let Some((_, p, _)) = action_targets(st, false).first() {
                execute_open_path(st, p, OpenMode::Explorer);
            }
        }
        CMD_FILE_TERMINAL => {
            if let Some((_, p, is_dir)) = action_targets(st, false).first() {
                execute_open_path(st, p, OpenMode::Terminal(*is_dir));
            }
        }
        CMD_FILE_PROPS => {
            if let Some((_, p, _)) = action_targets(st, false).first() {
                execute_open_path(st, p, OpenMode::Properties);
            }
        }
        CMD_FILE_OPEN_INDEX => {
            if let Some(p) = pick_index_file_dialog() {
                match HybridEngine::open(&p, st.mode) {
                    Ok(new_eng) => {
                        *st.engine.write().unwrap() = new_eng;
                        st.index_path = p;
                        trigger_query(st);
                    }
                    Err(e) => show_error_box(
                        "Lighthing — Failed to Open Index",
                        &format!("Could not load {}:\n{e}", p.display()),
                    ),
                }
            }
        }
        CMD_FILE_CLOSE | CMD_TRAY_EXIT => unsafe {
            DestroyWindow(st.hwnd_main);
        },
        CMD_TRAY_SHOW => unsafe {
            activate_window(st.hwnd_main);
            focus_search_select_all(st);
        },
        CMD_EDIT_COPY_FILE => {
            let paths: Vec<String> = action_targets(st, false).into_iter().map(|(_, p, _)| p).collect();
            copy_files_to_clipboard(st.hwnd_main, &paths);
        }
        CMD_EDIT_COPY_PATH => {
            let paths: Vec<String> = action_targets(st, false).into_iter().map(|(_, p, _)| p).collect();
            copy_text_to_clipboard(
                st.hwnd_main,
                &format_copy_paths(&paths, st.cfg.double_quote_copy_path),
            );
        }
        CMD_EDIT_COPY_NAME => {
            let names: Vec<String> = action_targets(st, false).into_iter().map(|(n, _, _)| n).collect();
            copy_text_to_clipboard(st.hwnd_main, &names.join("\r\n"));
        }
        CMD_EDIT_COPY_WSL => {
            let wsl: Vec<String> = action_targets(st, false)
                .into_iter()
                .map(|(_, p, _)| to_wsl_path(&p))
                .collect();
            copy_text_to_clipboard(
                st.hwnd_main,
                &format_copy_paths(&wsl, st.cfg.double_quote_copy_path),
            );
        }
        CMD_EDIT_FIND => focus_search_select_all(st),
        CMD_VIEW_MENU_BAR => {
            st.cfg.show_menu_bar = !st.cfg.show_menu_bar;
            unsafe {
                SetMenu(
                    st.hwnd_main,
                    if st.cfg.show_menu_bar { st.hmenu_main } else { null_mut() },
                );
                DrawMenuBar(st.hwnd_main);
            }
            st.save_config();
            layout_children(st);
            sync_menu_checks(st);
        }
        CMD_VIEW_FILTER_BAR => {
            st.cfg.show_filter_bar = !st.cfg.show_filter_bar;
            st.save_config();
            layout_children(st);
            sync_menu_checks(st);
        }
        CMD_VIEW_STATUS_BAR => {
            st.cfg.show_status_bar = !st.cfg.show_status_bar;
            st.save_config();
            layout_children(st);
            sync_menu_checks(st);
        }
        CMD_VIEW_QUICK_COL => {
            st.cfg.show_quick_select_col = !st.cfg.show_quick_select_col;
            let dpi = window_dpi(st.hwnd_main);
            let w = if st.cfg.show_quick_select_col { scale(28, dpi) } else { 0 };
            unsafe {
                SendMessageW(st.hwnd_list, LVM_SETCOLUMNWIDTH, 1, w as LPARAM);
            }
            st.save_config();
            sync_menu_checks(st);
        }
        CMD_VIEW_THEME_SYSTEM => {
            st.cfg.theme = ThemeMode::System;
            st.rebuild_brushes_and_theme();
            st.save_config();
            sync_menu_checks(st);
        }
        CMD_VIEW_THEME_DARK => {
            st.cfg.theme = ThemeMode::Dark;
            st.rebuild_brushes_and_theme();
            st.save_config();
            sync_menu_checks(st);
        }
        CMD_VIEW_THEME_LIGHT => {
            st.cfg.theme = ThemeMode::Light;
            st.rebuild_brushes_and_theme();
            st.save_config();
            sync_menu_checks(st);
        }
        CMD_VIEW_HL_SUBTLE => {
            st.cfg.highlight_style = HighlightStyle::BoldSubtle;
            st.rebuild_brushes_and_theme();
            st.save_config();
            sync_menu_checks(st);
        }
        CMD_VIEW_HL_AMBER => {
            st.cfg.highlight_style = HighlightStyle::AmberBlock;
            st.rebuild_brushes_and_theme();
            st.save_config();
            sync_menu_checks(st);
        }
        CMD_VIEW_ONTOP_NEVER => {
            st.cfg.always_on_top = OnTopMode::Never;
            st.sync_topmost();
            st.save_config();
            sync_menu_checks(st);
        }
        CMD_VIEW_ONTOP_ALWAYS => {
            st.cfg.always_on_top = OnTopMode::Always;
            st.sync_topmost();
            st.save_config();
            sync_menu_checks(st);
        }
        CMD_VIEW_ONTOP_SEARCH => {
            st.cfg.always_on_top = OnTopMode::WhileSearching;
            st.sync_topmost();
            st.save_config();
            sync_menu_checks(st);
        }
        CMD_VIEW_SORT_NAME => set_sort_column(st, SortKey::Name),
        CMD_VIEW_SORT_PATH => set_sort_column(st, SortKey::Path),
        CMD_VIEW_SORT_SIZE => set_sort_column(st, SortKey::Size),
        CMD_VIEW_SORT_MOD => set_sort_column(st, SortKey::Modified),
        CMD_VIEW_REFRESH => trigger_query(st),
        CMD_SEARCH_CASE => {
            st.match_case = !st.match_case;
            trigger_query(st);
        }
        CMD_SEARCH_WHOLE => {
            st.whole_word = !st.whole_word;
            trigger_query(st);
        }
        CMD_SEARCH_PATH => {
            st.match_path = !st.match_path;
            trigger_query(st);
        }
        CMD_SEARCH_REGEX => {
            st.regex = !st.regex;
            trigger_query(st);
        }
        CMD_SEARCH_PINYIN => {
            st.pinyin = !st.pinyin;
            st.cfg.pinyin_search = st.pinyin;
            st.save_config();
            trigger_query(st);
        }
        CMD_FOCUS_FILTER => unsafe {
            if st.cfg.show_filter_bar {
                SetFocus(st.hwnd_filter);
                SendMessageW(st.hwnd_filter, CB_SHOWDROPDOWN, 1, 0);
            }
        },
        CMD_INDEX_INFO => {
            let eng = st.engine.read().unwrap();
            dialogs::show_index_info_dialog(st.hwnd_main, &eng, &st.index_path, &st.cfg);
        }
        CMD_INDEX_MODE_MMAP => {
            st.mode = StorageMode::SsdMmap;
            st.cfg.storage_mode = st.mode;
            st.save_config();
            trigger_query(st);
        }
        CMD_INDEX_MODE_MEM => {
            st.mode = StorageMode::InMemory;
            st.cfg.storage_mode = st.mode;
            st.save_config();
            trigger_query(st);
        }
        CMD_TOOLS_RUN_HISTORY => {
            dialogs::show_run_history_dialog(
                st.hwnd_main,
                Arc::clone(&st.run_history),
                st.dark,
            );
            trigger_query(st);
        }
        CMD_TOOLS_IME_OFF => {
            st.cfg.ime_default_off = !st.cfg.ime_default_off;
            st.save_config();
            sync_menu_checks(st);
        }
        CMD_TOOLS_CLOSE_ON_EXEC => {
            st.cfg.close_window_on_execute = !st.cfg.close_window_on_execute;
            st.save_config();
            sync_menu_checks(st);
        }
        CMD_TOOLS_QUOTE_PATHS => {
            st.cfg.double_quote_copy_path = !st.cfg.double_quote_copy_path;
            st.save_config();
            sync_menu_checks(st);
        }
        CMD_TOOLS_RUN_ENTER_TOP => {
            st.cfg.run_count_enter_top = !st.cfg.run_count_enter_top;
            st.save_config();
            trigger_query(st);
        }
        CMD_TOOLS_QUICK_10 => {
            st.cfg.quick_select_alt_mode = 10;
            st.save_config();
            sync_menu_checks(st);
        }
        CMD_TOOLS_QUICK_36 => {
            st.cfg.quick_select_alt_mode = 36;
            st.save_config();
            sync_menu_checks(st);
        }
        CMD_TOOLS_EDIT_CONFIG => {
            let ini = AppConfig::ini_path();
            if !ini.exists() {
                st.save_config();
            }
            open_item(st.hwnd_main, &ini.to_string_lossy());
        }
        CMD_TOOLS_OPEN_CFG_DIR => open_folder(st.hwnd_main, &AppConfig::config_dir()),
        CMD_HELP_SHORTCUTS => dialogs::show_shortcuts_dialog(st.hwnd_main, &st.cfg),
        CMD_HELP_ABOUT => dialogs::show_about_dialog(st.hwnd_main),
        _ => {}
    }
}

/// Centralized main-window keyboard accelerator handler called before `TranslateMessage`.
unsafe fn handle_accelerator(st: &mut GuiState, msg: &MSG) -> bool {
    if msg.message != WM_KEYDOWN && msg.message != WM_SYSKEYDOWN {
        return false;
    }
    if msg.hwnd != st.hwnd_main && GetAncestor(msg.hwnd, GA_ROOT) != st.hwnd_main {
        return false;
    }

    let vk = msg.wParam as u16;
    let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
    let shift = GetKeyState(VK_SHIFT as i32) < 0;
    let alt = GetKeyState(VK_MENU as i32) < 0;

    // 1. User-configured [Shortcuts] from lighthing.ini (checked BEFORE Alt+A..Z quick-select)
    let matched_cmd = {
        let sc = &st.cfg.shortcuts;
        let cmd_bindings = [
            (sc.copy_wsl_path.as_str(), CMD_EDIT_COPY_WSL),
            (sc.copy_name.as_str(), CMD_EDIT_COPY_NAME),
            (sc.copy_path.as_str(), CMD_EDIT_COPY_PATH),
            (sc.open_terminal.as_str(), CMD_FILE_TERMINAL),
            (sc.index_info.as_str(), CMD_INDEX_INFO),
            (sc.focus_filter.as_str(), CMD_FOCUS_FILTER),
            (sc.toggle_regex.as_str(), CMD_SEARCH_REGEX),
            (sc.toggle_match_path.as_str(), CMD_SEARCH_PATH),
            (sc.toggle_whole_word.as_str(), CMD_SEARCH_WHOLE),
            (sc.toggle_match_case.as_str(), CMD_SEARCH_CASE),
            (sc.toggle_pinyin.as_str(), CMD_SEARCH_PINYIN),
            (sc.open_index.as_str(), CMD_FILE_OPEN_INDEX),
            (sc.run_history.as_str(), CMD_TOOLS_RUN_HISTORY),
            (sc.open_path.as_str(), CMD_FILE_OPEN_PATH),
            (sc.properties.as_str(), CMD_FILE_PROPS),
            (sc.refresh.as_str(), CMD_VIEW_REFRESH),
            (sc.sort_name.as_str(), CMD_VIEW_SORT_NAME),
            (sc.sort_path.as_str(), CMD_VIEW_SORT_PATH),
            (sc.sort_size.as_str(), CMD_VIEW_SORT_SIZE),
            (sc.sort_modified.as_str(), CMD_VIEW_SORT_MOD),
        ];
        cmd_bindings
            .iter()
            .find(|(spec, _)| config::chord_matches(spec, ctrl, alt, shift, vk))
            .map(|(_, cmd)| *cmd)
    };
    if let Some(cmd) = matched_cmd {
        handle_command(st, cmd);
        return true;
    }

    if config::chord_matches(&st.cfg.shortcuts.focus_search, ctrl, alt, shift, vk) {
        focus_search_select_all(st);
        return true;
    }
    if config::chord_matches(&st.cfg.shortcuts.toggle_folder_only, ctrl, alt, shift, vk) {
        let next = if st.filter_idx == 1 {
            st.prev_non_folder_filter
        } else {
            1
        };
        set_filter_index(st, next);
        return true;
    }
    if config::chord_matches(&st.cfg.shortcuts.copy_file, ctrl, alt, shift, vk) {
        let focus = GetFocus();
        let mut copy_file = focus != st.hwnd_edit;
        if !copy_file {
            let mut s: u32 = 0;
            let mut e: u32 = 0;
            SendMessageW(
                st.hwnd_edit,
                EM_GETSEL,
                &mut s as *mut _ as WPARAM,
                &mut e as *mut _ as LPARAM,
            );
            if s == e {
                copy_file = true;
            }
        }
        if copy_file {
            handle_command(st, CMD_EDIT_COPY_FILE);
            return true;
        }
    }

    // 2. Everything-compatible secondary aliases
    if ctrl && shift && !alt && vk == b'I' as u16 {
        handle_command(st, CMD_INDEX_INFO);
        return true;
    }
    if ctrl && !alt && !shift && vk == b'L' as u16 {
        focus_search_select_all(st);
        return true;
    }
    if ctrl && !alt && !shift && vk == b'J' as u16 {
        handle_command(st, CMD_TOOLS_RUN_HISTORY);
        return true;
    }
    if alt && !ctrl && !shift && vk == b'D' as u16 {
        focus_search_select_all(st);
        return true;
    }

    // 3. Alt + 0..9 / Alt + A..Z Quick Select (unclaimed Alt keys)
    if alt && !ctrl && !shift {
        let mut slot: Option<usize> = None;
        if st.cfg.quick_select_alt_mode >= 10 {
            if (b'1'..=b'9').contains(&(vk as u8)) {
                slot = Some((vk as u8 - b'1') as usize);
            } else if vk == b'0' as u16 {
                slot = Some(9);
            }
        }
        if slot.is_none()
            && st.cfg.quick_select_alt_mode >= 36
            && (vk as u8).is_ascii_uppercase()
        {
            slot = Some(10 + (vk as u8 - b'A') as usize);
        }
        if let Some(rel) = slot {
            let top = SendMessageW(st.hwnd_list, LVM_GETTOPINDEX, 0, 0).max(0) as usize;
            if let Some((_, full, _)) = row_full_path_and_meta(st, top + rel) {
                execute_open_path(st, &full, OpenMode::Open);
            }
            return true;
        }
    }
    // 4. Plain navigation & Two-step Enter
    if !ctrl && !alt {
        match vk {
            VK_DOWN => {
                select_list_row_relative(st, 1);
                return true;
            }
            VK_UP => {
                select_list_row_relative(st, -1);
                return true;
            }
            VK_RETURN => {
                let in_flight =
                    st.debounce_pending || st.snap.lock().unwrap().gen != st.current_gen;
                if in_flight {
                    KillTimer(st.hwnd_main, TIMER_DEBOUNCE);
                    st.pending_select_on_done = true;
                    if st.debounce_pending {
                        trigger_query(st);
                    }
                    return true;
                }
                let sel = selected_rows(st.hwnd_list);
                if sel.is_empty() {
                    if let Some(r) = find_best_run_count_row(st) {
                        select_list_row(st, r);
                    }
                } else if let Some((_, p, _)) = selected_items_info(st).first() {
                    execute_open_path(st, p, OpenMode::Open);
                }
                return true;
            }
            VK_F1 => {
                handle_command(st, CMD_HELP_SHORTCUTS);
                return true;
            }
            VK_ESCAPE => {
                if GetWindowTextLengthW(st.hwnd_edit) > 0 {
                    SetWindowTextW(st.hwnd_edit, wide("").as_ptr());
                    focus_search_select_all(st);
                } else if st.tray.is_some() {
                    ShowWindow(st.hwnd_main, SW_HIDE);
                }
                return true;
            }
            _ => {}
        }
    }
    false
}

unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_SETFOCUS {
        let parent = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const GuiState;
        if !parent.is_null() && (*parent).cfg.ime_default_off {
            disable_ime_for_window(hwnd);
        }
    }
    CallWindowProcW(ORIG_EDIT_PROC, hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn list_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NOTIFY {
        let st_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const GuiState;
        if !st_ptr.is_null() {
            let st = &*st_ptr;
            let hdr = &*(lparam as *const NMHDR);
            if hdr.hwndFrom == st.hwnd_header && !st.hwnd_header.is_null() && hdr.code == NM_CUSTOMDRAW
            {
                let cd = &*(lparam as *const NMCUSTOMDRAW);
                match cd.dwDrawStage {
                    CDDS_PREPAINT => return CDRF_NOTIFYITEMDRAW as LRESULT,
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
                        // Crisp right & bottom 1px divider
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

                        let pad_x = scale(6, window_dpi(st.hwnd_main));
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
                        if (item.fmt & (HDF_SORTUP | HDF_SORTDOWN)) != 0 {
                            let arrow = if (item.fmt & HDF_SORTUP) != 0 { "▲" } else { "▼" };
                            let w_arrow = wide(arrow);
                            let mut arrow_rc = RECT {
                                left: rc.left,
                                top: rc.top,
                                right: (rc.right - pad_x).max(rc.left),
                                bottom: rc.bottom,
                            };
                            DrawTextW(
                                hdc,
                                w_arrow.as_ptr(),
                                1,
                                &mut arrow_rc,
                                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                            );
                        }
                        RestoreDC(hdc, saved);
                        return CDRF_SKIPDEFAULT as LRESULT;
                    }
                    _ => return CDRF_DODEFAULT as LRESULT,
                }
            }
        }
    }
    CallWindowProcW(ORIG_LIST_PROC, hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut GuiState;

    if let Some(res) = forward_menu_message(msg, wparam, lparam) {
        return res;
    }

    match msg {
        WM_CREATE => {
            let cs = &*(lparam as *const CREATESTRUCTW);
            let st_ptr = cs.lpCreateParams as *mut GuiState;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);
            let st = &mut *st_ptr;
            st.hwnd_main = hwnd;

            let dpi = window_dpi(hwnd);
            st.font = create_ui_font(dpi);
            st.font_bold = create_ui_font_bold(dpi);
            st.brush_win_bg = CreateSolidBrush(st.pal.win_bg);
            st.brush_edit_bg = CreateSolidBrush(st.pal.edit_bg);
            st.brush_sel_bg = CreateSolidBrush(st.pal.sel_bg);
            st.brush_list_bg = CreateSolidBrush(st.pal.list_bg);
            st.brush_hl_bg = CreateSolidBrush(st.pal.hl_bg);
            st.brush_hdr_bg = CreateSolidBrush(st.pal.header_bg);
            st.brush_hdr_hot_bg = CreateSolidBrush(st.pal.header_hot_bg);
            st.brush_hdr_border = CreateSolidBrush(st.pal.header_border);
            apply_window_dark_mode(hwnd, st.dark);
            let hinst = cs.hInstance;

            st.hmenu_main = build_main_menu(&st.cfg);
            if st.cfg.show_menu_bar {
                SetMenu(hwnd, st.hmenu_main);
            }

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
            apply_control_theme(st.hwnd_edit, st.dark);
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
                124,
                240,
                hwnd,
                ID_FILTER as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_filter, WM_SETFONT, st.font as WPARAM, 1);
            apply_combobox_theme(st.hwnd_filter, st.dark);
            for (label, _) in FILTERS {
                SendMessageW(st.hwnd_filter, CB_ADDSTRING, 0, wide(label).as_ptr() as LPARAM);
            }
            SendMessageW(st.hwnd_filter, CB_SETCURSEL, st.filter_idx, 0);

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
                (LVS_EX_FULLROWSELECT
                    | LVS_EX_DOUBLEBUFFER
                    | LVS_EX_LABELTIP
                    | LVS_EX_HEADERDRAGDROP) as LPARAM,
            );
            apply_listview_theme(st.hwnd_list, st.dark, &st.pal);
            st.hwnd_header = SendMessageW(st.hwnd_list, LVM_GETHEADER, 0, 0) as HWND;
            SetWindowLongPtrW(st.hwnd_list, GWLP_USERDATA, st_ptr as isize);
            let old_list_proc = SetWindowLongPtrW(
                st.hwnd_list,
                GWLP_WNDPROC,
                list_subclass_proc as *const () as isize,
            );
            ORIG_LIST_PROC = std::mem::transmute::<isize, WNDPROC>(old_list_proc);
            st.icons = Some(IconCache::attach(st.hwnd_list));

            let key_w = if st.cfg.show_quick_select_col {
                scale(28, dpi)
            } else {
                0
            };
            let cols = [
                ("Name", scale(300, dpi), LVCFMT_LEFT),
                ("键", key_w, LVCFMT_CENTER),
                ("Size", scale(95, dpi), LVCFMT_RIGHT),
                ("Date Modified", scale(145, dpi), LVCFMT_LEFT),
                ("Path", scale(500, dpi), LVCFMT_LEFT),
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
            // Visual order: [键(1), Name(0), Size(2), Date Modified(3), Path(4)]
            let order: [i32; 5] = [1, 0, 2, 3, 4];
            SendMessageW(
                st.hwnd_list,
                LVM_SETCOLUMNORDERARRAY,
                order.len(),
                order.as_ptr() as LPARAM,
            );

            let init_col = match st.sort {
                SortKey::Name => 0,
                SortKey::Path => 4,
                SortKey::Size => 2,
                SortKey::Modified => 3,
            };
            set_header_sort_arrow(st.hwnd_list, init_col, st.ascending, 5);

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
            apply_control_theme(st.hwnd_status, st.dark);
            update_status_bar_icon(st);

            if !st.smoke_test {
                st.tray = Some(TrayHandle::init(hwnd, true));
            }

            layout_children(st);
            sync_menu_checks(st);
            SetFocus(st.hwnd_edit);
            if st.cfg.ime_default_off {
                disable_ime_for_window(st.hwnd_edit);
            }
            0
        }
        WM_ERASEBKGND => {
            if !ptr.is_null() {
                let st = &*ptr;
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                FillRect(wparam as HDC, &rc, st.brush_win_bg);
                return 1;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CTLCOLOREDIT => {
            if !ptr.is_null() {
                let st = &*ptr;
                let hdc = wparam as HDC;
                SetTextColor(hdc, st.pal.edit_fg);
                SetBkColor(hdc, st.pal.edit_bg);
                return st.brush_edit_bg as LRESULT;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CTLCOLORLISTBOX | WM_CTLCOLORSTATIC => {
            if !ptr.is_null() {
                let st = &*ptr;
                let hdc = wparam as HDC;
                SetTextColor(hdc, st.pal.list_fg);
                SetBkColor(hdc, st.pal.win_bg);
                return st.brush_win_bg as LRESULT;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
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
                    st.manual_selection = false;
                    st.debounce_pending = true;
                    st.pending_select_on_done = false;
                    SetTimer(hwnd, TIMER_DEBOUNCE, 30, None);
                } else if id == ID_FILTER && code == CBN_SELCHANGE {
                    let sel = SendMessageW(st.hwnd_filter, CB_GETCURSEL, 0, 0).max(0) as usize;
                    set_filter_index(st, sel);
                } else {
                    handle_command(st, id);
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
                if hdr.idFrom == ID_STATUS && hdr.code == NM_CLICK {
                    let nm = &*(lparam as *const NMMOUSE);
                    match nm.dwItemSpec {
                        1 => handle_command(st, CMD_SEARCH_CASE),
                        2 => handle_command(st, CMD_SEARCH_WHOLE),
                        3 => handle_command(st, CMD_SEARCH_PATH),
                        4 => handle_command(st, CMD_SEARCH_REGEX),
                        5 => handle_command(st, CMD_SEARCH_PINYIN),
                        6 => {
                            let next = if st.filter_idx == 1 {
                                st.prev_non_folder_filter
                            } else {
                                1
                            };
                            set_filter_index(st, next);
                        }
                        7 => {
                            let next_cmd = if st.mode == StorageMode::SsdMmap {
                                CMD_INDEX_MODE_MEM
                            } else {
                                CMD_INDEX_MODE_MMAP
                            };
                            handle_command(st, next_cmd);
                        }
                        8 => handle_command(st, CMD_INDEX_INFO),
                        _ => {}
                    }
                    return 0;
                }
                if hdr.idFrom == ID_LIST {
                    match hdr.code {
                        NM_CUSTOMDRAW => {
                            let cd = &mut *(lparam as *mut NMLVCUSTOMDRAW);
                            match cd.nmcd.dwDrawStage {
                                CDDS_PREPAINT => return CDRF_NOTIFYITEMDRAW as LRESULT,
                                CDDS_ITEMPREPAINT => return CDRF_NOTIFYSUBITEMDRAW as LRESULT,
                                s if s == (CDDS_ITEMPREPAINT | CDDS_SUBITEM) => {
                                    cd.clrTextBk = st.pal.list_bg;
                                    cd.clrText = if cd.iSubItem == 1 {
                                        st.pal.key_fg
                                    } else {
                                        st.pal.list_fg
                                    };
                                    if (cd.iSubItem == 0 || cd.iSubItem == 4)
                                        && st.matcher.is_active()
                                    {
                                        return CDRF_NOTIFYPOSTPAINT as LRESULT;
                                    }
                                    return CDRF_DODEFAULT as LRESULT;
                                }
                                s if s == (CDDS_ITEMPOSTPAINT | CDDS_SUBITEM) => {
                                    if (cd.iSubItem == 0 || cd.iSubItem == 4)
                                        && st.matcher.is_active()
                                    {
                                        let row = cd.nmcd.dwItemSpec;
                                        let col = cd.iSubItem;
                                        let text_opt = {
                                            let mut snap = st.snap.lock().unwrap();
                                            snap.get_row(row).map(|h| {
                                                if col == 0 {
                                                    h.name.clone()
                                                } else {
                                                    h.path.clone()
                                                }
                                            })
                                        };
                                        if let Some(text) = text_opt {
                                            draw_highlighted_subitem(
                                                st,
                                                cd.nmcd.hdc,
                                                row,
                                                col,
                                                &text,
                                            );
                                        }
                                    }
                                    return CDRF_DODEFAULT as LRESULT;
                                }
                                _ => return CDRF_DODEFAULT as LRESULT,
                            }
                        }
                        LVN_GETDISPINFOW => {
                            let di = &mut *(lparam as *mut NMLVDISPINFOW);
                            let row = di.item.iItem as usize;
                            let col = di.item.iSubItem;
                            if col == 1 {
                                if (di.item.mask & LVIF_TEXT) != 0 {
                                    let top = SendMessageW(st.hwnd_list, LVM_GETTOPINDEX, 0, 0).max(0)
                                        as usize;
                                    let ch_str = if row >= top
                                        && (row - top) < QUICK_KEY_CHARS.len()
                                        && st.cfg.show_quick_select_col
                                    {
                                        let ch = QUICK_KEY_CHARS[row - top] as char;
                                        ch.to_string()
                                    } else {
                                        String::new()
                                    };
                                    let mut snap = st.snap.lock().unwrap();
                                    snap.disp_buf.clear();
                                    snap.disp_buf.extend(ch_str.encode_utf16());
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
                                return 0;
                            }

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
                                        2 => format_size(hit.size, hit.is_dir),
                                        3 => format_mtime(hit.mtime_sec),
                                        4 => hit.path,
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
                        LVN_ENDSCROLL => {
                            if st.cfg.show_quick_select_col {
                                InvalidateRect(st.hwnd_list, null(), 0);
                            }
                        }
                        LVN_COLUMNCLICK => {
                            let nmv = &*(lparam as *const NMLISTVIEW);
                            let new_sort = match nmv.iSubItem {
                                0 => SortKey::Name,
                                1 => return 0,
                                2 => SortKey::Size,
                                3 => SortKey::Modified,
                                _ => SortKey::Path,
                            };
                            set_sort_column(st, new_sort);
                        }
                        NM_DBLCLK => {
                            if let Some((_, p, _)) = action_targets(st, false).first() {
                                execute_open_path(st, p, OpenMode::Open);
                            }
                        }
                        NM_RCLICK => show_list_context_menu(st),
                        LVN_ITEMCHANGED => {
                            st.manual_selection = true;
                            update_status_bar(st);
                        }
                        LVN_KEYDOWN => {
                            let kd = &*(lparam as *const NMLVKEYDOWN);
                            if kd.wVKey == VK_DELETE {
                                let paths: Vec<String> =
                                    action_targets(st, false).into_iter().map(|(_, p, _)| p).collect();
                                recycle_files(hwnd, &paths);
                            } else if kd.wVKey == VK_TAB {
                                focus_search_select_all(st);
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
                let st = &mut *ptr;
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
                    clear_list_selection(st.hwnd_list);
                    st.manual_selection = false;
                    0
                };
                SendMessageW(st.hwnd_list, LVM_SETITEMCOUNT, show_n, flags);
                if lparam == STAGE_RESET && st.pending_select_on_done {
                    st.pending_select_on_done = false;
                    if let Some(r) = find_best_run_count_row(st) {
                        select_list_row(st, r);
                    }
                } else {
                    update_status_bar(st);
                }
                if st.smoke_test && !is_refining {
                    let snap = st.snap.lock().unwrap();
                    let mem = ProcessMem::current();
                    let eng = st.engine.read().unwrap();
                    let py_n = eng.pinyin_indexed_entries().unwrap_or(0);
                    let py_mib = eng.pinyin_memory_bytes() as f64 / 1048576.0;
                    drop(eng);
                    println!(
                        "GUI_SMOKE_OK|{}|sort={:?}|asc={}|pinyin={}|py_n={}|py_mib={:.2}|total={}|hits={}|view={}|first_ms={:.2}|full_ms={:.2}|priv_mib={:.1}|ws_mib={:.1}",
                        snap.mode_label,
                        st.sort,
                        st.ascending,
                        st.pinyin,
                        py_n,
                        py_mib,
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
                if !st.status_icon.is_null() {
                    let _ = DestroyIcon(st.status_icon);
                    st.status_icon = null_mut();
                }
                for f in [st.font, st.font_bold] {
                    if !f.is_null() {
                        DeleteObject(f);
                    }
                }
                st.font = null_mut();
                st.font_bold = null_mut();
                for b in [
                    st.brush_win_bg,
                    st.brush_edit_bg,
                    st.brush_sel_bg,
                    st.brush_list_bg,
                    st.brush_hl_bg,
                    st.brush_hdr_bg,
                    st.brush_hdr_hot_bg,
                    st.brush_hdr_border,
                ] {
                    if !b.is_null() {
                        DeleteObject(b);
                    }
                }
                st.brush_win_bg = null_mut();
                st.brush_edit_bg = null_mut();
                st.brush_sel_bg = null_mut();
                st.brush_list_bg = null_mut();
                st.brush_hl_bg = null_mut();
                st.brush_hdr_bg = null_mut();
                st.brush_hdr_hot_bg = null_mut();
                st.brush_hdr_border = null_mut();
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
    let ole_ok = unsafe { OleInitialize(null()) >= 0 };
    let cfg = AppConfig::load();

    let args: Vec<String> = std::env::args().collect();
    let mut explicit_index: Option<PathBuf> = None;
    let mut mode = cfg.storage_mode;
    let mut sort = SortKey::Name;
    let mut ascending = true;
    let mut initial_query = String::new();
    let mut smoke_test = false;
    let mut enable_ipc = true;
    let mut pinyin = cfg.pinyin_search;
    let mut import_history: Option<Option<PathBuf>> = None;

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--import-everything-history" => {
                let next_p = if i + 1 < args.len() && !args[i + 1].starts_with("--") {
                    i += 1;
                    Some(PathBuf::from(&args[i]))
                } else {
                    None
                };
                import_history = Some(next_p);
            }
            "--index" => {
                i += 1;
                if i < args.len() {
                    explicit_index = Some(PathBuf::from(&args[i]));
                }
            }
            "--mode" => {
                i += 1;
                if i < args.len() {
                    mode = if args[i] == "memory" {
                        StorageMode::InMemory
                    } else {
                        StorageMode::SsdMmap
                    };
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
            "--pinyin" => pinyin = true,
            "--no-pinyin" => pinyin = false,
            "--smoke-test" => smoke_test = true,
            "--no-ipc" => enable_ipc = false,
            _ => {}
        }
        i += 1;
    }

    if let Some(opt_csv) = import_history {
        attach_parent_console_if_needed();
        let csv_path = opt_csv.or_else(RunHistory::discover_everything_run_history);
        let Some(src) = csv_path else {
            eprintln!("Everything Run History.csv not found.");
            process::exit(1);
        };
        let mut hist = RunHistory::load_default();
        match hist.import_everything_csv(&src) {
            Ok(cnt) => {
                println!(
                    "IMPORT_OK|imported={cnt}|total={}|wal={}",
                    hist.len(),
                    RunHistory::default_wal_path().display()
                );
                return;
            }
            Err(e) => {
                eprintln!("Failed to import {}: {e}", src.display());
                process::exit(1);
            }
        }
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

    let dark = match cfg.theme {
        ThemeMode::System => is_system_dark_mode(),
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
    };
    enable_dark_menus(dark);
    let pal = ThemePalette::for_mode(dark, cfg.highlight_style);
    let run_history = Arc::new(Mutex::new(RunHistory::load_default()));

    let mut state = Box::new(GuiState {
        hwnd_main: null_mut(),
        hwnd_edit: null_mut(),
        hwnd_filter: null_mut(),
        hwnd_list: null_mut(),
        hwnd_header: null_mut(),
        hwnd_status: null_mut(),
        status_icon: null_mut(),
        hmenu_main: null_mut(),
        font: null_mut(),
        font_bold: null_mut(),
        dark,
        pal,
        brush_win_bg: null_mut(),
        brush_edit_bg: null_mut(),
        brush_sel_bg: null_mut(),
        brush_list_bg: null_mut(),
        brush_hl_bg: null_mut(),
        brush_hdr_bg: null_mut(),
        brush_hdr_hot_bg: null_mut(),
        brush_hdr_border: null_mut(),
        cfg,
        run_history,
        engine: shared_engine,
        index_path,
        req_tx,
        req_gen,
        current_gen: 0,
        initial_query,
        mode,
        sort,
        ascending,
        filter_idx: 0,
        prev_non_folder_filter: 0,
        match_case: false,
        whole_word: false,
        match_path: false,
        regex: false,
        pinyin,
        debounce_pending: false,
        pending_select_on_done: false,
        matcher: HighlightMatcher::default(),
        active_opts: SearchOptions::default(),
        best_run_hit: None,
        manual_selection: false,
        smoke_test,
        tray: None,
        icons: None,
        snap,
    });

    unsafe {
        let hinst = GetModuleHandleW(null());
        let app_icon_big = load_app_icon(hinst, 32);
        let app_icon_sm = load_app_icon(hinst, 16);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: app_icon_big,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: cls_name.as_ptr(),
            hIconSm: app_icon_sm,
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
            1200,
            760,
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
            if handle_accelerator(&mut state, &msg) {
                continue;
            }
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
    if ole_ok {
        unsafe {
            OleUninitialize();
        }
    }
}
