#![windows_subsystem = "windows"]

mod apps;
mod batch_rename;
mod config;
mod dialogs;
mod efu_editor;
mod file_assoc;
mod highlight;
mod history;
mod i18n;
mod image_view;
mod options_dlg;
mod osd;
mod perf_log;
mod preview;
mod preview_host;
mod shell;
mod shell_menu;
mod theme;
mod thumb_grid;
mod tray;
mod uia;
mod ui_draw;
mod updater;
mod video;

#[global_allocator]
static GLOBAL_ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

// Exact `mi_option_e` indices for bundled mimalloc v3 (libmimalloc-sys 0.1.49).
const MI_OPTION_PURGE_DELAY: libmimalloc_sys::mi_option_t = 15;
const MI_OPTION_ARENA_PURGE_MULT: libmimalloc_sys::mi_option_t = 24;
const MI_OPTION_GENERIC_COLLECT: libmimalloc_sys::mi_option_t = 34;
const MI_OPTION_PAGE_RECLAIM_ON_FREE: libmimalloc_sys::mi_option_t = 35;
const MI_OPTION_PAGE_FULL_RETAIN: libmimalloc_sys::mi_option_t = 36;
const MI_OPTION_PAGE_COMMIT_ON_DEMAND: libmimalloc_sys::mi_option_t = 40;
const MI_OPTION_ARENA_MAX_OBJECT_SIZE: libmimalloc_sys::mi_option_t = 45;

fn configure_mimalloc_for_desktop() {
    unsafe {
        // Decommit freed arena pages immediately instead of mimalloc v3's 1000ms server default.
        libmimalloc_sys::mi_option_set(MI_OPTION_PURGE_DELAY, 0);
        libmimalloc_sys::mi_option_set(MI_OPTION_ARENA_PURGE_MULT, 1);
        // Collect abandoned/cross-thread frees every 2000 calls (5x faster than 10000 default).
        libmimalloc_sys::mi_option_set(MI_OPTION_GENERIC_COLLECT, 2000);
        // Commit medium (512 KiB) & large (4 MiB) pages on demand in 64 KiB slices
        // rather than eagerly committing 4 MiB per size class per Rayon worker thread.
        libmimalloc_sys::mi_option_set(MI_OPTION_PAGE_COMMIT_ON_DEMAND, 1);
        // Do not retain empty pages per size class per thread; allow cross-thread reclamation.
        libmimalloc_sys::mi_option_set(MI_OPTION_PAGE_FULL_RETAIN, 0);
        libmimalloc_sys::mi_option_set(MI_OPTION_PAGE_RECLAIM_ON_FREE, 1);
        // Route objects > 512 KiB directly to OS VirtualAlloc/VirtualFree (0ms decommit),
        // matching Windows NT Heap's large-block behavior for transient search/compact Vecs.
        libmimalloc_sys::mi_option_set(MI_OPTION_ARENA_MAX_OBJECT_SIZE, 512);
    }
}

fn collect_mimalloc_heap() {
    unsafe {
        libmimalloc_sys::mi_collect(true);
    }
}

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;

use lighthing_core::{
    configure_desktop_thread_pool, find_date_filter_spans, local_utc_offset_sec,
    matches_path_query_lazy, register_heap_trim_hook, strip_date_filter_tokens, trim_process_heap,
    trim_process_heap_thorough, trim_process_memory, trim_working_set, CompiledExclude,
    CompiledPathMatcher, DeltaOverlay, DeltaSnapshot, FutureMtimeMode, HybridEngine, IndexBuilder,
    IndexWal, ProcessMem, SearchHit, SearchOptions, SharedOverlay, SortKey, StorageMode,
    VirtualBacking, VirtualSearchResult, WholeMatchMode, DELTA_BIT,
};
use lighthing_ipc::{IpcServer, DEFAULT_PIPE_NAME};
use lighthing_ntfs::{
    is_ntfs_admin_available, list_local_volumes, now_unix_sec, rescan_folder_into_overlay,
    ChangedItem, LiveSyncHandle, NtfsVolumeEnumerator, SearchPriorityGate, SyncPhase,
    UsnCursorStore, UsnVolumeCursor, WalkdirSource,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT, POINT, RECT, SIZE,
    WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetMonitorInfoW,
    GetTextExtentPoint32W, GetUpdateRect, IntersectClipRect, InvalidateRect, MapWindowPoints,
    MonitorFromRect, MonitorFromWindow, RedrawWindow, RestoreDC, SaveDC, ScreenToClient,
    SelectObject, SetBkColor, SetBkMode, SetTextColor, UpdateWindow, ValidateRect, DT_CENTER,
    DT_HIDEPREFIX, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HBRUSH, HDC, HFONT,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, RDW_ALLCHILDREN, RDW_ERASE,
    RDW_INVALIDATE, RDW_UPDATENOW, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::Com::{
    CoFreeUnusedLibrariesEx, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::Console::{
    AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Ole::{DROPEFFECT_MOVE, OleInitialize, OleUninitialize};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentThread, GetCurrentThreadId, GetExitCodeProcess, SetThreadPriority,
    WaitForSingleObject,
};
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Controls::{
    InitCommonControlsEx, SetScrollInfo, CDDS_ITEMPOSTPAINT, CDDS_ITEMPREPAINT, CDDS_POSTPAINT,
    CDDS_PREPAINT, CDDS_SUBITEM, CDIS_HOT, CDRF_DODEFAULT, CDRF_NEWFONT, CDRF_NOTIFYITEMDRAW,
    CDRF_NOTIFYPOSTPAINT,
    CDRF_NOTIFYSUBITEMDRAW, CDRF_SKIPDEFAULT, HDF_CENTER, HDF_RIGHT, HDF_SORTDOWN, HDF_SORTUP,
    HDI_FORMAT, HDI_TEXT, HDITEMW, HDM_GETITEMRECT, HDM_GETITEMW, ICC_BAR_CLASSES,
    ICC_LISTVIEW_CLASSES, INITCOMMONCONTROLSEX, LVCF_FMT, LVCF_TEXT, LVCF_WIDTH, LVCFMT_CENTER,
    LVCFMT_LEFT, LVCFMT_RIGHT, LVCOLUMNW, LVIF_IMAGE, LVIF_TEXT, LVIR_LABEL, LVITEMW,
    LVM_ENSUREVISIBLE, LVM_GETCOLUMNWIDTH, LVM_GETHEADER, LVM_GETITEMRECT, LVM_GETITEMSTATE,
    LVM_GETSUBITEMRECT, LVM_GETTOPINDEX, LVM_INSERTCOLUMNW, LVM_SETCOLUMNORDERARRAY,
    LVM_SETCOLUMNW, LVM_SETCOLUMNWIDTH, LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMCOUNT,
    LVM_SETSELECTIONMARK, LVM_SUBITEMHITTEST, LVHITTESTINFO, LVN_BEGINDRAG, LVN_BEGINRDRAG,
    LVN_COLUMNCLICK, LVN_ENDSCROLL,
    LVN_GETDISPINFOW, LVN_ITEMCHANGED, LVN_KEYDOWN, LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT,
    LVS_EX_HEADERDRAGDROP, LVS_EX_LABELTIP, LVS_OWNERDATA, LVS_REPORT, LVS_SHAREIMAGELISTS,
    LVS_SHOWSELALWAYS,
    MEASUREITEMSTRUCT, NMCUSTOMDRAW, NMHDR, NMLISTVIEW, NMLVCUSTOMDRAW, NMLVDISPINFOW, NMLVKEYDOWN,
    NMITEMACTIVATE, NM_CLICK, NM_CUSTOMDRAW, NM_DBLCLK, NM_RCLICK, TOOLTIPS_CLASSW, TTF_ABSOLUTE,
    TTF_SUBCLASS, TTF_TRACK, TTM_ADDTOOLW, TTM_NEWTOOLRECTW, TTM_SETMAXTIPWIDTH, TTM_TRACKACTIVATE,
    TTM_TRACKPOSITION, TTM_UPDATETIPTEXTW, TTS_ALWAYSTIP, TTS_NOPREFIX, TTTOOLINFOW, WC_LISTVIEWW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetFocus, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent,
    TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1,
    VK_HOME, VK_LBUTTON, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RBUTTON, VK_RETURN, VK_RWIN,
    VK_SHIFT, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::Shell::{
    DefSubclassProc, DragAcceptFiles, DragFinish, DragQueryFileW, RemoveWindowSubclass,
    SHBrowseForFolderW, SHGetPathFromIDListW, SetWindowSubclass, ShellExecuteExW, BROWSEINFOW,
    HDROP, SHELLEXECUTEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, AppendMenuW, BeginDeferWindowPos, BringWindowToTop, CallNextHookEx,
    ChangeWindowMessageFilterEx, CheckMenuItem, CheckMenuRadioItem, CreateMenu, CreatePopupMenu,
    CreateWindowExW, DefWindowProcW, DeferWindowPos, DestroyIcon, DestroyMenu, DestroyWindow,
    DispatchMessageW, EnableMenuItem, EndDeferWindowPos, EndMenu, FindWindowW, GetAncestor,
    GetClientRect, GetCursorPos, GetForegroundWindow, GetMenuItemCount, GetMenuItemInfoW,
    GetMessageW, GetParent, GetScrollInfo, GetSubMenu, GetWindowLongW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, InsertMenuItemW, IsIconic,
    IsWindowVisible, IsZoomed, KillTimer, LoadCursorW, MessageBoxW, PostMessageW, PostQuitMessage,
    RegisterClassExW, SB_BOTTOM, SB_LINEDOWN, SB_LINEUP, SB_PAGEDOWN, SB_PAGEUP, SB_THUMBPOSITION,
    SB_THUMBTRACK, SB_TOP, SB_VERT, SCROLLINFO, SIF_PAGE, SIF_POS, SIF_RANGE, SIF_TRACKPOS,
    SMTO_ABORTIFHUNG, SMTO_BLOCK, SendMessageTimeoutW, SendMessageW, SetCursor,
    SetForegroundWindow, SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, SetWindowLongW,
    SetWindowPos, SetWindowTextW, SetWindowsHookExW, ShowWindow, TrackPopupMenu,
    TrackPopupMenuEx, TranslateMessage, UnhookWindowsHookEx, WindowFromPoint, CBS_DROPDOWNLIST,
    CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL, CB_SHOWDROPDOWN, CBN_SELCHANGE, CREATESTRUCTW,
    CS_HREDRAW, CS_VREDRAW, EN_CHANGE, ES_AUTOHSCROLL, GA_ROOT, GWLP_USERDATA, GWL_EXSTYLE, HDWP,
    HHOOK, HICON, HMENU, HTBOTTOMRIGHT, HTCLIENT, IDC_ARROW, IDC_HAND, IDC_SIZENWSE, IDC_SIZEWE,
    IDYES, LWA_ALPHA, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_YESNO, MENUITEMINFOW,
    MFT_RIGHTJUSTIFY, MFT_STRING, MF_BYCOMMAND, MF_CHECKED, MF_DISABLED, MF_ENABLED, MF_GRAYED,
    MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MIIM_FTYPE, MIIM_ID, MIIM_STRING,
    MIIM_SUBMENU, MSG, MSGF_MENU, MSGFLT_ALLOW, SIZE_MAXIMIZED, SWP_FRAMECHANGED, SWP_HIDEWINDOW,
    SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE,
    SW_RESTORE, SW_SHOW, SW_SHOWMAXIMIZED, TPM_LEFTALIGN, TPM_LEFTBUTTON, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TPM_TOPALIGN, WH_MSGFILTER, WM_APP, WM_CHAR, WM_CLOSE, WM_COMMAND,
    WM_COPYDATA, WM_CREATE, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX, WM_CTLCOLORSTATIC, WM_DESTROY,
    WM_DRAWITEM, WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MEASUREITEM, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_NCLBUTTONDOWN,
    WM_NOTIFY, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SETFOCUS, WM_SETFONT, WM_SIZE,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSEXW, WS_BORDER, WS_CHILD, WS_CLIPCHILDREN,
    WS_CLIPSIBLINGS, WS_EX_CLIENTEDGE, WS_EX_LAYERED, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW,
    WS_POPUP, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

use config::{
    is_valid_col_order, AppConfig, ContextMenuMode, CtxItemVis, EnterScrollAlign,
    FilterIndicatorStyle, HighlightStyle, HomeTriState, OnTopMode, PreviewDock, SidePos,
    StatusBarStyle, ThemeMode, ViewMode, DEFAULT_COL_ORDER, DEFAULT_COL_VISIBLE,
    DEFAULT_COL_WIDTHS,
};
use highlight::{utf8_spans_to_utf16, HighlightMatcher};
use history::{RunHistory, RunRecord};
use i18n::I18n;
use shell::{
    copy_files_to_clipboard, copy_or_cut_files_to_clipboard, copy_text_to_clipboard,
    delete_files_on_sta_thread_sync, delete_paths_by_wsl_with_progress, format_copy_paths,
    format_win_attributes, is_shell_apps_uri, open_folder, open_in_explorer, open_in_terminal,
    open_item, path_exists_exact, query_file_created_and_attrs, query_shell_type_name,
    rename_item_with_wsl_fallback, scan_wsl_delete_impact, show_properties, to_wsl_path,
    transfer_files_to_folder, DeleteImpactScan, IconCache, RenameResult, WslDeleteProgress,
    WslDeleteReport,
};
use shell_menu::{
    forward_menu_message, release_shell_cache, show_explorer_context_menu, spawn_shell_warmup,
    start_file_drag_drop, ShellMenuOutcome, ShellTopLabels, CTX_TOP_COPY_NAME, CTX_TOP_COPY_PATH,
    CTX_TOP_COPY_WSL, CTX_TOP_DELETE_WSL, CTX_TOP_OPEN_PATH, CTX_TOP_SET_RUN_COUNT,
    CTX_TOP_TERMINAL,
};
use theme::{
    apply_combobox_theme, apply_control_theme, apply_listview_theme, apply_window_dark_mode,
    apply_window_title_update_accent, create_micro_font_bold, create_pinyin_font,
    create_ui_font_family_bold_sized, create_ui_font_family_sized, disable_ime_for_window,
    enable_dark_menus, enable_dpi_awareness, is_system_dark_mode, load_app_icon, load_mono_icon,
    rgb, scale, set_header_sort_arrow, set_window_topmost, wide, window_dpi, ThemePalette,
};
use tray::{
    TrayHandle, CMD_TRAY_EXIT, CMD_TRAY_SHOW, HOTKEY_APP_TOGGLE_ID, HOTKEY_NEW_ID, HOTKEY_SHOW_ID,
    HOTKEY_TOGGLE_ID, WM_TRAY,
};
use ui_draw::{
    draw_filter_chip, draw_filter_combo_item, draw_search_hist_button, draw_update_badge_pill,
    fit_search_tags_to_width, paint_preview_edge_bar, paint_search_tag_strip, paint_status_bar,
    status_bar_height, status_grip_width, status_part_rects, SearchTagItem, SearchTagKind,
    StatusDrawContext,
};

const ID_EDIT: usize = 101;
const ID_FILTER: usize = 102;
const ID_FILTER_CHIP: usize = 105;
const ID_SEARCH_HIST: usize = 106;
const ID_LIST: usize = 107;
const ID_STATUS: usize = 108;
const ID_SPLITTER: usize = 109;
const ID_PREVIEW: usize = 110;
const ID_SEARCH_TAGS: usize = 111;
const ID_UPDATE_BTN: usize = 112;
const ID_MENUBAR: usize = 113;
const ID_THUMB_GRID: usize = 114;

// Menu & Accelerator Command IDs
const CMD_FILE_OPEN_ITEM: usize = 2001;
const CMD_FILE_OPEN_PATH: usize = 2002;
const CMD_FILE_TERMINAL: usize = 2003;
const CMD_FILE_PROPS: usize = 2004;
const CMD_FILE_OPEN_INDEX: usize = 2005;
const CMD_FILE_NEW_WINDOW: usize = 2007;
const CMD_FILE_EXPORT: usize = 2008;
const CMD_FILE_CLOSE_WIN: usize = 2009;
const CMD_FILE_EXIT: usize = 2010;
const CMD_FILE_RECENT_BASE: usize = 2050; // 2050..2057

const CMD_EDIT_COPY_FILE: usize = 2101;
const CMD_EDIT_COPY_PATH: usize = 2102;
const CMD_EDIT_COPY_NAME: usize = 2103;
const CMD_EDIT_COPY_WSL: usize = 2104;
const CMD_EDIT_FIND: usize = 2105;
const CMD_EDIT_RENAME: usize = 2106;
const CMD_EDIT_DELETE_WSL: usize = 2107;
const CMD_EDIT_BATCH_RENAME: usize = 2108;
const CMD_EDIT_CUT_FILE: usize = 2109;
const CMD_EDIT_COPY_TO: usize = 2110;
const CMD_EDIT_MOVE_TO: usize = 2111;
const CMD_EDIT_SELECT_ALL: usize = 2112;
const CMD_EDIT_INVERT_SEL: usize = 2113;
const CMD_EDIT_UNDO: usize = 2114;

const CMD_VIEW_MENU_BAR: usize = 2201;
const CMD_VIEW_STATUS_BAR: usize = 2203;
const CMD_VIEW_QUICK_COL: usize = 2204;
const CMD_VIEW_PREVIEW_PANEL: usize = 2205;
const CMD_VIEW_PREVIEW_SHELL: usize = 2206;
const CMD_VIEW_AUTO_FIT_PATH: usize = 2207;
const CMD_VIEW_PREVIEW_FLIP_SIDE: usize = 2208;
const CMD_VIEW_FILTER_HIDE: usize = 2280;
const CMD_VIEW_FILTER_LEFT: usize = 2281;
const CMD_VIEW_FILTER_RIGHT: usize = 2282;
const CMD_VIEW_SHORTCUT_OSD: usize = 2283;
const CMD_VIEW_MODE_DETAILS: usize = 2284;
const CMD_VIEW_MODE_THUMBS: usize = 2285;
const CMD_VIEW_ALT_ROW: usize = 2286;
const CMD_VIEW_THEME_SYSTEM: usize = 2210;
const CMD_VIEW_THEME_DARK: usize = 2211;
const CMD_VIEW_THEME_LIGHT: usize = 2212;
const CMD_VIEW_HL_SUBTLE: usize = 2220;
const CMD_VIEW_HL_AMBER: usize = 2221;
const CMD_VIEW_ONTOP_NEVER: usize = 2230;
const CMD_VIEW_ONTOP_ALWAYS: usize = 2231;
const CMD_VIEW_ONTOP_SEARCH: usize = 2232;
const CMD_VIEW_ONTOP_CYCLE: usize = 2233;
const CMD_VIEW_SORT_NAME: usize = 2240;
const CMD_VIEW_SORT_PATH: usize = 2241;
const CMD_VIEW_SORT_SIZE: usize = 2242;
const CMD_VIEW_SORT_MOD: usize = 2243;
const CMD_VIEW_REFRESH: usize = 2244;
const CMD_VIEW_SORT_FOLDERS_FIRST: usize = 2245;
const CMD_VIEW_SORT_BOOST_HIST: usize = 2253;
const CMD_VIEW_SORT_FUTURE_END: usize = 2246;
const CMD_VIEW_SORT_FUTURE_EXCLUDE: usize = 2247;
const CMD_VIEW_SORT_FUTURE_NORMAL: usize = 2248;
const CMD_VIEW_SORT_INVERT: usize = 2249;
const CMD_VIEW_SB_UNDERLINE: usize = 2250;
const CMD_VIEW_SB_BLUE: usize = 2251;
const CMD_VIEW_SB_ORANGE: usize = 2252;
const CMD_VIEW_FILTER_COMPACT: usize = 2260;
const CMD_VIEW_FILTER_CHIP: usize = 2261;
const CMD_VIEW_LANG_AUTO: usize = 2270;
const CMD_VIEW_LANG_EN: usize = 2271;
const CMD_VIEW_LANG_ZH: usize = 2272;

const CMD_SEARCH_CASE: usize = 2301;
const CMD_SEARCH_WHOLE: usize = 2302;
const CMD_SEARCH_PATH: usize = 2303;
const CMD_SEARCH_REGEX: usize = 2304;
const CMD_SEARCH_PINYIN: usize = 2305;
const CMD_FOCUS_FILTER: usize = 2306;
const CMD_SEARCH_WHOLE_NAME: usize = 2307;
const CMD_SEARCH_WHOLE_CYCLE: usize = 2308;
const CMD_SEARCH_RESET_ALL: usize = 2309;
const CMD_SEARCH_FILTER_BASE: usize = 2310; // 2310..2319

const CMD_INDEX_INFO: usize = 2401;
const CMD_INDEX_MODE_MMAP: usize = 2402;
const CMD_INDEX_MODE_MEM: usize = 2403;
const CMD_INDEX_PAUSE_SYNC: usize = 2404;
const CMD_INDEX_RESCAN_FOLDER: usize = 2405;
const CMD_INDEX_COMPACT: usize = 2406;
const CMD_INDEX_REBUILD_NTFS: usize = 2407;
const CMD_INDEX_REBUILD_SCAN: usize = 2408;
const CMD_INDEX_MODE_TOGGLE: usize = 2409;

const CMD_TOOLS_RUN_HISTORY: usize = 2501;
const CMD_TOOLS_IME_OFF: usize = 2502;
const CMD_TOOLS_CLOSE_ON_EXEC: usize = 2503;
const CMD_TOOLS_QUOTE_PATHS: usize = 2504;
const CMD_TOOLS_RUN_ENTER_TOP: usize = 2505;
const CMD_TOOLS_QUICK_10: usize = 2506;
const CMD_TOOLS_QUICK_36: usize = 2507;
const CMD_TOOLS_OPEN_CFG_DIR: usize = 2508;
const CMD_TOOLS_EDIT_CONFIG: usize = 2509;
const CMD_TOOLS_CTX_FULL: usize = 2510;
const CMD_TOOLS_CTX_FAST: usize = 2511;
const CMD_TOOLS_CTX_WARMUP: usize = 2512;
const CMD_TOOLS_GLOBAL_HOTKEY: usize = 2513;
const CMD_TOOLS_OPTIONS: usize = 2514;
const CMD_TOOLS_OPEN_PERF_LOG: usize = 2515;
const CMD_TOOLS_ENTER_SCROLL_TOP: usize = 2516;
const CMD_TOOLS_ENTER_SCROLL_CENTER: usize = 2517;
const CMD_TOOLS_ENTER_SCROLL_BOTTOM: usize = 2518;
const CMD_TOOLS_EDIT_APP_ALIASES: usize = 2519;
const CMD_TOOLS_EFU_EDITOR: usize = 2520;

const CMD_HELP_SHORTCUTS: usize = 2601;
const CMD_HELP_ABOUT: usize = 2602;
const CMD_HELP_CHECK_UPDATE: usize = 2603;
const CMD_HELP_UPDATE_BADGE: usize = 2604;

const CTX_OPEN: u32 = 1;
const CTX_EXPLORER: u32 = 2;
const CTX_TERMINAL: u32 = 3;
const CTX_COPY_PATH: u32 = 4;
const CTX_COPY_NAME: u32 = 5;
const CTX_COPY_WSL: u32 = 6;
const CTX_COPY_FILE: u32 = 7;
const CTX_PROPS: u32 = 8;
const CTX_DELETE: u32 = 9;
const CTX_EXPLORER_MORE: u32 = 10;
const CTX_RENAME: u32 = 11;
const CTX_DELETE_WSL: u32 = 12;
const CTX_DELETE_PERMANENT: u32 = 13;
const CTX_SET_RUN_COUNT: u32 = 14;
const CTX_CUT_FILE: u32 = 15;
const CTX_COPY_TO: u32 = 16;
const CTX_MOVE_TO: u32 = 17;
const CTX_BATCH_RENAME: u32 = 18;

fn ctx_vis_visible(vis: CtxItemVis, shift_down: bool) -> bool {
    match vis {
        CtxItemVis::Show => true,
        CtxItemVis::ShiftOnly => shift_down,
        CtxItemVis::Hide => false,
    }
}

const CDIS_SELECTED: u32 = 0x0001;
const VK_F2: u16 = 0x71;
const WM_ACTIVATE: u32 = 0x0006;
const WM_KILLFOCUS: u32 = 0x0008;
const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_ENTERMENULOOP: u32 = 0x0211;
const WM_ENTERSIZEMOVE: u32 = 0x0231;
const WM_EXITSIZEMOVE: u32 = 0x0232;
const WM_PRINT: u32 = 0x0317;
const WM_PRINTCLIENT: u32 = 0x0318;
const SIZE_MINIMIZED: usize = 1;
const IDC_SIZENS: *const u16 = 32645 as *const u16;
const TTF_IDISHWND: u32 = 0x0001;
const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;

const CBS_OWNERDRAWFIXED: u32 = 0x0010;
const CBS_HASSTRINGS: u32 = 0x0200;
const CB_SETITEMHEIGHT: u32 = 0x0153;
const BS_OWNERDRAW: u32 = 0x000B;
const WM_MOUSELEAVE: u32 = 0x02A3;
const SEE_MASK_NOCLOSEPROCESS: u32 = 0x0000_0040;
const BIF_RETURNONLYFSDIRS: u32 = 0x0001;
const BIF_NEWDIALOGSTYLE: u32 = 0x0040;

const TIMER_DEBOUNCE: usize = 1;
const TIMER_WARMUP: usize = 2;
const TIMER_SYNC_REFRESH: usize = 3;
const TIMER_SYNC_PROGRESS: usize = 4;
const TIMER_SHELL_RECONCILE: usize = 5;
const TIMER_WSL_PROGRESS: usize = 6;
const TIMER_PREVIEW_DEBOUNCE: usize = 7;
const TIMER_HIST_COMMIT: usize = 8;
const TIMER_OSD_HOLD: usize = 9;
const TIMER_OSD_POLL: usize = 10;
const TIMER_FOLDER_RESCAN: usize = 11;
const TIMER_UPDATE_CHECK: usize = 12;
const TIMER_IDLE_RECLAIM: usize = 13;
const TIMER_TRAY_RESTORE: usize = 14;
const WM_QUERY_DONE: u32 = WM_APP + 1;
const WM_INDEX_UPDATED: u32 = WM_APP + 3;
const WM_REBUILD_DONE: u32 = WM_APP + 4;
const WM_EXPORT_DONE: u32 = WM_APP + 9;
const WM_RESCAN_DONE: u32 = WM_APP + 11;
const WM_WSL_DELETE_DONE: u32 = WM_APP + 12;
const WM_MUTATION_DONE: u32 = WM_APP + 13;
const WM_RENAME_DONE: u32 = WM_APP + 14;
const WM_WSL_SCAN_READY: u32 = WM_APP + 15;
const WM_WSL_DELETE_PROGRESS: u32 = WM_APP + 16;
const WM_DEFERRED_REPAINT: u32 = WM_APP + 26;
const WM_APPS_LOADED: u32 = WM_APP + 27;
const WM_APP_ICONS_READY: u32 = WM_APP + 28;
const WM_APP_INDEX_SUPPLEMENT: u32 = WM_APP + 29;
const WM_TRANSFER_DONE: u32 = WM_APP + 34;
const WM_HEADER_RCLICK: u32 = WM_APP + 35;
const WM_RAM_REFRESH: u32 = WM_APP + 36;
const COPYDATA_OPEN_FILE: usize = 0x4C54_4847; // "LTHG"
const COPYDATA_ACTIVATE: usize = 0x4C54_4841; // "LTHA"
const WM_SETREDRAW: u32 = 0x000B;
const WM_NCPAINT: u32 = 0x0085;
const WM_DROPFILES: u32 = 0x0233;
const WM_VSCROLL: u32 = 0x0115;
const LVM_GETCOLUMNORDERARRAY: u32 = 0x103B;
const HDN_FIRST: u32 = (-300i32) as u32;
const HDN_ENDTRACKW: u32 = HDN_FIRST.wrapping_sub(27);
const HDN_ENDDRAG: u32 = HDN_FIRST.wrapping_sub(11);
const TTM_POP: u32 = 0x041C;
const DEFER_FIT_PATH: u32 = 1 << 0;
const DEFER_INVALIDATE_LIST: u32 = 1 << 1;
const DEFER_REDRAW_MAIN: u32 = 1 << 2;
const DEFER_FRAMECHANGED: u32 = 1 << 3;
const DEFER_CAPTURE_COLS: u32 = 1 << 4;
const FAST_PREVIEW_CAP: usize = 128;
const VIRTUAL_ID_CAP: usize = 250_000;

const LVM_GETITEMCOUNT: u32 = 0x1004;
const LVM_GETNEXTITEM: u32 = 0x100C;
const LVM_SCROLL: u32 = 0x1014;
const LVM_GETCOUNTPERPAGE: u32 = 0x1028;
const LVM_SETITEMSTATE: u32 = 0x102B;
const LVM_GETSELECTEDCOUNT: u32 = 0x1032;
const LVNI_FOCUSED: usize = 0x0001;
const LVNI_SELECTED: usize = 0x0002;
const LVIR_BOUNDS: usize = 0;
const LVIS_FOCUSED: u32 = 0x0001;
const LVIS_SELECTED: u32 = 0x0002;
const LVSICF_NOINVALIDATEALL: usize = 0x0001;
const LVSICF_NOSCROLL: usize = 0x0002;
const STAGE_RESET: LPARAM = 0;
const STAGE_EXPAND: LPARAM = 1;
const STAGE_LIVE_UPDATE: LPARAM = 2;
const STAGE_MODE_ONLY: LPARAM = 3;
const ERROR_ALREADY_EXISTS: u32 = 183;

const EM_GETSEL: u32 = 0x00B0;
const EM_SETSEL: u32 = 0x00B1;

const FILTER_APP_IDX: usize = 10;

const FILTERS: [(&str, &str); 11] = [
    ("All", ""),
    ("Folder", "folder:"),
    ("File", "file:"),
    ("Audio", "ext:mp3;wav;flac;aac;ogg;m4a;wma"),
    ("Compressed", "ext:zip;7z;rar;tar;gz;xz;bz2;zst"),
    ("Document", "ext:pdf;doc;docx;xls;xlsx;ppt;pptx;md;txt;rtf;csv"),
    ("Executable", "ext:exe;msi;bat;cmd;ps1;com;scr"),
    ("Image", "ext:png;jpg;jpeg;bmp;gif;webp;svg;ico;tif;tiff"),
    ("Video", "ext:mp4;mkv;avi;mov;wmv;flv;webm;m4v"),
    ("Code", "ext:v;sv;vhd;c;cpp;h;hpp;rs;py;js;ts;pcbdoc;schdoc;sldprt;sldasm"),
    ("Application", ""),
];

const QUICK_KEY_CHARS: &[u8] = b"1234567890ABCDEFGHIJKLMNOPQRSTUVWXYZ";

const SUBCLASS_MAIN_EDIT: usize = 1;
const SUBCLASS_MAIN_HIST_BTN: usize = 2;
const SUBCLASS_MAIN_UPD_BTN: usize = 3;
const SUBCLASS_MAIN_LIST: usize = 4;

#[derive(Clone, Copy)]
struct GuiChrome {
    hwnd_main: HWND,
    hwnd_list: HWND,
    hwnd_header: HWND,
    font: HFONT,
    pal: ThemePalette,
    brush_win_bg: HBRUSH,
    brush_edit_bg: HBRUSH,
    brush_hdr_bg: HBRUSH,
    brush_hdr_hot_bg: HBRUSH,
    brush_hdr_border: HBRUSH,
    ime_default_off: bool,
    select_search_on_click: bool,
}

impl GuiChrome {
    fn empty() -> Self {
        Self {
            hwnd_main: null_mut(),
            hwnd_list: null_mut(),
            hwnd_header: null_mut(),
            font: null_mut(),
            pal: ThemePalette::for_mode(false, HighlightStyle::BoldSubtle),
            brush_win_bg: null_mut(),
            brush_edit_bg: null_mut(),
            brush_hdr_bg: null_mut(),
            brush_hdr_hot_bg: null_mut(),
            brush_hdr_border: null_mut(),
            ime_default_off: false,
            select_search_on_click: false,
        }
    }
}

struct GuiApp {
    state: RefCell<GuiState>,
    chrome: Rc<Cell<GuiChrome>>,
    list_paint_depth: Rc<Cell<u32>>,
    pending_defer_flags: Rc<Cell<u32>>,
    in_deferred_repaint: Cell<bool>,
    paint_retry_count: Cell<u8>,
    suppress_en_change: Rc<Cell<bool>>,
    suppress_list_sync_notify: Rc<Cell<bool>>,
    suppress_list_client_paint: Rc<Cell<bool>>,
}

const MAX_CONSECUTIVE_PAINT_RETRIES: u8 = 2;

fn merge_defer_flags(cell: &Cell<u32>, flags: u32) -> bool {
    if flags == 0 {
        return false;
    }
    let prev = cell.get();
    cell.set(prev | flags);
    prev == 0
}

fn try_consume_paint_retry(in_deferred: &Cell<bool>, retry_count: &Cell<u8>) -> bool {
    if in_deferred.get() {
        return false;
    }
    let cur = retry_count.get();
    if cur >= MAX_CONSECUTIVE_PAINT_RETRIES {
        return false;
    }
    retry_count.set(cur + 1);
    true
}

unsafe fn schedule_deferred_repaint(hwnd_main: HWND, flags_cell: &Cell<u32>, flags: u32) {
    if !hwnd_main.is_null() && merge_defer_flags(flags_cell, flags) {
        PostMessageW(hwnd_main, WM_DEFERRED_REPAINT, 0, 0);
    }
}

unsafe fn schedule_paint_retry(hwnd_main: HWND, app: &GuiApp, flags: u32) {
    if !hwnd_main.is_null() && try_consume_paint_retry(&app.in_deferred_repaint, &app.paint_retry_count) {
        schedule_deferred_repaint(hwnd_main, &app.pending_defer_flags, flags);
    }
}

struct DeferredRepaintGuard<'a>(&'a Cell<bool>, bool);

impl<'a> DeferredRepaintGuard<'a> {
    fn enter(cell: &'a Cell<bool>) -> Self {
        let prev = cell.replace(true);
        Self(cell, prev)
    }
}

impl Drop for DeferredRepaintGuard<'_> {
    fn drop(&mut self) {
        self.0.set(self.1);
    }
}

unsafe fn dismiss_splitter_tip(hwnd_tip: HWND) {
    if !hwnd_tip.is_null() {
        SendMessageW(hwnd_tip, TTM_POP, 0, 0);
    }
}

struct SuppressEnChangeGuard(Rc<Cell<bool>>, bool);

impl SuppressEnChangeGuard {
    fn enter(cell: &Rc<Cell<bool>>) -> Self {
        let prev = cell.replace(true);
        Self(Rc::clone(cell), prev)
    }
}

impl Drop for SuppressEnChangeGuard {
    fn drop(&mut self) {
        self.0.set(self.1);
    }
}

type SuppressListSyncGuard = SuppressEnChangeGuard;
type SuppressListPaintGuard = SuppressEnChangeGuard;

struct ListPaintDepthGuard(Rc<Cell<u32>>);

impl ListPaintDepthGuard {
    fn enter(cell: &Rc<Cell<u32>>) -> Self {
        cell.set(cell.get().saturating_add(1));
        Self(Rc::clone(cell))
    }
}

impl Drop for ListPaintDepthGuard {
    fn drop(&mut self) {
        self.0.set(self.0.get().saturating_sub(1));
    }
}

struct QueryReq {
    gen: u64,
    mode: StorageMode,
    opts: SearchOptions,
    is_live_refresh: bool,
    force_live_update: bool,
    mode_switch_only: bool,
    reclaim_only: bool,
    trim_ws: bool,
    want_best_run: bool,
    boost_history: bool,
}

struct QueryResultPayload {
    gen: u64,
    stage: LPARAM,
    force_live_update: bool,
    result: VirtualSearchResult,
    overlay_snap: Arc<DeltaSnapshot>,
    mode_label: &'static str,
    total_items: usize,
    first_paint_ms: f64,
    is_refining: bool,
    live_added: usize,
    live_deleted: usize,
    best_run_hit: Option<RunRecord>,
    best_run_eid: Option<u32>,
    boosted_eids: Vec<u32>,
}

struct ExportOutcome {
    path: PathBuf,
    result: std::io::Result<usize>,
}

struct RescanOutcome {
    folder: PathBuf,
    show_notice: bool,
    result: std::io::Result<usize>,
}

const WM_EFU_LOADED: u32 = WM_APP + 23;

struct WslScanOutcome {
    targets: Vec<(String, bool)>,
    scan: DeleteImpactScan,
}

struct WslDeleteProgressOutcome(WslDeleteProgress);

struct WslDeleteOutcome {
    report: WslDeleteReport,
    new_overlay: Arc<DeltaSnapshot>,
    changed: bool,
}

struct MutationOutcome {
    new_overlay: Arc<DeltaSnapshot>,
    changed: bool,
    from_delete_op: bool,
}

struct RenameOutcome {
    new_overlay: Arc<DeltaSnapshot>,
    old_path: Option<String>,
    new_path: Option<String>,
    is_dir: bool,
    error: Option<String>,
}

#[derive(Clone, Debug)]
struct UndoEntry {
    label: String,
    is_move: bool,
    pairs: Vec<(String, String, bool)>,
}

struct TransferOutcome {
    pairs: Vec<(String, String, bool)>,
    is_move: bool,
    push_undo: bool,
    label: String,
    error: Option<String>,
    new_overlay: Arc<DeltaSnapshot>,
}

struct VirtualSnapshot {
    engine: Arc<RwLock<HybridEngine>>,
    overlay_snap: Arc<DeltaSnapshot>,
    result: VirtualSearchResult,
    pinned_eids: Vec<u32>,
    pinned_all_pos_sorted: Vec<usize>,
    cache: Vec<Option<(usize, SearchHit)>>,
    disp_buf: Vec<u16>,
    mode_label: &'static str,
    total_items: usize,
    first_paint_ms: f64,
    is_refining: bool,
    gen: u64,
    last_ov_added: usize,
    last_ov_deleted: usize,
}

impl VirtualSnapshot {
    fn new(engine: Arc<RwLock<HybridEngine>>, overlay_snap: Arc<DeltaSnapshot>) -> Self {
        let last_ov_added = overlay_snap.live_added_count();
        let last_ov_deleted = overlay_snap.deleted_count();
        Self {
            engine,
            overlay_snap,
            result: VirtualSearchResult {
                backing: VirtualBacking::HitIds(Vec::new()),
                total_hits: 0,
                elapsed_ms: 0.0,
                blocks_scanned: 0,
                blocks_total: 0,
                ssd_bytes_read: 0,
            },
            pinned_eids: Vec::new(),
            pinned_all_pos_sorted: Vec::new(),
            cache: vec![None; 256],
            disp_buf: Vec::with_capacity(512),
            mode_label: "Hybrid",
            total_items: 0,
            first_paint_ms: 0.0,
            is_refining: false,
            gen: 0,
            last_ov_added,
            last_ov_deleted,
        }
    }

    fn rebuild_pinned_positions(&mut self) {
        self.pinned_all_pos_sorted.clear();
        if let VirtualBacking::AllById { total, ascending } = &self.result.backing {
            for &eid in &self.pinned_eids {
                if (eid & DELTA_BIT) == 0 && (eid as usize) < *total {
                    let pos = if *ascending {
                        eid as usize
                    } else {
                        *total - 1 - eid as usize
                    };
                    self.pinned_all_pos_sorted.push(pos);
                }
            }
            self.pinned_all_pos_sorted.sort_unstable();
            self.pinned_all_pos_sorted.dedup();
        }
    }

    fn set_result(&mut self, mut result: VirtualSearchResult, boosted_eids: &[u32], cap: usize) {
        self.pinned_eids.clear();
        self.pinned_all_pos_sorted.clear();
        if !boosted_eids.is_empty() {
            let mut dedup_boost = Vec::with_capacity(boosted_eids.len());
            for &eid in boosted_eids {
                if !dedup_boost.contains(&eid) {
                    dedup_boost.push(eid);
                }
            }
            match &mut result.backing {
                VirtualBacking::HitIds(ids) => {
                    ids.retain(|eid| !dedup_boost.contains(eid));
                    let mut merged = Vec::with_capacity((dedup_boost.len() + ids.len()).min(cap.max(dedup_boost.len())));
                    merged.extend_from_slice(&dedup_boost);
                    merged.extend_from_slice(ids);
                    if cap > 0 && merged.len() > cap.max(dedup_boost.len()) {
                        merged.truncate(cap.max(dedup_boost.len()));
                    }
                    *ids = merged;
                    result.total_hits = result.total_hits.max(ids.len());
                }
                VirtualBacking::AllById { .. } => {
                    self.pinned_eids = dedup_boost;
                }
            }
        }
        self.result = result;
        self.rebuild_pinned_positions();
        self.clear_cache();
    }

    fn visible_count(&self) -> usize {
        match &self.result.backing {
            VirtualBacking::AllById { total, .. } => {
                self.pinned_eids.len() + total.saturating_sub(self.pinned_all_pos_sorted.len())
            }
            VirtualBacking::HitIds(ids) => ids.len(),
        }
    }

    fn entry_id_at(&self, row: usize) -> Option<u32> {
        match &self.result.backing {
            VirtualBacking::AllById { total, ascending } => {
                if row < self.pinned_eids.len() {
                    return Some(self.pinned_eids[row]);
                }
                let avail_tail = total.saturating_sub(self.pinned_all_pos_sorted.len());
                let k = row - self.pinned_eids.len();
                if k >= avail_tail {
                    return None;
                }
                let mut pos = k;
                for &skip in &self.pinned_all_pos_sorted {
                    if skip <= pos {
                        pos += 1;
                    } else {
                        break;
                    }
                }
                if pos >= *total {
                    None
                } else if *ascending {
                    Some(pos as u32)
                } else {
                    Some((*total - 1 - pos) as u32)
                }
            }
            VirtualBacking::HitIds(ids) => ids.get(row).copied(),
        }
    }

    fn row_of_eid(&self, eid: u32) -> Option<usize> {
        if let Some(p) = self.pinned_eids.iter().position(|&id| id == eid) {
            return Some(p);
        }
        match &self.result.backing {
            VirtualBacking::AllById { total, ascending } => {
                if (eid & DELTA_BIT) != 0 || (eid as usize) >= *total {
                    return None;
                }
                let orig_pos = if *ascending {
                    eid as usize
                } else {
                    *total - 1 - eid as usize
                };
                let skipped_before = self.pinned_all_pos_sorted.partition_point(|&s| s < orig_pos);
                Some(self.pinned_eids.len() + orig_pos - skipped_before)
            }
            VirtualBacking::HitIds(ids) => ids.iter().position(|&id| id == eid),
        }
    }

    fn get_row(&mut self, row: usize) -> Option<&SearchHit> {
        let slot = row & 255;
        let hit_match = self.cache[slot].as_ref().is_some_and(|(r, _)| *r == row);
        if !hit_match {
            let eid = self.entry_id_at(row)?;
            let hit = {
                let eng = self.engine.read().unwrap();
                eng.materialize_entry(eid, Some(&*self.overlay_snap))
            };
            self.cache[slot] = Some((row, hit));
        }
        self.cache[slot].as_ref().map(|(_, h)| h)
    }

    fn vis_row_fp_at(&self, row: usize) -> Option<VisRowFp> {
        let eid = self.entry_id_at(row)?;
        if (eid & DELTA_BIT) != 0 {
            let idx = (eid & !DELTA_BIT) as usize;
            let de = self.overlay_snap.added_get(idx)?;
            Some(VisRowFp {
                eid,
                delta_size: de.size.unwrap_or(u64::MAX),
                delta_mtime: de.mtime_sec,
            })
        } else {
            Some(VisRowFp {
                eid,
                delta_size: u64::MAX,
                delta_mtime: 0,
            })
        }
    }

    fn visible_row_fps(&self, top: usize, count: usize) -> Vec<VisRowFp> {
        let total = self.visible_count();
        let end = top.saturating_add(count).min(total);
        if top >= end {
            return Vec::new();
        }
        (top..end).filter_map(|r| self.vis_row_fp_at(r)).collect()
    }

    fn entry_size_and_is_dir_at(&self, row: usize) -> Option<(Option<u64>, bool)> {
        let eid = self.entry_id_at(row)?;
        let eng = self.engine.read().unwrap();
        eng.entry_size_and_is_dir(eid, Some(&*self.overlay_snap))
    }

    fn clear_cache(&mut self) {
        for slot in &mut self.cache {
            *slot = None;
        }
    }

    fn prune_deleted_rows(&mut self) -> usize {
        let mut removed = 0usize;
        if !self.pinned_eids.is_empty() {
            let before = self.pinned_eids.len();
            self.pinned_eids.retain(|eid| !self.overlay_snap.is_entry_id_deleted(*eid));
            removed += before - self.pinned_eids.len();
            if removed > 0 {
                self.rebuild_pinned_positions();
            }
        }
        let backing_removed = match &mut self.result.backing {
            VirtualBacking::HitIds(ids) => {
                let before = ids.len();
                ids.retain(|eid| !self.overlay_snap.is_entry_id_deleted(*eid));
                before - ids.len()
            }
            VirtualBacking::AllById { .. } => 0,
        };
        removed += backing_removed;
        if removed > 0 {
            self.result.total_hits = self.result.total_hits.saturating_sub(backing_removed);
            self.clear_cache();
        }
        removed
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VisRowFp {
    eid: u32,
    delta_size: u64,
    delta_mtime: u32,
}

#[inline]
fn is_alt_list_row(row: usize, parity_xor: usize, enabled: bool) -> bool {
    enabled && ((row ^ parity_xor) & 1) == 1
}

#[inline]
fn updated_zebra_parity_xor(prev_xor: usize, old_top: usize, new_top: usize) -> usize {
    prev_xor ^ ((old_top ^ new_top) & 1)
}

#[inline]
fn live_refresh_delay_ms(raw_query: &str, total_hits: usize) -> u32 {
    if raw_query.trim().is_empty() || total_hits > 100_000 {
        1200
    } else {
        100
    }
}

#[inline]
fn is_hidden_dispinfo_col(col: i32, col_visible: &[bool; 10]) -> bool {
    col > 0 && (col as usize) < col_visible.len() && !col_visible[col as usize]
}

#[inline]
fn is_row_near_viewport(row: usize, top: usize, page: usize) -> bool {
    row >= top.saturating_sub(4) && row <= top.saturating_add(page).saturating_add(8)
}

struct RebuildOutcome {
    kind: String,
    ok: Result<usize, String>,
    target_path: PathBuf,
    silent: bool,
    reconcile_post_swap: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingScrollAfterRefresh {
    DeltaLines(i32),
    AbsoluteTop(usize),
    Bottom,
}

#[derive(Clone, Debug)]
struct ViewportRowAnchor {
    old_rel_offset: usize,
    item: PreservedSelItem,
}

struct GuiState {
    hwnd_main: HWND,
    hwnd_menubar: HWND,
    menubar_items: Vec<MenuBarItem>,
    menubar_hot_idx: Option<usize>,
    menubar_open_idx: Option<usize>,
    menubar_tracking: bool,
    menubar_show_accel: bool,
    hwnd_edit: HWND,
    hwnd_tag_strip: HWND,
    hwnd_hist_btn: HWND,
    hwnd_filter: HWND,
    hwnd_chip: HWND,
    hwnd_list: HWND,
    hwnd_thumb: HWND,
    hwnd_header: HWND,
    hwnd_status: HWND,
    hwnd_status_tip: HWND,
    status_icon: HICON,
    hmenu_main: HMENU,
    font: HFONT,
    font_bold: HFONT,
    font_micro_bold: HFONT,
    font_pinyin: HFONT,
    dark: bool,
    pal: ThemePalette,
    brush_win_bg: HBRUSH,
    brush_edit_bg: HBRUSH,
    brush_sel_bg: HBRUSH,
    brush_sel_unfocused_bg: HBRUSH,
    brush_list_bg: HBRUSH,
    brush_list_alt_bg: HBRUSH,
    brush_hl_bg: HBRUSH,
    brush_hdr_bg: HBRUSH,
    brush_hdr_hot_bg: HBRUSH,
    brush_hdr_border: HBRUSH,
    cfg: AppConfig,
    i18n: I18n,
    run_history: Arc<Mutex<RunHistory>>,
    engine: Arc<RwLock<HybridEngine>>,
    overlay: Arc<SharedOverlay>,
    wal: Arc<Mutex<IndexWal>>,
    priority_gate: Arc<SearchPriorityGate>,
    live_sync: Option<LiveSyncHandle>,
    rebuild_busy: Arc<AtomicBool>,
    rebuild_scanned: Arc<AtomicU64>,
    rebuild_stage: Arc<AtomicU8>,
    rebuild_started: Option<std::time::Instant>,
    recovered_from_bak: bool,
    has_bak: bool,
    hwnd_slot: Arc<Mutex<isize>>,
    index_path: PathBuf,
    req_tx: Sender<QueryReq>,
    req_gen: Arc<AtomicU64>,
    current_gen: u64,
    initial_query: String,
    mode: StorageMode,
    sort: SortKey,
    ascending: bool,
    filter_idx: usize,
    last_active_filter: usize,
    app_catalog: Arc<RwLock<apps::AppCatalog>>,
    app_catalog_loading: Arc<AtomicBool>,
    app_hits: Vec<apps::AppHit>,
    app_raw_query: String,
    app_supplement_query: String,
    app_supplement_entries: Vec<apps::AppEntry>,
    app_supplement_in_flight: bool,
    app_query_ms: f64,
    app_hotkey_prev_filter: Option<usize>,
    launched_from_app_hotkey: bool,
    match_case: bool,
    whole_mode: WholeMatchMode,
    match_path: bool,
    regex: bool,
    pinyin: bool,
    debounce_pending: bool,
    pending_select_on_done: bool,
    pending_open_select_path: Option<String>,
    pending_open_focus_list: bool,
    matcher: HighlightMatcher,
    active_opts: SearchOptions,
    best_run_hit: Option<RunRecord>,
    best_run_eid: Option<u32>,
    manual_selection: bool,
    status_left_text: String,
    status_sync_phase: SyncPhase,
    status_sync_label: String,
    status_ram_text: String,
    last_status_tips: [String; 9],
    last_status_paint_key: String,
    status_hot_part: Option<usize>,
    status_tracking_mouse: bool,
    context_menu_open: bool,
    sync_refresh_deferred: bool,
    window_active: bool,
    was_minimized: bool,
    inactive_since: Option<std::time::Instant>,
    last_auto_compact: Option<std::time::Instant>,
    perf: Arc<perf_log::PerfLogger>,
    active_bg_deletes: usize,
    wsl_progress_hwnd: HWND,
    wsl_progress_cancel: Option<Arc<AtomicBool>>,
    wsl_progress_started: Option<std::time::Instant>,
    wsl_progress_detail: String,
    wsl_progress_done: usize,
    wsl_progress_total: usize,
    last_sync_perf_sample: std::time::Instant,
    preserved_sel_paths: Vec<String>,
    sync_refresh_timer_armed: bool,
    zebra_parity_xor: usize,
    frozen_above_delta: i64,
    frozen_total_delta: i64,
    pending_scroll_after_refresh: Option<PendingScrollAfterRefresh>,
    frozen_viewport_anchor: Option<ViewportRowAnchor>,
    pending_shell_reconcile_paths: Vec<(String, bool)>,
    smoke_test: bool,
    tray: Option<TrayHandle>,
    icons: Option<IconCache>,
    loaded_efu_paths: Vec<String>,
    hwnd_splitter: HWND,
    hwnd_splitter_tip: HWND,
    hwnd_search_tip: HWND,
    search_tip_key: usize,
    preview: Option<preview::PreviewPane>,
    osd: Option<osd::ShortcutOsd>,
    osd_shown_for_alt: bool,
    pre_preview_window_rect: Option<(i32, i32, i32, i32)>,
    splitter_hot: bool,
    splitter_tracking_mouse: bool,
    splitter_dragging: bool,
    splitter_moved: bool,
    splitter_drag_start_x: i32,
    splitter_drag_start_y: i32,
    splitter_drag_start_w: i32,
    splitter_drag_start_h: i32,
    chrome: Rc<Cell<GuiChrome>>,
    pending_defer_flags: Rc<Cell<u32>>,
    suppress_en_change: Rc<Cell<bool>>,
    suppress_list_sync_notify: Rc<Cell<bool>>,
    suppress_list_client_paint: Rc<Cell<bool>>,
    hist_btn_hot: bool,
    hist_btn_tracking: bool,
    hwnd_update_btn: HWND,
    update_btn_hot: bool,
    update_btn_tracking: bool,
    available_update: Option<updater::ReleaseInfo>,
    update_check_in_flight: bool,
    last_update_check_at: Option<std::time::Instant>,
    pending_restart_exe: Option<PathBuf>,
    pending_elevate_restart: bool,
    active_date_tag_label: Option<String>,
    all_search_tags: Vec<SearchTagItem>,
    search_tags: Vec<SearchTagItem>,
    search_tag_rects: Vec<RECT>,
    tag_hot_idx: Option<usize>,
    tag_tracking: bool,
    search_history: Vec<String>,
    search_hist_cursor: Option<usize>,
    search_hist_draft: String,
    thumb_grid: thumb_grid::ThumbGrid,
    cut_paths: hashbrown::HashSet<String>,
    undo_stack: Vec<UndoEntry>,
    meta_cache: hashbrown::HashMap<String, (u32, u32)>,
    type_name_cache: hashbrown::HashMap<String, String>,
    snap: VirtualSnapshot,
}

impl GuiState {
    fn sync_chrome(&self) {
        self.chrome.set(GuiChrome {
            hwnd_main: self.hwnd_main,
            hwnd_list: self.hwnd_list,
            hwnd_header: self.hwnd_header,
            font: self.font,
            pal: self.pal,
            brush_win_bg: self.brush_win_bg,
            brush_edit_bg: self.brush_edit_bg,
            brush_hdr_bg: self.brush_hdr_bg,
            brush_hdr_hot_bg: self.brush_hdr_hot_bg,
            brush_hdr_border: self.brush_hdr_border,
            ime_default_off: self.cfg.ime_default_off,
            select_search_on_click: self.cfg.select_search_on_click,
        });
    }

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
        self.pal = ThemePalette::for_config(self.dark, &self.cfg);
        unsafe {
            for b in [
                self.brush_win_bg,
                self.brush_edit_bg,
                self.brush_sel_bg,
                self.brush_sel_unfocused_bg,
                self.brush_list_bg,
                self.brush_list_alt_bg,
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
            self.brush_sel_unfocused_bg = CreateSolidBrush(self.pal.sel_unfocused_bg);
            self.brush_list_bg = CreateSolidBrush(self.pal.list_bg);
            self.brush_list_alt_bg = CreateSolidBrush(self.pal.list_alt_bg);
            self.brush_hl_bg = CreateSolidBrush(self.pal.hl_bg);
            self.brush_hdr_bg = CreateSolidBrush(self.pal.header_bg);
            self.brush_hdr_hot_bg = CreateSolidBrush(self.pal.header_hot_bg);
            self.brush_hdr_border = CreateSolidBrush(self.pal.header_border);
        }
        self.sync_chrome();
        apply_window_title_update_accent(self.hwnd_main, self.dark, self.available_update.is_some());
        apply_listview_theme(self.hwnd_list, self.dark, &self.pal);
        apply_control_theme(self.hwnd_edit, self.dark);
        apply_combobox_theme(self.hwnd_filter, self.dark);
        if !self.hwnd_status_tip.is_null() {
            apply_control_theme(self.hwnd_status_tip, self.dark);
        }
        if !self.hwnd_splitter_tip.is_null() {
            apply_control_theme(self.hwnd_splitter_tip, self.dark);
        }
        if !self.hwnd_search_tip.is_null() {
            apply_control_theme(self.hwnd_search_tip, self.dark);
        }
        if let Some(o) = self.osd.as_mut() {
            o.invalidate_cache();
        }
        update_status_bar_icon(self);
        unsafe {
            schedule_deferred_repaint(
                self.hwnd_main,
                &self.pending_defer_flags,
                DEFER_FRAMECHANGED | DEFER_REDRAW_MAIN,
            );
            layout_menubar_items(self);
            if !self.hwnd_menubar.is_null() {
                InvalidateRect(self.hwnd_menubar, null(), 0);
            }
            InvalidateRect(self.hwnd_main, null(), 1);
            if !self.hwnd_edit.is_null() {
                InvalidateRect(self.hwnd_edit, null(), 1);
            }
            InvalidateRect(self.hwnd_list, null(), 1);
            if !self.hwnd_filter.is_null() {
                InvalidateRect(self.hwnd_filter, null(), 1);
            }
            if !self.hwnd_chip.is_null() {
                InvalidateRect(self.hwnd_chip, null(), 1);
            }
            if !self.hwnd_tag_strip.is_null() {
                InvalidateRect(self.hwnd_tag_strip, null(), 0);
            }
            if !self.hwnd_hist_btn.is_null() {
                InvalidateRect(self.hwnd_hist_btn, null(), 0);
            }
            if !self.hwnd_update_btn.is_null() {
                InvalidateRect(self.hwnd_update_btn, null(), 0);
            }
            if !self.hwnd_status.is_null() {
                InvalidateRect(self.hwnd_status, null(), 0);
            }
            if !self.hwnd_header.is_null() {
                InvalidateRect(self.hwnd_header, null(), 1);
            }
            if !self.hwnd_splitter.is_null() {
                InvalidateRect(self.hwnd_splitter, null(), 1);
            }
            if !self.hwnd_thumb.is_null() {
                InvalidateRect(self.hwnd_thumb, null(), 0);
            }
        }
        let dpi = window_dpi(self.hwnd_main);
        if let Some(p) = self.preview.as_mut() {
            p.update_theme(self.dark, dpi, &self.i18n);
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

    fn rebuild_ui_fonts(&mut self) {
        let dpi = window_dpi(self.hwnd_main);
        let new_font = create_ui_font_family_sized(dpi, self.cfg.ui_font_size, &self.cfg.ui_font_family);
        let new_bold = create_ui_font_family_bold_sized(dpi, self.cfg.ui_font_size, &self.cfg.ui_font_family);
        unsafe {
            if !self.hwnd_edit.is_null() {
                SendMessageW(self.hwnd_edit, WM_SETFONT, new_font as WPARAM, 1);
            }
            if !self.hwnd_chip.is_null() {
                SendMessageW(self.hwnd_chip, WM_SETFONT, new_font as WPARAM, 1);
            }
            if !self.hwnd_filter.is_null() {
                SendMessageW(self.hwnd_filter, WM_SETFONT, new_font as WPARAM, 1);
            }
            if !self.hwnd_list.is_null() {
                SendMessageW(self.hwnd_list, WM_SETFONT, new_font as WPARAM, 1);
            }
            if !self.font.is_null() {
                DeleteObject(self.font);
            }
            if !self.font_bold.is_null() {
                DeleteObject(self.font_bold);
            }
        }
        self.font = new_font;
        self.font_bold = new_bold;
        self.sync_chrome();
        unsafe {
            layout_menubar_items(self);
            if !self.hwnd_menubar.is_null() {
                InvalidateRect(self.hwnd_menubar, null(), 0);
            }
        }
        layout_children(self);
        unsafe {
            if !self.hwnd_edit.is_null() {
                InvalidateRect(self.hwnd_edit, null(), 1);
            }
            if !self.hwnd_list.is_null() {
                InvalidateRect(self.hwnd_list, null(), 1);
            }
            if !self.hwnd_header.is_null() {
                InvalidateRect(self.hwnd_header, null(), 1);
            }
            if !self.hwnd_splitter.is_null() {
                InvalidateRect(self.hwnd_splitter, null(), 1);
            }
            if !self.hwnd_thumb.is_null() {
                InvalidateRect(self.hwnd_thumb, null(), 0);
            }
            if !self.hwnd_filter.is_null() {
                InvalidateRect(self.hwnd_filter, null(), 1);
            }
            if !self.hwnd_status.is_null() {
                InvalidateRect(self.hwnd_status, null(), 0);
            }
            if !self.hwnd_tag_strip.is_null() {
                InvalidateRect(self.hwnd_tag_strip, null(), 0);
            }
            if !self.hwnd_hist_btn.is_null() {
                InvalidateRect(self.hwnd_hist_btn, null(), 0);
            }
            if !self.hwnd_update_btn.is_null() {
                InvalidateRect(self.hwnd_update_btn, null(), 0);
            }
            schedule_deferred_repaint(
                self.hwnd_main,
                &self.pending_defer_flags,
                DEFER_REDRAW_MAIN,
            );
        }
        if let Some(o) = self.osd.as_mut() {
            o.invalidate_cache();
        }
    }
}

fn sync_phase_label_key(phase: SyncPhase) -> &'static str {
    match phase {
        SyncPhase::Live => "status.sync.live",
        SyncPhase::BurstCooldown => "status.sync.cool",
        SyncPhase::Throttled => "status.sync.slow",
        SyncPhase::DiskBusyDefer => "status.sync.io",
        SyncPhase::CatchingUp | SyncPhase::Compacting | SyncPhase::Rebuilding => "status.sync.sync",
        SyncPhase::Paused => "status.sync.pause",
        SyncPhase::Off => "status.sync.off",
    }
}

fn resolve_watch_roots(cfg: &AppConfig) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let spec = cfg.watched_drives.trim();
    if spec.is_empty() || spec.eq_ignore_ascii_case("auto") {
        for v in list_local_volumes() {
            if v.is_fixed {
                roots.push(v.root_path);
            }
        }
    } else {
        for tok in spec.split([',', ';', '|']) {
            let trimmed = tok.trim();
            if let Some(ch) = trimmed.chars().next() {
                if ch.is_ascii_alphabetic() {
                    let root = PathBuf::from(format!("{}:\\", ch.to_ascii_uppercase()));
                    if root.is_dir()
                        && !roots.iter().any(|r| {
                            r.to_string_lossy()
                                .eq_ignore_ascii_case(&root.to_string_lossy())
                        })
                    {
                        roots.push(root);
                    }
                }
            }
        }
    }
    for folder in &cfg.custom_folders {
        let trimmed = folder.trim();
        if trimmed.is_empty() {
            continue;
        }
        let raw_p = PathBuf::from(trimmed);
        let p = std::fs::canonicalize(&raw_p)
            .ok()
            .map(|c| {
                let s = c.to_string_lossy();
                if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
                    PathBuf::from(format!(r"\\{unc}"))
                } else if let Some(local) = s.strip_prefix(r"\\?\") {
                    PathBuf::from(local)
                } else {
                    c
                }
            })
            .unwrap_or(raw_p);
        if p.is_dir()
            && !roots.iter().any(|r| {
                r.to_string_lossy()
                    .eq_ignore_ascii_case(&p.to_string_lossy())
            })
        {
            roots.push(p);
        }
    }
    roots
}

fn post_boxed_to_slot<T>(hwnd_slot: &Arc<Mutex<isize>>, msg: u32, wparam: WPARAM, val: T) {
    let hv = *hwnd_slot.lock().unwrap_or_else(|e| e.into_inner());
    if hv == 0 {
        return;
    }
    let raw = Box::into_raw(Box::new(val));
    unsafe {
        if PostMessageW(hv as HWND, msg, wparam, raw as LPARAM) == 0 {
            drop(Box::from_raw(raw));
        }
    }
}

struct BusyFlagGuard(Arc<AtomicBool>);
impl Drop for BusyFlagGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

struct AppIndexSupplementPayload {
    gen: u64,
    raw_query: String,
    entries: Vec<apps::AppEntry>,
}

fn spawn_app_catalog_scan(st: &GuiState) {
    if st.smoke_test || st.app_catalog_loading.swap(true, Ordering::SeqCst) {
        return;
    }
    let catalog = Arc::clone(&st.app_catalog);
    let loading = Arc::clone(&st.app_catalog_loading);
    let hwnd_slot = Arc::clone(&st.hwnd_slot);
    let app_opts = apps::AppLauncherOpts::from_config(&st.cfg);
    let has_local_index = st
        .engine
        .read()
        .map(|e| e.total_entries() > 0)
        .unwrap_or(false);
    thread::spawn(move || {
        let _guard = BusyFlagGuard(loading);
        let notify = || {
            let hv = *hwnd_slot.lock().unwrap_or_else(|e| e.into_inner());
            if hv != 0 {
                unsafe {
                    let _ = PostMessageW(hv as HWND, WM_APPS_LOADED, 0, 0);
                }
            }
        };
        let rules = apps::load_app_aliases();
        let scanned = apps::AppCatalog::scan_installed_with_aliases_staged_ex(
            &rules,
            &app_opts,
            !has_local_index,
            |phase1| {
                *catalog.write().unwrap() = phase1;
                notify();
            },
        );
        *catalog.write().unwrap() = scanned;
        notify();
        trim_process_heap();
    });
}

fn spawn_app_index_supplement(
    st: &GuiState,
    gen: u64,
    raw_query: &str,
    alias_rules: Vec<apps::AppAliasRule>,
) -> bool {
    if st.smoke_test {
        return false;
    }
    let trimmed = raw_query.trim();
    if trimmed.chars().count() < 2 {
        return false;
    }
    let clean_tokens: Vec<&str> = trimmed
        .split_whitespace()
        .filter(|t| {
            !t.is_empty()
                && !t.contains([':', '\\', '/', '*', '?', '|', '<', '>', '"'])
        })
        .collect();
    if clean_tokens.is_empty() {
        return false;
    }
    let has_entries = st
        .engine
        .read()
        .map(|e| e.total_entries() > 0)
        .unwrap_or(false);
    if !has_entries {
        return false;
    }

    let app_opts = apps::AppLauncherOpts::from_config(&st.cfg);
    if app_opts.portable_exts.is_empty() {
        return false;
    }
    let ext_clause = app_opts.portable_exts.join(";");
    let kbuild_clause = if app_opts.exclude_kbuild_cmd && app_opts.supports_ext("cmd") {
        "!*.o.cmd !*.a.cmd !*.ko.cmd !*.mod.cmd !*.so.cmd !*.dtb.cmd "
    } else {
        ""
    };
    let supp_limit = app_opts.supplement_limit;
    let query = format!(
        "file: ext:{ext_clause} {kbuild_clause}{}",
        clean_tokens.join(" ")
    );
    let opts = SearchOptions {
        query,
        limit: supp_limit,
        offset: 0,
        sort: SortKey::Modified,
        ascending: false,
        folders_first: false,
        future_mtime_mode: FutureMtimeMode::Normal,
        now_unix_sec: None,
        tz_offset_sec: None,
        match_case: false,
        whole_word: false,
        whole_name: false,
        match_path: false,
        regex: false,
        pinyin: true,
        match_whole_filename_wildcards: true,
        allow_literal_operators: false,
        replace_forward_slashes: true,
        natural_date_keywords: false,
        or_precedence: false,
        compute_total_size: false,
    };
    let engine = Arc::clone(&st.engine);
    let overlay = Arc::clone(&st.overlay);
    let run_history = Arc::clone(&st.run_history);
    let req_gen = Arc::clone(&st.req_gen);
    let hwnd_slot = Arc::clone(&st.hwnd_slot);
    let raw_owned = trimmed.to_string();

    thread::spawn(move || {
        if req_gen.load(Ordering::Acquire) != gen {
            return;
        }
        let ov_snap = overlay.snapshot();
        let has_delta = ov_snap.has_live_added() || ov_snap.deleted_count() > 0;
        let paths: Vec<(String, Option<u64>, i64)> = {
            let eng = engine.read().unwrap();
            let ov_ref = if has_delta { Some(&*ov_snap) } else { None };
            let Some(res) = eng.search_virtual_cancellable(
                &opts,
                supp_limit,
                ov_ref,
                Some((&req_gen, gen)),
            ) else {
                drop(eng);
                trim_process_heap_thorough();
                return;
            };
            if req_gen.load(Ordering::Acquire) != gen {
                drop(eng);
                trim_process_heap_thorough();
                return;
            }
            match res.backing {
                VirtualBacking::HitIds(ids) => ids
                    .into_iter()
                    .take(supp_limit)
                    .filter_map(|eid| {
                        let h = eng.materialize_entry(eid, Some(&*ov_snap));
                        if h.is_dir {
                            None
                        } else {
                            let full = if h.path.is_empty() {
                                h.name
                            } else if h.path.ends_with('\\') {
                                format!("{}{}", h.path, h.name)
                            } else {
                                format!("{}\\{}", h.path, h.name)
                            };
                            Some((full, h.size, h.mtime_sec as i64))
                        }
                    })
                    .collect(),
                VirtualBacking::AllById { .. } => Vec::new(),
            }
        };
        if req_gen.load(Ordering::Acquire) != gen {
            trim_process_heap_thorough();
            return;
        }
        let mut entries = Vec::new();
        let mut seen_keys = hashbrown::HashSet::new();
        for (p, sz, mtime) in paths {
            if let Some(entry) =
                apps::build_supplement_exe_entry_with_opts(&p, sz, mtime, &alias_rules, &app_opts)
            {
                if seen_keys.insert(entry.canonical_key.clone()) {
                    entries.push(entry);
                }
            }
        }
        // Optionally include existing RunHistory matching items so frequently run older tools
        // are never dropped if index hits exceed the configured cap.
        let tokens: Vec<String> = raw_owned
            .split_whitespace()
            .map(|t| t.to_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        if app_opts.include_run_history && !tokens.is_empty() {
            let rh_records = {
                let rh = run_history.lock().unwrap_or_else(|e| e.into_inner());
                rh.sorted_entries("")
            };
            for rec in rh_records {
                if req_gen.load(Ordering::Acquire) != gen {
                    trim_process_heap_thorough();
                    return;
                }
                if rec.full_path.starts_with(r"\\") {
                    continue;
                }
                let p = std::path::Path::new(&rec.full_path);
                let ext_ok = p.extension().is_some_and(|e| {
                    app_opts.supports_ext(&e.to_string_lossy().to_ascii_lowercase())
                });
                if !ext_ok {
                    continue;
                }
                if app_opts.exclude_kbuild_cmd
                    && p.file_name()
                        .is_some_and(|n| apps::is_kbuild_cmd_artifact(&n.to_string_lossy()))
                {
                    continue;
                }
                let Some(mut cand) = apps::build_supplement_exe_entry_with_opts(
                    &rec.full_path,
                    None,
                    0,
                    &alias_rules,
                    &app_opts,
                ) else {
                    continue;
                };
                if seen_keys.contains(&cand.canonical_key) {
                    continue;
                }
                if apps::score_entry_for_tokens(&cand, &tokens, None).is_none() {
                    continue;
                }
                let Ok(meta) = std::fs::metadata(&rec.full_path) else {
                    continue;
                };
                if !meta.is_file() {
                    continue;
                }
                cand.size = Some(meta.len());
                cand.mtime_sec = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs() as i64);
                seen_keys.insert(cand.canonical_key.clone());
                entries.push(cand);
            }
        }
        if req_gen.load(Ordering::Acquire) == gen {
            post_boxed_to_slot(
                &hwnd_slot,
                WM_APP_INDEX_SUPPLEMENT,
                0,
                AppIndexSupplementPayload {
                    gen,
                    raw_query: raw_owned,
                    entries,
                },
            );
            trim_process_heap_thorough();
        } else {
            trim_process_heap_thorough();
        }
    });
    true
}

#[inline]
fn current_result_count(st: &GuiState) -> usize {
    if st.filter_idx == FILTER_APP_IDX {
        st.app_hits.len()
    } else {
        st.snap.visible_count()
    }
}

struct ComStaGuard(bool);
impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn quote_win_arg(arg: &str) -> String {
    let needs_quotes = arg.is_empty() || arg.chars().any(|c| c == ' ' || c == '\t' || c == '"');
    if !needs_quotes {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 4);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            out.push(ch);
            backslashes = 0;
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

fn start_live_sync(
    cfg: &AppConfig,
    engine: &Arc<RwLock<HybridEngine>>,
    overlay: &Arc<SharedOverlay>,
    wal: &Arc<Mutex<IndexWal>>,
    index_path: &Path,
    hwnd_slot: &Arc<Mutex<isize>>,
    priority_gate: &Arc<SearchPriorityGate>,
) -> Option<LiveSyncHandle> {
    if !cfg.auto_refresh {
        return None;
    }
    let roots = resolve_watch_roots(cfg);
    if roots.is_empty() {
        return None;
    }
    let ignore_dir = index_path.parent().map(Path::to_path_buf);
    let filter = CompiledExclude::from_config(&cfg.exclude);
    let policy = cfg.sync_throttle.to_policy();
    let hwnd_notify = Arc::clone(hwnd_slot);
    let on_change: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let hv = *hwnd_notify.lock().unwrap_or_else(|e| e.into_inner());
        if hv != 0 {
            unsafe {
                PostMessageW(hv as HWND, WM_INDEX_UPDATED, 0, 0);
            }
        }
    });
    let usn_cursor_path = UsnCursorStore::default_path_for(index_path);
    let index_mtime_unix_sec = std::fs::metadata(index_path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    LiveSyncHandle::start_with_catchup(
        roots,
        ignore_dir,
        Arc::clone(engine),
        Arc::clone(overlay),
        Arc::clone(wal),
        filter,
        policy,
        Some(Arc::clone(priority_gate)),
        Some(usn_cursor_path),
        index_mtime_unix_sec,
        on_change,
    )
    .ok()
}

fn restart_live_sync(st: &mut GuiState) {
    st.live_sync = None;
    if !st.smoke_test && st.cfg.auto_refresh {
        st.live_sync = start_live_sync(
            &st.cfg,
            &st.engine,
            &st.overlay,
            &st.wal,
            &st.index_path,
            &st.hwnd_slot,
            &st.priority_gate,
        );
    }
}

fn resolve_configured_index_path(cfg: &AppConfig) -> Option<PathBuf> {
    let trimmed = cfg.database_location.trim();
    if trimmed.is_empty() {
        return None;
    }
    let p = PathBuf::from(trimmed);
    if p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("lthg"))
    {
        Some(p)
    } else {
        Some(p.join("index.lthg"))
    }
}

const UPDATE_INITIAL_DELAY_MS: u32 = 4_000;
const UPDATE_ERROR_RETRY_MS: u32 = 30 * 60 * 1_000;

fn compute_next_update_check_delay_ms(
    auto_check: bool,
    interval_hours: u32,
    last_outcome_err: bool,
    initial: bool,
) -> Option<u32> {
    if !auto_check {
        return None;
    }
    if initial {
        return Some(UPDATE_INITIAL_DELAY_MS);
    }
    if interval_hours == 0 {
        return None;
    }
    let period_ms = interval_hours.clamp(1, 168) * 3_600_000;
    if last_outcome_err {
        Some(UPDATE_ERROR_RETRY_MS.min(period_ms))
    } else {
        Some(period_ms)
    }
}

fn should_catchup_update_check(
    auto_check: bool,
    interval_hours: u32,
    in_flight: bool,
    last_check: Option<std::time::Instant>,
    now: std::time::Instant,
) -> bool {
    if !auto_check || interval_hours == 0 || in_flight {
        return false;
    }
    let Some(prev) = last_check else {
        return false;
    };
    now.saturating_duration_since(prev)
        >= std::time::Duration::from_secs(u64::from(interval_hours.clamp(1, 168)) * 3600)
}

fn sync_update_check_timer(st: &GuiState, initial: bool, last_err: bool) {
    if st.hwnd_main.is_null() {
        return;
    }
    unsafe {
        let _ = KillTimer(st.hwnd_main, TIMER_UPDATE_CHECK);
        if !st.smoke_test {
            if let Some(delay_ms) = compute_next_update_check_delay_ms(
                st.cfg.auto_check_updates,
                st.cfg.update_check_interval_hours,
                last_err,
                initial,
            ) {
                SetTimer(st.hwnd_main, TIMER_UPDATE_CHECK, delay_ms, None);
            }
        }
    }
}

fn sync_folder_rescan_timer(st: &GuiState) {
    if st.hwnd_main.is_null() {
        return;
    }
    unsafe {
        let _ = KillTimer(st.hwnd_main, TIMER_FOLDER_RESCAN);
        if !st.smoke_test && st.cfg.folder_rescan_interval_mins > 0 && !st.cfg.custom_folders.is_empty() {
            let mins = st.cfg.folder_rescan_interval_mins.min(1440);
            SetTimer(st.hwnd_main, TIMER_FOLDER_RESCAN, mins * 60_000, None);
        }
    }
}

fn spawn_rescan_all_custom_folders(st: &GuiState, show_notice: bool) {
    if st.smoke_test || st.rebuild_busy.load(Ordering::Acquire) {
        return;
    }
    let dirs: Vec<PathBuf> = st
        .cfg
        .custom_folders
        .iter()
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| p.is_dir())
        .collect();
    if dirs.is_empty() {
        return;
    }
    let filter = CompiledExclude::from_config(&st.cfg.exclude);
    let eng = Arc::clone(&st.engine);
    let ov = Arc::clone(&st.overlay);
    let wal = Arc::clone(&st.wal);
    let hwnd_slot = Arc::clone(&st.hwnd_slot);
    thread::spawn(move || {
        let mut total = 0usize;
        let mut last_err: Option<std::io::Error> = None;
        for dir in &dirs {
            match rescan_folder_into_overlay(dir, &eng, &ov, &wal, &filter) {
                Ok(n) => total += n,
                Err(e) => {
                    if last_err.is_none() {
                        last_err = Some(e);
                    }
                }
            }
        }
        let res = match last_err {
            Some(e) if total == 0 => Err(e),
            _ => Ok(total),
        };
        let folder = if dirs.len() == 1 {
            dirs[0].clone()
        } else {
            PathBuf::from(format!("{} folders", dirs.len()))
        };
        post_boxed_to_slot(
            &hwnd_slot,
            WM_RESCAN_DONE,
            0,
            RescanOutcome {
                folder,
                show_notice,
                result: res,
            },
        );
    });
}

fn spawn_reload_efu_lists(st: &mut GuiState) {
    if st.smoke_test {
        return;
    }
    let prev_paths = std::mem::take(&mut st.loaded_efu_paths);
    let efu_files = st.cfg.file_lists.clone();
    if prev_paths.is_empty() && efu_files.is_empty() {
        return;
    }
    let exclude_cfg = st.cfg.exclude.clone();
    let eng_arc = Arc::clone(&st.engine);
    let ov_arc = Arc::clone(&st.overlay);
    let hwnd_slot = Arc::clone(&st.hwnd_slot);
    thread::spawn(move || {
        use lighthing_core::overlay::{normalize_win_path, split_parent_and_name};
        let filter = CompiledExclude::from_config(&exclude_cfg);
        let mut parsed = Vec::new();
        for f in &efu_files {
            if let Ok(list) = lighthing_core::parse_efu_file(Path::new(f)) {
                parsed.extend(list);
            }
        }
        let prepared: Vec<(String, bool, Option<u64>, u32, u16)> = {
            let eng = eng_arc.read().unwrap();
            parsed
                .into_iter()
                .filter_map(|e| {
                    let clean = normalize_win_path(&e.full_path);
                    if clean.is_empty() {
                        return None;
                    }
                    let (_, name) = split_parent_and_name(&clean);
                    if !filter.allows_entry(&clean, &name, e.is_dir, false) {
                        return None;
                    }
                    if eng.find_entry_id_by_path(&clean).is_some() {
                        return None;
                    }
                    let ext_id = if e.is_dir { 0 } else { eng.find_ext_id(&name) };
                    Some((clean, e.is_dir, e.size, e.mtime_sec, ext_id))
                })
                .collect()
        };
        let new_set: hashbrown::HashSet<String> = prepared
            .iter()
            .map(|(p, ..)| p.to_ascii_lowercase())
            .collect();
        let new_paths: Vec<String> = prepared.iter().map(|(p, ..)| p.clone()).collect();
        ov_arc.mutate(|ov| {
            for old_p in &prev_paths {
                if !new_set.contains(&old_p.to_ascii_lowercase()) {
                    ov.apply_remove_prepared(old_p, &[]);
                }
            }
            for (clean, is_dir, size, mtime_sec, ext_id) in prepared {
                ov.apply_upsert_prepared(&clean, is_dir, size, mtime_sec, ext_id, &[]);
            }
        });
        post_boxed_to_slot(&hwnd_slot, WM_EFU_LOADED, 0, new_paths);
    });
}

fn pick_folder_dialog(hwnd: HWND, title: &str) -> Option<PathBuf> {
    let wt = wide(title);
    let mut bi: BROWSEINFOW = unsafe { std::mem::zeroed() };
    bi.hwndOwner = hwnd;
    bi.lpszTitle = wt.as_ptr();
    bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
    unsafe {
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 4096];
        let ok = SHGetPathFromIDListW(pidl, buf.as_mut_ptr());
        CoTaskMemFree(pidl as *const _);
        if ok == 0 {
            return None;
        }
        let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let path_str = String::from_utf16_lossy(&buf[..nul]);
        if path_str.is_empty() {
            None
        } else {
            Some(PathBuf::from(path_str))
        }
    }
}

fn finish_swap_after_build(
    engine: &Arc<RwLock<HybridEngine>>,
    overlay: &Arc<SharedOverlay>,
    wal: &Arc<Mutex<IndexWal>>,
    tmp_path: &Path,
    target_path: &Path,
) -> Result<usize, String> {
    HybridEngine::hot_swap_from_tmp(engine, tmp_path, target_path).map_err(|e| e.to_string())?;
    let (sig, total) = {
        let eng = engine.read().unwrap();
        (eng.snapshot_signature(), eng.total_entries())
    };
    overlay.reset_for_base_with_sig(total, sig);
    if let Ok(mut w) = wal.lock() {
        let _ = w.reset_for_base(sig);
    }
    Ok(total)
}

fn finish_swap_after_compact(
    engine: &Arc<RwLock<HybridEngine>>,
    overlay: &Arc<SharedOverlay>,
    wal: &Arc<Mutex<IndexWal>>,
    tmp_path: &Path,
    target_path: &Path,
    snap_seq: u64,
) -> Result<(usize, bool), String> {
    HybridEngine::hot_swap_from_tmp(engine, tmp_path, target_path).map_err(|e| e.to_string())?;
    let (sig, total) = {
        let eng = engine.read().unwrap();
        (eng.snapshot_signature(), eng.total_entries())
    };
    let had_concurrent_writes = overlay.mutate(|ov| {
        let dirty = ov.mutation_seq() != snap_seq;
        ov.reset_for_base_with_sig(total, sig);
        dirty
    });
    if let Ok(mut w) = wal.lock() {
        let _ = w.reset_for_base(sig);
    }
    Ok((total, had_concurrent_writes))
}

fn save_usn_cursors_after_swap(
    target_path: &Path,
    engine: &Arc<RwLock<HybridEngine>>,
    mut pre_cursors: UsnCursorStore,
) {
    let sig = engine.read().unwrap().snapshot_signature();
    pre_cursors.base_sig = sig;
    let usn_path = UsnCursorStore::default_path_for(target_path);
    let _ = pre_cursors.save_atomic(&usn_path);
}

fn update_usn_sig_after_compact(target_path: &Path, engine: &Arc<RwLock<HybridEngine>>) {
    let usn_path = UsnCursorStore::default_path_for(target_path);
    if let Some(mut store) = UsnCursorStore::load(&usn_path) {
        store.base_sig = engine.read().unwrap().snapshot_signature();
        let _ = store.save_atomic(&usn_path);
    }
}

fn post_rebuild_outcome(
    hwnd_slot: &Arc<Mutex<isize>>,
    kind: &str,
    ok: Result<usize, String>,
    target_path: PathBuf,
    silent: bool,
    reconcile_post_swap: bool,
) {
    post_boxed_to_slot(
        hwnd_slot,
        WM_REBUILD_DONE,
        0,
        RebuildOutcome {
            kind: kind.to_string(),
            ok,
            target_path,
            silent,
            reconcile_post_swap,
        },
    );
}

fn show_modeless_notice(st: &GuiState, key: &str, title: &str, msg: &str) {
    dialogs::show_info_window(
        st.hwnd_main,
        key,
        title,
        msg,
        st.dark,
        st.i18n.t("dlg.btn.ok"),
    );
}

const REBUILD_STAGE_IDLE: u8 = 0;
const REBUILD_STAGE_UAC: u8 = 1;
const REBUILD_STAGE_NTFS: u8 = 2;
const REBUILD_STAGE_BUILD: u8 = 3;
const REBUILD_STAGE_SCAN: u8 = 4;
const REBUILD_STAGE_COMPACT: u8 = 5;
const WAIT_TIMEOUT_MS: u32 = 0x0000_0102;

fn fmt_commas_u64(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

fn set_rebuild_progress_timer(hwnd: HWND, active: bool) {
    if !hwnd.is_null() {
        unsafe {
            SetTimer(hwnd, TIMER_SYNC_PROGRESS, if active { 250 } else { 1500 }, None);
        }
    }
}

fn write_rebuild_progress_file(path: &Path, stage: u8, count: u64) {
    let _ = std::fs::write(path, format!("{stage}|{count}\n"));
}

fn parse_rebuild_progress_text(text: &str) -> Option<(u8, u64)> {
    let line = text.lines().next()?.trim();
    let (s, c) = line.split_once('|')?;
    let stage = s.trim().parse::<u8>().ok()?;
    let count = c.trim().parse::<u64>().ok()?;
    Some((stage, count))
}

fn format_rebuild_status_text(i18n: &I18n, stage: u8, count: u64, elapsed_sec: f64) -> String {
    let count_s = fmt_commas_u64(count);
    let sec_s = format!("{:.1}", elapsed_sec.max(0.0));
    match stage {
        REBUILD_STAGE_UAC => i18n.t("status.rebuild.uac").to_string(),
        REBUILD_STAGE_NTFS => {
            i18n.tf("status.rebuild.ntfs", &[("count", &count_s), ("sec", &sec_s)])
        }
        REBUILD_STAGE_BUILD => {
            i18n.tf("status.rebuild.build", &[("count", &count_s), ("sec", &sec_s)])
        }
        REBUILD_STAGE_COMPACT => i18n.tf("status.rebuild.compact", &[("sec", &sec_s)]),
        _ => i18n.tf("status.rebuild.scan", &[("count", &count_s), ("sec", &sec_s)]),
    }
}

fn parse_watched_ntfs_drives(drives_spec: &str) -> (Vec<char>, Vec<PathBuf>) {
    let mut ntfs_drives: Vec<char> = Vec::new();
    let mut non_ntfs_roots: Vec<PathBuf> = Vec::new();
    let volumes = list_local_volumes();
    if drives_spec.trim().is_empty() || drives_spec.trim().eq_ignore_ascii_case("auto") {
        for v in volumes {
            if v.is_fixed {
                if v.is_ntfs {
                    ntfs_drives.push(v.drive);
                } else {
                    non_ntfs_roots.push(v.root_path);
                }
            }
        }
    } else {
        for tok in drives_spec.split([',', ';', '|']) {
            if let Some(ch) = tok.trim().chars().next() {
                if ch.is_ascii_alphabetic() {
                    let up = ch.to_ascii_uppercase();
                    if let Some(vol) = volumes.iter().find(|v| v.drive.eq_ignore_ascii_case(&up)) {
                        if vol.is_ntfs {
                            if !ntfs_drives.contains(&up) {
                                ntfs_drives.push(up);
                            }
                        } else {
                            non_ntfs_roots.push(vol.root_path.clone());
                        }
                    } else if !ntfs_drives.contains(&up) {
                        ntfs_drives.push(up);
                    }
                }
            }
        }
    }
    (ntfs_drives, non_ntfs_roots)
}

fn enumerate_ntfs_and_extra_entries(
    drives_spec: &str,
    custom_folders: &[String],
    filter: &CompiledExclude,
    counter: Option<&AtomicU64>,
) -> Result<(Vec<lighthing_core::RawInputEntry>, UsnCursorStore), String> {
    let (drive_letters, non_ntfs_roots) = parse_watched_ntfs_drives(drives_spec);
    if drive_letters.is_empty() && non_ntfs_roots.is_empty() && custom_folders.is_empty() {
        return Err(String::from("No local NTFS drives available."));
    }

    let now_sec = now_unix_sec();
    let per_drive: Vec<Result<(Vec<lighthing_core::RawInputEntry>, UsnVolumeCursor), String>> =
        std::thread::scope(|s| {
            let handles: Vec<_> = drive_letters
                .iter()
                .map(|&ch| {
                    s.spawn(move || {
                        let en = NtfsVolumeEnumerator::new(ch);
                        let (list, jstate) = en
                            .enumerate_with_filter(filter, counter)
                            .map_err(|e| format!("{ch}: {e}"))?;
                        let cursor = UsnVolumeCursor {
                            drive: ch.to_ascii_uppercase(),
                            journal_id: jstate.journal_id,
                            next_usn: jstate.next_usn,
                            saved_unix_sec: now_sec,
                        };
                        Ok((list, cursor))
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| Err(String::from("NTFS enumerator thread panicked")))
                })
                .collect()
        });

    let mut all_entries = Vec::new();
    let mut pre_cursors = UsnCursorStore::default();
    for res in per_drive {
        let (mut list, cursor) = res?;
        pre_cursors.cursors.insert(cursor.drive, cursor);
        all_entries.append(&mut list);
    }

    let mut extra_dirs = non_ntfs_roots;
    for f in custom_folders {
        let t = f.trim();
        if t.is_empty() {
            continue;
        }
        let covered = drive_letters.iter().any(|&ch| {
            let bytes = t.as_bytes();
            bytes.len() >= 3
                && bytes[0].to_ascii_uppercase() == ch as u8
                && bytes[1] == b':'
                && (bytes[2] == b'\\' || bytes[2] == b'/')
        });
        if !covered {
            let p = PathBuf::from(t);
            if p.is_dir() {
                extra_dirs.push(p);
            }
        }
    }
    if !extra_dirs.is_empty() {
        if let Ok(mut extra) =
            WalkdirSource::enumerate_roots_with_filter(&extra_dirs, filter, counter, None)
        {
            all_entries.append(&mut extra);
        }
    }
    Ok((all_entries, pre_cursors))
}

fn run_headless_ntfs_index_builder(
    out_path: &Path,
    config_ini: Option<&Path>,
    progress_file: Option<&Path>,
    usn_out: Option<&Path>,
) -> Result<usize, String> {
    if !is_ntfs_admin_available() {
        return Err(String::from("Administrator privileges required for NTFS MFT scan."));
    }
    if let Some(parent) = out_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let cfg = config_ini
        .filter(|p| p.is_file())
        .map(AppConfig::load_from)
        .unwrap_or_else(AppConfig::load);
    let filter = CompiledExclude::from_config(&cfg.exclude);

    let progress = Arc::new(AtomicU64::new(0));
    let stage = Arc::new(AtomicU8::new(REBUILD_STAGE_NTFS));
    let stop_hb = Arc::new(AtomicBool::new(false));
    let hb_handle = progress_file.map(|pf| {
        let pf = pf.to_path_buf();
        let prog_bg = Arc::clone(&progress);
        let stage_bg = Arc::clone(&stage);
        let stop_bg = Arc::clone(&stop_hb);
        write_rebuild_progress_file(&pf, REBUILD_STAGE_NTFS, 0);
        thread::spawn(move || {
            while !stop_bg.load(Ordering::Acquire) {
                std::thread::sleep(std::time::Duration::from_millis(120));
                write_rebuild_progress_file(
                    &pf,
                    stage_bg.load(Ordering::Acquire),
                    prog_bg.load(Ordering::Relaxed),
                );
            }
        })
    });

    let res = (|| -> Result<usize, String> {
        let (all_entries, pre_cursors) = enumerate_ntfs_and_extra_entries(
            &cfg.watched_drives,
            &cfg.custom_folders,
            &filter,
            Some(&progress),
        )?;
        let count = all_entries.len();
        progress.store(count as u64, Ordering::Relaxed);
        stage.store(REBUILD_STAGE_BUILD, Ordering::Release);
        if let Some(pf) = progress_file {
            write_rebuild_progress_file(pf, REBUILD_STAGE_BUILD, count as u64);
        }
        let summary = IndexBuilder::build(all_entries, out_path).map_err(|e| e.to_string())?;
        if let Some(up) = usn_out {
            let mut cursors = pre_cursors;
            cursors.mark_all_cursors_audited(now_unix_sec());
            let _ = cursors.save_atomic(up);
        }
        Ok(summary.total_entries)
    })();

    stop_hb.store(true, Ordering::Release);
    if let Some(h) = hb_handle {
        let _ = h.join();
    }
    if let Some(pf) = progress_file {
        if let Ok(total) = res {
            write_rebuild_progress_file(pf, REBUILD_STAGE_BUILD, total as u64);
        }
    }
    res
}

fn start_compact_job(st: &mut GuiState) {
    start_compact_job_ex(st, false);
}

fn start_compact_job_ex(st: &mut GuiState, silent: bool) {
    if st.rebuild_busy.swap(true, Ordering::SeqCst) {
        if !silent {
            show_modeless_notice(
                st,
                "rebuild_busy",
                st.i18n.t("dlg.rebuild.confirm_title"),
                st.i18n.t("dlg.rebuild.busy"),
            );
        }
        return;
    }
    st.rebuild_scanned.store(0, Ordering::Relaxed);
    st.rebuild_stage
        .store(REBUILD_STAGE_COMPACT, Ordering::Release);
    st.rebuild_started = Some(std::time::Instant::now());
    set_rebuild_progress_timer(st.hwnd_main, true);
    if let Some(live) = &st.live_sync {
        live.set_busy_phase(Some(SyncPhase::Compacting));
    }
    update_status_bar(st);

    let roots = resolve_watch_roots(&st.cfg);
    let engine = Arc::clone(&st.engine);
    let overlay = Arc::clone(&st.overlay);
    let wal = Arc::clone(&st.wal);
    let target_path = st.index_path.clone();
    let busy = Arc::clone(&st.rebuild_busy);
    let hwnd_slot = Arc::clone(&st.hwnd_slot);
    let perf = Arc::clone(&st.perf);
    let trigger = if silent { "idle_auto" } else { "manual" };
    let kind = st.i18n.t("menu.index.compact").replace('&', "");

    thread::spawn(move || {
        let _busy_guard = BusyFlagGuard(busy);
        if silent {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
        }
        let t0 = std::time::Instant::now();
        let usn_path = UsnCursorStore::default_path_for(&target_path);
        let pre_compact_cursors = {
            let mut store = UsnCursorStore::capture_current_for_roots(&roots, 0);
            if let Some(prev) = UsnCursorStore::load(&usn_path) {
                store.audited_unix_sec = prev.audited_unix_sec;
            }
            store
        };
        let ov_snap = overlay.snapshot();
        let snap_seq = ov_snap.mutation_seq();
        let d_add = ov_snap.live_added_count();
        let d_del = ov_snap.deleted_count();
        let wal_bytes = wal.lock().map(|w| w.file_bytes()).unwrap_or(0);
        let res = (|| -> Result<(usize, bool), String> {
            let tmp = target_path.with_extension("lthg.tmp");
            {
                let eng = engine.read().unwrap();
                eng.compact_with_overlay(Some(&*ov_snap), &tmp)
                    .map_err(|e| e.to_string())?;
            }
            let (n, had_concurrent_writes) =
                finish_swap_after_compact(&engine, &overlay, &wal, &tmp, &target_path, snap_seq)?;
            if had_concurrent_writes {
                save_usn_cursors_after_swap(&target_path, &engine, pre_compact_cursors);
            } else {
                update_usn_sig_after_compact(&target_path, &engine);
            }
            trim_process_heap_thorough();
            Ok((n, had_concurrent_writes))
        })();
        let (res_count, reconcile_post_swap) = match res {
            Ok((n, dirty)) => (Ok(n), dirty),
            Err(e) => (Err(e), false),
        };
        perf.log_compact(
            trigger,
            d_add,
            d_del,
            wal_bytes,
            t0.elapsed().as_secs_f64() * 1000.0,
            res_count.as_ref().copied().unwrap_or(0),
            res_count.is_ok(),
        );
        drop(_busy_guard);
        post_rebuild_outcome(&hwnd_slot, &kind, res_count, target_path, silent, reconcile_post_swap);
    });
}

fn maybe_start_idle_compaction(st: &mut GuiState) {
    if st.smoke_test || st.rebuild_busy.load(Ordering::SeqCst) {
        return;
    }
    let hidden_or_min = unsafe { IsWindowVisible(st.hwnd_main) == 0 || IsIconic(st.hwnd_main) != 0 };
    if st.window_active && !hidden_or_min {
        st.inactive_since = None;
        return;
    }
    let since = *st.inactive_since.get_or_insert_with(std::time::Instant::now);
    let idle_secs = st.cfg.sync_throttle.idle_compact_secs.max(15) as u64;
    if since.elapsed().as_secs() < idle_secs {
        return;
    }
    if st
        .last_auto_compact
        .is_some_and(|t| t.elapsed().as_secs() < 1800)
    {
        return;
    }
    if st.priority_gate.is_search_prioritized(10_000) {
        return;
    }
    if let Some(live) = &st.live_sync {
        let s = live.snapshot();
        if !matches!(s.phase, SyncPhase::Live | SyncPhase::Throttled)
            || s.pending_struct > 256
            || s.ops_per_sec > 50
        {
            return;
        }
    }
    let ov_snap = st.overlay.snapshot();
    let delta_ops = ov_snap.live_added_count() + ov_snap.deleted_count();
    let wal_bytes = st.wal.lock().map(|w| w.file_bytes()).unwrap_or(0);
    let base_total = st.engine.read().map(|e| e.total_entries()).unwrap_or(0);
    let ratio_pct = if base_total > 0 {
        (delta_ops * 100) / base_total
    } else {
        0
    };
    let should_compact = delta_ops >= 15_000
        || wal_bytes >= 8 * 1024 * 1024
        || (delta_ops >= 2048 && ratio_pct >= 5);
    if !should_compact {
        return;
    }
    st.last_auto_compact = Some(std::time::Instant::now());
    start_compact_job_ex(st, true);
}

fn start_scan_rebuild_job(st: &GuiState) {
    dialogs::open_scan_rebuild_confirm(st.hwnd_main, st.dark, &st.i18n);
}

fn launch_confirmed_scan_rebuild_job(st: &mut GuiState) {
    launch_confirmed_scan_rebuild_job_ex(st, false);
}

fn launch_confirmed_scan_rebuild_job_ex(st: &mut GuiState, silent: bool) {
    if st.rebuild_busy.swap(true, Ordering::SeqCst) {
        if !silent {
            show_modeless_notice(
                st,
                "rebuild_busy",
                st.i18n.t("dlg.rebuild.confirm_title"),
                st.i18n.t("dlg.rebuild.busy"),
            );
        }
        return;
    }
    st.rebuild_scanned.store(0, Ordering::Relaxed);
    st.rebuild_stage.store(REBUILD_STAGE_SCAN, Ordering::Release);
    st.rebuild_started = Some(std::time::Instant::now());
    set_rebuild_progress_timer(st.hwnd_main, true);
    if let Some(live) = &st.live_sync {
        live.set_busy_phase(Some(SyncPhase::Rebuilding));
    }
    update_status_bar(st);

    let roots = resolve_watch_roots(&st.cfg);
    let filter = CompiledExclude::from_config(&st.cfg.exclude);
    let engine = Arc::clone(&st.engine);
    let overlay = Arc::clone(&st.overlay);
    let wal = Arc::clone(&st.wal);
    let target_path = resolve_configured_index_path(&st.cfg).unwrap_or_else(|| st.index_path.clone());
    if let Some(parent) = target_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let busy = Arc::clone(&st.rebuild_busy);
    let scanned = Arc::clone(&st.rebuild_scanned);
    let stage = Arc::clone(&st.rebuild_stage);
    let hwnd_slot = Arc::clone(&st.hwnd_slot);
    let kind = st.i18n.t("menu.index.rebuild_scan").replace('&', "");

    thread::spawn(move || {
        let _busy_guard = BusyFlagGuard(busy);
        let res = (|| -> Result<usize, String> {
            let pre_cursors = UsnCursorStore::capture_current_for_roots(&roots, 0);
            let entries = WalkdirSource::enumerate_roots_with_filter(
                &roots,
                &filter,
                Some(&scanned),
                None,
            )
            .map_err(|e| e.to_string())?;
            scanned.store(entries.len() as u64, Ordering::Relaxed);
            stage.store(REBUILD_STAGE_BUILD, Ordering::Release);
            let tmp = target_path.with_extension("lthg.tmp");
            IndexBuilder::build(entries, &tmp).map_err(|e| e.to_string())?;
            let n = finish_swap_after_build(&engine, &overlay, &wal, &tmp, &target_path)?;
            save_usn_cursors_after_swap(&target_path, &engine, pre_cursors);
            trim_process_heap_thorough();
            Ok(n)
        })();
        drop(_busy_guard);
        post_rebuild_outcome(&hwnd_slot, &kind, res, target_path, silent, true);
    });
}

fn start_ntfs_rebuild_job(st: &mut GuiState) {
    start_ntfs_rebuild_job_ex(st, false, false);
}

fn start_ntfs_rebuild_job_ex(st: &mut GuiState, silent: bool, fallback_to_walkdir: bool) {
    if st.rebuild_busy.swap(true, Ordering::SeqCst) {
        if !silent {
            show_modeless_notice(
                st,
                "rebuild_busy",
                st.i18n.t("dlg.rebuild.confirm_title"),
                st.i18n.t("dlg.rebuild.busy"),
            );
        }
        return;
    }
    st.rebuild_scanned.store(0, Ordering::Relaxed);
    let init_stage = if is_ntfs_admin_available() {
        REBUILD_STAGE_NTFS
    } else {
        REBUILD_STAGE_UAC
    };
    st.rebuild_stage.store(init_stage, Ordering::Release);
    st.rebuild_started = Some(std::time::Instant::now());
    set_rebuild_progress_timer(st.hwnd_main, true);
    if let Some(live) = &st.live_sync {
        live.set_busy_phase(Some(SyncPhase::Rebuilding));
    }
    update_status_bar(st);

    let drives_spec = st.cfg.watched_drives.clone();
    let custom_folders = st.cfg.custom_folders.clone();
    let exclude_cfg = st.cfg.exclude.clone();
    let roots_fallback = resolve_watch_roots(&st.cfg);
    let filter = CompiledExclude::from_config(&exclude_cfg);
    let engine = Arc::clone(&st.engine);
    let overlay = Arc::clone(&st.overlay);
    let wal = Arc::clone(&st.wal);
    let target_path = resolve_configured_index_path(&st.cfg).unwrap_or_else(|| st.index_path.clone());
    if let Some(parent) = target_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let busy = Arc::clone(&st.rebuild_busy);
    let scanned = Arc::clone(&st.rebuild_scanned);
    let stage = Arc::clone(&st.rebuild_stage);
    let hwnd_slot = Arc::clone(&st.hwnd_slot);
    let hwnd_owner = st.hwnd_main as isize;
    let kind = st.i18n.t("menu.index.rebuild_ntfs").replace('&', "");

    thread::spawn(move || {
        let _busy_guard = BusyFlagGuard(busy);
        let res = (|| -> Result<usize, String> {
            let tmp = target_path.with_extension("lthg.tmp");
            if is_ntfs_admin_available() {
                stage.store(REBUILD_STAGE_NTFS, Ordering::Release);
                let (all_entries, mut pre_cursors) = enumerate_ntfs_and_extra_entries(
                    &drives_spec,
                    &custom_folders,
                    &filter,
                    Some(&scanned),
                )?;
                scanned.store(all_entries.len() as u64, Ordering::Relaxed);
                stage.store(REBUILD_STAGE_BUILD, Ordering::Release);
                IndexBuilder::build(all_entries, &tmp).map_err(|e| e.to_string())?;
                let n = finish_swap_after_build(&engine, &overlay, &wal, &tmp, &target_path)?;
                pre_cursors.mark_all_cursors_audited(now_unix_sec());
                save_usn_cursors_after_swap(&target_path, &engine, pre_cursors);
                trim_process_heap_thorough();
                return Ok(n);
            }

            let pid = std::process::id();
            let prog_path = std::env::temp_dir().join(format!("lighthing_ntfs_prog_{pid}.txt"));
            let usn_tmp_path = std::env::temp_dir().join(format!("lighthing_ntfs_usn_{pid}.bin"));
            let _ = std::fs::remove_file(&prog_path);
            let _ = std::fs::remove_file(&usn_tmp_path);

            let mut usn_roots: Vec<PathBuf> = Vec::new();
            let (ntfs_letters, _) = parse_watched_ntfs_drives(&drives_spec);
            for ch in ntfs_letters {
                usn_roots.push(PathBuf::from(format!("{ch}:\\")));
            }
            let pre_cursors = UsnCursorStore::capture_current_for_roots(&usn_roots, 0);

            let self_exe = std::env::current_exe()
                .unwrap_or_else(|_| PathBuf::from("lighthing-gui.exe"));
            let ini_path = AppConfig::ini_path();
            let args = format!(
                "--build-ntfs-index {} --config-ini {} --progress-file {} --usn-out {}",
                quote_win_arg(&tmp.to_string_lossy()),
                quote_win_arg(&ini_path.to_string_lossy()),
                quote_win_arg(&prog_path.to_string_lossy()),
                quote_win_arg(&usn_tmp_path.to_string_lossy()),
            );

            let elevated_res: Result<usize, String> = (|| {
                let _com_guard = ComStaGuard(unsafe {
                    CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) >= 0
                });
                let verb_w = wide("runas");
                let file_w = wide(&self_exe.to_string_lossy());
                let params_w = wide(&args);
                let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
                sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
                sei.fMask = SEE_MASK_NOCLOSEPROCESS;
                sei.hwnd = hwnd_owner as HWND;
                sei.lpVerb = verb_w.as_ptr();
                sei.lpFile = file_w.as_ptr();
                sei.lpParameters = params_w.as_ptr();
                sei.nShow = SW_HIDE;

                let launched = unsafe { ShellExecuteExW(&mut sei) != 0 };
                if !launched {
                    return Err(format!(
                        "UAC elevation cancelled or failed: {}",
                        std::io::Error::last_os_error()
                    ));
                }
                if sei.hProcess.is_null() {
                    return Err(String::from("Elevated process handle was null."));
                }
                stage.store(REBUILD_STAGE_NTFS, Ordering::Release);
                let mut exit_code = 1u32;
                unsafe {
                    while WaitForSingleObject(sei.hProcess, 150) == WAIT_TIMEOUT_MS {
                        if let Ok(txt) = std::fs::read_to_string(&prog_path) {
                            if let Some((st_code, cnt)) = parse_rebuild_progress_text(&txt) {
                                stage.store(st_code, Ordering::Release);
                                scanned.store(cnt, Ordering::Relaxed);
                            }
                        }
                    }
                    let _ = GetExitCodeProcess(sei.hProcess, &mut exit_code);
                    CloseHandle(sei.hProcess);
                }
                drop(_com_guard);
                if let Ok(txt) = std::fs::read_to_string(&prog_path) {
                    if let Some((st_code, cnt)) = parse_rebuild_progress_text(&txt) {
                        stage.store(st_code, Ordering::Release);
                        scanned.store(cnt, Ordering::Relaxed);
                    }
                }
                if exit_code != 0 || !tmp.is_file() {
                    return Err(format!("Elevated NTFS indexer exited with code {exit_code}"));
                }
                let mut final_cursors =
                    UsnCursorStore::load(&usn_tmp_path).unwrap_or(pre_cursors);
                final_cursors.mark_all_cursors_audited(now_unix_sec());
                let n = finish_swap_after_build(&engine, &overlay, &wal, &tmp, &target_path)?;
                save_usn_cursors_after_swap(&target_path, &engine, final_cursors);
                trim_process_heap_thorough();
                Ok(n)
            })();

            let _ = std::fs::remove_file(&prog_path);
            let _ = std::fs::remove_file(&usn_tmp_path);

            match elevated_res {
                Ok(n) => Ok(n),
                Err(_) if fallback_to_walkdir => {
                    scanned.store(0, Ordering::Relaxed);
                    stage.store(REBUILD_STAGE_SCAN, Ordering::Release);
                    let entries = WalkdirSource::enumerate_roots_with_filter(
                        &roots_fallback,
                        &filter,
                        Some(&scanned),
                        None,
                    )
                    .map_err(|e| e.to_string())?;
                    scanned.store(entries.len() as u64, Ordering::Relaxed);
                    stage.store(REBUILD_STAGE_BUILD, Ordering::Release);
                    IndexBuilder::build(entries, &tmp).map_err(|e| e.to_string())?;
                    let n = finish_swap_after_build(&engine, &overlay, &wal, &tmp, &target_path)?;
                    let walk_cursors = UsnCursorStore::capture_current_for_roots(&roots_fallback, 0);
                    save_usn_cursors_after_swap(&target_path, &engine, walk_cursors);
                    trim_process_heap_thorough();
                    Ok(n)
                }
                Err(e) => Err(e),
            }
        })();
        drop(_busy_guard);
        post_rebuild_outcome(&hwnd_slot, &kind, res, target_path, silent, true);
    });
}

fn start_initial_auto_scan(st: &mut GuiState) {
    start_ntfs_rebuild_job_ex(st, true, true);
}

fn bootstrap_empty_index_at(preferred: Option<PathBuf>) -> std::io::Result<PathBuf> {
    let fallback = lighthing_core::default_index_path();
    let target = preferred.as_ref().unwrap_or(&fallback);
    match IndexBuilder::build_atomic(Vec::new(), target, None) {
        Ok(_) => Ok(target.clone()),
        Err(err) => {
            if preferred.is_some() && target != &fallback {
                IndexBuilder::build_atomic(Vec::new(), &fallback, None)?;
                Ok(fallback)
            } else {
                Err(err)
            }
        }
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
        Some(0) if is_dir => String::new(),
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
    static TZ_OFF: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    let tz = *TZ_OFF.get_or_init(|| local_utc_offset_sec() as i64);
    let local = sec as i64 + tz;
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

fn composed_query_parts(st: &GuiState) -> (String, String) {
    let raw = get_edit_text(st.hwnd_edit);
    let prefix = FILTERS.get(st.filter_idx).map_or("", |f| f.1);
    let full = if prefix.is_empty() {
        raw.clone()
    } else if raw.trim().is_empty() {
        prefix.to_string()
    } else if !st.regex && raw.contains('|') {
        format!("{prefix} ({raw})")
    } else {
        format!("{prefix} {raw}")
    };
    (raw, full)
}

const APP_VERSION: &str = env!("LIGHTHING_APP_VERSION");
const APP_GIT_SHA: &str = env!("LIGHTHING_GIT_SHA");

fn app_brand_title() -> String {
    format!("Lighthing v{APP_VERSION} ({APP_GIT_SHA})")
}

fn update_window_title(st: &GuiState) {
    let raw = get_edit_text(st.hwnd_edit);
    let q = raw.trim();
    let filter_name = st.i18n.filter_name(st.filter_idx);
    let mut brand = app_brand_title();
    if config::is_process_elevated() {
        let adm = if st.i18n.lang_code().starts_with("zh") {
            "管理员"
        } else {
            "Administrator"
        };
        brand.push_str(&format!(" [{adm}]"));
    }
    if let Some(ref upd) = st.available_update {
        let banner = st.i18n.tf("upd.title.banner", &[("tag", &upd.tag_name)]);
        brand.push_str(&format!("  •  {banner}"));
    }
    let title = if q.is_empty() && st.filter_idx == 0 {
        brand
    } else if q.is_empty() {
        format!("{filter_name} - {brand}")
    } else if st.filter_idx == 0 {
        format!("{q} - {brand}")
    } else {
        format!("{q} - {filter_name} - {brand}")
    };
    unsafe {
        SetWindowTextW(st.hwnd_main, wide(&title).as_ptr());
    }
}

fn trigger_query(st: &mut GuiState) {
    trigger_query_ex(st, false, false);
}

fn trigger_mode_switch(st: &mut GuiState) {
    if st.snap.is_refining {
        trigger_query(st);
        return;
    }
    let gen = st.req_gen.fetch_add(1, Ordering::SeqCst) + 1;
    st.current_gen = gen;
    sync_menu_checks(st);
    let _ = st.req_tx.send(QueryReq {
        gen,
        mode: st.mode,
        opts: st.active_opts.clone(),
        is_live_refresh: false,
        force_live_update: false,
        mode_switch_only: true,
        reclaim_only: false,
        trim_ws: false,
        want_best_run: false,
        boost_history: false,
    });
}

fn request_bg_heap_reclaim(st: &GuiState, trim_ws: bool) {
    let _ = st.req_tx.send(QueryReq {
        gen: 0,
        mode: st.mode,
        opts: SearchOptions::default(),
        is_live_refresh: false,
        force_live_update: false,
        mode_switch_only: false,
        reclaim_only: true,
        trim_ws,
        want_best_run: false,
        boost_history: false,
    });
}

#[inline]
fn should_defer_rebuild_refresh(window_visible: bool, minimized: bool) -> bool {
    !window_visible || minimized
}

#[inline]
fn should_defer_auto_live_refresh(
    visible: bool,
    minimized: bool,
    context_menu_open: bool,
    has_selection: bool,
    scrolled_away_from_top: bool,
) -> bool {
    !visible || minimized || context_menu_open || has_selection || scrolled_away_from_top
}

#[inline]
fn should_drop_inflight_live_update(
    stage: LPARAM,
    force_live_update: bool,
    has_selection: bool,
    scrolled_away_from_top: bool,
) -> bool {
    stage == STAGE_LIVE_UPDATE && !force_live_update && (has_selection || scrolled_away_from_top)
}

#[inline]
fn is_user_query_busy_for_live_refresh(st: &GuiState) -> bool {
    st.debounce_pending
        || st.pending_select_on_done
        || st.snap.gen != st.current_gen
        || st.snap.is_refining
        || (st.filter_idx == FILTER_APP_IDX && st.app_supplement_in_flight)
}

#[inline]
fn wheel_delta_to_scroll_lines(delta: i16) -> i32 {
    if delta == 0 {
        0
    } else if delta > 0 {
        -((delta as i32 * 3) / 120).max(1)
    } else {
        ((-delta as i32 * 3) / 120).max(1)
    }
}

fn merge_pending_scroll(
    existing: PendingScrollAfterRefresh,
    next: PendingScrollAfterRefresh,
) -> PendingScrollAfterRefresh {
    match (existing, next) {
        (PendingScrollAfterRefresh::DeltaLines(a), PendingScrollAfterRefresh::DeltaLines(b)) => {
            PendingScrollAfterRefresh::DeltaLines(a.saturating_add(b))
        }
        (_, PendingScrollAfterRefresh::AbsoluteTop(p)) => PendingScrollAfterRefresh::AbsoluteTop(p),
        (_, PendingScrollAfterRefresh::Bottom) => PendingScrollAfterRefresh::Bottom,
        (PendingScrollAfterRefresh::AbsoluteTop(p), PendingScrollAfterRefresh::DeltaLines(d)) => {
            PendingScrollAfterRefresh::AbsoluteTop((p as i64 + d as i64).max(0) as usize)
        }
        (PendingScrollAfterRefresh::Bottom, PendingScrollAfterRefresh::DeltaLines(d)) => {
            if d < 0 {
                PendingScrollAfterRefresh::DeltaLines(d)
            } else {
                PendingScrollAfterRefresh::Bottom
            }
        }
    }
}

fn apply_pending_scroll_target(
    base_anchored_top: usize,
    intent: Option<PendingScrollAfterRefresh>,
    max_top: usize,
) -> usize {
    match intent {
        None => base_anchored_top.min(max_top),
        Some(PendingScrollAfterRefresh::DeltaLines(d)) => {
            ((base_anchored_top as i64) + (d as i64)).clamp(0, max_top as i64) as usize
        }
        Some(PendingScrollAfterRefresh::AbsoluteTop(p)) => p.min(max_top),
        Some(PendingScrollAfterRefresh::Bottom) => max_top,
    }
}

fn compute_frozen_scrollbar_metrics(
    base_count: usize,
    base_top: usize,
    page: usize,
    total_delta: i64,
    above_delta: i64,
) -> (i32, i32, u32) {
    let virt_count = (base_count as i64 + total_delta).clamp(1, VIRTUAL_ID_CAP as i64);
    let n_max = (virt_count - 1).max(0) as i32;
    let n_page = page.max(1).min(virt_count as usize) as u32;
    let max_pos = (virt_count - n_page as i64).max(0);
    let n_pos = (base_top as i64 + above_delta).clamp(0, max_pos) as i32;
    (n_max, n_pos, n_page)
}

fn has_active_selection(st: &GuiState) -> bool {
    if st.cfg.view_mode == ViewMode::Thumbnails {
        !st.thumb_grid.selected_rows().is_empty()
    } else if !st.hwnd_list.is_null() {
        unsafe { SendMessageW(st.hwnd_list, LVM_GETSELECTEDCOUNT, 0, 0) > 0 }
    } else {
        false
    }
}

fn is_viewport_scrolled_from_top(st: &GuiState) -> bool {
    if st.cfg.view_mode == ViewMode::Thumbnails && !st.hwnd_thumb.is_null() {
        st.thumb_grid.scroll_y() > 0
    } else if !st.hwnd_list.is_null() {
        unsafe { SendMessageW(st.hwnd_list, LVM_GETTOPINDEX, 0, 0) > 0 }
    } else {
        false
    }
}

#[inline]
fn is_auto_live_frozen(st: &GuiState) -> bool {
    has_active_selection(st) || is_viewport_scrolled_from_top(st)
}

fn flush_deferred_sync_if_live(st: &mut GuiState, immediate: bool) {
    if !st.sync_refresh_deferred
        || st.context_menu_open
        || is_auto_live_frozen(st)
        || is_user_query_busy_for_live_refresh(st)
    {
        return;
    }
    st.sync_refresh_deferred = false;
    st.frozen_above_delta = 0;
    st.frozen_total_delta = 0;
    if immediate {
        trigger_live_refresh(st);
    } else if !st.sync_refresh_timer_armed {
        st.sync_refresh_timer_armed = true;
        unsafe {
            SetTimer(st.hwnd_main, TIMER_SYNC_REFRESH, 150, None);
        }
    }
}

fn update_frozen_scrollbar_only(st: &GuiState) {
    if st.cfg.view_mode == ViewMode::Thumbnails && !st.hwnd_thumb.is_null() {
        let mut rc: RECT = unsafe { std::mem::zeroed() };
        unsafe { GetClientRect(st.hwnd_thumb, &mut rc) };
        let dpi = window_dpi(st.hwnd_main);
        st.thumb_grid.set_frozen_scrollbar_hint(
            st.hwnd_thumb,
            st.frozen_total_delta,
            st.frozen_above_delta,
            rc.right - rc.left,
            rc.bottom - rc.top,
            dpi,
        );
    } else if !st.hwnd_list.is_null() {
        unsafe {
            let base_count = st.snap.visible_count();
            let base_top = SendMessageW(st.hwnd_list, LVM_GETTOPINDEX, 0, 0).max(0) as usize;
            let page = SendMessageW(st.hwnd_list, LVM_GETCOUNTPERPAGE, 0, 0).max(1) as usize;
            let (n_max, n_pos, n_page) = compute_frozen_scrollbar_metrics(
                base_count,
                base_top,
                page,
                st.frozen_total_delta,
                st.frozen_above_delta,
            );
            let si = SCROLLINFO {
                cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                nMin: 0,
                nMax: n_max,
                nPage: n_page,
                nPos: n_pos,
                nTrackPos: 0,
            };
            SetScrollInfo(st.hwnd_list, SB_VERT, &si, 1);
        }
    }
}

fn capture_unselected_viewport_anchor(st: &mut GuiState) -> Option<ViewportRowAnchor> {
    if st.filter_idx == FILTER_APP_IDX || st.hwnd_list.is_null() {
        return None;
    }
    let show_n = st.snap.visible_count();
    if show_n == 0 {
        return None;
    }
    let top = unsafe { SendMessageW(st.hwnd_list, LVM_GETTOPINDEX, 0, 0).max(0) as usize };
    let page = unsafe { SendMessageW(st.hwnd_list, LVM_GETCOUNTPERPAGE, 0, 0).max(1) as usize };
    let mid = top.saturating_add(page / 2).min(show_n - 1);
    let (_, path, _) = row_full_path_and_meta(st, mid)?;
    let eid = st.snap.entry_id_at(mid);
    Some(ViewportRowAnchor {
        old_rel_offset: mid.saturating_sub(top),
        item: PreservedSelItem {
            old_row: mid,
            eid,
            path,
        },
    })
}

fn trigger_scroll_triggered_refresh(st: &mut GuiState, intent: PendingScrollAfterRefresh) -> bool {
    if !st.sync_refresh_deferred
        && st.pending_scroll_after_refresh.is_none()
        && st.frozen_above_delta == 0
        && st.frozen_total_delta == 0
    {
        return false;
    }
    if let Some(prev) = st.pending_scroll_after_refresh {
        st.pending_scroll_after_refresh = Some(merge_pending_scroll(prev, intent));
        return true;
    }
    st.pending_scroll_after_refresh = Some(intent);
    if !has_active_selection(st) {
        st.frozen_viewport_anchor = capture_unselected_viewport_anchor(st);
    }
    st.sync_refresh_deferred = false;
    st.frozen_above_delta = 0;
    st.frozen_total_delta = 0;
    trigger_live_refresh_forced(st);
    true
}

fn trigger_live_refresh(st: &mut GuiState) {
    trigger_query_ex(st, true, false);
}

fn trigger_live_refresh_forced(st: &mut GuiState) {
    trigger_query_ex(st, true, true);
}

fn summarize_date_filter_label(raw_query: &str, opts: &SearchOptions) -> Option<String> {
    if opts.regex || raw_query.trim().is_empty() {
        return None;
    }
    let spans = find_date_filter_spans(raw_query, opts);
    if spans.is_empty() {
        None
    } else if spans.len() == 1 {
        Some(spans[0].label.clone())
    } else {
        Some(format!("{} +{}", spans[0].label, spans.len() - 1))
    }
}

fn trigger_query_ex(st: &mut GuiState, is_live_refresh: bool, force_live_update: bool) {
    if is_live_refresh && !force_live_update && is_auto_live_frozen(st) {
        st.sync_refresh_deferred = true;
        return;
    }
    if !is_live_refresh {
        st.debounce_pending = false;
        st.priority_gate.note_user_input();
        st.preserved_sel_paths.clear();
        st.sync_refresh_timer_armed = false;
        st.pending_scroll_after_refresh = None;
        st.frozen_viewport_anchor = None;
        st.frozen_above_delta = 0;
        st.frozen_total_delta = 0;
        unsafe {
            let _ = KillTimer(st.hwnd_main, TIMER_SYNC_REFRESH);
        }
    }
    let (raw, full_q) = composed_query_parts(st);
    if st.filter_idx == FILTER_APP_IDX {
        let gen = st.req_gen.fetch_add(1, Ordering::SeqCst) + 1;
        st.current_gen = gen;
        st.snap.gen = gen;
        st.snap.is_refining = false;
        st.best_run_hit = None;
        st.best_run_eid = None;
        if !is_live_refresh {
            st.manual_selection = false;
            st.pending_select_on_done = false;
        }
        if st.active_date_tag_label.is_some() {
            st.active_date_tag_label = None;
            layout_children(st);
        }

        let trimmed = raw.trim().to_string();
        let app_opts = apps::AppLauncherOpts::from_config(&st.cfg);
        if st.app_supplement_query != trimmed || app_opts.portable_exts.is_empty() {
            st.app_supplement_entries.clear();
            st.app_supplement_query = trimmed.clone();
        }

        let is_thumb = st.cfg.view_mode == ViewMode::Thumbnails && !st.hwnd_thumb.is_null();
        let old_vis_slice: Vec<String> = if is_live_refresh && !is_thumb {
            let top = unsafe { SendMessageW(st.hwnd_list, LVM_GETTOPINDEX, 0, 0).max(0) as usize };
            let page =
                unsafe { SendMessageW(st.hwnd_list, LVM_GETCOUNTPERPAGE, 0, 0).max(1) as usize };
            let end = top.saturating_add(page + 1).min(st.app_hits.len());
            (top..end)
                .map(|r| st.app_hits[r].entry.launch_full_path())
                .collect()
        } else {
            Vec::new()
        };
        let app_live_anchor = if is_live_refresh {
            Some(unsafe { capture_live_selection_anchor(st) })
        } else {
            st.zebra_parity_xor = 0;
            None
        };
        let t0 = std::time::Instant::now();
        let (need_scan, alias_rules) = {
            let cat = st.app_catalog.read().unwrap();
            let rh = st.run_history.lock().unwrap_or_else(|e| e.into_inner());
            let base_hits = cat.search_with_opts(&raw, Some(&*rh), st.cfg.app_sort_by_run_count);
            st.app_hits = if !st.app_supplement_entries.is_empty()
                && st.app_supplement_query == trimmed
            {
                apps::merge_supplement_hits_with_opts(
                    base_hits,
                    &st.app_supplement_entries,
                    &raw,
                    Some(&*rh),
                    st.cfg.app_sort_by_run_count,
                )
            } else {
                base_hits
            };
            (!cat.loaded && !st.smoke_test, cat.alias_rules.clone())
        };
        st.app_query_ms = t0.elapsed().as_secs_f64() * 1000.0;
        st.app_raw_query = trimmed;
        if need_scan {
            spawn_app_catalog_scan(st);
        }
        st.app_supplement_in_flight = if !st.app_raw_query.is_empty() {
            spawn_app_index_supplement(st, gen, &raw, alias_rules)
        } else {
            false
        };
        st.best_run_hit = compute_app_best_run_hit(st);

        let n = st.app_hits.len();
        st.thumb_grid.set_item_count(n, !is_live_refresh);
        unsafe {
            let _sync_guard = SuppressListSyncGuard::enter(&st.suppress_list_sync_notify);
            let old_app_count = SendMessageW(st.hwnd_list, LVM_GETITEMCOUNT, 0, 0).max(0) as usize;
            let was_clean_before = !is_thumb
                && !st.hwnd_list.is_null()
                && GetUpdateRect(st.hwnd_list, null_mut(), 0) == 0;
            let row_h = if !is_thumb && !st.hwnd_list.is_null() {
                let probe_row = app_live_anchor.as_ref().map_or(0, |a| a.old_top);
                measure_list_row_height(st.hwnd_list, st.hwnd_main, probe_row, old_app_count)
            } else {
                scale(22, window_dpi(st.hwnd_main))
            };
            let old_zebra_xor = st.zebra_parity_xor;
            if !is_thumb && !st.hwnd_list.is_null() {
                SendMessageW(st.hwnd_list, WM_SETREDRAW, 0, 0);
            }
            if !is_live_refresh || n != old_app_count {
                SendMessageW(
                    st.hwnd_list,
                    LVM_SETITEMCOUNT,
                    n,
                    if is_live_refresh {
                        (LVSICF_NOSCROLL | LVSICF_NOINVALIDATEALL) as LPARAM
                    } else {
                        0
                    },
                );
            }
            let mut app_client_repaint = LiveClientRepaint::Full;
            if n == 0 {
                clear_list_selection(st.hwnd_list);
                st.thumb_grid.clear_selection();
                st.preserved_sel_paths.clear();
                st.manual_selection = false;
                if is_live_refresh && old_app_count == 0 && was_clean_before {
                    app_client_repaint = LiveClientRepaint::None;
                }
            } else if !is_live_refresh {
                if st.cfg.clear_selection_on_search {
                    clear_list_selection(st.hwnd_list);
                    st.thumb_grid.clear_selection();
                    st.manual_selection = false;
                }
            } else {
                let explicit = std::mem::take(&mut st.preserved_sel_paths);
                if let Some(anchor) = app_live_anchor {
                    app_client_repaint = restore_app_selection_and_scroll(
                        st,
                        &anchor,
                        &explicit,
                        n,
                        row_h,
                        &old_vis_slice,
                        old_app_count,
                        was_clean_before,
                        old_zebra_xor,
                    );
                } else if !explicit.is_empty() {
                    let _ = restore_app_selection_by_paths(st, &explicit);
                }
            }
            if !is_thumb && !st.hwnd_list.is_null() {
                finish_list_redraw_suppress_paint(
                    st.hwnd_list,
                    &st.suppress_list_client_paint,
                    &app_client_repaint,
                );
            }
            if !st.hwnd_thumb.is_null() && is_thumb {
                InvalidateRect(st.hwnd_thumb, null(), 0);
            }
        }
        if !is_live_refresh {
            update_window_title(st);
            sync_menu_checks(st);
            st.sync_topmost();
        }
        update_status_bar(st);
        schedule_preview_debounce(st, false);
        return;
    }
    st.app_hits.clear();
    st.app_raw_query.clear();
    st.app_supplement_query.clear();
    st.app_supplement_entries.clear();
    st.app_supplement_in_flight = false;
    let natural_date_kw = if st.smoke_test {
        true
    } else {
        st.cfg.natural_date_keywords
    };
    st.matcher = HighlightMatcher::from_query(
        &raw,
        st.match_case,
        st.whole_mode,
        st.match_path,
        st.regex,
        st.pinyin,
        natural_date_kw,
    );
    let hide_empty = !st.smoke_test && st.cfg.hide_results_when_empty && full_q.trim().is_empty();
    let opts = SearchOptions {
        query: full_q,
        limit: VIRTUAL_ID_CAP,
        offset: 0,
        sort: st.sort,
        ascending: st.ascending,
        folders_first: if st.smoke_test { false } else { st.cfg.folders_first },
        future_mtime_mode: if st.smoke_test {
            FutureMtimeMode::Normal
        } else {
            st.cfg.future_mtime_sort
        },
        now_unix_sec: None,
        tz_offset_sec: None,
        match_case: st.match_case,
        whole_word: st.whole_mode == WholeMatchMode::Word,
        whole_name: st.whole_mode == WholeMatchMode::FullName,
        match_path: st.match_path,
        regex: st.regex,
        pinyin: st.pinyin,
        match_whole_filename_wildcards: if st.smoke_test {
            true
        } else {
            st.cfg.match_whole_filename_wildcards
        },
        allow_literal_operators: if st.smoke_test {
            false
        } else {
            st.cfg.allow_literal_operators
        },
        replace_forward_slashes: if st.smoke_test {
            true
        } else {
            st.cfg.replace_forward_slashes
        },
        natural_date_keywords: natural_date_kw,
        or_precedence: if st.smoke_test {
            false
        } else {
            st.cfg.operator_or_precedence
        },
        compute_total_size: false,
    };
    let date_tag = summarize_date_filter_label(&raw, &opts);
    if date_tag != st.active_date_tag_label {
        st.active_date_tag_label = date_tag;
        layout_children(st);
    }
    st.active_opts = opts.clone();
    if hide_empty {
        let gen = st.req_gen.fetch_add(1, Ordering::SeqCst) + 1;
        st.current_gen = gen;
        st.snap.gen = gen;
        st.snap.set_result(
            VirtualSearchResult {
                backing: VirtualBacking::HitIds(Vec::new()),
                total_hits: 0,
                elapsed_ms: 0.0,
                blocks_scanned: 0,
                blocks_total: 0,
                ssd_bytes_read: 0,
            },
            &[],
            0,
        );
        st.snap.is_refining = false;
        st.best_run_hit = None;
        st.best_run_eid = None;
        st.pending_select_on_done = false;
        st.manual_selection = false;
        unsafe {
            SendMessageW(st.hwnd_list, LVM_SETITEMCOUNT, 0, 0);
            InvalidateRect(st.hwnd_list, null(), 0);
        }
        if !is_live_refresh {
            update_window_title(st);
            sync_menu_checks(st);
            st.sync_topmost();
        }
        update_status_bar(st);
        return;
    }
    let want_best_run =
        !st.smoke_test && st.cfg.run_count_enter_top && st.cfg.enable_run_history && !raw.trim().is_empty();
    let boost_history =
        !st.smoke_test && st.cfg.enable_run_history && st.cfg.sort_boost_run_history && st.sort == SortKey::Name;
    if !is_live_refresh && !want_best_run {
        st.best_run_hit = None;
        st.best_run_eid = None;
    }

    let gen = st.req_gen.fetch_add(1, Ordering::SeqCst) + 1;
    st.current_gen = gen;
    if !is_live_refresh {
        update_window_title(st);
        sync_menu_checks(st);
        st.sync_topmost();
    }
    let _ = st.req_tx.send(QueryReq {
        gen,
        mode: st.mode,
        opts,
        is_live_refresh,
        force_live_update,
        mode_switch_only: false,
        reclaim_only: false,
        trim_ws: false,
        want_best_run,
        boost_history,
    });
}

fn app_changes_may_affect_supplement(
    app_raw_query: &str,
    exts: &[String],
    exclude_kbuild_cmd: bool,
    changes: &[ChangedItem],
    overflow: bool,
) -> bool {
    if app_raw_query.trim().chars().count() < 2 || exts.is_empty() {
        return false;
    }
    if overflow {
        return true;
    }
    changes.iter().any(|c| {
        if c.is_remove && c.is_dir {
            return true;
        }
        if c.is_dir {
            return false;
        }
        let p = std::path::Path::new(&c.full_path);
        let ext_ok = p.extension().is_some_and(|e| {
            let low = e.to_string_lossy().to_ascii_lowercase();
            exts.iter().any(|allowed| allowed == &low)
        });
        ext_ok
            && !(exclude_kbuild_cmd
                && p.file_name()
                    .is_some_and(|n| apps::is_kbuild_cmd_artifact(&n.to_string_lossy())))
    })
}

fn count_matching_file_changes(
    opts: &SearchOptions,
    changes: &[ChangedItem],
    stop_at_first: bool,
) -> (i64, i64) {
    if changes.is_empty() {
        return (0, 0);
    }
    let mut added_or_mod = 0i64;
    let mut removed = 0i64;
    if opts.query.trim().is_empty() {
        if stop_at_first {
            return (1, 0);
        }
        for c in changes {
            if c.is_remove {
                removed += 1;
            } else {
                added_or_mod += 1;
            }
        }
        return (added_or_mod, removed);
    }
    let matcher = CompiledPathMatcher::from_opts(opts);
    let has_meta_filter = matcher.has_meta_filter();
    for c in changes {
        let matched = if c.is_remove {
            // Removing a directory cascades to its descendants whose paths may match the active query.
            c.is_dir
                || has_meta_filter
                || matcher.matches(&c.full_path, true, None, 0)
                || matcher.matches(&c.full_path, false, None, 0)
        } else {
            matcher.matches(&c.full_path, c.is_dir, c.size, c.mtime_sec)
        };
        if matched {
            if c.is_remove {
                removed += 1;
            } else {
                added_or_mod += 1;
            }
            if stop_at_first {
                return (added_or_mod, removed);
            }
        }
    }
    (added_or_mod, removed)
}

fn count_matching_live_changes(
    st: &GuiState,
    changes: &[ChangedItem],
    overflow: bool,
) -> (i64, i64) {
    if st.filter_idx == FILTER_APP_IDX {
        return if overflow || changes_affect_active_query(st, changes, overflow) {
            (1, 0)
        } else {
            (0, 0)
        };
    }
    if overflow {
        let ov_snap = st.overlay.snapshot();
        let d_add = ov_snap.live_added_count() as i64 - st.snap.last_ov_added as i64;
        let d_del = ov_snap.deleted_count() as i64 - st.snap.last_ov_deleted as i64;
        if d_add == 0 && d_del == 0 {
            return (1, 0);
        }
        return (d_add.max(0), d_del.max(0));
    }
    count_matching_file_changes(&st.active_opts, changes, false)
}

fn changes_affect_active_query(
    st: &GuiState,
    changes: &[ChangedItem],
    overflow: bool,
) -> bool {
    if st.filter_idx == FILTER_APP_IDX {
        let exts = config::parse_app_portable_exts(&st.cfg.app_portable_exts);
        return app_changes_may_affect_supplement(
            &st.app_raw_query,
            &exts,
            st.cfg.app_exclude_kbuild_cmd,
            changes,
            overflow,
        );
    }
    if overflow {
        return true;
    }
    let (a, r) = count_matching_file_changes(&st.active_opts, changes, true);
    a > 0 || r > 0
}

fn selected_rows(hwnd_list: HWND) -> Vec<usize> {
    let expected = unsafe { SendMessageW(hwnd_list, LVM_GETSELECTEDCOUNT, 0, 0) };
    if expected <= 0 {
        return Vec::new();
    }
    let limit = expected as usize;
    let mut rows = Vec::with_capacity(limit.min(1024));
    let mut pos: isize = -1;
    while rows.len() < limit {
        pos = unsafe { SendMessageW(hwnd_list, LVM_GETNEXTITEM, pos as usize, LVNI_SELECTED as LPARAM) };
        if pos < 0 {
            break;
        }
        rows.push(pos as usize);
    }
    rows
}

fn row_full_path_and_meta(st: &mut GuiState, row: usize) -> Option<(String, String, bool)> {
    if st.filter_idx == FILTER_APP_IDX {
        let h = st.app_hits.get(row)?;
        return Some((h.entry.display_name.clone(), h.entry.launch_full_path(), false));
    }
    let h = st.snap.get_row(row)?;
    let full = if h.path.is_empty() {
        h.name.clone()
    } else if h.path.ends_with('\\') {
        format!("{}{}", h.path, h.name)
    } else {
        format!("{}\\{}", h.path, h.name)
    };
    Some((h.name.clone(), full, h.is_dir))
}

fn active_selected_rows(st: &GuiState) -> Vec<usize> {
    if st.cfg.view_mode == ViewMode::Thumbnails {
        st.thumb_grid.selected_rows()
    } else {
        selected_rows(st.hwnd_list)
    }
}

fn push_undo_entry(st: &mut GuiState, entry: UndoEntry) {
    if entry.pairs.is_empty() {
        return;
    }
    while st.undo_stack.len() >= 20 {
        st.undo_stack.remove(0);
    }
    st.undo_stack.push(entry);
    sync_menu_checks(st);
}

fn apply_window_opacity(hwnd: HWND, opacity: u8) {
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let pct = opacity.clamp(30, 100);
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
        if pct >= 100 {
            if (ex & (WS_EX_LAYERED as i32)) != 0 {
                SetWindowLongW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_LAYERED as i32));
            }
        } else {
            if (ex & (WS_EX_LAYERED as i32)) == 0 {
                SetWindowLongW(hwnd, GWL_EXSTYLE, ex | (WS_EX_LAYERED as i32));
            }
            let alpha = ((pct as u32 * 255) / 100).clamp(64, 255) as u8;
            SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA);
        }
    }
}

fn col_unscaled_width(px: i32, dpi: u32) -> i32 {
    if dpi == 0 {
        px
    } else {
        ((px as i64 * 96 + (dpi as i64 / 2)) / dpi as i64).clamp(20, 2000) as i32
    }
}

fn capture_column_layout(st: &mut GuiState) {
    if st.hwnd_list.is_null() {
        return;
    }
    let dpi = window_dpi(st.hwnd_main);
    unsafe {
        for i in 0..10usize {
            let w = SendMessageW(st.hwnd_list, LVM_GETCOLUMNWIDTH, i, 0) as i32;
            if st.cfg.col_visible[i] && w > 0 {
                st.cfg.col_widths[i] = col_unscaled_width(w, dpi);
            }
        }
        let mut order = [0i32; 10];
        if SendMessageW(
            st.hwnd_list,
            LVM_GETCOLUMNORDERARRAY,
            order.len(),
            order.as_mut_ptr() as LPARAM,
        ) != 0
            && is_valid_col_order(&order)
        {
            st.cfg.col_order = order;
        }
    }
}

fn apply_column_layout_to_listview(st: &GuiState) {
    if st.hwnd_list.is_null() {
        return;
    }
    let dpi = window_dpi(st.hwnd_main);
    unsafe {
        for i in 0..10usize {
            let visible = if i == 1 {
                st.cfg.show_quick_select_col && st.cfg.col_visible[1]
            } else {
                st.cfg.col_visible[i]
            };
            let w = if visible {
                scale(st.cfg.col_widths[i].clamp(20, 2000), dpi)
            } else {
                0
            };
            SendMessageW(st.hwnd_list, LVM_SETCOLUMNWIDTH, i, w as LPARAM);
        }
        let order = if is_valid_col_order(&st.cfg.col_order) {
            st.cfg.col_order
        } else {
            DEFAULT_COL_ORDER
        };
        SendMessageW(
            st.hwnd_list,
            LVM_SETCOLUMNORDERARRAY,
            order.len(),
            order.as_ptr() as LPARAM,
        );
    }
}

fn reconcile_transfer_pairs_into_overlay(
    pairs: &[(String, String, bool)],
    remove_old: bool,
    engine: &Arc<RwLock<HybridEngine>>,
    overlay: &Arc<SharedOverlay>,
    wal: &Arc<Mutex<IndexWal>>,
) -> Arc<DeltaSnapshot> {
    struct Prepared {
        old_path: String,
        new_path: String,
        is_dir: bool,
        size: Option<u64>,
        mtime_sec: u32,
        old_base_ids: Vec<u32>,
        ext_id: u16,
        new_base_ids: Vec<u32>,
    }
    let mut preps = Vec::with_capacity(pairs.len());
    for (old_p, new_p, hint_dir) in pairs {
        let new_ext = shell::extended_win_path(new_p);
        let meta = std::fs::symlink_metadata(&new_ext).ok();
        let is_dir = meta.as_ref().map_or(*hint_dir, |m| m.is_dir());
        let size = if is_dir {
            None
        } else {
            meta.as_ref().map(|m| m.len())
        };
        let mtime_sec = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs().min(u32::MAX as u64) as u32);
        let leaf = Path::new(new_p)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (old_base_ids, ext_id, new_base_ids) = {
            let eng = engine.read().unwrap();
            let old_ids = if remove_old {
                eng.resolve_remove_base_ids(old_p, is_dir).0
            } else {
                Vec::new()
            };
            let eid = if is_dir { 0 } else { eng.find_ext_id(&leaf) };
            let new_ids = eng.find_all_entry_ids_by_path(new_p);
            (old_ids, eid, new_ids)
        };
        preps.push(Prepared {
            old_path: old_p.clone(),
            new_path: new_p.clone(),
            is_dir,
            size,
            mtime_sec,
            old_base_ids,
            ext_id,
            new_base_ids,
        });
    }
    overlay.mutate(|ov| {
        for p in &preps {
            if remove_old {
                let _ = ov.apply_remove_prepared(&p.old_path, &p.old_base_ids);
            }
            let _ = ov.apply_upsert_prepared(
                &p.new_path,
                p.is_dir,
                p.size,
                p.mtime_sec,
                p.ext_id,
                &p.new_base_ids,
            );
        }
    });
    if let Ok(mut w) = wal.lock() {
        for p in &preps {
            if remove_old {
                let _ = w.append_delete(&p.old_path);
            }
            let _ = w.append_upsert(&p.new_path, p.is_dir, p.size, p.mtime_sec);
        }
        let _ = w.flush();
    }
    overlay.snapshot()
}

fn selected_items_info(st: &mut GuiState) -> Vec<(String, String, bool)> {
    let rows = active_selected_rows(st);
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        if st.filter_idx == FILTER_APP_IDX {
            if let Some(h) = st.app_hits.get(r) {
                out.push((h.entry.display_name.clone(), h.entry.launch_full_path(), false));
            }
            continue;
        }
        if let Some(h) = st.snap.get_row(r) {
            let full = if h.path.is_empty() {
                h.name.clone()
            } else if h.path.ends_with('\\') {
                format!("{}{}", h.path, h.name)
            } else {
                format!("{}\\{}", h.path, h.name)
            };
            out.push((h.name.clone(), full, h.is_dir));
        }
    }
    out
}

/// Returns active selected items, or falls back to smart Enter target (`best_run_hit` or row 0).
fn action_targets(st: &mut GuiState, prefer_smart_enter: bool) -> Vec<(String, String, bool)> {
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

fn execute_open_path(app: &Rc<GuiApp>, full_path: &str, mode: OpenMode) {
    let (
        hwnd_main,
        terminal_cmd,
        enable_run_history,
        smoke_test,
        run_history,
        close_window_on_execute,
        launched_from_app_hotkey,
        has_tray,
    ) = {
        let mut st = app.state.borrow_mut();
        let from_app_hk = st.launched_from_app_hotkey;
        if matches!(mode, OpenMode::Open) {
            st.launched_from_app_hotkey = false;
        }
        (
            st.hwnd_main,
            st.cfg.terminal_cmd.clone(),
            st.cfg.enable_run_history,
            st.smoke_test,
            Arc::clone(&st.run_history),
            st.cfg.close_window_on_execute,
            from_app_hk,
            st.tray.is_some(),
        )
    };
    match mode {
        OpenMode::Open => {
            if !is_shell_apps_uri(full_path)
                && !Path::new(full_path).is_dir()
                && file_assoc::is_self_default_open_handler(Path::new(full_path))
            {
                let already_previewing = {
                    let st = app.state.borrow();
                    st.cfg.show_preview_panel
                        && st
                            .preview
                            .as_ref()
                            .is_some_and(|p| p.is_previewing_path(Path::new(full_path)))
                };
                if !already_previewing {
                    set_preview_panel_visible(app, true);
                    let mut st = app.state.borrow_mut();
                    refresh_preview_now(&mut st, true);
                } else {
                    file_assoc::open_with_dialog(hwnd_main, full_path);
                }
                return;
            }
            open_item(hwnd_main, full_path);
        }
        OpenMode::Explorer => open_in_explorer(hwnd_main, full_path),
        OpenMode::Properties => show_properties(hwnd_main, full_path),
        OpenMode::Terminal(is_dir) => {
            open_in_terminal(hwnd_main, full_path, is_dir, &terminal_cmd);
        }
    }
    if matches!(mode, OpenMode::Open | OpenMode::Explorer | OpenMode::Terminal(_))
        && enable_run_history
        && !smoke_test
    {
        run_history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record_run(full_path);
    }
    if (close_window_on_execute || (launched_from_app_hotkey && matches!(mode, OpenMode::Open)))
        && !smoke_test
        && has_tray
    {
        unsafe {
            PostMessageW(hwnd_main, WM_COMMAND, CMD_FILE_CLOSE_WIN, 0);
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

fn update_status_bar(st: &mut GuiState) {
    let sel_rows = active_selected_rows(st);
    let sel_info = if sel_rows.is_empty() {
        if let Some(best) = &st.best_run_hit {
            let name = if st.filter_idx == FILTER_APP_IDX {
                st.app_hits
                    .iter()
                    .find(|h| h.entry.launch_full_path().eq_ignore_ascii_case(&best.full_path))
                    .map(|h| h.entry.display_name.clone())
            } else {
                None
            }
            .unwrap_or_else(|| {
                std::path::Path::new(&best.full_path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| best.full_path.clone())
            });
            st.i18n.tf(
                "status.enter_best",
                &[("count", &best.run_count.to_string()), ("name", &name)],
            )
        } else {
            String::new()
        }
    } else if st.filter_idx == FILTER_APP_IDX {
        let mut bytes = 0u64;
        for &r in &sel_rows {
            if let Some(h) = st.app_hits.get(r) {
                bytes = bytes.saturating_add(h.entry.size.unwrap_or(0));
            }
        }
        let sz = format_size(Some(bytes), false);
        st.i18n.tf(
            "status.selected",
            &[("count", &sel_rows.len().to_string()), ("size", &sz)],
        )
    } else {
        let mut bytes = 0u64;
        for &r in &sel_rows {
            if let Some((sz, is_dir)) = st.snap.entry_size_and_is_dir_at(r) {
                if !is_dir {
                    bytes = bytes.saturating_add(sz.unwrap_or(0));
                }
            }
        }
        let sz = format_size(Some(bytes), false);
        st.i18n.tf(
            "status.selected",
            &[("count", &sel_rows.len().to_string()), ("size", &sz)],
        )
    };

    let (left_text, ram_text, priv_mib_str) = {
        let mem = ProcessMem::current();
        let timing = if st.filter_idx == FILTER_APP_IDX {
            let scanning = st.app_catalog_loading.load(Ordering::Relaxed);
            if scanning && st.app_hits.is_empty() {
                st.i18n.t("status.apps_scanning").to_string()
            } else {
                let total = st.app_hits.len().to_string();
                let full_ms = format!("{:.2}", st.app_query_ms);
                st.i18n
                    .tf("status.apps_query", &[("total", &total), ("full_ms", &full_ms)])
            }
        } else if st.rebuild_busy.load(Ordering::Relaxed) {
            let stage = st.rebuild_stage.load(Ordering::Acquire);
            let scanned = st.rebuild_scanned.load(Ordering::Relaxed);
            let elapsed = st
                .rebuild_started
                .map_or(0.0, |t| t.elapsed().as_secs_f64());
            format_rebuild_status_text(&st.i18n, stage, scanned, elapsed)
        } else {
            let total = st.snap.result.total_hits.to_string();
            let view = st.snap.visible_count().to_string();
            let first_ms = format!("{:.2}", st.snap.first_paint_ms);
            let full_ms = format!("{:.2}", st.snap.result.elapsed_ms);
            if st.snap.is_refining {
                st.i18n.tf(
                    "status.items_progress",
                    &[("total", &total), ("view", &view), ("first_ms", &first_ms)],
                )
            } else if st.snap.visible_count() > FAST_PREVIEW_CAP
                && st.snap.first_paint_ms > 0.0
                && matches!(st.snap.result.backing, VirtualBacking::HitIds(_))
            {
                st.i18n.tf(
                    "status.items_view",
                    &[
                        ("total", &total),
                        ("view", &view),
                        ("first_ms", &first_ms),
                        ("full_ms", &full_ms),
                    ],
                )
            } else {
                st.i18n
                    .tf("status.items_query", &[("total", &total), ("full_ms", &full_ms)])
            }
        };
        let mib = format!("{:.1}", mem.private_mib());
        let ram = st.i18n.tf("status.ram", &[("mib", &mib)]);
        let del_info = if st.active_bg_deletes > 0 {
            st.i18n
                .tf("status.deleting", &[("count", &st.active_bg_deletes.to_string())])
        } else {
            String::new()
        };
        (format!("{timing}{sel_info}{del_info}"), ram, mib)
    };

    let (sync_phase, sync_ops, sync_pending, ov_added, ov_deleted, catchup_note) = {
        let ov_snap = st.overlay.snapshot();
        let added = ov_snap.live_added_count();
        let deleted = ov_snap.deleted_count();
        st.snap.last_ov_added = added;
        st.snap.last_ov_deleted = deleted;
        if st.rebuild_busy.load(Ordering::Relaxed) {
            let phase = st
                .live_sync
                .as_ref()
                .map_or(SyncPhase::Rebuilding, |s| s.snapshot().phase);
            (phase, 0, 0, added, deleted, String::new())
        } else if !st.cfg.auto_refresh {
            (SyncPhase::Off, 0, 0, added, deleted, String::new())
        } else if let Some(live) = &st.live_sync {
            let snap = live.snapshot();
            let c = &snap.catchup;
            let note = if c.running || c.finished {
                let mut ds: Vec<String> = c
                    .drives
                    .iter()
                    .map(|d| format!("{}:{}", d.drive, d.method))
                    .collect();
                ds.sort();
                let d_txt = if ds.is_empty() {
                    String::from("-")
                } else {
                    ds.join(",")
                };
                format!("\nCatch-up: {} ms, +{} ({d_txt})", c.elapsed_ms, c.total_changes)
            } else {
                String::new()
            };
            (
                snap.phase,
                snap.ops_per_sec,
                snap.pending_struct + snap.pending_modify,
                added,
                deleted,
                note,
            )
        } else {
            (SyncPhase::Off, 0, 0, added, deleted, String::new())
        }
    };
    st.status_sync_phase = sync_phase;
    st.status_sync_label = st.i18n.t(sync_phase_label_key(sync_phase)).to_string();
    st.status_left_text = left_text;
    st.status_ram_text = ram_text;

    let sc = &st.cfg.shortcuts;
    let f_name = st.i18n.filter_name(st.filter_idx);
    let filter_keys = format!(
        "{} / {} / {} / {}",
        sc.toggle_app_filter, sc.toggle_folder_only, sc.toggle_media_filter, sc.toggle_work_filter
    );
    let whole_tip_key = match st.whole_mode {
        WholeMatchMode::Off => "status.tip.whole_off",
        WholeMatchMode::Word => "status.tip.whole_word",
        WholeMatchMode::FullName => "status.tip.whole_name",
    };
    let tips = [
        st.i18n.tf("status.tip.case", &[("key", &sc.toggle_match_case)]),
        st.i18n.tf(whole_tip_key, &[("key", &sc.toggle_whole_word)]),
        st.i18n.tf("status.tip.path", &[("key", &sc.toggle_match_path)]),
        st.i18n.tf("status.tip.regex", &[("key", &sc.toggle_regex)]),
        st.i18n.tf("status.tip.pinyin", &[("key", &sc.toggle_pinyin)]),
        st.i18n.tf(
            "status.tip.filter",
            &[("name", f_name), ("keys", &filter_keys)],
        ),
        if st.mode == StorageMode::InMemory {
            st.i18n.tf("status.tip.mode_inram", &[("key", &sc.toggle_storage_mode)])
        } else {
            st.i18n.tf("status.tip.mode_hybrid", &[("key", &sc.toggle_storage_mode)])
        },
        format!(
            "{}{catchup_note}",
            st.i18n.tf(
                "status.tip.sync",
                &[
                    ("phase", &st.status_sync_label),
                    ("ops", &sync_ops.to_string()),
                    ("pending", &sync_pending.to_string()),
                    ("added", &ov_added.to_string()),
                    ("deleted", &ov_deleted.to_string()),
                    ("key", &sc.toggle_pause_sync),
                ],
            )
        ),
        st.i18n.tf("status.tip.ram", &[("mib", &priv_mib_str), ("key", &sc.index_info)]),
    ];

    let paint_key = format!(
        "{}|{}|{}|{}|{}|{}|{}{}{}{}{}{}|{}",
        st.status_left_text,
        st.status_ram_text,
        st.status_sync_label,
        st.status_sync_phase as u8,
        st.mode as u8,
        st.filter_idx,
        u8::from(st.match_case),
        st.whole_mode as u8,
        u8::from(st.match_path),
        u8::from(st.regex),
        u8::from(st.pinyin),
        u8::from(st.dark),
        st.cfg.status_bar_style as u8,
    );
    let paint_changed = paint_key != st.last_status_paint_key;
    if paint_changed {
        st.last_status_paint_key = paint_key;
    }

    unsafe {
        if !st.hwnd_status_tip.is_null() {
            for (i, tip) in tips.iter().enumerate() {
                if st.last_status_tips[i] == *tip {
                    continue;
                }
                st.last_status_tips[i] = tip.clone();
                let mut wt = wide(tip);
                let mut ti: TTTOOLINFOW = std::mem::zeroed();
                ti.cbSize = std::mem::size_of::<TTTOOLINFOW>() as u32;
                ti.hwnd = st.hwnd_status;
                ti.uId = i + 1;
                ti.lpszText = wt.as_mut_ptr();
                SendMessageW(
                    st.hwnd_status_tip,
                    TTM_UPDATETIPTEXTW,
                    0,
                    &ti as *const _ as LPARAM,
                );
            }
        }
        if paint_changed && !st.hwnd_status.is_null() {
            InvalidateRect(st.hwnd_status, null(), 0);
        }
    }
}

fn update_status_bar_icon(st: &mut GuiState) {
    if st.hwnd_status.is_null() {
        return;
    }
    unsafe {
        let icon_sz = scale(15, window_dpi(st.hwnd_main));
        let new_icon = load_mono_icon(GetModuleHandleW(null()), st.dark, icon_sz);
        if !st.status_icon.is_null() {
            let _ = DestroyIcon(st.status_icon);
        }
        st.status_icon = new_icon;
        InvalidateRect(st.hwnd_status, null(), 0);
    }
}

fn focus_search_select_all(st: &GuiState) {
    unsafe {
        SetFocus(st.hwnd_edit);
        SendMessageW(st.hwnd_edit, EM_SETSEL, 0, -1);
    }
}

fn short_filter_tag_label(full_name: &str) -> &str {
    full_name.split(" (").next().unwrap_or(full_name).trim()
}

fn build_active_search_tags(
    filter_idx: usize,
    filter_name: &str,
    match_case: bool,
    whole_mode: WholeMatchMode,
    match_path: bool,
    regex: bool,
    pinyin: bool,
) -> Vec<SearchTagItem> {
    let mut out = Vec::new();
    if filter_idx != 0 {
        out.push(SearchTagItem {
            kind: SearchTagKind::Filter(filter_idx),
            label: short_filter_tag_label(filter_name).to_string(),
        });
    }
    if match_case {
        out.push(SearchTagItem {
            kind: SearchTagKind::MatchCase,
            label: String::from("Aa"),
        });
    }
    match whole_mode {
        WholeMatchMode::Word => out.push(SearchTagItem {
            kind: SearchTagKind::WholeWord,
            label: String::from("ab"),
        }),
        WholeMatchMode::FullName => out.push(SearchTagItem {
            kind: SearchTagKind::WholeWord,
            label: String::from("[ab]"),
        }),
        WholeMatchMode::Off => {}
    }
    if match_path {
        out.push(SearchTagItem {
            kind: SearchTagKind::MatchPath,
            label: String::from("Path"),
        });
    }
    if regex {
        out.push(SearchTagItem {
            kind: SearchTagKind::Regex,
            label: String::from("Regex"),
        });
    }
    if pinyin {
        out.push(SearchTagItem {
            kind: SearchTagKind::Pinyin,
            label: String::from("拼"),
        });
    }
    out
}

#[derive(Clone)]
struct MenuBarItem {
    label: String,
    display: String,
    mnemonic: Option<u16>,
    popup_index: Option<i32>,
    cmd_id: Option<usize>,
    right_aligned: bool,
    rect: RECT,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DockLayout {
    main_x: i32,
    main_w: i32,
    splitter_rect: (i32, i32, i32, i32),
    preview_rect: Option<(i32, i32, i32, i32)>,
}

fn parse_menu_mnemonic(label: &str) -> (String, Option<u16>) {
    let mut display = String::with_capacity(label.len());
    let mut mnemonic: Option<u16> = None;
    let mut chars = label.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '&' {
            if let Some(&next) = chars.peek() {
                if next == '&' {
                    display.push('&');
                    chars.next();
                    continue;
                }
                if next.is_ascii_alphanumeric() && mnemonic.is_none() {
                    mnemonic = Some(next.to_ascii_uppercase() as u16);
                }
                display.push(next);
                chars.next();
                continue;
            }
        }
        display.push(ch);
    }
    (display, mnemonic)
}

#[allow(clippy::too_many_arguments)]
fn compute_dock_rects(
    w: i32,
    content_h: i32,
    list_y: i32,
    list_h: i32,
    strip: i32,
    dock: PreviewDock,
    show_preview: bool,
    preview_w_px: i32,
    preview_h_px: i32,
    min_main_w: i32,
    min_preview_w: i32,
    min_preview_h: i32,
) -> DockLayout {
    match (dock, show_preview) {
        (PreviewDock::Left, true) => {
            let max_preview = (w - min_main_w - strip).max(min_preview_w);
            let preview_w = preview_w_px.clamp(min_preview_w, max_preview);
            let main_x = preview_w + strip;
            let main_w = (w - main_x).max(min_preview_w);
            DockLayout {
                main_x,
                main_w,
                splitter_rect: (preview_w, 0, strip, content_h),
                preview_rect: Some((0, 0, preview_w, content_h)),
            }
        }
        (PreviewDock::Left, false) => {
            let main_x = strip;
            let main_w = (w - strip).max(min_preview_w);
            DockLayout {
                main_x,
                main_w,
                splitter_rect: (0, 0, strip, content_h),
                preview_rect: None,
            }
        }
        (PreviewDock::Right, true) => {
            let max_preview = (w - min_main_w - strip).max(min_preview_w);
            let preview_w = preview_w_px.clamp(min_preview_w, max_preview);
            let main_w = (w - preview_w - strip).max(min_preview_w);
            DockLayout {
                main_x: 0,
                main_w,
                splitter_rect: (main_w, 0, strip, content_h),
                preview_rect: Some((main_w + strip, 0, preview_w, content_h)),
            }
        }
        (PreviewDock::Right, false) => {
            let main_w = (w - strip).max(min_preview_w);
            DockLayout {
                main_x: 0,
                main_w,
                splitter_rect: (main_w, 0, strip, content_h),
                preview_rect: None,
            }
        }
        (PreviewDock::Bottom, true) => {
            let max_prev_h = (list_h - min_preview_h - strip).max(min_preview_h);
            let preview_h = preview_h_px.clamp(min_preview_h, max_prev_h);
            let top_list_h = (list_h - preview_h - strip).max(60);
            DockLayout {
                main_x: 0,
                main_w: w,
                splitter_rect: (0, list_y + top_list_h, w, strip),
                preview_rect: Some((0, list_y + top_list_h + strip, w, preview_h)),
            }
        }
        (PreviewDock::Bottom, false) => {
            let top_list_h = (list_h - strip).max(60);
            DockLayout {
                main_x: 0,
                main_w: w,
                splitter_rect: (0, list_y + top_list_h, w, strip),
                preview_rect: None,
            }
        }
    }
}

unsafe fn layout_menubar_items(st: &mut GuiState) {
    if st.hwnd_menubar.is_null() {
        return;
    }
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(st.hwnd_menubar, &mut rc);
    let bar_w = rc.right - rc.left;
    let bar_h = rc.bottom - rc.top;
    if bar_w <= 0 || bar_h <= 0 {
        for it in &mut st.menubar_items {
            it.rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        }
        return;
    }
    let dpi = window_dpi(st.hwnd_main);
    let hdc = windows_sys::Win32::Graphics::Gdi::GetDC(st.hwnd_menubar);
    let old_f = if !hdc.is_null() && !st.font.is_null() {
        SelectObject(hdc, st.font as _)
    } else {
        null_mut()
    };

    let item_top = 0;
    let item_bottom = (bar_h - 1).max(1);
    let mut left_cursor = scale(2, dpi);
    let mut right_items: Vec<usize> = Vec::new();

    for (idx, it) in st.menubar_items.iter_mut().enumerate() {
        if it.right_aligned {
            right_items.push(idx);
            continue;
        }
        let text_w = if !hdc.is_null() && !it.display.is_empty() {
            let mut sz: SIZE = std::mem::zeroed();
            let ws = wide(&it.display);
            GetTextExtentPoint32W(hdc, ws.as_ptr(), (ws.len() - 1) as i32, &mut sz);
            sz.cx
        } else {
            scale(32, dpi)
        };
        let item_w = (text_w + scale(16, dpi)).max(scale(28, dpi));
        it.rect = RECT {
            left: left_cursor,
            top: item_top,
            right: (left_cursor + item_w).min(bar_w),
            bottom: item_bottom,
        };
        left_cursor += item_w;
    }

    let mut right_cursor = bar_w - scale(4, dpi);
    for &idx in right_items.iter().rev() {
        let it = &mut st.menubar_items[idx];
        let label = it.display.trim();
        let text_w = if !hdc.is_null() && !label.is_empty() {
            let bold_f = if !st.font_bold.is_null() { st.font_bold } else { st.font };
            let prev_f = SelectObject(hdc, bold_f as _);
            let mut sz: SIZE = std::mem::zeroed();
            let ws = wide(label);
            GetTextExtentPoint32W(hdc, ws.as_ptr(), (ws.len() - 1) as i32, &mut sz);
            SelectObject(hdc, prev_f);
            sz.cx
        } else {
            scale(56, dpi)
        };
        let badge_w = (text_w + scale(28, dpi)).max(scale(78, dpi));
        let left = (right_cursor - badge_w).max(left_cursor + scale(4, dpi));
        let right = right_cursor;
        if right - left >= scale(40, dpi) {
            it.rect = RECT {
                left,
                top: item_top,
                right,
                bottom: item_bottom,
            };
            right_cursor = left - scale(4, dpi);
        } else {
            it.rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        }
    }

    if !hdc.is_null() {
        if !old_f.is_null() {
            SelectObject(hdc, old_f);
        }
        windows_sys::Win32::Graphics::Gdi::ReleaseDC(st.hwnd_menubar, hdc);
    }
}

unsafe fn sync_menubar_items_from_hmenu(st: &mut GuiState) {
    st.menubar_items.clear();
    st.menubar_hot_idx = None;
    st.menubar_open_idx = None;
    if st.hmenu_main.is_null() {
        return;
    }
    let count = GetMenuItemCount(st.hmenu_main).max(0);
    for i in 0..count {
        let mut buf = [0u16; 128];
        let mut mii: MENUITEMINFOW = std::mem::zeroed();
        mii.cbSize = std::mem::size_of::<MENUITEMINFOW>() as u32;
        mii.fMask = MIIM_STRING | MIIM_ID | MIIM_FTYPE | MIIM_SUBMENU;
        mii.dwTypeData = buf.as_mut_ptr();
        mii.cch = (buf.len() - 1) as u32;
        if GetMenuItemInfoW(st.hmenu_main, i as u32, 1, &mut mii) != 0 {
            let take = (mii.cch as usize).min(buf.len());
            let label = String::from_utf16_lossy(&buf[..take]);
            let (display, mnemonic) = parse_menu_mnemonic(&label);
            let right_aligned = (mii.fType & MFT_RIGHTJUSTIFY) != 0;
            let has_sub = !mii.hSubMenu.is_null();
            st.menubar_items.push(MenuBarItem {
                label,
                display,
                mnemonic,
                popup_index: if has_sub { Some(i) } else { None },
                cmd_id: if has_sub { None } else { Some(mii.wID as usize) },
                right_aligned,
                rect: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            });
        }
    }
    layout_menubar_items(st);
    if !st.hwnd_menubar.is_null() {
        InvalidateRect(st.hwnd_menubar, null(), 0);
    }
}

fn menubar_hit_test(items: &[MenuBarItem], x: i32, y: i32) -> Option<usize> {
    items.iter().position(|it| {
        it.rect.right > it.rect.left
            && x >= it.rect.left
            && x < it.rect.right
            && y >= it.rect.top
            && y < it.rect.bottom
    })
}

struct MenuBarHookState {
    hwnd_menubar: HWND,
    current_idx: usize,
    popup_rects: Vec<(usize, RECT)>,
    next_idx: Option<usize>,
    last_mouse: POINT,
}

thread_local! {
    static MENUBAR_HOOK: RefCell<Option<MenuBarHookState>> = const { RefCell::new(None) };
}

unsafe extern "system" fn menubar_msg_filter_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if code == MSGF_MENU as i32 && lparam != 0 {
            let msg = &*(lparam as *const MSG);
            match msg.message {
                WM_MOUSEMOVE => {
                    let mut screen_pt = POINT { x: 0, y: 0 };
                    if GetCursorPos(&mut screen_pt) != 0 {
                        let switch_to = MENUBAR_HOOK.with(|cell| {
                            let mut guard = cell.borrow_mut();
                            let Some(hs) = guard.as_mut() else {
                                return false;
                            };
                            if screen_pt.x == hs.last_mouse.x && screen_pt.y == hs.last_mouse.y {
                                return false;
                            }
                            hs.last_mouse = screen_pt;
                            let mut pt = screen_pt;
                            if ScreenToClient(hs.hwnd_menubar, &mut pt) == 0 {
                                return false;
                            }
                            for &(idx, rc) in &hs.popup_rects {
                                if idx != hs.current_idx
                                    && pt.x >= rc.left
                                    && pt.x < rc.right
                                    && pt.y >= rc.top
                                    && pt.y < rc.bottom
                                {
                                    hs.next_idx = Some(idx);
                                    return true;
                                }
                            }
                            false
                        });
                        if switch_to {
                            EndMenu();
                        }
                    }
                }
                WM_LBUTTONDOWN => {
                    let mut screen_pt = POINT { x: 0, y: 0 };
                    if GetCursorPos(&mut screen_pt) != 0 {
                        let close_same = MENUBAR_HOOK.with(|cell| {
                            let guard = cell.borrow();
                            let Some(hs) = guard.as_ref() else {
                                return false;
                            };
                            let mut pt = screen_pt;
                            if ScreenToClient(hs.hwnd_menubar, &mut pt) == 0 {
                                return false;
                            }
                            hs.popup_rects.iter().any(|&(idx, rc)| {
                                idx == hs.current_idx
                                    && pt.x >= rc.left
                                    && pt.x < rc.right
                                    && pt.y >= rc.top
                                    && pt.y < rc.bottom
                            })
                        });
                        if close_same {
                            EndMenu();
                            return 1;
                        }
                    }
                }
                _ => {}
            }
        }
        CallNextHookEx(null_mut(), code, wparam, lparam)
    }))
    .unwrap_or(0)
}

unsafe fn open_menubar_popup(app: &Rc<GuiApp>, start_idx: usize) {
    let mut cur = start_idx;
    loop {
        let prep = {
            let Ok(mut st) = app.state.try_borrow_mut() else {
                break;
            };
            if st.hmenu_main.is_null() || st.hwnd_menubar.is_null() {
                break;
            }
            let Some((popup_idx, anchor)) = st
                .menubar_items
                .get(cur)
                .and_then(|it| it.popup_index.map(|pi| (pi, it.rect)))
            else {
                break;
            };
            let sub = GetSubMenu(st.hmenu_main, popup_idx);
            if sub.is_null() {
                break;
            }
            sync_menu_checks(&st);
            st.osd_shown_for_alt = false;
            dismiss_shortcut_osd(&mut st);
            hide_search_tip(&mut st);
            st.menubar_open_idx = Some(cur);
            let popup_rects: Vec<(usize, RECT)> = st
                .menubar_items
                .iter()
                .enumerate()
                .filter_map(|(i, it)| {
                    if it.popup_index.is_some() && it.rect.right > it.rect.left {
                        Some((i, it.rect))
                    } else {
                        None
                    }
                })
                .collect();
            (st.hwnd_main, st.hwnd_menubar, sub, anchor, popup_rects)
        };
        let (hwnd_main, hwnd_menubar, sub, anchor, popup_rects) = prep;

        InvalidateRect(hwnd_menubar, null(), 0);
        UpdateWindow(hwnd_menubar);

        let mut init_pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut init_pt);
        MENUBAR_HOOK.with(|cell| {
            *cell.borrow_mut() = Some(MenuBarHookState {
                hwnd_menubar,
                current_idx: cur,
                popup_rects,
                next_idx: None,
                last_mouse: init_pt,
            });
        });

        let hook: HHOOK = SetWindowsHookExW(
            WH_MSGFILTER,
            Some(menubar_msg_filter_proc),
            null_mut(),
            GetCurrentThreadId(),
        );

        let mut pt = POINT {
            x: anchor.left,
            y: anchor.bottom + 1,
        };
        ClientToScreen(hwnd_menubar, &mut pt);
        let cmd = TrackPopupMenuEx(
            sub,
            TPM_LEFTALIGN | TPM_TOPALIGN | TPM_LEFTBUTTON | TPM_RIGHTBUTTON | TPM_RETURNCMD,
            pt.x,
            pt.y,
            hwnd_main,
            null(),
        ) as u32;

        if !hook.is_null() {
            let _ = UnhookWindowsHookEx(hook);
        }
        let next_idx = MENUBAR_HOOK.with(|cell| cell.borrow_mut().take().and_then(|h| h.next_idx));

        if let Ok(mut st) = app.state.try_borrow_mut() {
            st.menubar_open_idx = None;
            st.menubar_hot_idx = None;
        }
        InvalidateRect(hwnd_menubar, null(), 0);

        if cmd != 0 {
            handle_command(app, cmd as usize);
            break;
        }
        if let Some(nx) = next_idx {
            cur = nx;
            continue;
        }
        break;
    }
}

unsafe extern "system" fn menubar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(app) = dialogs::clone_window_rc::<GuiApp>(GetParent(hwnd)) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };

        match msg {
            WM_ERASEBKGND => 1,
            WM_SIZE => {
                if let Ok(mut st) = app.state.try_borrow_mut() {
                    layout_menubar_items(&mut st);
                }
                InvalidateRect(hwnd, null(), 0);
                0
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                if let Ok(st) = app.state.try_borrow() {
                    let mut cr: RECT = std::mem::zeroed();
                    GetClientRect(hwnd, &mut cr);
                    let w = (cr.right - cr.left).max(1);
                    let h = (cr.bottom - cr.top).max(1);

                    let mem_dc = CreateCompatibleDC(hdc);
                    let bmp = CreateCompatibleBitmap(hdc, w, h);
                    let old_bmp = SelectObject(mem_dc, bmp as _);

                    let menu_bg = if st.dark { rgb(32, 32, 32) } else { rgb(243, 243, 243) };
                    let hot_bg = if st.dark { rgb(56, 60, 68) } else { rgb(224, 232, 242) };
                    let open_bg = if st.dark { rgb(66, 72, 82) } else { rgb(204, 228, 247) };
                    let border_col = if st.dark { rgb(48, 48, 48) } else { rgb(218, 222, 228) };
                    let fg_active = if st.dark { rgb(240, 240, 240) } else { rgb(24, 24, 24) };
                    let fg_inactive = if st.dark { rgb(156, 163, 175) } else { rgb(120, 124, 130) };

                    let br_bg = CreateSolidBrush(menu_bg);
                    FillRect(mem_dc, &cr, br_bg);
                    DeleteObject(br_bg as _);

                    let br_line = CreateSolidBrush(border_col);
                    let line_rc = RECT {
                        left: 0,
                        top: (h - 1).max(0),
                        right: w,
                        bottom: h,
                    };
                    FillRect(mem_dc, &line_rc, br_line);
                    DeleteObject(br_line as _);

                    let dpi = window_dpi(st.hwnd_main);
                    for (idx, it) in st.menubar_items.iter().enumerate() {
                        if it.rect.right <= it.rect.left {
                            continue;
                        }
                        let is_open = st.menubar_open_idx == Some(idx);
                        let is_hot = st.menubar_hot_idx == Some(idx);
                        if it.cmd_id == Some(CMD_HELP_UPDATE_BADGE) {
                            let badge_font = if !st.font_bold.is_null() { st.font_bold } else { st.font };
                            draw_update_badge_pill(
                                mem_dc,
                                &it.rect,
                                it.display.trim(),
                                menu_bg,
                                st.dark,
                                is_hot || is_open,
                                dpi,
                                badge_font,
                            );
                            continue;
                        }
                        if is_open || is_hot {
                            let br = CreateSolidBrush(if is_open { open_bg } else { hot_bg });
                            FillRect(mem_dc, &it.rect, br);
                            DeleteObject(br as _);
                        }
                        let fg_col = if !st.window_active && !is_open {
                            fg_inactive
                        } else {
                            fg_active
                        };
                        let old_mode = SetBkMode(mem_dc, TRANSPARENT as i32);
                        let old_col = SetTextColor(mem_dc, fg_col);
                        let old_f = if !st.font.is_null() {
                            SelectObject(mem_dc, st.font as _)
                        } else {
                            null_mut()
                        };
                        let mut tr = it.rect;
                        let ws = wide(&it.label);
                        let mut flags = DT_CENTER | DT_SINGLELINE | DT_VCENTER;
                        if !st.menubar_show_accel && !is_open {
                            flags |= DT_HIDEPREFIX;
                        }
                        DrawTextW(mem_dc, ws.as_ptr(), (ws.len() - 1) as i32, &mut tr, flags);
                        if !old_f.is_null() {
                            SelectObject(mem_dc, old_f);
                        }
                        SetTextColor(mem_dc, old_col);
                        SetBkMode(mem_dc, old_mode);
                    }

                    BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                    SelectObject(mem_dc, old_bmp);
                    DeleteObject(bmp as _);
                    DeleteDC(mem_dc);
                    if !app.in_deferred_repaint.get() {
                        app.paint_retry_count.set(0);
                    }
                } else {
                    schedule_paint_retry(GetParent(hwnd), &app, DEFER_REDRAW_MAIN);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_MOUSEMOVE => {
                if let Ok(mut st) = app.state.try_borrow_mut() {
                    if !st.menubar_tracking {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if TrackMouseEvent(&mut tme) != 0 {
                            st.menubar_tracking = true;
                        }
                    }
                    let x = (lparam & 0xFFFF) as i16 as i32;
                    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                    let hit = menubar_hit_test(&st.menubar_items, x, y);
                    if hit != st.menubar_hot_idx {
                        st.menubar_hot_idx = hit;
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
                0
            }
            WM_MOUSELEAVE => {
                if let Ok(mut st) = app.state.try_borrow_mut() {
                    st.menubar_tracking = false;
                    if st.menubar_hot_idx.is_some() {
                        st.menubar_hot_idx = None;
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
                0
            }
            WM_LBUTTONDOWN => {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                let hit_action = app.state.try_borrow().ok().and_then(|st| {
                    menubar_hit_test(&st.menubar_items, x, y).map(|idx| {
                        (
                            idx,
                            st.menubar_items[idx].cmd_id,
                            st.menubar_items[idx].popup_index.is_some(),
                        )
                    })
                });
                if let Some((idx, cmd_opt, has_popup)) = hit_action {
                    if let Some(cmd) = cmd_opt {
                        handle_command(&app, cmd);
                    } else if has_popup {
                        open_menubar_popup(&app, idx);
                    }
                }
                0
            }
            WM_SETCURSOR => {
                if (lparam & 0xFFFF) as u32 == HTCLIENT {
                    let mut pt = POINT { x: 0, y: 0 };
                    if GetCursorPos(&mut pt) != 0 && ScreenToClient(hwnd, &mut pt) != 0 {
                        let on_badge = app.state.try_borrow().ok().is_some_and(|st| {
                            menubar_hit_test(&st.menubar_items, pt.x, pt.y).is_some_and(|idx| {
                                st.menubar_items[idx].cmd_id == Some(CMD_HELP_UPDATE_BADGE)
                            })
                        });
                        if on_badge {
                            SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                            return 1;
                        }
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }))
    .unwrap_or(0)
}

fn layout_children(st: &mut GuiState) {
    unsafe {
        let dpi = window_dpi(st.hwnd_main);
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(st.hwnd_main, &mut rc);
        let w = (rc.right - rc.left).max(scale(420, dpi));
        let h = (rc.bottom - rc.top).max(scale(220, dpi));

        let pad = scale(4, dpi);
        let top_h = scale(21, dpi);
        let menu_h = if st.cfg.show_menu_bar { scale(23, dpi) } else { 0 };
        let status_h = if st.cfg.show_status_bar { status_bar_height(dpi) } else { 0 };
        let content_h = (h - status_h).max(scale(100, dpi));
        let strip = if st.hwnd_splitter.is_null() {
            0
        } else {
            scale(10, dpi)
        };
        let show_preview = st.cfg.show_preview_panel && st.preview.is_some();

        let search_y = menu_h + pad;
        let list_y = menu_h + top_h + pad * 2;
        let list_h = (content_h - list_y).max(scale(60, dpi));

        let dock = compute_dock_rects(
            w,
            content_h,
            list_y,
            list_h,
            strip,
            st.cfg.preview_side,
            show_preview,
            scale(st.cfg.preview_panel_width, dpi),
            scale(st.cfg.preview_panel_height, dpi),
            scale(260, dpi),
            scale(200, dpi),
            scale(140, dpi),
        );
        let main_x = dock.main_x;
        let main_w = dock.main_w;

        let filter_w = if st.cfg.show_filter_bar {
            scale(120, dpi)
        } else {
            0
        };

        let edit_x = if !st.cfg.show_filter_bar {
            main_x + pad
        } else if st.cfg.filter_position == SidePos::Left {
            main_x + pad * 2 + filter_w
        } else {
            main_x + pad
        };

        let reserved_other = if !st.cfg.show_filter_bar {
            pad * 2
        } else {
            filter_w + pad * 3
        };
        let hist_w = if st.hwnd_hist_btn.is_null() {
            0
        } else {
            scale(20, dpi)
        };
        let update_btn_w = if !st.hwnd_update_btn.is_null() && !st.cfg.show_menu_bar {
            if let Some(ref upd) = st.available_update {
                let badge = st.i18n.tf("upd.badge.label", &[("tag", &upd.tag_name)]);
                let mut sz: SIZE = std::mem::zeroed();
                let hdc = windows_sys::Win32::Graphics::Gdi::GetDC(st.hwnd_main);
                if !hdc.is_null() {
                    let badge_font = if !st.font_bold.is_null() { st.font_bold } else { st.font };
                    let old_f = SelectObject(hdc, badge_font as _);
                    let ws = wide(&badge);
                    GetTextExtentPoint32W(hdc, ws.as_ptr(), (ws.len() - 1) as i32, &mut sz);
                    SelectObject(hdc, old_f);
                    windows_sys::Win32::Graphics::Gdi::ReleaseDC(st.hwnd_main, hdc);
                }
                (sz.cx + scale(28, dpi)).max(scale(82, dpi))
            } else {
                0
            }
        } else {
            0
        };
        let update_gap = if update_btn_w > 0 { pad } else { 0 };
        let total_edit_w = (main_w - reserved_other - update_btn_w - update_gap).max(scale(140, dpi));

        st.all_search_tags = build_active_search_tags(
            st.filter_idx,
            st.i18n.filter_name(st.filter_idx),
            st.match_case,
            st.whole_mode,
            st.match_path,
            st.regex,
            st.pinyin,
        );
        if let Some(ref d_label) = st.active_date_tag_label {
            st.all_search_tags.push(SearchTagItem {
                kind: SearchTagKind::DateFilter,
                label: d_label.clone(),
            });
        }
        let max_tags_w = (total_edit_w - hist_w - scale(140, dpi)).max(0);
        let (fitted_tags, tag_rects, tags_w) =
            if st.hwnd_tag_strip.is_null() || st.all_search_tags.is_empty() || max_tags_w < scale(36, dpi) {
                (Vec::new(), Vec::new(), 0)
            } else {
                fit_search_tags_to_width(&st.all_search_tags, max_tags_w, top_h, dpi, st.font)
            };
        st.search_tags = fitted_tags;
        st.search_tag_rects = tag_rects;
        if let Some(hot) = st.tag_hot_idx {
            if hot >= st.search_tags.len() {
                st.tag_hot_idx = None;
                hide_search_tip(st);
            }
        }

        let edit_w = (total_edit_w - hist_w - tags_w).max(scale(100, dpi));
        let target_list_h = if st.cfg.preview_side == PreviewDock::Bottom {
            (dock.splitter_rect.1 - list_y).max(scale(60, dpi))
        } else {
            list_h
        };
        let preview_hwnd = st.preview.as_ref().map_or(null_mut(), |p| p.hwnd());

        let mut hdwp: HDWP = BeginDeferWindowPos(12);
        let show_flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS | SWP_SHOWWINDOW;
        let hide_flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_HIDEWINDOW;
        let defer_pos = |hdwp: &mut HDWP, hwnd: HWND, x: i32, y: i32, cw: i32, ch: i32, flags: u32| {
            if hwnd.is_null() {
                return;
            }
            if !hdwp.is_null() {
                let next = DeferWindowPos(*hdwp, hwnd, null_mut(), x, y, cw, ch, flags);
                if !next.is_null() {
                    *hdwp = next;
                    return;
                }
                *hdwp = null_mut();
            }
            SetWindowPos(hwnd, null_mut(), x, y, cw, ch, flags);
        };

        if st.cfg.show_menu_bar {
            defer_pos(&mut hdwp, st.hwnd_menubar, main_x, 0, main_w, menu_h, show_flags);
        } else {
            defer_pos(&mut hdwp, st.hwnd_menubar, 0, 0, 0, 0, hide_flags);
        }
        defer_pos(&mut hdwp, st.hwnd_chip, 0, 0, 0, 0, hide_flags);

        if !st.cfg.show_filter_bar {
            defer_pos(&mut hdwp, st.hwnd_filter, 0, 0, 0, 0, hide_flags);
        } else if st.cfg.filter_position == SidePos::Left {
            defer_pos(
                &mut hdwp,
                st.hwnd_filter,
                main_x + pad,
                search_y,
                filter_w,
                scale(260, dpi),
                show_flags,
            );
        } else {
            let right_edge_x = edit_x + edit_w + tags_w + hist_w + update_gap + update_btn_w;
            defer_pos(
                &mut hdwp,
                st.hwnd_filter,
                pad + right_edge_x,
                search_y,
                filter_w,
                scale(260, dpi),
                show_flags,
            );
        }

        defer_pos(&mut hdwp, st.hwnd_edit, edit_x, search_y, edit_w, top_h, show_flags);
        if tags_w > 0 {
            defer_pos(
                &mut hdwp,
                st.hwnd_tag_strip,
                edit_x + edit_w,
                search_y,
                tags_w,
                top_h,
                show_flags,
            );
        } else {
            defer_pos(&mut hdwp, st.hwnd_tag_strip, 0, 0, 0, 0, hide_flags);
        }
        defer_pos(
            &mut hdwp,
            st.hwnd_hist_btn,
            edit_x + edit_w + tags_w,
            search_y,
            hist_w,
            top_h,
            show_flags,
        );
        if update_btn_w > 0 {
            let ux = edit_x + edit_w + tags_w + hist_w + update_gap;
            defer_pos(
                &mut hdwp,
                st.hwnd_update_btn,
                ux,
                search_y,
                update_btn_w,
                top_h,
                show_flags,
            );
        } else {
            defer_pos(&mut hdwp, st.hwnd_update_btn, 0, 0, 0, 0, hide_flags);
        }

        if let Some((px, py, pw, ph)) = dock.preview_rect {
            defer_pos(&mut hdwp, preview_hwnd, px, py, pw, ph, show_flags);
        } else {
            if let Some(p) = &st.preview {
                p.hide_tooltip();
            }
            defer_pos(&mut hdwp, preview_hwnd, 0, 0, 0, 0, hide_flags);
        }

        let (sx, sy, sw, sh) = dock.splitter_rect;
        defer_pos(&mut hdwp, st.hwnd_splitter, sx, sy, sw, sh, show_flags);
        if st.cfg.view_mode == ViewMode::Thumbnails && !st.hwnd_thumb.is_null() {
            defer_pos(&mut hdwp, st.hwnd_list, 0, 0, 0, 0, hide_flags);
            defer_pos(&mut hdwp, st.hwnd_thumb, main_x, list_y, main_w, target_list_h, show_flags);
        } else {
            defer_pos(&mut hdwp, st.hwnd_thumb, 0, 0, 0, 0, hide_flags);
            defer_pos(&mut hdwp, st.hwnd_list, main_x, list_y, main_w, target_list_h, show_flags);
        }

        if st.cfg.show_status_bar {
            defer_pos(&mut hdwp, st.hwnd_status, 0, h - status_h, w, status_h, show_flags);
        } else {
            defer_pos(&mut hdwp, st.hwnd_status, 0, 0, 0, 0, hide_flags);
        }

        if !hdwp.is_null() {
            EndDeferWindowPos(hdwp);
        }

        if st.cfg.show_menu_bar && !st.hwnd_menubar.is_null() {
            layout_menubar_items(st);
            InvalidateRect(st.hwnd_menubar, null(), 0);
        }
        if !st.hwnd_tag_strip.is_null() && tags_w > 0 {
            InvalidateRect(st.hwnd_tag_strip, null(), 0);
        }
        if !st.hwnd_hist_btn.is_null() {
            InvalidateRect(st.hwnd_hist_btn, null(), 0);
        }
        if !st.hwnd_update_btn.is_null() && update_btn_w > 0 {
            InvalidateRect(st.hwnd_update_btn, null(), 0);
        }
        if !st.hwnd_splitter.is_null() {
            InvalidateRect(st.hwnd_splitter, null(), 0);
        }
        if dock.preview_rect.is_some() && !preview_hwnd.is_null() {
            InvalidateRect(preview_hwnd, null(), 0);
        }
        if !st.hwnd_list.is_null() && st.cfg.view_mode == ViewMode::Details {
            InvalidateRect(st.hwnd_list, null(), 0);
        }
        if !st.hwnd_thumb.is_null() && st.cfg.view_mode == ViewMode::Thumbnails {
            InvalidateRect(st.hwnd_thumb, null(), 0);
        }
        if st.cfg.show_status_bar {
            if !st.hwnd_status_tip.is_null() {
                let rects = status_part_rects(w, status_h, dpi);
                for (i, rc_part) in rects.iter().enumerate().skip(1) {
                    let mut ti: TTTOOLINFOW = std::mem::zeroed();
                    ti.cbSize = std::mem::size_of::<TTTOOLINFOW>() as u32;
                    ti.hwnd = st.hwnd_status;
                    ti.uId = i;
                    ti.rect = *rc_part;
                    SendMessageW(
                        st.hwnd_status_tip,
                        TTM_NEWTOOLRECTW,
                        0,
                        &ti as *const _ as LPARAM,
                    );
                }
            }
            InvalidateRect(st.hwnd_status, null(), 0);
        }
        if st.cfg.preview_auto_fit_path
            && st.cfg.view_mode == ViewMode::Details
            && !st.hwnd_list.is_null()
        {
            schedule_deferred_repaint(st.hwnd_main, &st.pending_defer_flags, DEFER_FIT_PATH);
        }
    }
}

unsafe fn apply_auto_fit_path_column(app: &Rc<GuiApp>) {
    let cur_flags = app.pending_defer_flags.get();
    app.pending_defer_flags.set(cur_flags & !DEFER_FIT_PATH);

    let targets = {
        let Ok(st) = app.state.try_borrow() else {
            return;
        };
        if !st.cfg.preview_auto_fit_path
            || st.cfg.view_mode != ViewMode::Details
            || !st.cfg.col_visible[4]
            || st.hwnd_list.is_null()
            || st.hwnd_main.is_null()
        {
            return;
        }
        (st.hwnd_list, st.hwnd_main, st.cfg.col_visible)
    };
    let (hwnd_list, hwnd_main, col_visible) = targets;
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd_list, &mut rc);
    let client_w = rc.right - rc.left;
    if client_w <= 0 {
        return;
    }
    let mut used = 0i32;
    for (col_idx, vis) in col_visible.iter().enumerate() {
        if col_idx == 4 || !*vis {
            continue;
        }
        let w = SendMessageW(hwnd_list, LVM_GETCOLUMNWIDTH, col_idx, 0) as i32;
        if w > 0 {
            used += w;
        }
    }
    let dpi = window_dpi(hwnd_main);
    let path_w = (client_w - used).max(scale(220, dpi));
    let cur_w = SendMessageW(hwnd_list, LVM_GETCOLUMNWIDTH, 4, 0) as i32;
    if cur_w != path_w {
        SendMessageW(hwnd_list, LVM_SETCOLUMNWIDTH, 4, path_w as LPARAM);
    }
}

fn sync_stale_overlay_snap_while_hidden(st: &mut GuiState, latest: Arc<DeltaSnapshot>) {
    if !Arc::ptr_eq(&st.snap.overlay_snap, &latest)
        && st.snap.overlay_snap.mutation_seq() != latest.mutation_seq()
    {
        if is_auto_live_frozen(st) {
            st.sync_refresh_deferred = true;
            return;
        }
        st.snap.overlay_snap = latest;
        st.snap.prune_deleted_rows();
        st.snap.clear_cache();
        st.sync_refresh_deferred = true;
    }
}

fn perform_idle_reclaim(st: &mut GuiState, aggressive: bool) {
    let hidden_or_min = unsafe { IsWindowVisible(st.hwnd_main) == 0 || IsIconic(st.hwnd_main) != 0 };
    if let Some(p) = st.preview.as_mut() {
        if aggressive || hidden_or_min {
            if hidden_or_min || !st.cfg.show_preview_panel {
                p.unload_and_shutdown();
            } else {
                p.reclaim_idle(false);
            }
        } else {
            p.reclaim_idle(!st.cfg.show_preview_panel);
        }
    }
    if hidden_or_min {
        let ov_snap = st.overlay.snapshot();
        sync_stale_overlay_snap_while_hidden(st, ov_snap);
    }
    if aggressive || hidden_or_min {
        st.meta_cache.clear();
        st.meta_cache.shrink_to_fit();
        st.type_name_cache.clear();
        st.type_name_cache.shrink_to_fit();
        if st.filter_idx != FILTER_APP_IDX {
            st.app_hits.clear();
            st.app_hits.shrink_to_fit();
            st.app_supplement_entries.clear();
            st.app_supplement_entries.shrink_to_fit();
        }
        release_shell_cache();
        unsafe {
            CoFreeUnusedLibrariesEx(0, 0);
        }
        if hidden_or_min {
            if let Ok(mut eng) = st.engine.try_write() {
                eng.evict_optional_caches(st.sort == SortKey::Path, st.pinyin);
            }
        }
    }
    if hidden_or_min || st.cfg.view_mode == ViewMode::Details {
        st.thumb_grid.clear_and_reclaim();
    }
    st.snap.clear_cache();
    let trim_ws = hidden_or_min || !st.window_active;
    trim_process_memory(trim_ws);
    request_bg_heap_reclaim(st, trim_ws);
    if !hidden_or_min {
        update_status_bar(st);
    }
}

fn hide_main_window(st: &mut GuiState) {
    st.osd_shown_for_alt = false;
    dismiss_shortcut_osd(st);
    hide_search_tip(st);
    commit_current_query_to_history(st);
    save_search_history(&st.search_history);
    if let Some(p) = st.preview.as_mut() {
        p.unload_and_shutdown();
    }
    st.meta_cache.clear();
    st.meta_cache.shrink_to_fit();
    st.type_name_cache.clear();
    st.type_name_cache.shrink_to_fit();
    if st.filter_idx != FILTER_APP_IDX {
        st.app_hits.clear();
        st.app_hits.shrink_to_fit();
        st.app_supplement_entries.clear();
        st.app_supplement_entries.shrink_to_fit();
    }
    st.thumb_grid.clear_and_reclaim();
    st.snap.clear_cache();
    release_shell_cache();
    trim_process_memory(true);
    request_bg_heap_reclaim(st, true);
    unsafe {
        let _ = SetTimer(st.hwnd_main, TIMER_IDLE_RECLAIM, 800, None);
        ShowWindow(st.hwnd_main, SW_HIDE);
    }
}

fn schedule_preview_debounce(st: &GuiState, immediate: bool) {
    if st.smoke_test || !st.cfg.show_preview_panel {
        return;
    }
    unsafe {
        if IsWindowVisible(st.hwnd_main) != 0 && IsIconic(st.hwnd_main) == 0 {
            SetTimer(
                st.hwnd_main,
                TIMER_PREVIEW_DEBOUNCE,
                if immediate { 15 } else { 70 },
                None,
            );
        }
    }
}

fn refresh_preview_now(st: &mut GuiState, force_reload: bool) {
    unsafe {
        let _ = KillTimer(st.hwnd_main, TIMER_PREVIEW_DEBOUNCE);
    }
    if !st.cfg.show_preview_panel {
        return;
    }
    let first_sel = selected_rows(st.hwnd_list).into_iter().next();
    let Some(row) = first_sel else {
        if let Some(p) = st.preview.as_mut() {
            p.unload_and_clear();
        }
        return;
    };
    let (full_path, is_dir, size, mtime_sec) = if st.filter_idx == FILTER_APP_IDX {
        let Some(h) = st.app_hits.get(row) else {
            return;
        };
        (
            h.entry.launch_full_path(),
            false,
            h.entry.size.unwrap_or(0),
            h.entry.mtime_sec,
        )
    } else {
        let Some(hit) = st.snap.get_row(row) else {
            return;
        };
        let fp = if hit.path.is_empty() {
            hit.name.clone()
        } else {
            format!("{}\\{}", hit.path, hit.name)
        };
        (fp, hit.is_dir, hit.size.unwrap_or(0), hit.mtime_sec as i64)
    };
    if is_shell_apps_uri(&full_path) {
        if let Some(p) = st.preview.as_mut() {
            p.unload_and_clear();
        }
        return;
    }
    if let Some(p) = st.preview.as_mut() {
        p.request_preview(
            Path::new(&full_path),
            is_dir,
            size,
            mtime_sec,
            &st.cfg,
            force_reload,
        );
    }
}

fn set_preview_panel_visible(app: &Rc<GuiApp>, show: bool) {
    enum TogglePlan {
        AlreadyMatched(HWND),
        Apply {
            hwnd_main: HWND,
            swp_main: Option<(i32, i32, i32, i32, u32)>,
        },
    }

    let plan = {
        let mut st = app.state.borrow_mut();
        unsafe {
            dismiss_splitter_tip(st.hwnd_splitter_tip);
        }
        hide_search_tip(&mut st);

        if st.cfg.show_preview_panel == show {
            layout_children(&mut st);
            TogglePlan::AlreadyMatched(st.hwnd_main)
        } else {
            st.cfg.show_preview_panel = show;
            st.save_config();

            let mut swp_main: Option<(i32, i32, i32, i32, u32)> = None;
            unsafe {
                let dpi = window_dpi(st.hwnd_main);
                if IsZoomed(st.hwnd_main) == 0 && IsWindowVisible(st.hwnd_main) != 0 {
                    let mut wr: RECT = std::mem::zeroed();
                    if GetWindowRect(st.hwnd_main, &mut wr) != 0 {
                        let cur_w = wr.right - wr.left;
                        let cur_h = wr.bottom - wr.top;
                        let mon = MonitorFromWindow(st.hwnd_main, MONITOR_DEFAULTTONEAREST);
                        let mut mi: MONITORINFO = std::mem::zeroed();
                        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                        let has_mi = GetMonitorInfoW(mon, &mut mi) != 0;
                        let base_flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS;
                        if show {
                            st.pre_preview_window_rect = Some((wr.left, wr.top, cur_w, cur_h));
                            match st.cfg.preview_side {
                                PreviewDock::Left => {
                                    let add_w = scale(st.cfg.preview_panel_width, dpi);
                                    let new_x = if has_mi {
                                        (wr.left - add_w).max(mi.rcWork.left)
                                    } else {
                                        wr.left - add_w
                                    };
                                    let mut target_w = cur_w + add_w;
                                    if has_mi {
                                        target_w =
                                            target_w.min((mi.rcWork.right - new_x).max(cur_w));
                                    }
                                    swp_main = Some((new_x, wr.top, target_w, cur_h, base_flags));
                                }
                                PreviewDock::Right => {
                                    let add_w = scale(st.cfg.preview_panel_width, dpi);
                                    let mut target_w = cur_w + add_w;
                                    if has_mi {
                                        let max_right_w = (mi.rcWork.right - wr.left).max(cur_w);
                                        target_w = target_w.min(max_right_w);
                                    }
                                    swp_main = Some((0, 0, target_w, cur_h, base_flags | SWP_NOMOVE));
                                }
                                PreviewDock::Bottom => {
                                    let add_h = scale(st.cfg.preview_panel_height, dpi);
                                    let mut new_y = wr.top;
                                    let mut target_h = cur_h + add_h;
                                    if has_mi {
                                        if wr.top + target_h > mi.rcWork.bottom {
                                            new_y =
                                                (mi.rcWork.bottom - target_h).max(mi.rcWork.top);
                                        }
                                        target_h =
                                            target_h.min((mi.rcWork.bottom - new_y).max(cur_h));
                                    }
                                    swp_main = Some((wr.left, new_y, cur_w, target_h, base_flags));
                                }
                            }
                        } else if let Some((ox, oy, ow, oh)) = st.pre_preview_window_rect.take() {
                            swp_main = Some((
                                ox,
                                oy,
                                ow.max(scale(420, dpi)),
                                oh.max(scale(260, dpi)),
                                base_flags,
                            ));
                        } else {
                            match st.cfg.preview_side {
                                PreviewDock::Left => {
                                    let rem_w = (cur_w - scale(st.cfg.preview_panel_width, dpi))
                                        .max(scale(420, dpi));
                                    let delta = cur_w - rem_w;
                                    if delta > 0 {
                                        swp_main = Some((
                                            wr.left + delta,
                                            wr.top,
                                            rem_w,
                                            cur_h,
                                            base_flags,
                                        ));
                                    }
                                }
                                PreviewDock::Right => {
                                    let rem_w = (cur_w - scale(st.cfg.preview_panel_width, dpi))
                                        .max(scale(420, dpi));
                                    if rem_w < cur_w {
                                        swp_main = Some((
                                            0,
                                            0,
                                            rem_w,
                                            cur_h,
                                            base_flags | SWP_NOMOVE,
                                        ));
                                    }
                                }
                                PreviewDock::Bottom => {
                                    let rem_h = (cur_h - scale(st.cfg.preview_panel_height, dpi))
                                        .max(scale(260, dpi));
                                    if rem_h < cur_h {
                                        swp_main = Some((
                                            0,
                                            0,
                                            cur_w,
                                            rem_h,
                                            base_flags | SWP_NOMOVE,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                } else if !show {
                    st.pre_preview_window_rect = None;
                }
            }

            if !show {
                if let Some(p) = st.preview.as_mut() {
                    p.unload_and_shutdown();
                }
                unsafe {
                    let _ = SetTimer(st.hwnd_main, TIMER_IDLE_RECLAIM, 600, None);
                }
                trim_process_heap();
            }

            TogglePlan::Apply {
                hwnd_main: st.hwnd_main,
                swp_main,
            }
        }
    };

    match plan {
        TogglePlan::AlreadyMatched(_hwnd_main) => unsafe {
            apply_auto_fit_path_column(app);
        },
        TogglePlan::Apply { hwnd_main, swp_main } => {
            unsafe {
                if let Some((nx, ny, nw, nh, flags)) = swp_main {
                    SetWindowPos(hwnd_main, null_mut(), nx, ny, nw, nh, flags);
                }
                {
                    let mut st = app.state.borrow_mut();
                    layout_children(&mut st);
                }
                apply_auto_fit_path_column(app);
                RedrawWindow(
                    hwnd_main,
                    null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                );
            }
            let mut st = app.state.borrow_mut();
            sync_menu_checks(&st);
            if show {
                unsafe {
                    let _ = KillTimer(st.hwnd_main, TIMER_IDLE_RECLAIM);
                }
                refresh_preview_now(&mut st, true);
            } else {
                update_status_bar(&mut st);
            }
        }
    }
}

fn menu_label(base: &str, key: &str) -> String {
    let k = key.trim();
    if k.is_empty() || k.eq_ignore_ascii_case("none") || k.eq_ignore_ascii_case("disabled") {
        base.to_string()
    } else {
        let primary = config::primary_chord_display(k);
        let disp = if primary.is_empty() { k } else { primary.as_str() };
        format!("{base}\t{disp}")
    }
}

/// Strips menu mnemonics (`(&X)`, single `&`), `\tShortcut` tails, and trailing `...`
/// for clean reuse in Undo history labels and message-box titles.
fn strip_menu_mnemonic(s: &str) -> String {
    let no_tab = s.split('\t').next().unwrap_or(s);
    let mut out = String::with_capacity(no_tab.len());
    let bytes = no_tab.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 4 <= bytes.len()
            && bytes[i] == b'('
            && bytes[i + 1] == b'&'
            && bytes[i + 2].is_ascii_alphanumeric()
            && bytes[i + 3] == b')'
        {
            i += 4;
            continue;
        }
        let ch = no_tab[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        if ch == '&' {
            let next_i = i + ch_len;
            if next_i < bytes.len() && bytes[next_i] == b'&' {
                out.push('&');
                i = next_i + 1;
                continue;
            }
            i = next_i;
            continue;
        }
        out.push(ch);
        i += ch_len;
    }
    let trimmed = out.trim();
    let stripped = trimmed.strip_suffix("...").unwrap_or(trimmed).trim();
    stripped.to_string()
}

fn build_main_menu(
    cfg: &AppConfig,
    sync_paused: bool,
    i18n: &I18n,
    update_tag: Option<&str>,
) -> HMENU {
    let sc = &cfg.shortcuts;
    let t = |k: &'static str| i18n.t(k);
    unsafe {
        let menu = CreateMenu();

        let m_file = CreatePopupMenu();
        AppendMenuW(m_file, MF_STRING, CMD_FILE_NEW_WINDOW, wide(&menu_label(t("menu.file.new_window"), &sc.new_window)).as_ptr());
        AppendMenuW(m_file, MF_STRING, CMD_FILE_OPEN_INDEX, wide(&menu_label(t("menu.file.open_index"), &sc.open_index)).as_ptr());
        let m_recent = CreatePopupMenu();
        if cfg.recent_indexes.is_empty() {
            AppendMenuW(m_recent, MF_STRING | MF_GRAYED, 0, wide(t("menu.file.no_recent")).as_ptr());
        } else {
            for (idx, p) in cfg.recent_indexes.iter().take(8).enumerate() {
                AppendMenuW(m_recent, MF_STRING, CMD_FILE_RECENT_BASE + idx, wide(p).as_ptr());
            }
        }
        AppendMenuW(m_file, MF_POPUP, m_recent as usize, wide(t("menu.file.recent_indexes")).as_ptr());
        AppendMenuW(m_file, MF_SEPARATOR, 0, null());
        AppendMenuW(m_file, MF_STRING, CMD_FILE_EXPORT, wide(&menu_label(t("menu.file.export"), &sc.export_results)).as_ptr());
        AppendMenuW(m_file, MF_SEPARATOR, 0, null());
        AppendMenuW(m_file, MF_STRING, CMD_FILE_CLOSE_WIN, wide(&menu_label(t("menu.file.close_window"), &sc.close_window)).as_ptr());
        AppendMenuW(m_file, MF_STRING, CMD_FILE_EXIT, wide(&menu_label(t("menu.file.exit"), &sc.exit_app)).as_ptr());
        AppendMenuW(menu, MF_POPUP, m_file as usize, wide(t("menu.file")).as_ptr());

        let m_edit = CreatePopupMenu();
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_UNDO, wide(&menu_label(t("menu.edit.undo"), "Ctrl+Z")).as_ptr());
        AppendMenuW(m_edit, MF_SEPARATOR, 0, null());
        AppendMenuW(m_edit, MF_STRING, CMD_FILE_OPEN_ITEM, wide(&menu_label(t("menu.edit.open"), "Enter")).as_ptr());
        AppendMenuW(m_edit, MF_STRING, CMD_FILE_OPEN_PATH, wide(&menu_label(t("menu.edit.open_path"), &sc.open_path)).as_ptr());
        AppendMenuW(m_edit, MF_STRING, CMD_FILE_TERMINAL, wide(&menu_label(t("menu.edit.open_terminal"), &sc.open_terminal)).as_ptr());
        AppendMenuW(m_edit, MF_STRING, CMD_FILE_PROPS, wide(&menu_label(t("menu.edit.properties"), &sc.properties)).as_ptr());
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_RENAME, wide(&menu_label(t("menu.edit.rename"), "F2")).as_ptr());
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_BATCH_RENAME, wide(&menu_label(t("menu.edit.batch_rename"), "Shift+F2")).as_ptr());
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_DELETE_WSL, wide(&menu_label(t("ctx.delete_wsl"), &sc.delete_by_wsl)).as_ptr());
        AppendMenuW(m_edit, MF_SEPARATOR, 0, null());
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_CUT_FILE, wide(&menu_label(t("menu.edit.cut_file"), "Ctrl+X")).as_ptr());
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_COPY_FILE, wide(&menu_label(t("menu.edit.copy_file"), &sc.copy_file)).as_ptr());
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_COPY_TO, wide(t("menu.edit.copy_to")).as_ptr());
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_MOVE_TO, wide(t("menu.edit.move_to")).as_ptr());
        AppendMenuW(m_edit, MF_SEPARATOR, 0, null());
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_COPY_PATH, wide(&menu_label(t("menu.edit.copy_path"), &sc.copy_path)).as_ptr());
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_COPY_NAME, wide(&menu_label(t("menu.edit.copy_name"), &sc.copy_name)).as_ptr());
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_COPY_WSL, wide(&menu_label(t("menu.edit.copy_wsl"), &sc.copy_wsl_path)).as_ptr());
        AppendMenuW(m_edit, MF_SEPARATOR, 0, null());
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_SELECT_ALL, wide(&menu_label(t("menu.edit.select_all"), "Ctrl+A")).as_ptr());
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_INVERT_SEL, wide(t("menu.edit.invert_sel")).as_ptr());
        AppendMenuW(m_edit, MF_SEPARATOR, 0, null());
        AppendMenuW(m_edit, MF_STRING, CMD_EDIT_FIND, wide(&menu_label(t("menu.edit.focus_search"), &sc.focus_search)).as_ptr());
        AppendMenuW(menu, MF_POPUP, m_edit as usize, wide(t("menu.edit")).as_ptr());

        let m_view = CreatePopupMenu();
        AppendMenuW(m_view, MF_STRING, CMD_VIEW_MENU_BAR, wide(&menu_label(t("menu.view.menu_bar"), &sc.toggle_menu_bar)).as_ptr());
        let m_fpos = CreatePopupMenu();
        AppendMenuW(m_fpos, MF_STRING, CMD_VIEW_FILTER_HIDE, wide(t("menu.view.filter_pos.hidden")).as_ptr());
        AppendMenuW(m_fpos, MF_STRING, CMD_VIEW_FILTER_LEFT, wide(t("menu.view.filter_pos.left")).as_ptr());
        AppendMenuW(m_fpos, MF_STRING, CMD_VIEW_FILTER_RIGHT, wide(t("menu.view.filter_pos.right")).as_ptr());
        AppendMenuW(m_view, MF_POPUP, m_fpos as usize, wide(t("menu.view.filter_pos")).as_ptr());
        AppendMenuW(m_view, MF_STRING, CMD_VIEW_STATUS_BAR, wide(t("menu.view.status_bar")).as_ptr());
        AppendMenuW(m_view, MF_STRING, CMD_VIEW_SHORTCUT_OSD, wide(t("menu.view.shortcut_osd")).as_ptr());
        AppendMenuW(m_view, MF_STRING, CMD_VIEW_QUICK_COL, wide(t("menu.view.quick_col")).as_ptr());
        AppendMenuW(m_view, MF_STRING, CMD_VIEW_ALT_ROW, wide(t("menu.view.alt_row")).as_ptr());
        AppendMenuW(m_view, MF_SEPARATOR, 0, null());
        AppendMenuW(m_view, MF_STRING, CMD_VIEW_MODE_DETAILS, wide(t("menu.view.mode_details")).as_ptr());
        AppendMenuW(m_view, MF_STRING, CMD_VIEW_MODE_THUMBS, wide(t("menu.view.mode_thumbs")).as_ptr());
        AppendMenuW(m_view, MF_SEPARATOR, 0, null());
        AppendMenuW(m_view, MF_STRING, CMD_VIEW_PREVIEW_PANEL, wide(&menu_label(t("menu.view.preview_panel"), &sc.toggle_preview)).as_ptr());
        AppendMenuW(m_view, MF_STRING, CMD_VIEW_PREVIEW_FLIP_SIDE, wide(&menu_label(t("menu.view.preview_cycle_dock"), &sc.flip_preview_side)).as_ptr());
        AppendMenuW(m_view, MF_STRING, CMD_VIEW_PREVIEW_SHELL, wide(t("menu.view.preview_shell")).as_ptr());
        AppendMenuW(m_view, MF_STRING, CMD_VIEW_AUTO_FIT_PATH, wide(t("menu.view.auto_fit_path")).as_ptr());
        AppendMenuW(m_view, MF_SEPARATOR, 0, null());
        let m_sort = CreatePopupMenu();
        AppendMenuW(m_sort, MF_STRING, CMD_VIEW_SORT_NAME, wide(&menu_label(t("menu.view.sort.name"), &sc.sort_name)).as_ptr());
        AppendMenuW(m_sort, MF_STRING, CMD_VIEW_SORT_PATH, wide(&menu_label(t("menu.view.sort.path"), &sc.sort_path)).as_ptr());
        AppendMenuW(m_sort, MF_STRING, CMD_VIEW_SORT_SIZE, wide(&menu_label(t("menu.view.sort.size"), &sc.sort_size)).as_ptr());
        AppendMenuW(m_sort, MF_STRING, CMD_VIEW_SORT_MOD, wide(&menu_label(t("menu.view.sort.modified"), &sc.sort_modified)).as_ptr());
        AppendMenuW(m_sort, MF_SEPARATOR, 0, null());
        AppendMenuW(m_sort, MF_STRING, CMD_VIEW_SORT_FOLDERS_FIRST, wide(&menu_label(t("menu.view.sort.folders_first"), &sc.toggle_folders_first)).as_ptr());
        AppendMenuW(m_sort, MF_STRING, CMD_VIEW_SORT_BOOST_HIST, wide(t("menu.view.sort.boost_history")).as_ptr());
        AppendMenuW(m_sort, MF_SEPARATOR, 0, null());
        AppendMenuW(m_sort, MF_STRING, CMD_VIEW_SORT_FUTURE_END, wide(t("menu.view.sort.future_end")).as_ptr());
        AppendMenuW(m_sort, MF_STRING, CMD_VIEW_SORT_FUTURE_EXCLUDE, wide(t("menu.view.sort.future_exclude")).as_ptr());
        AppendMenuW(m_sort, MF_STRING, CMD_VIEW_SORT_FUTURE_NORMAL, wide(t("menu.view.sort.future_normal")).as_ptr());
        AppendMenuW(m_view, MF_POPUP, m_sort as usize, wide(t("menu.view.sort_by")).as_ptr());
        AppendMenuW(m_view, MF_STRING, CMD_VIEW_REFRESH, wide(&menu_label(t("menu.view.refresh"), &sc.refresh)).as_ptr());
        AppendMenuW(m_view, MF_SEPARATOR, 0, null());
        let m_theme = CreatePopupMenu();
        AppendMenuW(m_theme, MF_STRING, CMD_VIEW_THEME_SYSTEM, wide(t("menu.view.theme.system")).as_ptr());
        AppendMenuW(m_theme, MF_STRING, CMD_VIEW_THEME_DARK, wide(t("menu.view.theme.dark")).as_ptr());
        AppendMenuW(m_theme, MF_STRING, CMD_VIEW_THEME_LIGHT, wide(t("menu.view.theme.light")).as_ptr());
        AppendMenuW(m_theme, MF_SEPARATOR, 0, null());
        AppendMenuW(m_theme, MF_STRING, CMD_VIEW_HL_SUBTLE, wide(t("menu.view.hl.subtle")).as_ptr());
        AppendMenuW(m_theme, MF_STRING, CMD_VIEW_HL_AMBER, wide(t("menu.view.hl.amber")).as_ptr());
        AppendMenuW(m_view, MF_POPUP, m_theme as usize, wide(t("menu.view.theme")).as_ptr());
        let m_top = CreatePopupMenu();
        AppendMenuW(m_top, MF_STRING, CMD_VIEW_ONTOP_NEVER, wide(t("menu.view.ontop.never")).as_ptr());
        AppendMenuW(m_top, MF_STRING, CMD_VIEW_ONTOP_ALWAYS, wide(t("menu.view.ontop.always")).as_ptr());
        AppendMenuW(m_top, MF_STRING, CMD_VIEW_ONTOP_SEARCH, wide(t("menu.view.ontop.search")).as_ptr());
        AppendMenuW(m_view, MF_POPUP, m_top as usize, wide(t("menu.view.ontop")).as_ptr());
        let m_sb = CreatePopupMenu();
        AppendMenuW(m_sb, MF_STRING, CMD_VIEW_SB_UNDERLINE, wide(t("menu.view.sb_style.underline")).as_ptr());
        AppendMenuW(m_sb, MF_STRING, CMD_VIEW_SB_BLUE, wide(t("menu.view.sb_style.blue")).as_ptr());
        AppendMenuW(m_sb, MF_STRING, CMD_VIEW_SB_ORANGE, wide(t("menu.view.sb_style.orange")).as_ptr());
        AppendMenuW(m_view, MF_POPUP, m_sb as usize, wide(t("menu.view.sb_style")).as_ptr());
        let m_fi = CreatePopupMenu();
        AppendMenuW(m_fi, MF_STRING, CMD_VIEW_FILTER_COMPACT, wide(t("menu.view.filter_ind.compact")).as_ptr());
        AppendMenuW(m_fi, MF_STRING, CMD_VIEW_FILTER_CHIP, wide(t("menu.view.filter_ind.chip")).as_ptr());
        AppendMenuW(m_view, MF_POPUP, m_fi as usize, wide(t("menu.view.filter_ind")).as_ptr());
        let m_lang = CreatePopupMenu();
        AppendMenuW(m_lang, MF_STRING, CMD_VIEW_LANG_AUTO, wide(t("menu.view.lang.auto")).as_ptr());
        AppendMenuW(m_lang, MF_STRING, CMD_VIEW_LANG_EN, wide(t("menu.view.lang.en")).as_ptr());
        AppendMenuW(m_lang, MF_STRING, CMD_VIEW_LANG_ZH, wide(t("menu.view.lang.zh")).as_ptr());
        AppendMenuW(m_view, MF_POPUP, m_lang as usize, wide(t("menu.view.language")).as_ptr());
        AppendMenuW(menu, MF_POPUP, m_view as usize, wide(t("menu.view")).as_ptr());

        let m_search = CreatePopupMenu();
        AppendMenuW(m_search, MF_STRING, CMD_SEARCH_CASE, wide(&menu_label(t("menu.search.case"), &sc.toggle_match_case)).as_ptr());
        AppendMenuW(m_search, MF_STRING, CMD_SEARCH_WHOLE, wide(&menu_label(t("menu.search.whole"), &sc.toggle_whole_word)).as_ptr());
        AppendMenuW(m_search, MF_STRING, CMD_SEARCH_WHOLE_NAME, wide(t("menu.search.whole_name")).as_ptr());
        AppendMenuW(m_search, MF_STRING, CMD_SEARCH_PATH, wide(&menu_label(t("menu.search.path"), &sc.toggle_match_path)).as_ptr());
        AppendMenuW(m_search, MF_STRING, CMD_SEARCH_REGEX, wide(&menu_label(t("menu.search.regex"), &sc.toggle_regex)).as_ptr());
        AppendMenuW(m_search, MF_STRING, CMD_SEARCH_PINYIN, wide(&menu_label(t("menu.search.pinyin"), &sc.toggle_pinyin)).as_ptr());
        AppendMenuW(m_search, MF_SEPARATOR, 0, null());
        AppendMenuW(m_search, MF_STRING, CMD_FOCUS_FILTER, wide(&menu_label(t("menu.search.focus_filter"), &sc.focus_filter)).as_ptr());
        AppendMenuW(m_search, MF_SEPARATOR, 0, null());
        for i in 0..FILTERS.len() {
            let fname = i18n.filter_name(i);
            let label = match i {
                1 => menu_label(fname, &sc.toggle_folder_only),
                5 => menu_label(fname, &sc.toggle_work_filter),
                8 => menu_label(fname, &sc.toggle_media_filter),
                FILTER_APP_IDX => menu_label(fname, &sc.toggle_app_filter),
                _ => fname.to_string(),
            };
            AppendMenuW(
                m_search,
                MF_STRING,
                CMD_SEARCH_FILTER_BASE + i,
                wide(&label).as_ptr(),
            );
        }
        AppendMenuW(menu, MF_POPUP, m_search as usize, wide(t("menu.search")).as_ptr());

        let m_index = CreatePopupMenu();
        AppendMenuW(m_index, MF_STRING, CMD_INDEX_INFO, wide(&menu_label(t("menu.index.info"), &sc.index_info)).as_ptr());
        AppendMenuW(m_index, MF_SEPARATOR, 0, null());
        let pause_lbl = if sync_paused {
            t("menu.index.resume_sync")
        } else {
            t("menu.index.pause_sync")
        };
        AppendMenuW(m_index, MF_STRING, CMD_INDEX_PAUSE_SYNC, wide(&menu_label(pause_lbl, &sc.toggle_pause_sync)).as_ptr());
        AppendMenuW(m_index, MF_STRING, CMD_INDEX_RESCAN_FOLDER, wide(t("menu.index.rescan_folder")).as_ptr());
        AppendMenuW(m_index, MF_STRING, CMD_INDEX_COMPACT, wide(t("menu.index.compact")).as_ptr());
        AppendMenuW(m_index, MF_SEPARATOR, 0, null());
        AppendMenuW(m_index, MF_STRING, CMD_INDEX_REBUILD_NTFS, wide(t("menu.index.rebuild_ntfs")).as_ptr());
        AppendMenuW(m_index, MF_STRING, CMD_INDEX_REBUILD_SCAN, wide(t("menu.index.rebuild_scan")).as_ptr());
        AppendMenuW(m_index, MF_SEPARATOR, 0, null());
        AppendMenuW(m_index, MF_STRING, CMD_INDEX_MODE_MMAP, wide(t("menu.index.mode.hybrid")).as_ptr());
        AppendMenuW(m_index, MF_STRING, CMD_INDEX_MODE_MEM, wide(t("menu.index.mode.inram")).as_ptr());
        AppendMenuW(menu, MF_POPUP, m_index as usize, wide(t("menu.index")).as_ptr());

        let m_hist = CreatePopupMenu();
        AppendMenuW(m_hist, MF_STRING, CMD_TOOLS_RUN_HISTORY, wide(&menu_label(t("menu.history.run_history"), &sc.run_history)).as_ptr());
        AppendMenuW(m_hist, MF_STRING, CMD_TOOLS_RUN_ENTER_TOP, wide(t("menu.history.enter_top")).as_ptr());
        let m_scroll = CreatePopupMenu();
        AppendMenuW(m_scroll, MF_STRING, CMD_TOOLS_ENTER_SCROLL_TOP, wide(t("menu.history.enter_scroll.top")).as_ptr());
        AppendMenuW(m_scroll, MF_STRING, CMD_TOOLS_ENTER_SCROLL_CENTER, wide(t("menu.history.enter_scroll.center")).as_ptr());
        AppendMenuW(m_scroll, MF_STRING, CMD_TOOLS_ENTER_SCROLL_BOTTOM, wide(t("menu.history.enter_scroll.bottom")).as_ptr());
        AppendMenuW(m_hist, MF_POPUP, m_scroll as usize, wide(t("menu.history.enter_scroll")).as_ptr());
        AppendMenuW(menu, MF_POPUP, m_hist as usize, wide(t("menu.history")).as_ptr());

        let m_tools = CreatePopupMenu();
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_RUN_HISTORY, wide(&menu_label(t("menu.tools.run_history"), &sc.run_history)).as_ptr());
        AppendMenuW(m_tools, MF_SEPARATOR, 0, null());
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_IME_OFF, wide(t("menu.tools.ime_off")).as_ptr());
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_CLOSE_ON_EXEC, wide(t("menu.tools.close_on_exec")).as_ptr());
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_QUOTE_PATHS, wide(t("menu.tools.quote_paths")).as_ptr());
        AppendMenuW(m_tools, MF_SEPARATOR, 0, null());
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_QUICK_10, wide(t("menu.tools.quick_10")).as_ptr());
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_QUICK_36, wide(t("menu.tools.quick_36")).as_ptr());
        AppendMenuW(m_tools, MF_SEPARATOR, 0, null());
        let m_ctx = CreatePopupMenu();
        AppendMenuW(m_ctx, MF_STRING, CMD_TOOLS_CTX_FULL, wide(t("menu.tools.ctx.full")).as_ptr());
        AppendMenuW(m_ctx, MF_STRING, CMD_TOOLS_CTX_FAST, wide(t("menu.tools.ctx.fast")).as_ptr());
        AppendMenuW(m_ctx, MF_SEPARATOR, 0, null());
        AppendMenuW(m_ctx, MF_STRING, CMD_TOOLS_CTX_WARMUP, wide(t("menu.tools.ctx.warmup")).as_ptr());
        AppendMenuW(m_tools, MF_POPUP, m_ctx as usize, wide(t("menu.tools.ctx_mode")).as_ptr());
        AppendMenuW(m_tools, MF_SEPARATOR, 0, null());
        AppendMenuW(
            m_tools,
            MF_STRING,
            CMD_TOOLS_GLOBAL_HOTKEY,
            wide(&menu_label(t("menu.tools.global_hotkey"), &cfg.global_hotkey)).as_ptr(),
        );
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_EDIT_CONFIG, wide(t("menu.tools.edit_config")).as_ptr());
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_EDIT_APP_ALIASES, wide(t("menu.tools.edit_app_aliases")).as_ptr());
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_EFU_EDITOR, wide(t("menu.tools.efu_editor")).as_ptr());
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_OPEN_CFG_DIR, wide(t("menu.tools.open_cfg_dir")).as_ptr());
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_OPEN_PERF_LOG, wide(t("menu.tools.open_perf_log")).as_ptr());
        AppendMenuW(m_tools, MF_SEPARATOR, 0, null());
        AppendMenuW(m_tools, MF_STRING, CMD_TOOLS_OPTIONS, wide(&menu_label(t("menu.tools.options"), &sc.open_options)).as_ptr());
        AppendMenuW(menu, MF_POPUP, m_tools as usize, wide(t("menu.tools")).as_ptr());

        let m_help = CreatePopupMenu();
        AppendMenuW(m_help, MF_STRING, CMD_HELP_SHORTCUTS, wide(&menu_label(t("menu.help.shortcuts"), "F1")).as_ptr());
        AppendMenuW(m_help, MF_STRING, CMD_HELP_CHECK_UPDATE, wide(t("menu.help.check_update")).as_ptr());
        AppendMenuW(m_help, MF_SEPARATOR, 0, null());
        AppendMenuW(m_help, MF_STRING, CMD_HELP_ABOUT, wide(t("menu.help.about")).as_ptr());
        AppendMenuW(menu, MF_POPUP, m_help as usize, wide(t("menu.help")).as_ptr());

        if let Some(tag) = update_tag {
            let badge_txt = i18n.tf("upd.badge.label", &[("tag", tag)]);
            let mut label = wide(&format!("  {badge_txt}  "));
            let mut mii: MENUITEMINFOW = std::mem::zeroed();
            mii.cbSize = std::mem::size_of::<MENUITEMINFOW>() as u32;
            mii.fMask = MIIM_ID | MIIM_FTYPE | MIIM_STRING;
            mii.fType = MFT_STRING | MFT_RIGHTJUSTIFY;
            mii.wID = CMD_HELP_UPDATE_BADGE as u32;
            mii.dwTypeData = label.as_mut_ptr();
            InsertMenuItemW(menu, u32::MAX, 1, &mii);
        }

        menu
    }
}

fn rebuild_and_apply_menu(st: &mut GuiState) {
    let old = st.hmenu_main;
    let paused = st
        .live_sync
        .as_ref()
        .is_some_and(|l| l.is_paused())
        || !st.cfg.auto_refresh;
    let badge_tag = st.available_update.as_ref().map(|u| u.tag_name.as_str());
    st.hmenu_main = build_main_menu(&st.cfg, paused, &st.i18n, badge_tag);
    unsafe {
        sync_menubar_items_from_hmenu(st);
        if !old.is_null() {
            DestroyMenu(old);
        }
    }
    sync_menu_checks(st);
}

fn apply_language_change(st: &mut GuiState) {
    st.i18n = I18n::load(&st.cfg.language);
    rebuild_and_apply_menu(st);
    update_window_title(st);

    let col_keys = [
        "col.name",
        "col.key",
        "col.size",
        "col.modified",
        "col.path",
        "col.ext",
        "col.created",
        "col.run_count",
        "col.type",
        "col.attrs",
    ];
    unsafe {
        for (idx, k) in col_keys.iter().enumerate() {
            let mut wt = wide(st.i18n.t(k));
            let mut col: LVCOLUMNW = std::mem::zeroed();
            col.mask = LVCF_TEXT;
            col.pszText = wt.as_mut_ptr();
            SendMessageW(st.hwnd_list, LVM_SETCOLUMNW, idx, &col as *const _ as LPARAM);
        }
        if !st.hwnd_header.is_null() {
            InvalidateRect(st.hwnd_header, null(), 1);
        }
        if !st.hwnd_filter.is_null() {
            InvalidateRect(st.hwnd_filter, null(), 1);
        }
        if !st.hwnd_chip.is_null() {
            InvalidateRect(st.hwnd_chip, null(), 1);
        }
    }
    layout_children(st);
    let dpi = window_dpi(st.hwnd_main);
    let is_zh = st.i18n.lang_code().starts_with("zh");
    if let Some(p) = st.preview.as_mut() {
        p.update_theme(st.dark, dpi, &st.i18n);
        p.update_shortcuts(
            &st.cfg.shortcuts.flip_preview_side,
            &st.cfg.shortcuts.toggle_preview,
            is_zh,
        );
    }
    if let Some(o) = st.osd.as_mut() {
        o.invalidate_cache();
    }
    refresh_splitter_tooltip(st);
    update_window_title(st);
    update_status_bar(st);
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
        let fpos_id = if !st.cfg.show_filter_bar {
            CMD_VIEW_FILTER_HIDE
        } else if st.cfg.filter_position == SidePos::Left {
            CMD_VIEW_FILTER_LEFT
        } else {
            CMD_VIEW_FILTER_RIGHT
        };
        CheckMenuRadioItem(m, CMD_VIEW_FILTER_HIDE as u32, CMD_VIEW_FILTER_RIGHT as u32, fpos_id as u32, MF_BYCOMMAND);
        CheckMenuItem(m, CMD_VIEW_STATUS_BAR as u32, MF_BYCOMMAND | check_flag(st.cfg.show_status_bar));
        CheckMenuItem(m, CMD_VIEW_SHORTCUT_OSD as u32, MF_BYCOMMAND | check_flag(st.cfg.show_shortcut_osd));
        CheckMenuItem(m, CMD_VIEW_QUICK_COL as u32, MF_BYCOMMAND | check_flag(st.cfg.show_quick_select_col));
        CheckMenuItem(m, CMD_VIEW_ALT_ROW as u32, MF_BYCOMMAND | check_flag(st.cfg.alternate_row_color));
        let vm_id = match st.cfg.view_mode {
            ViewMode::Details => CMD_VIEW_MODE_DETAILS,
            ViewMode::Thumbnails => CMD_VIEW_MODE_THUMBS,
        };
        CheckMenuRadioItem(m, CMD_VIEW_MODE_DETAILS as u32, CMD_VIEW_MODE_THUMBS as u32, vm_id as u32, MF_BYCOMMAND);
        let undo_en = if st.undo_stack.is_empty() { MF_DISABLED } else { MF_ENABLED };
        EnableMenuItem(m, CMD_EDIT_UNDO as u32, MF_BYCOMMAND | undo_en);
        let undo_txt = if let Some(last) = st.undo_stack.last() {
            menu_label(&st.i18n.tf("menu.edit.undo_named", &[("action", &last.label)]), "Ctrl+Z")
        } else {
            menu_label(st.i18n.t("menu.edit.undo"), "Ctrl+Z")
        };
        let mut wt_undo = wide(&undo_txt);
        let mut mii_u: MENUITEMINFOW = std::mem::zeroed();
        mii_u.cbSize = std::mem::size_of::<MENUITEMINFOW>() as u32;
        mii_u.fMask = MIIM_STRING;
        mii_u.dwTypeData = wt_undo.as_mut_ptr();
        windows_sys::Win32::UI::WindowsAndMessaging::SetMenuItemInfoW(m, CMD_EDIT_UNDO as u32, 0, &mii_u);
        CheckMenuItem(m, CMD_VIEW_PREVIEW_PANEL as u32, MF_BYCOMMAND | check_flag(st.cfg.show_preview_panel));
        CheckMenuItem(m, CMD_VIEW_PREVIEW_SHELL as u32, MF_BYCOMMAND | check_flag(st.cfg.preview_shell_handler));
        CheckMenuItem(m, CMD_VIEW_AUTO_FIT_PATH as u32, MF_BYCOMMAND | check_flag(st.cfg.preview_auto_fit_path));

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

        let sb_id = match st.cfg.status_bar_style {
            StatusBarStyle::Underline => CMD_VIEW_SB_UNDERLINE,
            StatusBarStyle::Blue => CMD_VIEW_SB_BLUE,
            StatusBarStyle::Orange => CMD_VIEW_SB_ORANGE,
        };
        CheckMenuRadioItem(m, CMD_VIEW_SB_UNDERLINE as u32, CMD_VIEW_SB_ORANGE as u32, sb_id as u32, MF_BYCOMMAND);

        let fi_id = match st.cfg.filter_indicator {
            FilterIndicatorStyle::Compact => CMD_VIEW_FILTER_COMPACT,
            FilterIndicatorStyle::Chip => CMD_VIEW_FILTER_CHIP,
        };
        CheckMenuRadioItem(m, CMD_VIEW_FILTER_COMPACT as u32, CMD_VIEW_FILTER_CHIP as u32, fi_id as u32, MF_BYCOMMAND);

        let lang_low = st.cfg.language.trim().to_ascii_lowercase();
        let lang_id = if lang_low == "auto" || lang_low == "system" || lang_low.is_empty() {
            CMD_VIEW_LANG_AUTO
        } else if lang_low.starts_with("zh") {
            CMD_VIEW_LANG_ZH
        } else {
            CMD_VIEW_LANG_EN
        };
        CheckMenuRadioItem(m, CMD_VIEW_LANG_AUTO as u32, CMD_VIEW_LANG_ZH as u32, lang_id as u32, MF_BYCOMMAND);

        let sort_id = match st.sort {
            SortKey::Name => CMD_VIEW_SORT_NAME,
            SortKey::Path => CMD_VIEW_SORT_PATH,
            SortKey::Size => CMD_VIEW_SORT_SIZE,
            SortKey::Modified => CMD_VIEW_SORT_MOD,
        };
        CheckMenuRadioItem(m, CMD_VIEW_SORT_NAME as u32, CMD_VIEW_SORT_MOD as u32, sort_id as u32, MF_BYCOMMAND);
        CheckMenuItem(m, CMD_VIEW_SORT_FOLDERS_FIRST as u32, MF_BYCOMMAND | check_flag(st.cfg.folders_first));
        CheckMenuItem(
            m,
            CMD_VIEW_SORT_BOOST_HIST as u32,
            MF_BYCOMMAND | check_flag(st.cfg.enable_run_history && st.cfg.sort_boost_run_history),
        );
        let future_id = match st.cfg.future_mtime_sort {
            FutureMtimeMode::PushToEnd => CMD_VIEW_SORT_FUTURE_END,
            FutureMtimeMode::Exclude => CMD_VIEW_SORT_FUTURE_EXCLUDE,
            FutureMtimeMode::Normal => CMD_VIEW_SORT_FUTURE_NORMAL,
        };
        CheckMenuRadioItem(
            m,
            CMD_VIEW_SORT_FUTURE_END as u32,
            CMD_VIEW_SORT_FUTURE_NORMAL as u32,
            future_id as u32,
            MF_BYCOMMAND,
        );

        CheckMenuItem(m, CMD_SEARCH_CASE as u32, MF_BYCOMMAND | check_flag(st.match_case));
        CheckMenuItem(m, CMD_SEARCH_WHOLE as u32, MF_BYCOMMAND | check_flag(st.whole_mode == WholeMatchMode::Word));
        CheckMenuItem(m, CMD_SEARCH_WHOLE_NAME as u32, MF_BYCOMMAND | check_flag(st.whole_mode == WholeMatchMode::FullName));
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
        let scroll_id = match st.cfg.enter_scroll_align {
            EnterScrollAlign::Top => CMD_TOOLS_ENTER_SCROLL_TOP,
            EnterScrollAlign::Center => CMD_TOOLS_ENTER_SCROLL_CENTER,
            EnterScrollAlign::Bottom => CMD_TOOLS_ENTER_SCROLL_BOTTOM,
        };
        CheckMenuRadioItem(
            m,
            CMD_TOOLS_ENTER_SCROLL_TOP as u32,
            CMD_TOOLS_ENTER_SCROLL_BOTTOM as u32,
            scroll_id as u32,
            MF_BYCOMMAND,
        );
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
        let ctx_id = if st.cfg.context_menu_mode == ContextMenuMode::Fast {
            CMD_TOOLS_CTX_FAST
        } else {
            CMD_TOOLS_CTX_FULL
        };
        CheckMenuRadioItem(m, CMD_TOOLS_CTX_FULL as u32, CMD_TOOLS_CTX_FAST as u32, ctx_id as u32, MF_BYCOMMAND);
        CheckMenuItem(m, CMD_TOOLS_CTX_WARMUP as u32, MF_BYCOMMAND | check_flag(st.cfg.shell_menu_warmup));
    }
}

fn apply_background_delete_reconcile(
    candidates: &[(String, bool)],
    engine: &Arc<RwLock<HybridEngine>>,
    overlay: &Arc<SharedOverlay>,
    wal: &Arc<Mutex<IndexWal>>,
) -> (Arc<DeltaSnapshot>, bool) {
    let missing: Vec<(String, bool)> = candidates
        .iter()
        .filter(|(p, _)| !p.trim_matches(['\r', '\n', '\0']).is_empty() && !path_exists_exact(p))
        .cloned()
        .collect();
    if missing.is_empty() {
        return (overlay.snapshot(), false);
    }
    let resolved: Vec<(String, Vec<u32>)> = {
        let eng = engine.read().unwrap();
        missing
            .into_iter()
            .map(|(p, hint)| {
                let (base_ids, _) = eng.resolve_remove_base_ids(&p, hint);
                (p, base_ids)
            })
            .collect()
    };
    let mut wal_deletes = Vec::new();
    overlay.mutate(|ov| {
        for (p, base_ids) in &resolved {
            if ov.apply_remove_prepared(p, base_ids) {
                wal_deletes.push(p.clone());
            }
        }
    });
    if !wal_deletes.is_empty() {
        if let Ok(mut w) = wal.lock() {
            for p in &wal_deletes {
                let _ = w.append_delete(p);
            }
            let _ = w.flush();
        }
    }
    (overlay.snapshot(), !wal_deletes.is_empty())
}

fn apply_instant_visual_prune(
    st: &mut GuiState,
    new_overlay: Arc<DeltaSnapshot>,
    changed: bool,
) {
    st.snap.overlay_snap = new_overlay;
    let removed = st.snap.prune_deleted_rows();
    if removed > 0 {
        unsafe {
            SendMessageW(
                st.hwnd_list,
                LVM_SETITEMCOUNT,
                st.snap.visible_count(),
                (LVSICF_NOSCROLL | LVSICF_NOINVALIDATEALL) as LPARAM,
            );
            InvalidateRect(st.hwnd_list, null(), 0);
        }
    }
    if changed || removed > 0 {
        st.snap.clear_cache();
        trigger_live_refresh_forced(st);
        update_status_bar(st);
    }
}

fn spawn_reconcile_paths(st: &GuiState, candidates: Vec<(String, bool)>) {
    if candidates.is_empty() {
        return;
    }
    let engine = Arc::clone(&st.engine);
    let overlay = Arc::clone(&st.overlay);
    let wal = Arc::clone(&st.wal);
    let hwnd_slot = Arc::clone(&st.hwnd_slot);
    thread::spawn(move || {
        let (new_overlay, changed) =
            apply_background_delete_reconcile(&candidates, &engine, &overlay, &wal);
        post_boxed_to_slot(
            &hwnd_slot,
            WM_MUTATION_DONE,
            0,
            MutationOutcome {
                new_overlay,
                changed,
                from_delete_op: false,
            },
        );
    });
}

fn spawn_delete_and_reconcile(
    st: &mut GuiState,
    paths: Vec<String>,
    candidates: Vec<(String, bool)>,
    permanent: bool,
) {
    if paths.is_empty() {
        return;
    }
    st.active_bg_deletes += 1;
    update_status_bar(st);
    let engine = Arc::clone(&st.engine);
    let overlay = Arc::clone(&st.overlay);
    let wal = Arc::clone(&st.wal);
    let hwnd_slot = Arc::clone(&st.hwnd_slot);
    let perf = Arc::clone(&st.perf);
    let target_cnt = paths.len();
    thread::spawn(move || {
        let t0 = std::time::Instant::now();
        delete_files_on_sta_thread_sync(&paths, permanent);
        let op_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let t_rec = std::time::Instant::now();
        let (new_overlay, changed) =
            apply_background_delete_reconcile(&candidates, &engine, &overlay, &wal);
        let rec_ms = t_rec.elapsed().as_secs_f64() * 1000.0;
        let del_cnt = candidates
            .iter()
            .filter(|(p, _)| !path_exists_exact(p))
            .count();
        perf.log_mutation(
            if permanent {
                "explorer_delete_perm"
            } else {
                "explorer_recycle"
            },
            target_cnt,
            del_cnt,
            0,
            false,
            op_ms,
            rec_ms,
        );
        post_boxed_to_slot(
            &hwnd_slot,
            WM_MUTATION_DONE,
            0,
            MutationOutcome {
                new_overlay,
                changed,
                from_delete_op: true,
            },
        );
    });
}

fn spawn_rename_and_sync(st: &GuiState, p: dialogs::RenameApplyPayload) {
    let engine = Arc::clone(&st.engine);
    let overlay = Arc::clone(&st.overlay);
    let wal = Arc::clone(&st.wal);
    let hwnd_slot = Arc::clone(&st.hwnd_slot);
    let perf = Arc::clone(&st.perf);
    thread::spawn(move || {
        let t0 = std::time::Instant::now();
        let outcome = match rename_item_with_wsl_fallback(&p.old_path, &p.new_name) {
            Ok(RenameResult { new_path, used_wsl }) => {
                let ren_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let t_rec = std::time::Instant::now();
                let new_ext = shell::extended_win_path(&new_path);
                let meta = std::fs::symlink_metadata(&new_ext).ok();
                let is_dir = meta.as_ref().map_or(p.is_dir, |m| m.is_dir());
                let size = if is_dir {
                    None
                } else {
                    meta.as_ref().map(|m| m.len())
                };
                let mtime_sec = meta
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs().min(u32::MAX as u64) as u32);
                let ((old_base_ids, _), ext_id, new_base_ids) = {
                    let eng = engine.read().unwrap();
                    (
                        eng.resolve_remove_base_ids(&p.old_path, p.is_dir),
                        if is_dir {
                            0
                        } else {
                            eng.find_ext_id(&p.new_name)
                        },
                        eng.find_all_entry_ids_by_path(&new_path),
                    )
                };
                let (mut did_del, mut did_add) = (false, false);
                overlay.mutate(|ov| {
                    did_del = ov.apply_remove_prepared(&p.old_path, &old_base_ids);
                    did_add = ov.apply_upsert_prepared(
                        &new_path,
                        is_dir,
                        size,
                        mtime_sec,
                        ext_id,
                        &new_base_ids,
                    );
                });
                if did_del || did_add {
                    if let Ok(mut w) = wal.lock() {
                        if did_del {
                            let _ = w.append_delete(&p.old_path);
                        }
                        if did_add {
                            let _ = w.append_upsert(&new_path, is_dir, size, mtime_sec);
                        }
                        let _ = w.flush();
                    }
                }
                let rec_ms = t_rec.elapsed().as_secs_f64() * 1000.0;
                perf.log_mutation(
                    if used_wsl { "rename_wsl" } else { "rename_win32" },
                    1,
                    1,
                    0,
                    false,
                    ren_ms,
                    rec_ms,
                );
                RenameOutcome {
                    new_overlay: overlay.snapshot(),
                    old_path: Some(p.old_path.clone()),
                    new_path: Some(new_path),
                    is_dir,
                    error: None,
                }
            }
            Err(err) => {
                perf.log_mutation(
                    "rename_fail",
                    1,
                    0,
                    1,
                    false,
                    t0.elapsed().as_secs_f64() * 1000.0,
                    0.0,
                );
                RenameOutcome {
                    new_overlay: overlay.snapshot(),
                    old_path: None,
                    new_path: None,
                    is_dir: p.is_dir,
                    error: Some(err),
                }
            }
        };
        post_boxed_to_slot(&hwnd_slot, WM_RENAME_DONE, 0, outcome);
    });
}

fn trigger_wsl_delete(st: &GuiState, items: Vec<(String, String, bool)>) {
    let targets: Vec<(String, bool)> = items.into_iter().map(|(_, p, d)| (p, d)).collect();
    if targets.is_empty() {
        return;
    }
    let engine = Arc::clone(&st.engine);
    let overlay = Arc::clone(&st.overlay);
    let wal = Arc::clone(&st.wal);
    let hwnd_slot = Arc::clone(&st.hwnd_slot);
    let perf = Arc::clone(&st.perf);
    thread::spawn(move || {
        let t_scan = std::time::Instant::now();
        let scan = scan_wsl_delete_impact(&targets, 10_000);
        if scan.all_verified_empty_safe_dirs {
            let t0 = std::time::Instant::now();
            let report = delete_paths_by_wsl_with_progress(&targets, false, None, |_| {});
            let op_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let t_rec = std::time::Instant::now();
            let (new_overlay, changed) =
                apply_background_delete_reconcile(&report.deleted, &engine, &overlay, &wal);
            let rec_ms = t_rec.elapsed().as_secs_f64() * 1000.0;
            perf.log_mutation(
                "wsl_rmdir_silent",
                targets.len(),
                report.deleted.len(),
                report.failed.len(),
                report.cancelled,
                op_ms + t_scan.elapsed().as_secs_f64() * 1000.0,
                rec_ms,
            );
            post_boxed_to_slot(
                &hwnd_slot,
                WM_WSL_DELETE_DONE,
                0,
                WslDeleteOutcome {
                    report,
                    new_overlay,
                    changed,
                },
            );
        } else {
            post_boxed_to_slot(
                &hwnd_slot,
                WM_WSL_SCAN_READY,
                0,
                WslScanOutcome { targets, scan },
            );
        }
    });
}

fn trigger_f2_rename(app: &Rc<GuiApp>) {
    let target = {
        let mut st = app.state.borrow_mut();
        action_targets(&mut st, false)
            .into_iter()
            .next()
            .map(|(name, full_path, is_dir)| {
                (
                    st.hwnd_main,
                    full_path,
                    name,
                    is_dir,
                    st.cfg.rename_skip_ext,
                    st.dark,
                    st.i18n.clone(),
                )
            })
    };
    if let Some((hwnd_main, full_path, name, is_dir, rename_skip_ext, dark, i18n)) = target {
        dialogs::open_rename_window(
            hwnd_main,
            &full_path,
            &name,
            is_dir,
            rename_skip_ext,
            dark,
            &i18n,
        );
    }
}

fn show_list_context_menu(app: &Rc<GuiApp>) {
    let (hwnd_main, items, fast_mode, top_owned) = {
        let mut st = app.state.borrow_mut();
        let items = action_targets(&mut st, false);
        if items.is_empty() {
            return;
        }
        let sc = &st.cfg.shortcuts;
        let top_owned = (
            menu_label(st.i18n.t("ctx.open_path"), &sc.open_path),
            menu_label(st.i18n.t("ctx.terminal"), &sc.open_terminal),
            menu_label(st.i18n.t("ctx.copy_name"), &sc.copy_name),
            menu_label(st.i18n.t("ctx.copy_path"), &sc.copy_path),
            menu_label(st.i18n.t("ctx.copy_wsl"), &sc.copy_wsl_path),
            st.i18n.t("ctx.set_run_count").to_string(),
            st.i18n.t("ctx.delete_wsl").to_string(),
            st.cfg.ctx_vis_open_path,
            st.cfg.ctx_vis_terminal,
            st.cfg.ctx_vis_copy_name,
            st.cfg.ctx_vis_copy_path,
            st.cfg.ctx_vis_copy_wsl,
            st.cfg.enable_run_history,
            st.cfg.ctx_vis_set_run_count,
            st.cfg.ctx_vis_delete_wsl,
        );
        (
            st.hwnd_main,
            items,
            st.cfg.context_menu_mode == ContextMenuMode::Fast,
            top_owned,
        )
    };
    let paths: Vec<String> = items.iter().map(|(_, p, _)| p.clone()).collect();
    let candidates: Vec<(String, bool)> = items.iter().map(|(_, p, d)| (p.clone(), *d)).collect();
    let mut pt = POINT { x: 0, y: 0 };
    let shift_down = unsafe { GetKeyState(VK_SHIFT as i32) < 0 };
    unsafe {
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd_main);
    }

    if fast_mode
        && !shift_down
        && show_quick_context_menu(app, &items, &paths, pt, true)
    {
        return;
    }

    let top_labels = ShellTopLabels {
        open_path: ctx_vis_visible(top_owned.7, shift_down).then_some(top_owned.0.as_str()),
        terminal: ctx_vis_visible(top_owned.8, shift_down).then_some(top_owned.1.as_str()),
        copy_name: ctx_vis_visible(top_owned.9, shift_down).then_some(top_owned.2.as_str()),
        copy_path: ctx_vis_visible(top_owned.10, shift_down).then_some(top_owned.3.as_str()),
        copy_wsl: ctx_vis_visible(top_owned.11, shift_down).then_some(top_owned.4.as_str()),
        set_run_count: (top_owned.12 && ctx_vis_visible(top_owned.13, shift_down))
            .then_some(top_owned.5.as_str()),
        delete_wsl: ctx_vis_visible(top_owned.14, shift_down).then_some(top_owned.6.as_str()),
    };

    match show_explorer_context_menu(hwnd_main, &paths, pt, &top_labels) {
        ShellMenuOutcome::Cancelled => return,
        ShellMenuOutcome::ShellInvoked => {
            // Dual-path reconciliation for deletes/renames executed via native Explorer verbs
            let mut st = app.state.borrow_mut();
            st.pending_shell_reconcile_paths = candidates.clone();
            spawn_reconcile_paths(&st, candidates);
            unsafe {
                SetTimer(st.hwnd_main, TIMER_SHELL_RECONCILE, 250, None);
            }
            return;
        }
        ShellMenuOutcome::Custom(cmd) => {
            match cmd {
                CTX_TOP_OPEN_PATH => {
                    if let Some((_, p, _)) = items.first() {
                        execute_open_path(app, p, OpenMode::Explorer);
                    }
                }
                CTX_TOP_TERMINAL => {
                    if let Some((_, p, is_dir)) = items.first() {
                        execute_open_path(app, p, OpenMode::Terminal(*is_dir));
                    }
                }
                CTX_TOP_COPY_NAME => {
                    let names: Vec<String> = items.iter().map(|(n, _, _)| n.clone()).collect();
                    copy_text_to_clipboard(hwnd_main, &names.join("\r\n"));
                }
                CTX_TOP_COPY_PATH => {
                    let dq = app.state.borrow().cfg.double_quote_copy_path;
                    copy_text_to_clipboard(hwnd_main, &format_copy_paths(&paths, dq));
                }
                CTX_TOP_COPY_WSL => {
                    let dq = app.state.borrow().cfg.double_quote_copy_path;
                    let wsl: Vec<String> = paths.iter().map(|p| to_wsl_path(p)).collect();
                    copy_text_to_clipboard(hwnd_main, &format_copy_paths(&wsl, dq));
                }
                CTX_TOP_SET_RUN_COUNT => {
                    if let Some((_, p, _)) = items.first() {
                        let (cur, dark, i18n) = {
                            let st = app.state.borrow();
                            let cur = st
                                .run_history
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .count_of(p);
                            (cur, st.dark, st.i18n.clone())
                        };
                        dialogs::open_set_run_count_window(hwnd_main, p, cur, dark, &i18n);
                    }
                }
                CTX_TOP_DELETE_WSL => {
                    let st = app.state.borrow_mut();
                    trigger_wsl_delete(&st, items);
                }
                _ => {}
            }
            return;
        }
        ShellMenuOutcome::FallbackNeeded => {
            let missing: Vec<(String, bool)> = candidates
                .iter()
                .filter(|(p, _)| !path_exists_exact(p))
                .cloned()
                .collect();
            if !missing.is_empty() {
                let mut st = app.state.borrow_mut();
                st.pending_shell_reconcile_paths = missing.clone();
                spawn_reconcile_paths(&st, missing);
                unsafe {
                    SetTimer(st.hwnd_main, TIMER_SHELL_RECONCILE, 250, None);
                }
            }
        }
    }

    let _ = show_quick_context_menu(app, &items, &paths, pt, false);
}

fn show_quick_context_menu(
    app: &Rc<GuiApp>,
    items: &[(String, String, bool)],
    paths: &[String],
    pt: POINT,
    include_explorer_more: bool,
) -> bool {
    let (hwnd_main, cfg_snap, i18n) = {
        let st = app.state.borrow();
        (st.hwnd_main, st.cfg.clone(), st.i18n.clone())
    };
    let sc = &cfg_snap.shortcuts;
    let t = |k: &'static str| i18n.t(k);
    unsafe {
        let shift_down = GetKeyState(VK_SHIFT as i32) < 0;
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return false;
        }
        AppendMenuW(menu, MF_STRING, CTX_OPEN as usize, wide(&menu_label(t("ctx.open"), "Enter")).as_ptr());
        if ctx_vis_visible(cfg_snap.ctx_vis_open_path, shift_down) {
            AppendMenuW(menu, MF_STRING, CTX_EXPLORER as usize, wide(&menu_label(t("ctx.open_path"), &sc.open_path)).as_ptr());
        }
        if ctx_vis_visible(cfg_snap.ctx_vis_terminal, shift_down) {
            AppendMenuW(menu, MF_STRING, CTX_TERMINAL as usize, wide(&menu_label(t("ctx.terminal"), &sc.open_terminal)).as_ptr());
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        if ctx_vis_visible(cfg_snap.ctx_vis_copy_path, shift_down) {
            AppendMenuW(menu, MF_STRING, CTX_COPY_PATH as usize, wide(&menu_label(t("ctx.copy_path"), &sc.copy_path)).as_ptr());
        }
        if ctx_vis_visible(cfg_snap.ctx_vis_copy_name, shift_down) {
            AppendMenuW(menu, MF_STRING, CTX_COPY_NAME as usize, wide(&menu_label(t("ctx.copy_name"), &sc.copy_name)).as_ptr());
        }
        if ctx_vis_visible(cfg_snap.ctx_vis_copy_wsl, shift_down) {
            AppendMenuW(menu, MF_STRING, CTX_COPY_WSL as usize, wide(&menu_label(t("ctx.copy_wsl"), &sc.copy_wsl_path)).as_ptr());
        }
        AppendMenuW(menu, MF_STRING, CTX_COPY_FILE as usize, wide(&menu_label(t("ctx.copy_file"), &sc.copy_file)).as_ptr());
        AppendMenuW(menu, MF_STRING, CTX_CUT_FILE as usize, wide(&menu_label(t("ctx.cut_file"), "Ctrl+X")).as_ptr());
        AppendMenuW(menu, MF_STRING, CTX_COPY_TO as usize, wide(t("ctx.copy_to")).as_ptr());
        AppendMenuW(menu, MF_STRING, CTX_MOVE_TO as usize, wide(t("ctx.move_to")).as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, CTX_RENAME as usize, wide(t("ctx.rename")).as_ptr());
        if items.len() >= 2 {
            AppendMenuW(menu, MF_STRING, CTX_BATCH_RENAME as usize, wide(&menu_label(t("ctx.batch_rename"), "Shift+F2")).as_ptr());
        }
        if cfg_snap.enable_run_history && ctx_vis_visible(cfg_snap.ctx_vis_set_run_count, shift_down) {
            AppendMenuW(menu, MF_STRING, CTX_SET_RUN_COUNT as usize, wide(t("ctx.set_run_count")).as_ptr());
        }
        AppendMenuW(menu, MF_STRING, CTX_PROPS as usize, wide(&menu_label(t("ctx.properties"), &sc.properties)).as_ptr());
        AppendMenuW(menu, MF_STRING, CTX_DELETE as usize, wide(&menu_label(t("ctx.delete"), "Del")).as_ptr());
        AppendMenuW(menu, MF_STRING, CTX_DELETE_PERMANENT as usize, wide(&menu_label(t("ctx.delete_permanent"), "Shift+Del")).as_ptr());
        if ctx_vis_visible(cfg_snap.ctx_vis_delete_wsl, shift_down) {
            AppendMenuW(menu, MF_STRING, CTX_DELETE_WSL as usize, wide(t("ctx.delete_wsl")).as_ptr());
        }
        if include_explorer_more {
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, CTX_EXPLORER_MORE as usize, wide(t("ctx.explorer_more")).as_ptr());
        }

        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd_main,
            null(),
        );
        DestroyMenu(menu);

        if cmd as u32 == CTX_EXPLORER_MORE {
            return false;
        }

        match cmd as u32 {
            CTX_OPEN => {
                if let Some((_, p, _)) = items.first() {
                    execute_open_path(app, p, OpenMode::Open);
                }
            }
            CTX_EXPLORER => {
                if let Some((_, p, _)) = items.first() {
                    execute_open_path(app, p, OpenMode::Explorer);
                }
            }
            CTX_TERMINAL => {
                if let Some((_, p, is_dir)) = items.first() {
                    execute_open_path(app, p, OpenMode::Terminal(*is_dir));
                }
            }
            CTX_COPY_PATH => copy_text_to_clipboard(
                hwnd_main,
                &format_copy_paths(paths, cfg_snap.double_quote_copy_path),
            ),
            CTX_COPY_NAME => {
                let names: Vec<String> = items.iter().map(|(n, _, _)| n.clone()).collect();
                copy_text_to_clipboard(hwnd_main, &names.join("\r\n"));
            }
            CTX_COPY_WSL => {
                let wsl: Vec<String> = paths.iter().map(|p| to_wsl_path(p)).collect();
                copy_text_to_clipboard(
                    hwnd_main,
                    &format_copy_paths(&wsl, cfg_snap.double_quote_copy_path),
                );
            }
            CTX_COPY_FILE => handle_command(app, CMD_EDIT_COPY_FILE),
            CTX_CUT_FILE => handle_command(app, CMD_EDIT_CUT_FILE),
            CTX_COPY_TO => handle_command(app, CMD_EDIT_COPY_TO),
            CTX_MOVE_TO => handle_command(app, CMD_EDIT_MOVE_TO),
            CTX_BATCH_RENAME => handle_command(app, CMD_EDIT_BATCH_RENAME),
            CTX_RENAME => {
                if let Some((n, p, d)) = items.first() {
                    let dark = app.state.borrow().dark;
                    dialogs::open_rename_window(
                        hwnd_main,
                        p,
                        n,
                        *d,
                        cfg_snap.rename_skip_ext,
                        dark,
                        &i18n,
                    );
                }
            }
            CTX_SET_RUN_COUNT => {
                if let Some((_, p, _)) = items.first() {
                    let (cur, dark) = {
                        let st = app.state.borrow();
                        let cur = st
                            .run_history
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .count_of(p);
                        (cur, st.dark)
                    };
                    dialogs::open_set_run_count_window(hwnd_main, p, cur, dark, &i18n);
                }
            }
            CTX_PROPS => {
                if let Some((_, p, _)) = items.first() {
                    execute_open_path(app, p, OpenMode::Properties);
                }
            }
            CTX_DELETE => {
                let permanent = GetKeyState(VK_SHIFT as i32) < 0;
                let candidates: Vec<(String, bool)> =
                    items.iter().map(|(_, p, d)| (p.clone(), *d)).collect();
                let mut st = app.state.borrow_mut();
                spawn_delete_and_reconcile(&mut st, paths.to_vec(), candidates, permanent);
            }
            CTX_DELETE_PERMANENT => {
                let candidates: Vec<(String, bool)> =
                    items.iter().map(|(_, p, d)| (p.clone(), *d)).collect();
                let mut st = app.state.borrow_mut();
                spawn_delete_and_reconcile(&mut st, paths.to_vec(), candidates, true);
            }
            CTX_DELETE_WSL => {
                let st = app.state.borrow_mut();
                trigger_wsl_delete(&st, items.to_vec());
            }
            _ => {}
        }
        true
    }
}

fn show_filter_popup_at_point(app: &Rc<GuiApp>, x: i32, y: i32) {
    let (hwnd_main, filter_idx, names) = {
        let st = app.state.borrow();
        let names: Vec<String> = (0..FILTERS.len())
            .map(|i| st.i18n.filter_name(i).to_string())
            .collect();
        (st.hwnd_main, st.filter_idx, names)
    };
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        for (i, name) in names.iter().enumerate() {
            let flag = if i == filter_idx { MF_STRING | MF_CHECKED } else { MF_STRING };
            AppendMenuW(menu, flag, CMD_SEARCH_FILTER_BASE + i, wide(name).as_ptr());
        }
        SetForegroundWindow(hwnd_main);
        let cmd = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD, x, y, 0, hwnd_main, null()) as usize;
        DestroyMenu(menu);
        if (CMD_SEARCH_FILTER_BASE..CMD_SEARCH_FILTER_BASE + FILTERS.len()).contains(&cmd) {
            let mut st = app.state.borrow_mut();
            set_filter_index(&mut st, cmd - CMD_SEARCH_FILTER_BASE);
        }
    }
}

fn show_status_filter_menu(app: &Rc<GuiApp>) {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        show_filter_popup_at_point(app, pt.x, pt.y);
    }
}

fn open_filter_selector(app: &Rc<GuiApp>) {
    enum FilterAnchor {
        Combo(HWND),
        Popup { hwnd_main: HWND, anchor: HWND },
        Cursor,
    }
    let action = {
        let st = app.state.borrow();
        if st.cfg.show_filter_bar && !st.hwnd_filter.is_null() {
            FilterAnchor::Combo(st.hwnd_filter)
        } else {
            let anchor = unsafe {
                if !st.hwnd_tag_strip.is_null() && IsWindowVisible(st.hwnd_tag_strip) != 0 {
                    st.hwnd_tag_strip
                } else {
                    st.hwnd_edit
                }
            };
            if !anchor.is_null() {
                FilterAnchor::Popup {
                    hwnd_main: st.hwnd_main,
                    anchor,
                }
            } else {
                FilterAnchor::Cursor
            }
        }
    };
    unsafe {
        match action {
            FilterAnchor::Combo(hwnd_filter) => {
                SetFocus(hwnd_filter);
                SendMessageW(hwnd_filter, CB_SHOWDROPDOWN, 1, 0);
            }
            FilterAnchor::Popup { hwnd_main, anchor } => {
                let dpi = window_dpi(hwnd_main);
                let mut rc: RECT = std::mem::zeroed();
                if GetWindowRect(anchor, &mut rc) != 0 {
                    let x = (rc.right - scale(140, dpi)).max(rc.left);
                    show_filter_popup_at_point(app, x, rc.bottom + 2);
                } else {
                    show_status_filter_menu(app);
                }
            }
            FilterAnchor::Cursor => show_status_filter_menu(app),
        }
    }
}

#[inline]
fn resolve_subitem_cell_rect(
    row_rc: RECT,
    col: i32,
    hdr_rc: Option<RECT>,
    sub_rc: Option<RECT>,
) -> Option<RECT> {
    if let Some(h) = hdr_rc {
        if h.right <= h.left {
            return None;
        }
        let cell = RECT {
            left: h.left,
            top: row_rc.top,
            right: h.right,
            bottom: row_rc.bottom,
        };
        return (cell.right > cell.left && cell.bottom > cell.top).then_some(cell);
    }
    if col > 0 {
        return sub_rc.filter(|s| s.right > s.left && s.bottom > s.top);
    }
    (row_rc.right > row_rc.left && row_rc.bottom > row_rc.top).then_some(row_rc)
}

unsafe fn list_subitem_cell_rect(
    hwnd_list: HWND,
    hwnd_header: HWND,
    row: usize,
    col: i32,
) -> Option<RECT> {
    let mut row_rc: RECT = std::mem::zeroed();
    row_rc.left = LVIR_BOUNDS as i32;
    if SendMessageW(
        hwnd_list,
        LVM_GETITEMRECT,
        row,
        &mut row_rc as *mut _ as LPARAM,
    ) == 0
    {
        return None;
    }
    let hdr_rc = if !hwnd_header.is_null() {
        let mut rc: RECT = std::mem::zeroed();
        if SendMessageW(
            hwnd_header,
            HDM_GETITEMRECT,
            col as usize,
            &mut rc as *mut _ as LPARAM,
        ) != 0
        {
            MapWindowPoints(hwnd_header, hwnd_list, &mut rc as *mut _ as *mut POINT, 2);
            Some(rc)
        } else {
            None
        }
    } else {
        None
    };
    let sub_rc = if hdr_rc.is_none() && col > 0 {
        let mut rc: RECT = std::mem::zeroed();
        rc.left = LVIR_BOUNDS as i32;
        rc.top = col;
        if SendMessageW(hwnd_list, LVM_GETSUBITEMRECT, row, &mut rc as *mut _ as LPARAM) != 0 {
            Some(rc)
        } else {
            None
        }
    } else {
        None
    };
    resolve_subitem_cell_rect(row_rc, col, hdr_rc, sub_rc)
}

unsafe fn list_label_highlight_rect(
    hwnd_list: HWND,
    hwnd_main: HWND,
    row: usize,
    col: i32,
) -> Option<(RECT, bool)> {
    if hwnd_list.is_null() {
        return None;
    }
    let dpi = window_dpi(hwnd_main);
    let mut rc: RECT = std::mem::zeroed();
    rc.left = LVIR_LABEL as i32;
    if col == 0 {
        if SendMessageW(hwnd_list, LVM_GETITEMRECT, row, &mut rc as *mut _ as LPARAM) == 0 {
            return None;
        }
    } else {
        rc.top = col;
        if SendMessageW(hwnd_list, LVM_GETSUBITEMRECT, row, &mut rc as *mut _ as LPARAM) == 0 {
            return None;
        }
        rc.left += scale(6, dpi);
    }
    rc.right -= scale(4, dpi);
    if rc.right <= rc.left {
        return None;
    }
    let is_selected = SendMessageW(hwnd_list, LVM_GETITEMSTATE, row, LVIS_SELECTED as LPARAM) != 0;
    Some((rc, is_selected))
}

#[inline]
fn is_subitem_highlight_active(st: &GuiState, col: i32) -> bool {
    if st.filter_idx == FILTER_APP_IDX {
        col == 0 && !st.app_raw_query.is_empty()
    } else {
        (col == 0 || col == 4) && st.matcher.is_active()
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_highlighted_subitem(
    st: &GuiState,
    hdc: HDC,
    rc: &RECT,
    is_selected: bool,
    is_alt: bool,
    is_cut: bool,
    is_path_col: bool,
    text: &str,
) {
    let spans = if st.filter_idx == FILTER_APP_IDX && !is_path_col {
        let byte_spans = apps::app_highlight_spans(text, &st.app_raw_query);
        utf8_spans_to_utf16(text, &byte_spans)
    } else {
        st.matcher.find_utf16_spans(text, is_path_col)
    };
    if spans.is_empty() {
        return;
    }

    unsafe {
        let dpi = window_dpi(st.hwnd_main);
        let bg_brush = if is_selected {
            if GetFocus() == st.hwnd_list {
                st.brush_sel_bg
            } else {
                st.brush_sel_unfocused_bg
            }
        } else if is_alt {
            st.brush_list_alt_bg
        } else {
            st.brush_list_bg
        };
        let norm_fg = if is_cut {
            st.pal.cut_fg
        } else if is_selected {
            st.pal.sel_fg
        } else {
            st.pal.list_fg
        };

        let saved = SaveDC(hdc);
        IntersectClipRect(hdc, rc.left, rc.top, rc.right, rc.bottom);
        FillRect(hdc, rc, bg_brush);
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
                if st.pal.hl_use_bg && !is_selected {
                    FillRect(hdc, &draw_rc, st.brush_hl_bg);
                }
                draw_rc.top = rc.top;
                draw_rc.bottom = rc.bottom;
                draw_rc.right = (x + sz.cx + 2).min(rc.right);
                SetTextColor(
                    hdc,
                    if is_selected { st.pal.sel_fg } else { st.pal.hl_fg },
                );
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
        if saved != 0 {
            RestoreDC(hdc, saved);
        }
    }
}

fn next_status_bar_filter(current: usize) -> usize {
    match current {
        0 => 1, // All -> Folder
        1 => 2, // Folder -> File
        _ => 0, // File (2) or any specialized filter (3..=9) -> All
    }
}

fn next_alt_f_filter(current: usize) -> usize {
    match current {
        0 => 1, // All -> Folder
        1 => 2, // Folder -> File
        2 => 0, // File -> All
        _ => 1, // Specialized filter -> Folder
    }
}

fn next_alt_v_filter(current: usize) -> usize {
    match current {
        8 => 7, // Video -> Image
        7 => 3, // Image -> Audio
        3 => 0, // Audio -> All
        _ => 8, // All or other -> Video
    }
}

fn next_alt_a_app_filter(current: usize) -> usize {
    if current == FILTER_APP_IDX {
        0 // Application -> All
    } else {
        FILTER_APP_IDX // Any -> Application (APP)
    }
}

fn next_alt_d_work_filter(current: usize) -> usize {
    match current {
        5 => 9, // Document -> Code / EDA
        9 => 4, // Code / EDA -> Compressed
        4 => 0, // Compressed -> All
        _ => 5, // All or other -> Document
    }
}

fn search_history_path() -> PathBuf {
    AppConfig::config_dir().join("search_history.txt")
}

fn load_search_history(max_items: usize) -> Vec<String> {
    let cap = max_items.clamp(1, 500);
    let Ok(text) = std::fs::read_to_string(search_history_path()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() && !out.iter().any(|x| x == trimmed) {
            out.push(trimmed.to_string());
            if out.len() >= cap {
                break;
            }
        }
    }
    out
}

fn save_search_history(history: &[String]) {
    let p = search_history_path();
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let body = history.join("\n");
    let _ = std::fs::write(p, body);
}

fn push_search_history(history: &mut Vec<String>, query: &str, max_items: usize) -> bool {
    let cap = max_items.clamp(1, 500);
    let q = query.trim();
    if q.is_empty() {
        return false;
    }
    if history.first().is_some_and(|x| x == q) {
        if history.len() > cap {
            history.truncate(cap);
            return true;
        }
        return false;
    }
    history.retain(|x| x != q);
    history.insert(0, q.to_string());
    history.truncate(cap);
    true
}

fn commit_current_query_to_history(st: &mut GuiState) {
    if st.smoke_test || !st.cfg.enable_search_history || st.hwnd_edit.is_null() {
        return;
    }
    let q = get_edit_text(st.hwnd_edit);
    if push_search_history(&mut st.search_history, &q, st.cfg.max_search_history) {
        save_search_history(&st.search_history);
        if !st.hwnd_hist_btn.is_null() {
            unsafe {
                InvalidateRect(st.hwnd_hist_btn, null(), 0);
            }
        }
    }
}

unsafe fn apply_search_text_from_history(st: &mut GuiState, text: &str) {
    let _ = KillTimer(st.hwnd_main, TIMER_HIST_COMMIT);
    let _ = KillTimer(st.hwnd_main, TIMER_DEBOUNCE);
    {
        let _guard = SuppressEnChangeGuard::enter(&st.suppress_en_change);
        SetWindowTextW(st.hwnd_edit, wide(text).as_ptr());
        let len = text.encode_utf16().count() as isize;
        SendMessageW(st.hwnd_edit, EM_SETSEL, len as WPARAM, len);
    }
    trigger_query(st);
}

unsafe fn step_search_history_by_wheel(st: &mut GuiState, delta: i32) {
    if st.search_history.is_empty() {
        return;
    }
    let next_cursor = if delta < 0 {
        // Scroll down: delve deeper into history
        match st.search_hist_cursor {
            None => {
                st.search_hist_draft = get_edit_text(st.hwnd_edit);
                Some(0)
            }
            Some(idx) => Some((idx + 1).min(st.search_history.len() - 1)),
        }
    } else {
        // Scroll up: move back toward latest, then back to draft; or if idle start at latest
        match st.search_hist_cursor {
            None => {
                st.search_hist_draft = get_edit_text(st.hwnd_edit);
                Some(0)
            }
            Some(0) => None,
            Some(idx) => Some(idx - 1),
        }
    };
    st.search_hist_cursor = next_cursor;
    let target_text = match next_cursor {
        Some(idx) => st.search_history.get(idx).cloned().unwrap_or_default(),
        None => st.search_hist_draft.clone(),
    };
    apply_search_text_from_history(st, &target_text);
    SetFocus(st.hwnd_edit);
}

unsafe fn show_search_history_menu(app: &Rc<GuiApp>) {
    const CMD_HIST_CLEAR: usize = 9999;
    let prep = {
        let Ok(mut st) = app.state.try_borrow_mut() else {
            return;
        };
        commit_current_query_to_history(&mut st);
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        let is_zh = st.i18n.lang_code().starts_with("zh");
        let max_items = st.search_history.len().min(25);
        if max_items == 0 {
            let empty_lbl = if is_zh { "暂无搜索历史" } else { "No recent searches" };
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, wide(empty_lbl).as_ptr());
        } else {
            for (idx, q) in st.search_history.iter().take(max_items).enumerate() {
                let mut label = q.clone();
                if label.chars().count() > 64 {
                    label = format!("{}…", label.chars().take(63).collect::<String>());
                }
                AppendMenuW(menu, MF_STRING, idx + 1, wide(&label).as_ptr());
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            let clr_lbl = if is_zh { "清空搜索历史" } else { "Clear Search History" };
            AppendMenuW(menu, MF_STRING, CMD_HIST_CLEAR, wide(clr_lbl).as_ptr());
        }
        let mut anchor_rc: RECT = std::mem::zeroed();
        GetWindowRect(st.hwnd_edit, &mut anchor_rc);
        let y = anchor_rc.bottom + scale(2, window_dpi(st.hwnd_main));
        (menu, max_items, st.hwnd_main, anchor_rc.left, y)
    };
    let (menu, max_items, hwnd_main, ax, ay) = prep;

    let cmd = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
        ax,
        ay,
        0,
        hwnd_main,
        null(),
    ) as usize;
    DestroyMenu(menu);

    if cmd == CMD_HIST_CLEAR {
        let hist_btn = app.state.try_borrow_mut().ok().map(|mut st| {
            st.search_history.clear();
            st.search_hist_cursor = None;
            save_search_history(&st.search_history);
            st.hwnd_hist_btn
        });
        if let Some(hb) = hist_btn {
            if !hb.is_null() {
                InvalidateRect(hb, null(), 0);
            }
        }
    } else if (1..=max_items).contains(&cmd) {
        let hwnd_edit = app.state.try_borrow_mut().ok().and_then(|mut st| {
            let chosen = st.search_history.get(cmd.saturating_sub(1)).cloned()?;
            st.search_hist_cursor = Some(cmd.saturating_sub(1));
            apply_search_text_from_history(&mut st, &chosen);
            Some(st.hwnd_edit)
        });
        if let Some(he) = hwnd_edit {
            SetFocus(he);
        }
    }
}

unsafe fn handle_hover_mouse_wheel(app: &Rc<GuiApp>, msg: &MSG) -> bool {
    if msg.message != WM_MOUSEWHEEL {
        return false;
    }
    let pt = POINT {
        x: (msg.lParam as i16) as i32,
        y: ((msg.lParam >> 16) as i16) as i32,
    };
    let under = WindowFromPoint(pt);
    if under.is_null() {
        return false;
    }
    let delta = ((msg.wParam >> 16) as i16) as i32;
    if delta == 0 {
        return false;
    }
    let phwnd_opt = {
        let Ok(mut st) = app.state.try_borrow_mut() else {
            return false;
        };
        let over_filter_tag = !st.hwnd_tag_strip.is_null() && under == st.hwnd_tag_strip && {
            let mut cpt = pt;
            ScreenToClient(st.hwnd_tag_strip, &mut cpt);
            st.search_tag_rects.iter().enumerate().any(|(i, rc)| {
                cpt.x >= rc.left
                    && cpt.x < rc.right
                    && cpt.y >= rc.top
                    && cpt.y < rc.bottom
                    && matches!(st.search_tags.get(i).map(|t| t.kind), Some(SearchTagKind::Filter(_)))
            })
        };
        if (!st.hwnd_filter.is_null() && under == st.hwnd_filter)
            || (!st.hwnd_chip.is_null() && under == st.hwnd_chip)
            || over_filter_tag
        {
            let next = if delta < 0 {
                (st.filter_idx + 1) % FILTERS.len()
            } else {
                (st.filter_idx + FILTERS.len() - 1) % FILTERS.len()
            };
            set_filter_index(&mut st, next);
            return true;
        }
        if under == st.hwnd_edit
            || (!st.hwnd_hist_btn.is_null() && under == st.hwnd_hist_btn)
            || (!st.hwnd_tag_strip.is_null() && under == st.hwnd_tag_strip)
        {
            step_search_history_by_wheel(&mut st, delta);
            return true;
        }
        if st.cfg.show_preview_panel {
            st.preview.as_ref().map(|p| p.hwnd())
        } else {
            None
        }
    };
    if let Some(phwnd) = phwnd_opt {
        if !phwnd.is_null() && under == phwnd {
            if msg.hwnd != phwnd {
                SendMessageW(phwnd, WM_MOUSEWHEEL, msg.wParam, msg.lParam);
                return true;
            }
            return false;
        }
    }
    false
}

fn set_filter_index(st: &mut GuiState, idx: usize) {
    let clamped = idx.min(FILTERS.len() - 1);
    if clamped != 0 {
        st.last_active_filter = clamped;
    }
    st.filter_idx = clamped;
    st.cfg.filter_index = st.filter_idx;
    st.cfg.last_active_filter = st.last_active_filter;
    st.save_config();
    unsafe {
        SendMessageW(st.hwnd_filter, CB_SETCURSEL, clamped, 0);
        if !st.hwnd_filter.is_null() {
            InvalidateRect(st.hwnd_filter, null(), 1);
        }
        if !st.hwnd_chip.is_null() {
            InvalidateRect(st.hwnd_chip, null(), 1);
        }
    }
    layout_children(st);
    trigger_query(st);
    update_status_bar(st);
}

#[inline]
fn file_hotkey_exit_app_target(current_filter: usize, prev_filter: Option<usize>) -> Option<usize> {
    if current_filter == FILTER_APP_IDX {
        Some(prev_filter.filter(|&f| f != FILTER_APP_IDX).unwrap_or(0))
    } else {
        None
    }
}

fn exit_app_filter_for_file_hotkey(st: &mut GuiState) -> bool {
    st.launched_from_app_hotkey = false;
    let prev = st.app_hotkey_prev_filter.take();
    if let Some(target) = file_hotkey_exit_app_target(st.filter_idx, prev) {
        set_filter_index(st, target);
        true
    } else {
        false
    }
}

fn try_hide_on_toggle_hotkey(hwnd: HWND, app: &GuiApp) -> bool {
    let fg_root = unsafe { GetAncestor(GetForegroundWindow(), GA_ROOT) };
    let mut st = app.state.borrow_mut();
    if unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 } && fg_root == hwnd {
        hide_main_window(&mut st);
        true
    } else {
        false
    }
}

fn set_sort_column(st: &mut GuiState, col: SortKey) {
    if st.sort == col {
        st.ascending = !st.ascending;
    } else {
        st.sort = col;
        st.ascending = match col {
            SortKey::Name | SortKey::Path => true,
            SortKey::Size => !st.cfg.sort_size_desc_first,
            SortKey::Modified => !st.cfg.sort_date_desc_first,
        };
    }
    st.cfg.last_sort = st.sort;
    st.cfg.last_sort_ascending = st.ascending;
    st.save_config();
    let col_idx = match st.sort {
        SortKey::Name => 0,
        SortKey::Path => 4,
        SortKey::Size => 2,
        SortKey::Modified => 3,
    };
    set_header_sort_arrow(st.hwnd_list, col_idx, st.ascending, 10);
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

unsafe fn clear_list_selection_targeted(
    hwnd_list: HWND,
    old_sel_rows: &[usize],
    old_focused: Option<usize>,
) {
    if hwnd_list.is_null() {
        return;
    }
    if old_sel_rows.len() <= 64 {
        let clear = LVITEMW {
            stateMask: LVIS_SELECTED | LVIS_FOCUSED,
            state: 0,
            ..std::mem::zeroed()
        };
        for &r in old_sel_rows {
            SendMessageW(hwnd_list, LVM_SETITEMSTATE, r, &clear as *const _ as LPARAM);
        }
        if let Some(f) = old_focused {
            if !old_sel_rows.contains(&f) {
                SendMessageW(hwnd_list, LVM_SETITEMSTATE, f, &clear as *const _ as LPARAM);
            }
        }
        if SendMessageW(hwnd_list, LVM_GETSELECTEDCOUNT, 0, 0) > 0 {
            clear_list_selection(hwnd_list);
        }
    } else {
        clear_list_selection(hwnd_list);
    }
}

unsafe fn invalidate_list_rows(hwnd_list: HWND, rows: &[usize]) {
    if hwnd_list.is_null() {
        return;
    }
    for &r in rows {
        let mut rc: RECT = std::mem::zeroed();
        rc.left = LVIR_BOUNDS as i32;
        if SendMessageW(hwnd_list, LVM_GETITEMRECT, r, &mut rc as *mut _ as LPARAM) != 0 {
            InvalidateRect(hwnd_list, &rc, 0);
        }
    }
}

unsafe fn invalidate_visible_selected_rows(hwnd_list: HWND) {
    if hwnd_list.is_null() {
        return;
    }
    if SendMessageW(hwnd_list, LVM_GETSELECTEDCOUNT, 0, 0) <= 0 {
        return;
    }
    let top = SendMessageW(hwnd_list, LVM_GETTOPINDEX, 0, 0).max(0) as usize;
    let page = SendMessageW(hwnd_list, LVM_GETCOUNTPERPAGE, 0, 0).max(1) as usize;
    let end = top.saturating_add(page).saturating_add(1);
    let mut pos: isize = if top == 0 { -1 } else { (top - 1) as isize };
    let mut visible_sel: Vec<usize> = Vec::new();
    for _ in 0..page.saturating_add(2) {
        pos = SendMessageW(hwnd_list, LVM_GETNEXTITEM, pos as usize, LVNI_SELECTED as LPARAM);
        if pos < 0 || (pos as usize) > end {
            break;
        }
        visible_sel.push(pos as usize);
    }
    invalidate_list_rows(hwnd_list, &visible_sel);
}

unsafe fn finish_list_redraw_suppress_paint(
    hwnd_list: HWND,
    suppress_flag: &Rc<Cell<bool>>,
    repaint: &LiveClientRepaint,
) {
    {
        let _paint_guard = SuppressListPaintGuard::enter(suppress_flag);
        ValidateRect(hwnd_list, null());
        SendMessageW(hwnd_list, WM_SETREDRAW, 1, 0);
        ValidateRect(hwnd_list, null());
    }
    SendMessageW(hwnd_list, WM_NCPAINT, 1, 0);
    match repaint {
        LiveClientRepaint::None => {}
        LiveClientRepaint::Rows(rows) => invalidate_list_rows(hwnd_list, rows),
        LiveClientRepaint::Full => {
            InvalidateRect(hwnd_list, null(), 0);
        }
    }
}

fn restore_app_selection_by_paths(st: &mut GuiState, targets: &[String]) -> bool {
    let mut matched: Vec<usize> = Vec::new();
    for (idx, hit) in st.app_hits.iter().enumerate() {
        let lp = hit.entry.launch_full_path();
        if targets.iter().any(|t| t.eq_ignore_ascii_case(&lp)) {
            matched.push(idx);
        }
    }
    clear_list_selection(st.hwnd_list);
    if matched.is_empty() {
        st.thumb_grid.clear_selection();
        return false;
    }
    unsafe {
        let set = LVITEMW {
            stateMask: LVIS_SELECTED | LVIS_FOCUSED,
            state: LVIS_SELECTED | LVIS_FOCUSED,
            ..std::mem::zeroed()
        };
        for &mr in &matched {
            SendMessageW(st.hwnd_list, LVM_SETITEMSTATE, mr, &set as *const _ as LPARAM);
        }
        SendMessageW(st.hwnd_list, LVM_SETSELECTIONMARK, 0, matched[0] as LPARAM);
    }
    st.thumb_grid.set_selection(&matched, matched.first().copied());
    true
}

#[derive(Clone, Debug)]
struct PreservedSelItem {
    old_row: usize,
    eid: Option<u32>,
    path: String,
}

#[derive(Clone, Debug)]
struct LiveSelectionAnchor {
    items: Vec<PreservedSelItem>,
    anchor_idx: usize,
    old_focused_row: Option<usize>,
    old_top: usize,
    page_rows: usize,
    anchor_was_visible: bool,
    anchor_rel_offset: usize,
    thumb_anchor_top_px: Option<i32>,
    is_thumb: bool,
}

fn pick_selection_anchor_idx(
    rows: &[usize],
    focused: Option<usize>,
    top: usize,
    page: usize,
) -> Option<(usize, bool)> {
    if rows.is_empty() {
        return None;
    }
    let page_eff = page.max(1);
    let end = top.saturating_add(page_eff);
    let is_vis = |r: usize| r >= top && r < end;
    if let Some(f) = focused {
        if let Some(idx) = rows.iter().position(|&r| r == f) {
            return Some((idx, is_vis(rows[idx])));
        }
    }
    if let Some(idx) = rows.iter().position(|&r| is_vis(r)) {
        return Some((idx, true));
    }
    Some((0, false))
}

fn compute_anchored_top_index(
    new_anchor_row: usize,
    old_rel_offset: usize,
    show_n: usize,
    page_rows: usize,
) -> usize {
    let max_top = show_n.saturating_sub(page_rows.max(1));
    new_anchor_row.saturating_sub(old_rel_offset).min(max_top)
}

unsafe fn focused_list_row(hwnd_list: HWND) -> Option<usize> {
    if hwnd_list.is_null() {
        return None;
    }
    let pos = SendMessageW(hwnd_list, LVM_GETNEXTITEM, usize::MAX, LVNI_FOCUSED as LPARAM);
    if pos >= 0 {
        Some(pos as usize)
    } else {
        None
    }
}

unsafe fn capture_live_selection_anchor_inner(
    st: &mut GuiState,
    is_thumb: bool,
    old_top: usize,
    page_rows: usize,
    focused: Option<usize>,
    mut rows: Vec<usize>,
) -> LiveSelectionAnchor {
    if rows.len() > 64 {
        let mut kept: Vec<usize> = Vec::with_capacity(64);
        if let Some(f) = focused {
            if rows.contains(&f) {
                kept.push(f);
            }
        }
        for r in rows {
            if kept.len() >= 64 {
                break;
            }
            if !kept.contains(&r) {
                kept.push(r);
            }
        }
        kept.sort_unstable();
        rows = kept;
    }

    let mut items = Vec::with_capacity(rows.len());
    for r in &rows {
        if let Some((_, full, _)) = row_full_path_and_meta(st, *r) {
            let eid = if st.filter_idx == FILTER_APP_IDX {
                None
            } else {
                st.snap.entry_id_at(*r)
            };
            items.push(PreservedSelItem {
                old_row: *r,
                eid,
                path: full,
            });
        }
    }

    let captured_rows: Vec<usize> = items.iter().map(|i| i.old_row).collect();
    if is_thumb {
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(st.hwnd_thumb, &mut rc);
        let cw = rc.right - rc.left;
        let ch = rc.bottom - rc.top;
        let dpi = window_dpi(st.hwnd_main);

        let mut chosen_idx = focused
            .and_then(|f| captured_rows.iter().position(|&r| r == f))
            .unwrap_or(0);
        let mut top_px = captured_rows
            .get(chosen_idx)
            .and_then(|&r| st.thumb_grid.item_viewport_top(r, cw, ch, dpi));
        if top_px.is_none() {
            for (idx, &r) in captured_rows.iter().enumerate() {
                if let Some(tp) = st.thumb_grid.item_viewport_top(r, cw, ch, dpi) {
                    chosen_idx = idx;
                    top_px = Some(tp);
                    break;
                }
            }
        }
        let anchor_row = captured_rows.get(chosen_idx).copied().unwrap_or(0);
        return LiveSelectionAnchor {
            items,
            anchor_idx: chosen_idx,
            old_focused_row: focused,
            old_top,
            page_rows,
            anchor_was_visible: top_px.is_some(),
            anchor_rel_offset: anchor_row.saturating_sub(old_top),
            thumb_anchor_top_px: top_px,
            is_thumb: true,
        };
    }

    let (anchor_idx, anchor_was_visible) =
        pick_selection_anchor_idx(&captured_rows, focused, old_top, page_rows).unwrap_or((0, false));
    let anchor_row = captured_rows.get(anchor_idx).copied().unwrap_or(0);
    LiveSelectionAnchor {
        items,
        anchor_idx,
        old_focused_row: focused,
        old_top,
        page_rows,
        anchor_was_visible,
        anchor_rel_offset: anchor_row.saturating_sub(old_top),
        thumb_anchor_top_px: None,
        is_thumb: false,
    }
}

unsafe fn capture_live_selection_anchor(st: &mut GuiState) -> LiveSelectionAnchor {
    let is_thumb = st.cfg.view_mode == ViewMode::Thumbnails && !st.hwnd_thumb.is_null();
    let old_top = SendMessageW(st.hwnd_list, LVM_GETTOPINDEX, 0, 0).max(0) as usize;
    let page_rows = SendMessageW(st.hwnd_list, LVM_GETCOUNTPERPAGE, 0, 0).max(1) as usize;
    let focused = if is_thumb {
        st.thumb_grid.focused_row()
    } else {
        focused_list_row(st.hwnd_list)
    };
    let rows = active_selected_rows(st);
    capture_live_selection_anchor_inner(st, is_thumb, old_top, page_rows, focused, rows)
}

#[derive(Clone, Debug)]
struct ListViewportMetrics {
    old_count: usize,
    old_top: usize,
    page_rows: usize,
    row_h: i32,
    old_focused: Option<usize>,
    old_sel_rows: Vec<usize>,
    was_clean_before: bool,
}

unsafe fn measure_list_row_height(
    hwnd_list: HWND,
    hwnd_main: HWND,
    visible_row: usize,
    show_n: usize,
) -> i32 {
    if !hwnd_list.is_null() && show_n > 0 {
        let mut rc_item: RECT = std::mem::zeroed();
        rc_item.left = LVIR_BOUNDS as i32;
        let probe = visible_row.min(show_n.saturating_sub(1));
        if SendMessageW(
            hwnd_list,
            LVM_GETITEMRECT,
            probe,
            &mut rc_item as *mut _ as LPARAM,
        ) != 0
            && rc_item.bottom > rc_item.top
        {
            return rc_item.bottom - rc_item.top;
        }
        rc_item = std::mem::zeroed();
        rc_item.left = LVIR_BOUNDS as i32;
        if SendMessageW(hwnd_list, LVM_GETITEMRECT, 0, &mut rc_item as *mut _ as LPARAM) != 0
            && rc_item.bottom > rc_item.top
        {
            return rc_item.bottom - rc_item.top;
        }
    }
    scale(22, window_dpi(hwnd_main))
}

unsafe fn capture_list_viewport_metrics(hwnd_list: HWND, hwnd_main: HWND) -> ListViewportMetrics {
    if hwnd_list.is_null() {
        return ListViewportMetrics {
            old_count: 0,
            old_top: 0,
            page_rows: 1,
            row_h: scale(22, window_dpi(hwnd_main)),
            old_focused: None,
            old_sel_rows: Vec::new(),
            was_clean_before: false,
        };
    }
    let old_count = SendMessageW(hwnd_list, LVM_GETITEMCOUNT, 0, 0).max(0) as usize;
    let old_top = SendMessageW(hwnd_list, LVM_GETTOPINDEX, 0, 0).max(0) as usize;
    let page_rows = SendMessageW(hwnd_list, LVM_GETCOUNTPERPAGE, 0, 0).max(1) as usize;
    let row_h = measure_list_row_height(hwnd_list, hwnd_main, old_top, old_count);
    let old_focused = focused_list_row(hwnd_list);
    let old_sel_rows = selected_rows(hwnd_list);
    let was_clean_before = GetUpdateRect(hwnd_list, null_mut(), 0) == 0;
    ListViewportMetrics {
        old_count,
        old_top,
        page_rows,
        row_h,
        old_focused,
        old_sel_rows,
        was_clean_before,
    }
}

unsafe fn capture_live_selection_anchor_with_metrics(
    st: &mut GuiState,
    metrics: &ListViewportMetrics,
) -> LiveSelectionAnchor {
    let is_thumb = st.cfg.view_mode == ViewMode::Thumbnails && !st.hwnd_thumb.is_null();
    let focused = if is_thumb {
        st.thumb_grid.focused_row()
    } else {
        metrics.old_focused
    };
    let rows = if is_thumb {
        st.thumb_grid.selected_rows()
    } else {
        metrics.old_sel_rows.clone()
    };
    capture_live_selection_anchor_inner(
        st,
        is_thumb,
        metrics.old_top,
        metrics.page_rows,
        focused,
        rows,
    )
}

fn resolve_path_row_fast(
    snap: &VirtualSnapshot,
    target_path: &str,
    show_n: usize,
) -> Option<usize> {
    if show_n == 0 {
        return None;
    }
    let norm = lighthing_core::overlay::normalize_win_path(target_path);
    if norm.is_empty() {
        return None;
    }
    if snap.overlay_snap.has_live_added() {
        for idx in (0..snap.overlay_snap.added_len()).rev() {
            if let Some(de) = snap.overlay_snap.added_get(idx) {
                if !de.deleted && de.full_path().eq_ignore_ascii_case(&norm) {
                    if let Some(r) = snap.row_of_eid(DELTA_BIT | (idx as u32)) {
                        if r < show_n {
                            return Some(r);
                        }
                    }
                }
            }
        }
    }
    let base_ids = {
        let eng = snap.engine.read().unwrap();
        eng.find_all_entry_ids_by_paths_batch(&[norm.as_str()])
    };
    if let Some(ids) = base_ids.first() {
        for &gid in ids {
            if !snap.overlay_snap.is_deleted(gid as usize) {
                if let Some(r) = snap.row_of_eid(gid) {
                    if r < show_n {
                        return Some(r);
                    }
                }
            }
        }
    }
    None
}

fn find_preserved_item_row(
    snap: &VirtualSnapshot,
    item: &PreservedSelItem,
    show_n: usize,
) -> Option<usize> {
    if show_n == 0 {
        return None;
    }
    if let Some(eid) = item.eid {
        if let Some(r) = snap.row_of_eid(eid) {
            if r < show_n {
                if (eid & DELTA_BIT) == 0 {
                    if !snap.overlay_snap.is_deleted(eid as usize) {
                        return Some(r);
                    }
                } else {
                    let idx = (eid & !DELTA_BIT) as usize;
                    if let Some(de) = snap.overlay_snap.added_get(idx) {
                        let norm = lighthing_core::overlay::normalize_win_path(&item.path);
                        if !de.deleted && de.full_path().eq_ignore_ascii_case(&norm) {
                            return Some(r);
                        }
                    }
                }
            }
        }
    }
    resolve_path_row_fast(snap, &item.path, show_n)
}

unsafe fn apply_list_and_thumb_selection(
    st: &mut GuiState,
    matched_rows: &[usize],
    focused_row: Option<usize>,
) {
    clear_list_selection(st.hwnd_list);
    if matched_rows.is_empty() {
        st.thumb_grid.clear_selection();
        return;
    }
    let focus = focused_row
        .filter(|r| matched_rows.contains(r))
        .unwrap_or(matched_rows[0]);
    for &mr in matched_rows {
        let state = if mr == focus {
            LVIS_SELECTED | LVIS_FOCUSED
        } else {
            LVIS_SELECTED
        };
        let set = LVITEMW {
            stateMask: LVIS_SELECTED | LVIS_FOCUSED,
            state,
            ..std::mem::zeroed()
        };
        SendMessageW(st.hwnd_list, LVM_SETITEMSTATE, mr, &set as *const _ as LPARAM);
    }
    SendMessageW(st.hwnd_list, LVM_SETSELECTIONMARK, 0, focus as LPARAM);
    st.thumb_grid.set_selection(matched_rows, Some(focus));
}

unsafe fn scroll_list_to_top_index_with_row_h(
    hwnd_list: HWND,
    target_top: usize,
    must_visible_row: Option<usize>,
    show_n: usize,
    page_rows: usize,
    row_h: i32,
) -> usize {
    if show_n == 0 || hwnd_list.is_null() {
        return 0;
    }
    let clamped_target = target_top.min(show_n.saturating_sub(1));
    let eff_row_h = row_h.max(1);

    for _ in 0..2 {
        let cur_top = SendMessageW(hwnd_list, LVM_GETTOPINDEX, 0, 0).max(0) as usize;
        if cur_top == clamped_target {
            break;
        }
        let dy = ((clamped_target as i64 - cur_top as i64).saturating_mul(eff_row_h as i64))
            .clamp(i32::MIN as i64, i32::MAX as i64);
        SendMessageW(hwnd_list, LVM_SCROLL, 0, dy as LPARAM);
    }

    let mut final_top = SendMessageW(hwnd_list, LVM_GETTOPINDEX, 0, 0).max(0) as usize;
    if let Some(row) = must_visible_row {
        if row < show_n {
            let page = page_rows.max(1);
            if row < final_top || row >= final_top.saturating_add(page) {
                SendMessageW(hwnd_list, LVM_ENSUREVISIBLE, row, 0);
                final_top = SendMessageW(hwnd_list, LVM_GETTOPINDEX, 0, 0).max(0) as usize;
            }
        }
    }
    final_top
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum LiveClientRepaint {
    None,
    Rows(Vec<usize>),
    Full,
}

#[allow(clippy::too_many_arguments)]
fn compute_live_client_repaint<T: PartialEq>(
    is_thumb: bool,
    show_n: usize,
    old_count: usize,
    was_clean_before: bool,
    old_vis_fps: &[T],
    new_vis_fps: &[T],
    old_top: usize,
    new_top: usize,
    alt_row_color: bool,
    old_zebra_xor: usize,
    new_zebra_xor: usize,
    old_sel_rows: &[usize],
    new_sel_rows: &[usize],
    old_focused: Option<usize>,
    new_focused: Option<usize>,
) -> LiveClientRepaint {
    if is_thumb
        || show_n == 0
        || old_count == 0
        || !was_clean_before
        || old_vis_fps.len() != new_vis_fps.len()
    {
        return LiveClientRepaint::Full;
    }
    if alt_row_color && ((old_top ^ old_zebra_xor) & 1) != ((new_top ^ new_zebra_xor) & 1) {
        return LiveClientRepaint::Full;
    }
    let mut dirty = Vec::new();
    for i in 0..new_vis_fps.len() {
        let old_r = old_top + i;
        let new_r = new_top + i;
        let item_changed = old_vis_fps[i] != new_vis_fps[i];
        let sel_changed = old_sel_rows.contains(&old_r) != new_sel_rows.contains(&new_r);
        let focus_changed = (old_focused == Some(old_r)) != (new_focused == Some(new_r));
        if item_changed || sel_changed || focus_changed {
            dirty.push(new_r);
        }
    }
    if dirty.is_empty() {
        LiveClientRepaint::None
    } else if dirty.len() >= new_vis_fps.len() {
        LiveClientRepaint::Full
    } else {
        LiveClientRepaint::Rows(dirty)
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn is_live_viewport_visually_identical<T: PartialEq>(
    is_thumb: bool,
    show_n: usize,
    old_count: usize,
    was_clean_before: bool,
    old_vis_fps: &[T],
    new_vis_fps: &[T],
    old_top: usize,
    new_top: usize,
    _page_rows: usize,
    old_sel_rows: &[usize],
    new_sel_rows: &[usize],
    old_focused: Option<usize>,
    new_focused: Option<usize>,
    alt_row_color: bool,
    old_zebra_xor: usize,
    new_zebra_xor: usize,
) -> bool {
    compute_live_client_repaint(
        is_thumb,
        show_n,
        old_count,
        was_clean_before,
        old_vis_fps,
        new_vis_fps,
        old_top,
        new_top,
        alt_row_color,
        old_zebra_xor,
        new_zebra_xor,
        old_sel_rows,
        new_sel_rows,
        old_focused,
        new_focused,
    ) == LiveClientRepaint::None
}

#[derive(Clone, Debug)]
struct ListSyncPlan {
    hwnd_list: HWND,
    hwnd_thumb: HWND,
    hwnd_main: HWND,
    is_thumb: bool,
    show_n: usize,
    old_top: usize,
    page_rows: usize,
    row_h: i32,
    set_count_flags: Option<LPARAM>,
    old_sel_rows: Vec<usize>,
    old_focused: Option<usize>,
    clear_selection: bool,
    new_selection: Option<(Vec<usize>, Option<usize>)>,
    scroll_target_top: Option<usize>,
    must_visible_row: Option<usize>,
    select_aligned: Option<(usize, EnterScrollAlign)>,
    client_repaint: LiveClientRepaint,
    invalidate_thumb: bool,
}

unsafe fn apply_list_sync_plan(app: &GuiApp, plan: &ListSyncPlan) {
    let _sync_guard = SuppressListSyncGuard::enter(&app.suppress_list_sync_notify);
    if !plan.is_thumb && !plan.hwnd_list.is_null() {
        let need_list_op = plan.set_count_flags.is_some()
            || plan.clear_selection
            || plan.new_selection.is_some()
            || plan.scroll_target_top.is_some_and(|t| t != plan.old_top)
            || plan.select_aligned.is_some()
            || plan.client_repaint != LiveClientRepaint::None;
        if need_list_op {
            SendMessageW(plan.hwnd_list, WM_SETREDRAW, 0, 0);
            if let Some(flags) = plan.set_count_flags {
                SendMessageW(plan.hwnd_list, LVM_SETITEMCOUNT, plan.show_n, flags);
            }
            if plan.clear_selection {
                clear_list_selection_targeted(plan.hwnd_list, &plan.old_sel_rows, plan.old_focused);
            }
            if let Some((ref matched, focus_opt)) = plan.new_selection {
                if !plan.clear_selection {
                    clear_list_selection_targeted(
                        plan.hwnd_list,
                        &plan.old_sel_rows,
                        plan.old_focused,
                    );
                }
                if !matched.is_empty() {
                    let focus = focus_opt
                        .filter(|r| matched.contains(r))
                        .unwrap_or(matched[0]);
                    for &mr in matched {
                        let state = if mr == focus {
                            LVIS_SELECTED | LVIS_FOCUSED
                        } else {
                            LVIS_SELECTED
                        };
                        let set = LVITEMW {
                            stateMask: LVIS_SELECTED | LVIS_FOCUSED,
                            state,
                            ..std::mem::zeroed()
                        };
                        SendMessageW(
                            plan.hwnd_list,
                            LVM_SETITEMSTATE,
                            mr,
                            &set as *const _ as LPARAM,
                        );
                    }
                    SendMessageW(plan.hwnd_list, LVM_SETSELECTIONMARK, 0, focus as LPARAM);
                }
            }
            let mut scrolled_top = SendMessageW(plan.hwnd_list, LVM_GETTOPINDEX, 0, 0).max(0) as usize;
            if let Some(target_top) = plan.scroll_target_top {
                scrolled_top = scroll_list_to_top_index_with_row_h(
                    plan.hwnd_list,
                    target_top,
                    plan.must_visible_row,
                    plan.show_n,
                    plan.page_rows,
                    plan.row_h,
                );
            }
            if let Some((row, align)) = plan.select_aligned {
                let set = LVITEMW {
                    stateMask: LVIS_SELECTED | LVIS_FOCUSED,
                    state: LVIS_SELECTED | LVIS_FOCUSED,
                    ..std::mem::zeroed()
                };
                SendMessageW(plan.hwnd_list, LVM_SETITEMSTATE, row, &set as *const _ as LPARAM);
                SendMessageW(plan.hwnd_list, LVM_SETSELECTIONMARK, 0, row as LPARAM);
                scroll_list_row_with_align(plan.hwnd_list, plan.hwnd_main, row, plan.show_n, align);
            }

            let effective_repaint = if plan.select_aligned.is_some()
                || plan.scroll_target_top.is_some_and(|t| scrolled_top != t)
            {
                &LiveClientRepaint::Full
            } else {
                &plan.client_repaint
            };
            finish_list_redraw_suppress_paint(
                plan.hwnd_list,
                &app.suppress_list_client_paint,
                effective_repaint,
            );
            if plan.select_aligned.is_some() {
                SetFocus(plan.hwnd_list);
            }
        }
    } else if plan.is_thumb && !plan.hwnd_thumb.is_null() {
        if plan.select_aligned.is_some() {
            SetFocus(plan.hwnd_thumb);
        }
        if plan.invalidate_thumb {
            InvalidateRect(plan.hwnd_thumb, null(), 0);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_snap_live_sync(
    st: &mut GuiState,
    metrics: &ListViewportMetrics,
    anchor: &LiveSelectionAnchor,
    explicit: &[String],
    show_n: usize,
    is_live_stage: bool,
    old_vis_fps: &[VisRowFp],
    old_zebra_xor: usize,
) -> ListSyncPlan {
    let is_thumb = anchor.is_thumb;
    let set_count_flags = if !is_live_stage || show_n != metrics.old_count {
        Some((LVSICF_NOSCROLL | LVSICF_NOINVALIDATEALL) as LPARAM)
    } else {
        None
    };

    if show_n == 0 {
        st.thumb_grid.clear_selection();
        st.manual_selection = false;
        return ListSyncPlan {
            hwnd_list: st.hwnd_list,
            hwnd_thumb: st.hwnd_thumb,
            hwnd_main: st.hwnd_main,
            is_thumb,
            show_n: 0,
            old_top: metrics.old_top,
            page_rows: metrics.page_rows,
            row_h: metrics.row_h,
            set_count_flags,
            old_sel_rows: metrics.old_sel_rows.clone(),
            old_focused: metrics.old_focused,
            clear_selection: true,
            new_selection: None,
            scroll_target_top: None,
            must_visible_row: None,
            select_aligned: None,
            client_repaint: LiveClientRepaint::Full,
            invalidate_thumb: is_thumb,
        };
    }

    let mut new_anchor_row: Option<usize> = None;
    let mut new_focused_row: Option<usize> = None;
    let mut ensure_explicit_row: Option<usize> = None;
    let mut clear_selection = false;
    let mut new_selection: Option<(Vec<usize>, Option<usize>)> = None;
    let mut effective_sel_rows = metrics.old_sel_rows.clone();
    let mut effective_focused = metrics.old_focused;

    if !explicit.is_empty() {
        let mut matched = Vec::with_capacity(explicit.len());
        for target in explicit {
            if let Some(r) = resolve_path_row_fast(&st.snap, target, show_n) {
                if !matched.contains(&r) {
                    matched.push(r);
                }
            }
        }
        let focus = matched.first().copied();
        st.thumb_grid.set_selection(&matched, focus);
        effective_sel_rows = matched.clone();
        effective_focused = focus;
        if matched.is_empty() {
            clear_selection = true;
        } else {
            new_selection = Some((matched, focus));
        }
        new_anchor_row = focus;
        ensure_explicit_row = focus;
    } else if !anchor.items.is_empty() {
        let mut matched: Vec<usize> = Vec::with_capacity(anchor.items.len());
        for (idx, item) in anchor.items.iter().enumerate() {
            if let Some(r) = find_preserved_item_row(&st.snap, item, show_n) {
                if !matched.contains(&r) {
                    matched.push(r);
                }
                if idx == anchor.anchor_idx {
                    new_anchor_row = Some(r);
                }
                if anchor.old_focused_row == Some(item.old_row) {
                    new_focused_row = Some(r);
                }
            }
        }
        if new_anchor_row.is_none() {
            new_anchor_row = matched.first().copied();
        }
        let old_rows: Vec<usize> = anchor.items.iter().map(|i| i.old_row).collect();
        let selection_changed = matched != old_rows || new_focused_row != anchor.old_focused_row;
        if selection_changed {
            let focus = new_focused_row
                .filter(|r| matched.contains(r))
                .or_else(|| matched.first().copied());
            st.thumb_grid.set_selection(&matched, focus);
            effective_sel_rows = matched.clone();
            effective_focused = focus;
            if matched.is_empty() {
                st.manual_selection = false;
                clear_selection = true;
            } else {
                new_selection = Some((matched, focus));
            }
        }
    }

    let scroll_intent = st.pending_scroll_after_refresh.take();
    let viewport_anchor = st.frozen_viewport_anchor.take();
    let pin_viewport = anchor.anchor_was_visible && new_anchor_row.is_some();
    if is_thumb {
        let mut rc: RECT = unsafe { std::mem::zeroed() };
        unsafe { GetClientRect(st.hwnd_thumb, &mut rc) };
        let cw = rc.right - rc.left;
        let ch = rc.bottom - rc.top;
        let dpi = window_dpi(st.hwnd_main);
        if pin_viewport {
            if let (Some(ar), Some(top_px)) = (new_anchor_row, anchor.thumb_anchor_top_px) {
                st.thumb_grid.anchor_scroll_to_row(st.hwnd_thumb, ar, top_px, cw, ch, dpi);
            } else if let Some(ar) = new_anchor_row {
                st.thumb_grid.ensure_row_visible(st.hwnd_thumb, ar, cw, ch, dpi);
            } else {
                st.thumb_grid.sync_scrollbar(st.hwnd_thumb, cw, ch, dpi);
            }
        } else if let Some(ar) = ensure_explicit_row {
            st.thumb_grid.ensure_row_visible(st.hwnd_thumb, ar, cw, ch, dpi);
        } else {
            st.thumb_grid.sync_scrollbar(st.hwnd_thumb, cw, ch, dpi);
        }
        return ListSyncPlan {
            hwnd_list: st.hwnd_list,
            hwnd_thumb: st.hwnd_thumb,
            hwnd_main: st.hwnd_main,
            is_thumb: true,
            show_n,
            old_top: metrics.old_top,
            page_rows: metrics.page_rows,
            row_h: metrics.row_h,
            set_count_flags,
            old_sel_rows: metrics.old_sel_rows.clone(),
            old_focused: metrics.old_focused,
            clear_selection,
            new_selection,
            scroll_target_top: None,
            must_visible_row: None,
            select_aligned: None,
            client_repaint: LiveClientRepaint::Full,
            invalidate_thumb: true,
        };
    }

    let max_top = show_n.saturating_sub(anchor.page_rows.max(1));
    let base_top = if pin_viewport {
        compute_anchored_top_index(
            new_anchor_row.unwrap(),
            anchor.anchor_rel_offset,
            show_n,
            anchor.page_rows,
        )
    } else if let Some(va) = viewport_anchor.as_ref().and_then(|v| {
        find_preserved_item_row(&st.snap, &v.item, show_n).map(|r| (r, v.old_rel_offset))
    }) {
        compute_anchored_top_index(va.0, va.1, show_n, anchor.page_rows)
    } else {
        anchor.old_top.min(max_top)
    };
    let target_top = apply_pending_scroll_target(base_top, scroll_intent, max_top);
    if scroll_intent.is_none() && pin_viewport && target_top != metrics.old_top {
        st.zebra_parity_xor = updated_zebra_parity_xor(old_zebra_xor, metrics.old_top, target_top);
    } else if scroll_intent.is_some() {
        st.zebra_parity_xor = 0;
    }
    let must_vis = if scroll_intent.is_some() {
        None
    } else if pin_viewport {
        new_anchor_row
    } else {
        ensure_explicit_row
    };
    let new_vis_fps = if is_live_stage {
        st.snap.visible_row_fps(target_top, metrics.page_rows + 1)
    } else {
        Vec::new()
    };
    let client_repaint = if is_live_stage {
        compute_live_client_repaint(
            false,
            show_n,
            metrics.old_count,
            metrics.was_clean_before,
            old_vis_fps,
            &new_vis_fps,
            metrics.old_top,
            target_top,
            st.cfg.alternate_row_color,
            old_zebra_xor,
            st.zebra_parity_xor,
            &metrics.old_sel_rows,
            &effective_sel_rows,
            metrics.old_focused,
            effective_focused,
        )
    } else {
        LiveClientRepaint::Full
    };

    ListSyncPlan {
        hwnd_list: st.hwnd_list,
        hwnd_thumb: st.hwnd_thumb,
        hwnd_main: st.hwnd_main,
        is_thumb: false,
        show_n,
        old_top: metrics.old_top,
        page_rows: metrics.page_rows,
        row_h: metrics.row_h,
        set_count_flags,
        old_sel_rows: metrics.old_sel_rows.clone(),
        old_focused: metrics.old_focused,
        clear_selection,
        new_selection,
        scroll_target_top: Some(target_top),
        must_visible_row: must_vis,
        select_aligned: None,
        client_repaint,
        invalidate_thumb: false,
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn restore_app_selection_and_scroll(
    st: &mut GuiState,
    anchor: &LiveSelectionAnchor,
    explicit: &[String],
    show_n: usize,
    row_h: i32,
    old_vis_slice: &[String],
    old_app_count: usize,
    was_clean_before: bool,
    old_zebra_xor: usize,
) -> LiveClientRepaint {
    if show_n == 0 {
        return LiveClientRepaint::Full;
    }
    let find_app = |hits: &[apps::AppHit], p: &str| -> Option<usize> {
        hits.iter()
            .position(|h| h.entry.launch_full_path().eq_ignore_ascii_case(p))
    };

    let old_sel_rows: Vec<usize> = anchor.items.iter().map(|i| i.old_row).collect();
    let mut new_sel_rows = old_sel_rows.clone();
    let mut new_focused = anchor.old_focused_row;
    let mut new_anchor_row: Option<usize> = None;
    let mut new_focused_row: Option<usize> = None;

    if !explicit.is_empty() {
        let mut matched = Vec::with_capacity(explicit.len());
        for p in explicit {
            if let Some(r) = find_app(&st.app_hits, p) {
                if !matched.contains(&r) {
                    matched.push(r);
                }
            }
        }
        apply_list_and_thumb_selection(st, &matched, matched.first().copied());
        new_anchor_row = matched.first().copied();
        new_sel_rows = matched;
        new_focused = new_anchor_row;
    } else if !anchor.items.is_empty() {
        let mut matched = Vec::with_capacity(anchor.items.len());
        for (idx, item) in anchor.items.iter().enumerate() {
            if let Some(r) = find_app(&st.app_hits, &item.path) {
                if !matched.contains(&r) {
                    matched.push(r);
                }
                if idx == anchor.anchor_idx {
                    new_anchor_row = Some(r);
                }
                if anchor.old_focused_row == Some(item.old_row) {
                    new_focused_row = Some(r);
                }
            }
        }
        if new_anchor_row.is_none() {
            new_anchor_row = matched.first().copied();
        }
        let sel_changed = matched != old_sel_rows || new_focused_row != anchor.old_focused_row;
        let resolved_focus = new_focused_row
            .filter(|r| matched.contains(r))
            .or_else(|| matched.first().copied());
        if sel_changed {
            apply_list_and_thumb_selection(st, &matched, resolved_focus);
        }
        new_sel_rows = matched;
        new_focused = resolved_focus;
    }

    let scroll_intent = st.pending_scroll_after_refresh.take();
    let _ = st.frozen_viewport_anchor.take();
    let pin_viewport = anchor.anchor_was_visible && new_anchor_row.is_some();
    if anchor.is_thumb {
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(st.hwnd_thumb, &mut rc);
        let cw = rc.right - rc.left;
        let ch = rc.bottom - rc.top;
        let dpi = window_dpi(st.hwnd_main);
        if pin_viewport {
            if let (Some(ar), Some(top_px)) = (new_anchor_row, anchor.thumb_anchor_top_px) {
                st.thumb_grid.anchor_scroll_to_row(st.hwnd_thumb, ar, top_px, cw, ch, dpi);
                return LiveClientRepaint::Full;
            }
        }
        st.thumb_grid.sync_scrollbar(st.hwnd_thumb, cw, ch, dpi);
        return LiveClientRepaint::Full;
    }

    let max_top = show_n.saturating_sub(anchor.page_rows.max(1));
    let base_top = if pin_viewport {
        compute_anchored_top_index(
            new_anchor_row.unwrap(),
            anchor.anchor_rel_offset,
            show_n,
            anchor.page_rows,
        )
    } else {
        anchor.old_top.min(max_top)
    };
    let target_top = apply_pending_scroll_target(base_top, scroll_intent, max_top);
    if scroll_intent.is_none() && pin_viewport && target_top != anchor.old_top {
        st.zebra_parity_xor = updated_zebra_parity_xor(old_zebra_xor, anchor.old_top, target_top);
    } else if scroll_intent.is_some() {
        st.zebra_parity_xor = 0;
    }
    let scrolled_top = scroll_list_to_top_index_with_row_h(
        st.hwnd_list,
        target_top,
        if scroll_intent.is_none() && pin_viewport {
            new_anchor_row
        } else {
            None
        },
        show_n,
        anchor.page_rows,
        row_h,
    );
    if scrolled_top != target_top {
        return LiveClientRepaint::Full;
    }
    let end = target_top.saturating_add(anchor.page_rows + 1).min(show_n);
    let new_vis_slice: Vec<String> = (target_top..end)
        .map(|r| st.app_hits[r].entry.launch_full_path())
        .collect();
    compute_live_client_repaint(
        false,
        show_n,
        old_app_count,
        was_clean_before,
        old_vis_slice,
        &new_vis_slice,
        anchor.old_top,
        target_top,
        st.cfg.alternate_row_color,
        old_zebra_xor,
        st.zebra_parity_xor,
        &old_sel_rows,
        &new_sel_rows,
        anchor.old_focused_row,
        new_focused,
    )
}

unsafe fn scroll_list_row_with_align(
    hwnd_list: HWND,
    hwnd_main: HWND,
    row: usize,
    total: usize,
    align: EnterScrollAlign,
) {
    if total == 0 || row >= total {
        return;
    }
    SendMessageW(hwnd_list, LVM_ENSUREVISIBLE, row, 0);
    let page = SendMessageW(hwnd_list, LVM_GETCOUNTPERPAGE, 0, 0).max(1) as usize;
    let max_top = total.saturating_sub(page);
    let target_top = match align {
        EnterScrollAlign::Top => row.min(max_top),
        EnterScrollAlign::Center => row.saturating_sub(page / 2).min(max_top),
        EnterScrollAlign::Bottom => row.saturating_sub(page.saturating_sub(1)).min(max_top),
    };
    let cur_top = SendMessageW(hwnd_list, LVM_GETTOPINDEX, 0, 0).max(0) as usize;
    if cur_top != target_top {
        let mut rc_item: RECT = std::mem::zeroed();
        rc_item.left = LVIR_BOUNDS as i32;
        let row_h = if SendMessageW(
            hwnd_list,
            LVM_GETITEMRECT,
            cur_top,
            &mut rc_item as *mut _ as LPARAM,
        ) != 0
            && rc_item.bottom > rc_item.top
        {
            rc_item.bottom - rc_item.top
        } else {
            scale(22, window_dpi(hwnd_main))
        };
        let dy = ((target_top as i64 - cur_top as i64).saturating_mul(row_h as i64))
            .clamp(i32::MIN as i64, i32::MAX as i64);
        SendMessageW(hwnd_list, LVM_SCROLL, 0, dy as LPARAM);
        let after_top = SendMessageW(hwnd_list, LVM_GETTOPINDEX, 0, 0).max(0) as usize;
        if row < after_top || row >= after_top.saturating_add(page) {
            SendMessageW(hwnd_list, LVM_ENSUREVISIBLE, row, 0);
        }
    }
    InvalidateRect(hwnd_list, null(), 0);
}

fn select_list_row_aligned(st: &mut GuiState, row: usize, align: Option<EnterScrollAlign>) {
    if st.cfg.view_mode == ViewMode::Thumbnails && !st.hwnd_thumb.is_null() {
        let mut rc: RECT = unsafe { std::mem::zeroed() };
        unsafe {
            GetClientRect(st.hwnd_thumb, &mut rc);
            let dpi = window_dpi(st.hwnd_main);
            st.thumb_grid.select_row_aligned(
                st.hwnd_thumb,
                row,
                rc.right - rc.left,
                rc.bottom - rc.top,
                dpi,
            );
            InvalidateRect(st.hwnd_thumb, null(), 0);
            SetFocus(st.hwnd_thumb);
        }
        st.manual_selection = true;
        update_status_bar(st);
        schedule_preview_debounce(st, false);
        return;
    }
    clear_list_selection(st.hwnd_list);
    let total = current_result_count(st);
    unsafe {
        let set = LVITEMW {
            stateMask: LVIS_SELECTED | LVIS_FOCUSED,
            state: LVIS_SELECTED | LVIS_FOCUSED,
            ..std::mem::zeroed()
        };
        SendMessageW(st.hwnd_list, LVM_SETITEMSTATE, row, &set as *const _ as LPARAM);
        SendMessageW(st.hwnd_list, LVM_SETSELECTIONMARK, 0, row as LPARAM);
        if let Some(a) = align {
            scroll_list_row_with_align(st.hwnd_list, st.hwnd_main, row, total, a);
        } else {
            SendMessageW(st.hwnd_list, LVM_ENSUREVISIBLE, row, 0);
            InvalidateRect(st.hwnd_list, null(), 0);
        }
        SetFocus(st.hwnd_list);
    }
    st.manual_selection = true;
    update_status_bar(st);
    schedule_preview_debounce(st, false);
}

fn select_list_row(st: &mut GuiState, row: usize) {
    select_list_row_aligned(st, row, None);
}

fn best_run_eid_in_result(st: &GuiState) -> Option<usize> {
    let eid = st.best_run_eid?;
    st.snap.row_of_eid(eid)
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn should_wait_query_on_enter(
    is_app_filter: bool,
    debounce_pending: bool,
    app_supplement_in_flight: bool,
    has_selection: bool,
    snap_gen: u64,
    current_gen: u64,
    is_refining: bool,
    has_best_run_eid: bool,
    best_run_in_result: bool,
) -> bool {
    if is_app_filter {
        debounce_pending || (app_supplement_in_flight && !has_selection)
    } else {
        debounce_pending
            || snap_gen != current_gen
            || (!has_selection && is_refining && has_best_run_eid && !best_run_in_result)
    }
}

#[inline]
fn effective_max_valid_mtime_for_opts(opts: &SearchOptions) -> u32 {
    const FUTURE_MTIME_SKEW_SECS: u32 = 300;
    let base = opts
        .now_unix_sec
        .unwrap_or_else(|| now_unix_sec().min(u32::MAX as u64) as u32);
    base.saturating_add(FUTURE_MTIME_SKEW_SECS)
}

fn is_entry_allowed_by_future_mtime(
    eng: &HybridEngine,
    ov: &DeltaSnapshot,
    eid: u32,
    opts: &SearchOptions,
    max_valid_mtime: u32,
) -> bool {
    if opts.sort != SortKey::Modified || opts.future_mtime_mode != FutureMtimeMode::Exclude {
        return true;
    }
    let h = eng.materialize_entry(eid, Some(ov));
    h.mtime_sec <= max_valid_mtime
}

fn select_best_run_for_result(
    matched: &[(RunRecord, u32)],
    res: &mut VirtualSearchResult,
    is_preview_stage: bool,
    allow_eid: impl Fn(u32) -> bool,
) -> Option<(RunRecord, u32)> {
    if matched.is_empty() {
        return None;
    }
    let mut first_allowed: Option<(RunRecord, u32)> = None;
    if is_preview_stage {
        return matched
            .iter()
            .find(|(_, eid)| allow_eid(*eid))
            .map(|(rec, eid)| (rec.clone(), *eid));
    }
    match &mut res.backing {
        VirtualBacking::AllById { total, .. } => matched
            .iter()
            .find(|(_, eid)| (*eid & DELTA_BIT) == 0 && (*eid as usize) < *total && allow_eid(*eid))
            .map(|(rec, eid)| (rec.clone(), *eid)),
        VirtualBacking::HitIds(ids) => {
            for (rec, eid) in matched {
                if !allow_eid(*eid) {
                    continue;
                }
                if first_allowed.is_none() {
                    first_allowed = Some((rec.clone(), *eid));
                }
                if ids.contains(eid) {
                    // For a complete (untruncated) result, prefer the highest-ranked allowed hit
                    // that actually appears in `ids`. For a truncated result, if candidate #1 is
                    // not in `ids`, append candidate #1 at the end instead of picking a lower hit.
                    if res.total_hits <= ids.len() {
                        return Some((rec.clone(), *eid));
                    }
                    if first_allowed.as_ref().is_some_and(|(_, feid)| feid == eid) {
                        return Some((rec.clone(), *eid));
                    }
                    break;
                }
            }
            if res.total_hits > ids.len() {
                if let Some((rec, eid)) = first_allowed {
                    ids.push(eid);
                    return Some((rec, eid));
                }
            }
            None
        }
    }
}

fn find_best_app_run_row(hits: &[apps::AppHit], rh: &RunHistory) -> Option<(usize, RunRecord)> {
    let mut best: Option<(usize, bool, u32, u64, String)> = None;
    for (idx, hit) in hits.iter().enumerate() {
        let lp = hit.entry.launch_full_path();
        let (rc_l, ts_l) = rh.stats_of(&lp);
        let (rc_c, ts_c) = rh.stats_of(&hit.entry.canonical_key);
        let rc = rc_l.max(rc_c);
        let ts = ts_l.max(ts_c);
        if rc == 0 {
            continue;
        }
        let replace = match best {
            None => true,
            Some((_, b_strong, b_rc, b_ts, _)) => (hit.strong_match, rc, ts) > (b_strong, b_rc, b_ts),
        };
        if replace {
            best = Some((idx, hit.strong_match, rc, ts, lp));
        }
    }
    best.map(|(idx, _, run_count, last_run_unix, full_path)| {
        (
            idx,
            RunRecord {
                full_path,
                run_count,
                last_run_unix,
            },
        )
    })
}

fn compute_app_best_run_hit(st: &GuiState) -> Option<RunRecord> {
    if st.smoke_test
        || !st.cfg.run_count_enter_top
        || !st.cfg.enable_run_history
        || st.app_raw_query.is_empty()
        || st.app_hits.is_empty()
    {
        return None;
    }
    let rh = st.run_history.lock().unwrap_or_else(|e| e.into_inner());
    find_best_app_run_row(&st.app_hits, &rh).map(|(_, rec)| rec)
}

fn find_best_run_count_row(st: &GuiState) -> Option<usize> {
    let visible = current_result_count(st);
    if visible == 0 {
        return None;
    }
    if st.filter_idx == FILTER_APP_IDX {
        if !st.smoke_test && st.cfg.run_count_enter_top && st.cfg.enable_run_history {
            let rh = st.run_history.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((pos, _)) = find_best_app_run_row(&st.app_hits, &rh) {
                return Some(pos);
            }
        }
    } else if let Some(pos) = best_run_eid_in_result(st) {
        return Some(pos);
    }
    Some(0)
}

fn select_list_row_relative(st: &mut GuiState, delta: isize) {
    let count = current_result_count(st);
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
        InvalidateRect(st.hwnd_list, null(), 0);
    }
    st.manual_selection = true;
    update_status_bar(st);
    schedule_preview_debounce(st, false);
}

fn open_index_at_path(st: &mut GuiState, p: PathBuf) {
    match HybridEngine::open_with_fallback(&p, st.mode) {
        Ok((new_eng, recovered)) => {
            let wal_path = IndexWal::default_wal_path_for(&p);
            let total = new_eng.total_entries();
            let filter = CompiledExclude::from_config(&st.cfg.exclude);
            let mut new_ov = DeltaOverlay::new(total);
            new_ov.set_base_signature(new_eng.snapshot_signature());
            if let Ok((new_wal, _)) =
                IndexWal::open_and_replay(&wal_path, &new_eng, &mut new_ov, &filter)
            {
                *st.wal.lock().unwrap_or_else(|e| e.into_inner()) = new_wal;
            }
            *st.engine.write().unwrap() = new_eng;
            st.overlay.mutate(|ov| *ov = new_ov);
            st.snap.overlay_snap = st.overlay.snapshot();
            st.snap.clear_cache();
            st.recovered_from_bak = recovered;
            st.has_bak = p.with_extension("lthg.bak").is_file();
            st.cfg.push_recent_index(&p);
            st.index_path = p;
            st.save_config();
            restart_live_sync(st);
            rebuild_and_apply_menu(st);
            trigger_query(st);
            update_status_bar(st);
        }
        Err(e) => {
            let msg = st.i18n.tf(
                "dlg.open_index.fail_msg",
                &[
                    ("path", &p.display().to_string()),
                    ("err", &e.to_string()),
                ],
            );
            show_modeless_notice(
                st,
                "open_index_err",
                st.i18n.t("dlg.open_index.fail_title"),
                &msg,
            );
        }
    }
}

fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn export_results_dialog(app: &Rc<GuiApp>) {
    let (hwnd_main, title_str) = {
        let st = app.state.borrow();
        (st.hwnd_main, st.i18n.t("dlg.export.title").to_string())
    };
    let mut filter: Vec<u16> =
        "CSV UTF-8 (*.csv)\0*.csv\0Everything File List (*.efu)\0*.efu\0Text File Paths (*.txt)\0*.txt\0\0"
            .encode_utf16()
            .collect();
    if !filter.ends_with(&[0, 0]) {
        filter.push(0);
        filter.push(0);
    }
    let title = wide(&title_str);
    let def_ext = wide("csv");
    let mut file_buf = vec![0u16; 32768];
    let init_name = wide("lighthing_export.csv");
    let copy_n = init_name.len().min(file_buf.len());
    file_buf[..copy_n].copy_from_slice(&init_name[..copy_n]);

    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = hwnd_main;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.nFilterIndex = 1;
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.lpstrDefExt = def_ext.as_ptr();
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;

    if unsafe { GetSaveFileNameW(&mut ofn) } == 0 {
        return;
    }
    let nul = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    let out_path = PathBuf::from(String::from_utf16_lossy(&file_buf[..nul]));
    let ext = out_path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_else(|| match ofn.nFilterIndex {
            2 => String::from("efu"),
            3 => String::from("txt"),
            _ => String::from("csv"),
        });

    let (eids, ov_snap, eng_arc, hwnd_slot) = {
        let st = app.state.borrow();
        let rows_count = st.snap.visible_count();
        let eids: Vec<u32> = (0..rows_count)
            .filter_map(|idx| st.snap.entry_id_at(idx))
            .collect();
        (
            eids,
            Arc::clone(&st.snap.overlay_snap),
            Arc::clone(&st.engine),
            Arc::clone(&st.hwnd_slot),
        )
    };

    thread::spawn(move || {
        let result: std::io::Result<usize> = (|| {
            use std::io::Write;
            let file = std::fs::File::create(&out_path)?;
            let mut w = std::io::BufWriter::new(file);
            if ext == "csv" {
                w.write_all(&[0xEF, 0xBB, 0xBF])?;
                writeln!(w, "Name,Path,Size,Date Modified")?;
            } else if ext == "efu" {
                writeln!(w, "Filename,Size,Date Modified,Date Created,Attributes")?;
            }

            let mut exported = 0usize;
            for chunk in eids.chunks(512) {
                let hits: Vec<SearchHit> = {
                    let eng = eng_arc.read().unwrap();
                    chunk
                        .iter()
                        .map(|&eid| eng.materialize_entry(eid, Some(&*ov_snap)))
                        .collect()
                };
                for h in hits {
                    let full = if h.path.is_empty() {
                        h.name.clone()
                    } else {
                        format!("{}\\{}", h.path, h.name)
                    };
                    match ext.as_str() {
                        "efu" => {
                            let sz = h.size.map_or(String::new(), |v| v.to_string());
                            let ft = if h.mtime_sec > 0 {
                                ((h.mtime_sec as u64 + 11_644_473_600) * 10_000_000).to_string()
                            } else {
                                String::new()
                            };
                            let attr = if h.is_dir { 16 } else { 0 };
                            writeln!(w, "{},{},{},,{attr}", csv_escape(&full), sz, ft)?;
                        }
                        "csv" => {
                            let sz = h.size.map_or(String::new(), |v| v.to_string());
                            let dt = format_mtime(h.mtime_sec);
                            writeln!(
                                w,
                                "{},{},{},{}",
                                csv_escape(&h.name),
                                csv_escape(&h.path),
                                sz,
                                csv_escape(&dt)
                            )?;
                        }
                        _ => {
                            writeln!(w, "{full}")?;
                        }
                    }
                    exported += 1;
                }
            }
            w.flush()?;
            Ok(exported)
        })();
        post_boxed_to_slot(
            &hwnd_slot,
            WM_EXPORT_DONE,
            0,
            ExportOutcome {
                path: out_path,
                result,
            },
        );
    });
}

fn handle_command(app: &Rc<GuiApp>, cmd_id: usize) {
    if (CMD_SEARCH_FILTER_BASE..CMD_SEARCH_FILTER_BASE + FILTERS.len()).contains(&cmd_id) {
        let mut st = app.state.borrow_mut();
        set_filter_index(&mut st, cmd_id - CMD_SEARCH_FILTER_BASE);
        return;
    }
    if (CMD_FILE_RECENT_BASE..CMD_FILE_RECENT_BASE + 8).contains(&cmd_id) {
        let recent = app
            .state
            .borrow()
            .cfg
            .recent_indexes
            .get(cmd_id - CMD_FILE_RECENT_BASE)
            .cloned();
        if let Some(p) = recent {
            let mut st = app.state.borrow_mut();
            open_index_at_path(&mut st, PathBuf::from(p));
        }
        return;
    }
    match cmd_id {
        CMD_FILE_NEW_WINDOW => {
            let index_path = app.state.borrow().index_path.clone();
            if let Ok(exe) = std::env::current_exe() {
                let _ = std::process::Command::new(exe)
                    .arg("--new-window")
                    .arg("--no-ipc")
                    .arg("--index")
                    .arg(&index_path)
                    .spawn();
            }
        }
        CMD_FILE_OPEN_ITEM => {
            let target = {
                let mut st = app.state.borrow_mut();
                commit_current_query_to_history(&mut st);
                action_targets(&mut st, true).into_iter().next().map(|(_, p, _)| p)
            };
            if let Some(p) = target {
                execute_open_path(app, &p, OpenMode::Open);
            }
        }
        CMD_FILE_OPEN_PATH => {
            let target = {
                let mut st = app.state.borrow_mut();
                action_targets(&mut st, false).into_iter().next().map(|(_, p, _)| p)
            };
            if let Some(p) = target {
                execute_open_path(app, &p, OpenMode::Explorer);
            }
        }
        CMD_FILE_TERMINAL => {
            let target = {
                let mut st = app.state.borrow_mut();
                action_targets(&mut st, false)
                    .into_iter()
                    .next()
                    .map(|(_, p, is_dir)| (p, is_dir))
            };
            if let Some((p, is_dir)) = target {
                execute_open_path(app, &p, OpenMode::Terminal(is_dir));
            }
        }
        CMD_FILE_PROPS => {
            let target = {
                let mut st = app.state.borrow_mut();
                action_targets(&mut st, false).into_iter().next().map(|(_, p, _)| p)
            };
            if let Some(p) = target {
                execute_open_path(app, &p, OpenMode::Properties);
            }
        }
        CMD_FILE_OPEN_INDEX => {
            let (hwnd_main, i18n) = {
                let st = app.state.borrow();
                (st.hwnd_main, st.i18n.clone())
            };
            if let Some(p) = pick_index_file_dialog(hwnd_main, &i18n) {
                let mut st = app.state.borrow_mut();
                open_index_at_path(&mut st, p);
            }
        }
        CMD_FILE_EXPORT => export_results_dialog(app),
        CMD_FILE_CLOSE_WIN => {
            let destroy_hwnd = {
                let mut st = app.state.borrow_mut();
                if st.cfg.run_in_background && st.tray.is_some() && !st.smoke_test {
                    hide_main_window(&mut st);
                    None
                } else {
                    Some(st.hwnd_main)
                }
            };
            if let Some(hwnd_main) = destroy_hwnd {
                unsafe {
                    DestroyWindow(hwnd_main);
                }
            }
        }
        CMD_FILE_EXIT | CMD_TRAY_EXIT => {
            let hwnd_main = app.state.borrow().hwnd_main;
            unsafe {
                DestroyWindow(hwnd_main);
            }
        }
        CMD_TRAY_SHOW => {
            let hwnd_main = app.state.borrow().hwnd_main;
            unsafe {
                activate_window(hwnd_main);
            }
            {
                let mut st = app.state.borrow_mut();
                focus_search_select_all(&st);
                flush_deferred_sync_if_live(&mut st, true);
                schedule_preview_debounce(&st, true);
            }
        }
        CMD_EDIT_COPY_FILE => {
            let mut st = app.state.borrow_mut();
            let paths: Vec<String> = action_targets(&mut st, false).into_iter().map(|(_, p, _)| p).collect();
            let had_cut = !st.cut_paths.is_empty();
            st.cut_paths.clear();
            copy_files_to_clipboard(st.hwnd_main, &paths);
            if had_cut {
                unsafe {
                    InvalidateRect(st.hwnd_list, null(), 0);
                    if !st.hwnd_thumb.is_null() {
                        InvalidateRect(st.hwnd_thumb, null(), 0);
                    }
                }
            }
        }
        CMD_EDIT_CUT_FILE => {
            let mut st = app.state.borrow_mut();
            let paths: Vec<String> = action_targets(&mut st, false).into_iter().map(|(_, p, _)| p).collect();
            if !paths.is_empty() {
                copy_or_cut_files_to_clipboard(st.hwnd_main, &paths, true);
                st.cut_paths.clear();
                for p in paths {
                    st.cut_paths.insert(p.to_lowercase());
                }
                unsafe {
                    InvalidateRect(st.hwnd_list, null(), 0);
                    if !st.hwnd_thumb.is_null() {
                        InvalidateRect(st.hwnd_thumb, null(), 0);
                    }
                }
            }
        }
        CMD_EDIT_BATCH_RENAME => {
            let prep = {
                let mut st = app.state.borrow_mut();
                if st.filter_idx == FILTER_APP_IDX {
                    None
                } else {
                    let targets = action_targets(&mut st, false);
                    let br_items: Vec<batch_rename::BatchRenameItem> = targets
                        .into_iter()
                        .map(|(name, full_path, is_dir)| batch_rename::BatchRenameItem {
                            full_path,
                            name,
                            is_dir,
                        })
                        .collect();
                    if br_items.is_empty() {
                        None
                    } else {
                        Some((st.hwnd_main, br_items, st.dark, st.i18n.clone()))
                    }
                }
            };
            if let Some((hwnd_main, br_items, dark, i18n)) = prep {
                batch_rename::open_batch_rename_window(hwnd_main, br_items, dark, &i18n);
            }
        }
        CMD_EDIT_COPY_TO | CMD_EDIT_MOVE_TO => {
            let is_move = cmd_id == CMD_EDIT_MOVE_TO;
            let prep = {
                let mut st = app.state.borrow_mut();
                let paths: Vec<String> = action_targets(&mut st, false)
                    .into_iter()
                    .map(|(_, p, _)| p)
                    .collect();
                if paths.is_empty() || st.filter_idx == FILTER_APP_IDX {
                    None
                } else {
                    let title = if is_move {
                        st.i18n.t("dlg.move_to.title").to_string()
                    } else {
                        st.i18n.t("dlg.copy_to.title").to_string()
                    };
                    Some((
                        st.hwnd_main,
                        paths,
                        title,
                        Arc::clone(&st.engine),
                        Arc::clone(&st.overlay),
                        Arc::clone(&st.wal),
                        Arc::clone(&st.hwnd_slot),
                        strip_menu_mnemonic(st.i18n.t(if is_move {
                            "menu.edit.move_to"
                        } else {
                            "menu.edit.copy_to"
                        })),
                    ))
                }
            };
            if let Some((hwnd_main, paths, title, engine, overlay, wal, hwnd_slot, op_label)) = prep {
                let dest_opt = unsafe {
                    let wt = wide(&title);
                    let mut bi: BROWSEINFOW = std::mem::zeroed();
                    bi.hwndOwner = hwnd_main;
                    bi.lpszTitle = wt.as_ptr();
                    bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
                    let pidl = SHBrowseForFolderW(&bi);
                    if pidl.is_null() {
                        None
                    } else {
                        let mut buf = [0u16; 1024];
                        let ok = SHGetPathFromIDListW(pidl, buf.as_mut_ptr()) != 0;
                        CoTaskMemFree(pidl as _);
                        if ok {
                            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                            Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
                        } else {
                            None
                        }
                    }
                };
                if let Some(dest_dir) = dest_opt {
                    let owner_raw = hwnd_main as isize;
                    thread::spawn(move || {
                        let res = transfer_files_to_folder(owner_raw as HWND, &paths, &dest_dir, is_move);
                        let outcome = match res {
                            Ok(raw_pairs) => {
                                let pairs: Vec<(String, String, bool)> = raw_pairs
                                    .into_iter()
                                    .map(|(old_p, new_p)| {
                                        let is_dir = std::fs::symlink_metadata(&new_p)
                                            .is_ok_and(|m| m.is_dir());
                                        (old_p, new_p, is_dir)
                                    })
                                    .collect();
                                let new_overlay = reconcile_transfer_pairs_into_overlay(
                                    &pairs,
                                    is_move,
                                    &engine,
                                    &overlay,
                                    &wal,
                                );
                                TransferOutcome {
                                    pairs,
                                    is_move,
                                    push_undo: true,
                                    label: op_label,
                                    error: None,
                                    new_overlay,
                                }
                            }
                            Err(e) => TransferOutcome {
                                pairs: Vec::new(),
                                is_move,
                                push_undo: false,
                                label: op_label,
                                error: Some(e),
                                new_overlay: overlay.snapshot(),
                            },
                        };
                        post_boxed_to_slot(&hwnd_slot, WM_TRANSFER_DONE, 0, outcome);
                    });
                }
            }
        }
        CMD_EDIT_SELECT_ALL => {
            let mut st = app.state.borrow_mut();
            const MAX_BULK_SEL: usize = 10_000;
            if st.cfg.view_mode == ViewMode::Thumbnails && !st.hwnd_thumb.is_null() {
                st.thumb_grid.select_all(MAX_BULK_SEL);
                unsafe {
                    InvalidateRect(st.hwnd_thumb, null(), 0);
                }
            } else {
                let count = current_result_count(&st).min(MAX_BULK_SEL);
                unsafe {
                    SendMessageW(st.hwnd_list, 0x000B, 0, 0);
                    if count == current_result_count(&st) && count > 0 {
                        let set = LVITEMW {
                            stateMask: LVIS_SELECTED,
                            state: LVIS_SELECTED,
                            ..std::mem::zeroed()
                        };
                        SendMessageW(st.hwnd_list, LVM_SETITEMSTATE, usize::MAX, &set as *const _ as LPARAM);
                    } else {
                        clear_list_selection(st.hwnd_list);
                        let set = LVITEMW {
                            stateMask: LVIS_SELECTED,
                            state: LVIS_SELECTED,
                            ..std::mem::zeroed()
                        };
                        for r in 0..count {
                            SendMessageW(st.hwnd_list, LVM_SETITEMSTATE, r, &set as *const _ as LPARAM);
                        }
                    }
                    SendMessageW(st.hwnd_list, 0x000B, 1, 0);
                    InvalidateRect(st.hwnd_list, null(), 0);
                }
            }
            st.manual_selection = true;
            update_status_bar(&mut st);
        }
        CMD_EDIT_INVERT_SEL => {
            let mut st = app.state.borrow_mut();
            const MAX_BULK_SEL: usize = 10_000;
            if st.cfg.view_mode == ViewMode::Thumbnails && !st.hwnd_thumb.is_null() {
                st.thumb_grid.invert_selection(MAX_BULK_SEL);
                unsafe {
                    InvalidateRect(st.hwnd_thumb, null(), 0);
                }
            } else {
                let count = current_result_count(&st).min(MAX_BULK_SEL);
                let sel_set: hashbrown::HashSet<usize> =
                    selected_rows(st.hwnd_list).into_iter().collect();
                unsafe {
                    SendMessageW(st.hwnd_list, 0x000B, 0, 0);
                    let set = LVITEMW {
                        stateMask: LVIS_SELECTED,
                        state: LVIS_SELECTED,
                        ..std::mem::zeroed()
                    };
                    let clr = LVITEMW {
                        stateMask: LVIS_SELECTED,
                        state: 0,
                        ..std::mem::zeroed()
                    };
                    for r in 0..count {
                        let item = if sel_set.contains(&r) { &clr } else { &set };
                        SendMessageW(st.hwnd_list, LVM_SETITEMSTATE, r, item as *const _ as LPARAM);
                    }
                    SendMessageW(st.hwnd_list, 0x000B, 1, 0);
                    InvalidateRect(st.hwnd_list, null(), 0);
                }
            }
            st.manual_selection = true;
            update_status_bar(&mut st);
        }
        CMD_EDIT_UNDO => {
            let undo_job = {
                let mut st = app.state.borrow_mut();
                let entry = st.undo_stack.pop();
                sync_menu_checks(&st);
                entry.map(|e| {
                    (
                        e,
                        Arc::clone(&st.engine),
                        Arc::clone(&st.overlay),
                        Arc::clone(&st.wal),
                        Arc::clone(&st.hwnd_slot),
                    )
                })
            };
            if let Some((entry, engine, overlay, wal, hwnd_slot)) = undo_job {
                thread::spawn(move || {
                    let rev_rows: Vec<batch_rename::PreviewRow> = entry
                        .pairs
                        .iter()
                        .filter_map(|(orig, cur, is_dir)| {
                            let old_name = Path::new(cur)
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())?;
                            let new_name = Path::new(orig)
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())?;
                            Some(batch_rename::PreviewRow {
                                old_name,
                                new_name,
                                full_old: cur.clone(),
                                full_new: orig.clone(),
                                is_dir: *is_dir,
                                changed: true,
                                conflict: None,
                            })
                        })
                        .collect();
                    let outcome = if !entry.is_move {
                        let done = batch_rename::execute_batch_rename(&rev_rows);
                        let new_overlay = reconcile_transfer_pairs_into_overlay(
                            &done.pairs,
                            true,
                            &engine,
                            &overlay,
                            &wal,
                        );
                        let err = if done.failed.is_empty() {
                            None
                        } else {
                            Some(
                                done.failed
                                    .into_iter()
                                    .map(|(p, e)| format!("{p}: {e}"))
                                    .collect::<Vec<_>>()
                                    .join("\n"),
                            )
                        };
                        TransferOutcome {
                            pairs: done.pairs,
                            is_move: false,
                            push_undo: false,
                            label: entry.label,
                            error: err,
                            new_overlay,
                        }
                    } else {
                        let mut ok_pairs = Vec::new();
                        let mut errs = Vec::new();
                        for r in &rev_rows {
                            match std::fs::rename(&r.full_old, &r.full_new) {
                                Ok(()) => {
                                    ok_pairs.push((r.full_old.clone(), r.full_new.clone(), r.is_dir));
                                }
                                Err(e) => {
                                    errs.push(format!("{} -> {}: {e}", r.full_old, r.full_new));
                                }
                            }
                        }
                        let new_overlay = reconcile_transfer_pairs_into_overlay(
                            &ok_pairs,
                            true,
                            &engine,
                            &overlay,
                            &wal,
                        );
                        TransferOutcome {
                            pairs: ok_pairs,
                            is_move: true,
                            push_undo: false,
                            label: entry.label,
                            error: if errs.is_empty() { None } else { Some(errs.join("\n")) },
                            new_overlay,
                        }
                    };
                    post_boxed_to_slot(&hwnd_slot, WM_TRANSFER_DONE, 0, outcome);
                });
            }
        }
        CMD_EDIT_COPY_PATH => {
            let mut st = app.state.borrow_mut();
            let paths: Vec<String> = action_targets(&mut st, false).into_iter().map(|(_, p, _)| p).collect();
            copy_text_to_clipboard(
                st.hwnd_main,
                &format_copy_paths(&paths, st.cfg.double_quote_copy_path),
            );
        }
        CMD_EDIT_COPY_NAME => {
            let mut st = app.state.borrow_mut();
            let names: Vec<String> = action_targets(&mut st, false).into_iter().map(|(n, _, _)| n).collect();
            copy_text_to_clipboard(st.hwnd_main, &names.join("\r\n"));
        }
        CMD_EDIT_COPY_WSL => {
            let mut st = app.state.borrow_mut();
            let wsl: Vec<String> = action_targets(&mut st, false)
                .into_iter()
                .map(|(_, p, _)| to_wsl_path(&p))
                .collect();
            copy_text_to_clipboard(
                st.hwnd_main,
                &format_copy_paths(&wsl, st.cfg.double_quote_copy_path),
            );
        }
        CMD_EDIT_FIND => {
            let st = app.state.borrow_mut();
            focus_search_select_all(&st);
        }
        CMD_EDIT_RENAME => trigger_f2_rename(app),
        CMD_EDIT_DELETE_WSL => {
            let mut st = app.state.borrow_mut();
            let items = action_targets(&mut st, false);
            if !items.is_empty() {
                trigger_wsl_delete(&st, items);
            }
        }
        CMD_VIEW_MENU_BAR => {
            let hwnd_main = {
                let mut st = app.state.borrow_mut();
                st.cfg.show_menu_bar = !st.cfg.show_menu_bar;
                st.save_config();
                layout_children(&mut st);
                sync_menu_checks(&st);
                st.hwnd_main
            };
            unsafe {
                apply_auto_fit_path_column(app);
                RedrawWindow(
                    hwnd_main,
                    null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                );
            }
        }
        CMD_VIEW_FILTER_HIDE => {
            let hwnd_main = {
                let mut st = app.state.borrow_mut();
                st.cfg.show_filter_bar = false;
                st.save_config();
                layout_children(&mut st);
                sync_menu_checks(&st);
                st.hwnd_main
            };
            unsafe {
                apply_auto_fit_path_column(app);
                RedrawWindow(
                    hwnd_main,
                    null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                );
            }
        }
        CMD_VIEW_STATUS_BAR => {
            let hwnd_main = {
                let mut st = app.state.borrow_mut();
                st.cfg.show_status_bar = !st.cfg.show_status_bar;
                st.save_config();
                layout_children(&mut st);
                sync_menu_checks(&st);
                st.hwnd_main
            };
            unsafe {
                apply_auto_fit_path_column(app);
                RedrawWindow(
                    hwnd_main,
                    null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                );
            }
        }
        CMD_VIEW_SHORTCUT_OSD => {
            let mut st = app.state.borrow_mut();
            st.cfg.show_shortcut_osd = !st.cfg.show_shortcut_osd;
            if !st.cfg.show_shortcut_osd {
                dismiss_shortcut_osd(&mut st);
            }
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_VIEW_QUICK_COL => {
            let (hwnd_list, w) = {
                let mut st = app.state.borrow_mut();
                st.cfg.show_quick_select_col = !st.cfg.show_quick_select_col;
                st.cfg.col_visible[1] = st.cfg.show_quick_select_col;
                let dpi = window_dpi(st.hwnd_main);
                let w = if st.cfg.show_quick_select_col {
                    scale(st.cfg.col_widths[1].clamp(20, 2000), dpi)
                } else {
                    0
                };
                st.save_config();
                sync_menu_checks(&st);
                (st.hwnd_list, w)
            };
            unsafe {
                SendMessageW(hwnd_list, LVM_SETCOLUMNWIDTH, 1, w as LPARAM);
                apply_auto_fit_path_column(app);
                InvalidateRect(hwnd_list, null(), 0);
            }
        }
        CMD_VIEW_ALT_ROW => {
            let hwnd_list = {
                let mut st = app.state.borrow_mut();
                st.cfg.alternate_row_color = !st.cfg.alternate_row_color;
                st.save_config();
                sync_menu_checks(&st);
                st.hwnd_list
            };
            unsafe {
                InvalidateRect(hwnd_list, null(), 1);
            }
        }
        CMD_VIEW_MODE_DETAILS | CMD_VIEW_MODE_THUMBS => {
            let target_mode = if cmd_id == CMD_VIEW_MODE_THUMBS {
                ViewMode::Thumbnails
            } else {
                ViewMode::Details
            };
            let redraw = {
                let mut st = app.state.borrow_mut();
                if st.cfg.view_mode != target_mode {
                    let old_sel = active_selected_rows(&st);
                    st.cfg.view_mode = target_mode;
                    if target_mode == ViewMode::Details {
                        st.thumb_grid.clear_and_reclaim();
                        clear_list_selection(st.hwnd_list);
                        unsafe {
                            let set = LVITEMW {
                                stateMask: LVIS_SELECTED | LVIS_FOCUSED,
                                state: LVIS_SELECTED | LVIS_FOCUSED,
                                ..std::mem::zeroed()
                            };
                            for r in old_sel {
                                SendMessageW(st.hwnd_list, LVM_SETITEMSTATE, r, &set as *const _ as LPARAM);
                            }
                        }
                    } else {
                        let cnt = current_result_count(&st);
                        st.thumb_grid.set_item_count(cnt, true);
                        let focus = old_sel.first().copied();
                        st.thumb_grid.set_selection(&old_sel, focus);
                    }
                    st.save_config();
                    sync_menu_checks(&st);
                    layout_children(&mut st);
                    Some((st.hwnd_main, st.hwnd_list, st.hwnd_thumb, target_mode))
                } else {
                    None
                }
            };
            if let Some((hwnd_main, hwnd_list, hwnd_thumb, mode)) = redraw {
                unsafe {
                    if mode == ViewMode::Thumbnails && !hwnd_thumb.is_null() {
                        SetFocus(hwnd_thumb);
                        InvalidateRect(hwnd_thumb, null(), 0);
                    } else if !hwnd_list.is_null() {
                        SetFocus(hwnd_list);
                        apply_auto_fit_path_column(app);
                        InvalidateRect(hwnd_list, null(), 0);
                    }
                    RedrawWindow(
                        hwnd_main,
                        null(),
                        null_mut(),
                        RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                    );
                }
            }
        }
        CMD_VIEW_PREVIEW_PANEL => {
            let next = !app.state.borrow().cfg.show_preview_panel;
            set_preview_panel_visible(app, next);
        }
        CMD_VIEW_PREVIEW_FLIP_SIDE => {
            let (hwnd_main, swp_main) = {
                let mut st = app.state.borrow_mut();
                unsafe {
                    dismiss_splitter_tip(st.hwnd_splitter_tip);
                }
                hide_search_tip(&mut st);
                st.cfg.preview_side = st.cfg.preview_side.next();
                st.save_config();
                let mut swp_main: Option<(i32, i32, i32, i32, u32)> = None;
                if st.cfg.show_preview_panel {
                    unsafe {
                        if IsZoomed(st.hwnd_main) == 0 && IsWindowVisible(st.hwnd_main) != 0 {
                            if let Some((ox, oy, ow, oh)) = st.pre_preview_window_rect {
                                let dpi = window_dpi(st.hwnd_main);
                                let mon = MonitorFromWindow(st.hwnd_main, MONITOR_DEFAULTTONEAREST);
                                let mut mi: MONITORINFO = std::mem::zeroed();
                                mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                                let has_mi = GetMonitorInfoW(mon, &mut mi) != 0;
                                let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS;
                                match st.cfg.preview_side {
                                    PreviewDock::Left => {
                                        let add_w = scale(st.cfg.preview_panel_width, dpi);
                                        let nx = if has_mi { (ox - add_w).max(mi.rcWork.left) } else { ox - add_w };
                                        let tw = if has_mi { (ow + add_w).min((mi.rcWork.right - nx).max(ow)) } else { ow + add_w };
                                        swp_main = Some((nx, oy, tw, oh, flags));
                                    }
                                    PreviewDock::Right => {
                                        let add_w = scale(st.cfg.preview_panel_width, dpi);
                                        let tw = if has_mi { (ow + add_w).min((mi.rcWork.right - ox).max(ow)) } else { ow + add_w };
                                        swp_main = Some((ox, oy, tw, oh, flags));
                                    }
                                    PreviewDock::Bottom => {
                                        let add_h = scale(st.cfg.preview_panel_height, dpi);
                                        let mut ny = oy;
                                        let mut th = oh + add_h;
                                        if has_mi {
                                            if ny + th > mi.rcWork.bottom {
                                                ny = (mi.rcWork.bottom - th).max(mi.rcWork.top);
                                            }
                                            th = th.min((mi.rcWork.bottom - ny).max(oh));
                                        }
                                        swp_main = Some((ox, ny, ow, th, flags));
                                    }
                                }
                            }
                        }
                    }
                }
                (st.hwnd_main, swp_main)
            };
            unsafe {
                if let Some((nx, ny, nw, nh, flags)) = swp_main {
                    SetWindowPos(hwnd_main, null_mut(), nx, ny, nw, nh, flags);
                }
                {
                    let mut st = app.state.borrow_mut();
                    layout_children(&mut st);
                    sync_menu_checks(&st);
                }
                apply_auto_fit_path_column(app);
                RedrawWindow(
                    hwnd_main,
                    null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                );
            }
        }
        CMD_VIEW_FILTER_LEFT => {
            let hwnd_main = {
                let mut st = app.state.borrow_mut();
                st.cfg.show_filter_bar = true;
                st.cfg.filter_position = SidePos::Left;
                st.save_config();
                layout_children(&mut st);
                sync_menu_checks(&st);
                st.hwnd_main
            };
            unsafe {
                apply_auto_fit_path_column(app);
                RedrawWindow(
                    hwnd_main,
                    null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                );
            }
        }
        CMD_VIEW_FILTER_RIGHT => {
            let hwnd_main = {
                let mut st = app.state.borrow_mut();
                st.cfg.show_filter_bar = true;
                st.cfg.filter_position = SidePos::Right;
                st.save_config();
                layout_children(&mut st);
                sync_menu_checks(&st);
                st.hwnd_main
            };
            unsafe {
                apply_auto_fit_path_column(app);
                RedrawWindow(
                    hwnd_main,
                    null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                );
            }
        }
        CMD_VIEW_PREVIEW_SHELL => {
            let mut st = app.state.borrow_mut();
            st.cfg.preview_shell_handler = !st.cfg.preview_shell_handler;
            st.save_config();
            sync_menu_checks(&st);
            if st.cfg.show_preview_panel {
                refresh_preview_now(&mut st, true);
            }
        }
        CMD_VIEW_AUTO_FIT_PATH => {
            {
                let mut st = app.state.borrow_mut();
                st.cfg.preview_auto_fit_path = !st.cfg.preview_auto_fit_path;
                st.save_config();
                sync_menu_checks(&st);
            }
            unsafe {
                apply_auto_fit_path_column(app);
            }
        }
        CMD_VIEW_THEME_SYSTEM => {
            let mut st = app.state.borrow_mut();
            st.cfg.theme = ThemeMode::System;
            st.rebuild_brushes_and_theme();
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_VIEW_THEME_DARK => {
            let mut st = app.state.borrow_mut();
            st.cfg.theme = ThemeMode::Dark;
            st.rebuild_brushes_and_theme();
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_VIEW_THEME_LIGHT => {
            let mut st = app.state.borrow_mut();
            st.cfg.theme = ThemeMode::Light;
            st.rebuild_brushes_and_theme();
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_VIEW_HL_SUBTLE => {
            let mut st = app.state.borrow_mut();
            st.cfg.highlight_style = HighlightStyle::BoldSubtle;
            st.rebuild_brushes_and_theme();
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_VIEW_HL_AMBER => {
            let mut st = app.state.borrow_mut();
            st.cfg.highlight_style = HighlightStyle::AmberBlock;
            st.rebuild_brushes_and_theme();
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_VIEW_ONTOP_NEVER => {
            let mut st = app.state.borrow_mut();
            st.cfg.always_on_top = OnTopMode::Never;
            st.sync_topmost();
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_VIEW_ONTOP_ALWAYS => {
            let mut st = app.state.borrow_mut();
            st.cfg.always_on_top = OnTopMode::Always;
            st.sync_topmost();
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_VIEW_ONTOP_SEARCH => {
            let mut st = app.state.borrow_mut();
            st.cfg.always_on_top = OnTopMode::WhileSearching;
            st.sync_topmost();
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_VIEW_ONTOP_CYCLE => {
            let mut st = app.state.borrow_mut();
            st.cfg.always_on_top = match st.cfg.always_on_top {
                OnTopMode::Never => OnTopMode::Always,
                OnTopMode::Always => OnTopMode::WhileSearching,
                OnTopMode::WhileSearching => OnTopMode::Never,
            };
            st.sync_topmost();
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_VIEW_SORT_NAME => {
            let mut st = app.state.borrow_mut();
            set_sort_column(&mut st, SortKey::Name);
        }
        CMD_VIEW_SORT_PATH => {
            let mut st = app.state.borrow_mut();
            set_sort_column(&mut st, SortKey::Path);
        }
        CMD_VIEW_SORT_SIZE => {
            let mut st = app.state.borrow_mut();
            set_sort_column(&mut st, SortKey::Size);
        }
        CMD_VIEW_SORT_MOD => {
            let mut st = app.state.borrow_mut();
            set_sort_column(&mut st, SortKey::Modified);
        }
        CMD_VIEW_SORT_INVERT => {
            let mut st = app.state.borrow_mut();
            st.ascending = !st.ascending;
            st.cfg.last_sort = st.sort;
            st.cfg.last_sort_ascending = st.ascending;
            st.save_config();
            let col_idx = match st.sort {
                SortKey::Name => 0,
                SortKey::Path => 4,
                SortKey::Size => 2,
                SortKey::Modified => 3,
            };
            set_header_sort_arrow(st.hwnd_list, col_idx, st.ascending, 10);
            trigger_query(&mut st);
        }
        CMD_VIEW_SORT_FOLDERS_FIRST => {
            let mut st = app.state.borrow_mut();
            st.cfg.folders_first = !st.cfg.folders_first;
            st.save_config();
            sync_menu_checks(&st);
            trigger_query(&mut st);
        }
        CMD_VIEW_SORT_BOOST_HIST => {
            let mut st = app.state.borrow_mut();
            st.cfg.sort_boost_run_history = !st.cfg.sort_boost_run_history;
            st.save_config();
            sync_menu_checks(&st);
            trigger_query(&mut st);
        }
        CMD_VIEW_SORT_FUTURE_END => {
            let mut st = app.state.borrow_mut();
            st.cfg.future_mtime_sort = FutureMtimeMode::PushToEnd;
            st.save_config();
            sync_menu_checks(&st);
            trigger_query(&mut st);
        }
        CMD_VIEW_SORT_FUTURE_EXCLUDE => {
            let mut st = app.state.borrow_mut();
            st.cfg.future_mtime_sort = FutureMtimeMode::Exclude;
            st.save_config();
            sync_menu_checks(&st);
            trigger_query(&mut st);
        }
        CMD_VIEW_SORT_FUTURE_NORMAL => {
            let mut st = app.state.borrow_mut();
            st.cfg.future_mtime_sort = FutureMtimeMode::Normal;
            st.save_config();
            sync_menu_checks(&st);
            trigger_query(&mut st);
        }
        CMD_VIEW_REFRESH => {
            let mut st = app.state.borrow_mut();
            if st.filter_idx == FILTER_APP_IDX {
                spawn_app_catalog_scan(&st);
            }
            trigger_query(&mut st);
        }
        CMD_VIEW_SB_UNDERLINE => {
            let mut st = app.state.borrow_mut();
            st.cfg.status_bar_style = StatusBarStyle::Underline;
            st.save_config();
            sync_menu_checks(&st);
            unsafe { InvalidateRect(st.hwnd_status, null(), 0); }
        }
        CMD_VIEW_SB_BLUE => {
            let mut st = app.state.borrow_mut();
            st.cfg.status_bar_style = StatusBarStyle::Blue;
            st.save_config();
            sync_menu_checks(&st);
            unsafe { InvalidateRect(st.hwnd_status, null(), 0); }
        }
        CMD_VIEW_SB_ORANGE => {
            let mut st = app.state.borrow_mut();
            st.cfg.status_bar_style = StatusBarStyle::Orange;
            st.save_config();
            sync_menu_checks(&st);
            unsafe { InvalidateRect(st.hwnd_status, null(), 0); }
        }
        CMD_VIEW_FILTER_COMPACT => {
            let mut st = app.state.borrow_mut();
            st.cfg.filter_indicator = FilterIndicatorStyle::Compact;
            st.save_config();
            sync_menu_checks(&st);
            layout_children(&mut st);
            unsafe {
                InvalidateRect(st.hwnd_filter, null(), 1);
                InvalidateRect(st.hwnd_chip, null(), 1);
            }
        }
        CMD_VIEW_FILTER_CHIP => {
            let mut st = app.state.borrow_mut();
            st.cfg.filter_indicator = FilterIndicatorStyle::Chip;
            st.save_config();
            sync_menu_checks(&st);
            layout_children(&mut st);
            unsafe {
                InvalidateRect(st.hwnd_filter, null(), 1);
                InvalidateRect(st.hwnd_chip, null(), 1);
            }
        }
        CMD_VIEW_LANG_AUTO => {
            let mut st = app.state.borrow_mut();
            st.cfg.language = String::from("auto");
            st.save_config();
            apply_language_change(&mut st);
        }
        CMD_VIEW_LANG_EN => {
            let mut st = app.state.borrow_mut();
            st.cfg.language = String::from("en-US");
            st.save_config();
            apply_language_change(&mut st);
        }
        CMD_VIEW_LANG_ZH => {
            let mut st = app.state.borrow_mut();
            st.cfg.language = String::from("zh-CN");
            st.save_config();
            apply_language_change(&mut st);
        }
        CMD_SEARCH_CASE => {
            let mut st = app.state.borrow_mut();
            st.match_case = !st.match_case;
            st.cfg.match_case = st.match_case;
            st.save_config();
            layout_children(&mut st);
            trigger_query(&mut st);
            update_status_bar(&mut st);
            sync_menu_checks(&st);
        }
        CMD_SEARCH_WHOLE => {
            let mut st = app.state.borrow_mut();
            st.whole_mode = if st.whole_mode == WholeMatchMode::Word {
                WholeMatchMode::Off
            } else {
                WholeMatchMode::Word
            };
            st.cfg.whole_mode = st.whole_mode;
            st.save_config();
            layout_children(&mut st);
            trigger_query(&mut st);
            update_status_bar(&mut st);
            sync_menu_checks(&st);
        }
        CMD_SEARCH_WHOLE_NAME => {
            let mut st = app.state.borrow_mut();
            st.whole_mode = if st.whole_mode == WholeMatchMode::FullName {
                WholeMatchMode::Off
            } else {
                WholeMatchMode::FullName
            };
            st.cfg.whole_mode = st.whole_mode;
            st.save_config();
            layout_children(&mut st);
            trigger_query(&mut st);
            update_status_bar(&mut st);
            sync_menu_checks(&st);
        }
        CMD_SEARCH_WHOLE_CYCLE => {
            let mut st = app.state.borrow_mut();
            st.whole_mode = st.whole_mode.next();
            st.cfg.whole_mode = st.whole_mode;
            st.save_config();
            layout_children(&mut st);
            trigger_query(&mut st);
            update_status_bar(&mut st);
            sync_menu_checks(&st);
        }
        CMD_SEARCH_RESET_ALL => {
            let hwnd_edit = app.state.borrow().hwnd_edit;
            {
                let _guard = SuppressEnChangeGuard::enter(&app.suppress_en_change);
                unsafe {
                    SetWindowTextW(hwnd_edit, wide("").as_ptr());
                }
            }
            {
                let mut st = app.state.borrow_mut();
                st.match_case = false;
                st.whole_mode = WholeMatchMode::Off;
                st.match_path = false;
                st.regex = false;
                st.pinyin = false;
                st.cfg.match_case = false;
                st.cfg.whole_mode = WholeMatchMode::Off;
                st.cfg.match_path = false;
                st.cfg.regex = false;
                st.cfg.pinyin_search = false;
                set_filter_index(&mut st, 0);
                sync_menu_checks(&st);
            }
            unsafe {
                SetFocus(hwnd_edit);
            }
        }
        CMD_SEARCH_PATH => {
            let mut st = app.state.borrow_mut();
            st.match_path = !st.match_path;
            st.cfg.match_path = st.match_path;
            st.save_config();
            layout_children(&mut st);
            trigger_query(&mut st);
            update_status_bar(&mut st);
            sync_menu_checks(&st);
        }
        CMD_SEARCH_REGEX => {
            let mut st = app.state.borrow_mut();
            st.regex = !st.regex;
            st.cfg.regex = st.regex;
            st.save_config();
            layout_children(&mut st);
            trigger_query(&mut st);
            update_status_bar(&mut st);
            sync_menu_checks(&st);
        }
        CMD_SEARCH_PINYIN => {
            let mut st = app.state.borrow_mut();
            st.pinyin = !st.pinyin;
            st.cfg.pinyin_search = st.pinyin;
            st.save_config();
            layout_children(&mut st);
            trigger_query(&mut st);
            update_status_bar(&mut st);
            sync_menu_checks(&st);
        }
        CMD_FOCUS_FILTER => open_filter_selector(app),
        CMD_INDEX_MODE_TOGGLE => {
            let next_cmd = {
                let st = app.state.borrow();
                if st.mode == StorageMode::SsdMmap {
                    CMD_INDEX_MODE_MEM
                } else {
                    CMD_INDEX_MODE_MMAP
                }
            };
            handle_command(app, next_cmd);
        }
        CMD_INDEX_INFO => {
            let (
                hwnd_main,
                engine_arc,
                ov_snap,
                sync_snap,
                wal_frames,
                wal_bytes,
                has_bak,
                recovered_from_bak,
                index_path,
                perf_log,
                cfg,
                dark,
                i18n,
            ) = {
                let st = app.state.borrow();
                let sync_snap = st.live_sync.as_ref().map(|l| l.snapshot());
                let ov_snap = st.overlay.snapshot();
                let (wal_frames, wal_bytes) = {
                    let w = st.wal.lock().unwrap_or_else(|e| e.into_inner());
                    (w.frames_written(), w.file_bytes())
                };
                (
                    st.hwnd_main,
                    Arc::clone(&st.engine),
                    ov_snap,
                    sync_snap,
                    wal_frames,
                    wal_bytes,
                    st.has_bak,
                    st.recovered_from_bak,
                    st.index_path.clone(),
                    st.perf.log_path().to_path_buf(),
                    st.cfg.clone(),
                    st.dark,
                    st.i18n.clone(),
                )
            };
            let eng = engine_arc.read().unwrap();
            dialogs::show_index_info_window(
                hwnd_main,
                &eng,
                &ov_snap,
                sync_snap.as_ref(),
                wal_frames,
                wal_bytes,
                has_bak,
                recovered_from_bak,
                &index_path,
                &perf_log,
                &cfg,
                dark,
                &i18n,
            );
        }
        CMD_INDEX_PAUSE_SYNC => {
            let mut st = app.state.borrow_mut();
            if let Some(live) = &st.live_sync {
                if live.is_paused() {
                    live.resume();
                } else {
                    live.pause();
                }
            } else {
                st.cfg.auto_refresh = !st.cfg.auto_refresh;
                st.save_config();
                restart_live_sync(&mut st);
            }
            rebuild_and_apply_menu(&mut st);
            update_status_bar(&mut st);
        }
        CMD_INDEX_RESCAN_FOLDER => {
            let (hwnd_main, title) = {
                let st = app.state.borrow();
                (st.hwnd_main, st.i18n.t("dlg.rescan.title").to_string())
            };
            if let Some(folder) = pick_folder_dialog(hwnd_main, &title) {
                let (filter, eng, ov, wal, hwnd_slot) = {
                    let st = app.state.borrow();
                    (
                        CompiledExclude::from_config(&st.cfg.exclude),
                        Arc::clone(&st.engine),
                        Arc::clone(&st.overlay),
                        Arc::clone(&st.wal),
                        Arc::clone(&st.hwnd_slot),
                    )
                };
                thread::spawn(move || {
                    let result = rescan_folder_into_overlay(&folder, &eng, &ov, &wal, &filter);
                    post_boxed_to_slot(
                        &hwnd_slot,
                        WM_RESCAN_DONE,
                        0,
                        RescanOutcome {
                            folder,
                            show_notice: true,
                            result,
                        },
                    );
                });
            }
        }
        CMD_INDEX_COMPACT => {
            let mut st = app.state.borrow_mut();
            start_compact_job(&mut st);
        }
        CMD_INDEX_REBUILD_NTFS => {
            let mut st = app.state.borrow_mut();
            start_ntfs_rebuild_job(&mut st);
        }
        CMD_INDEX_REBUILD_SCAN => {
            let st = app.state.borrow_mut();
            start_scan_rebuild_job(&st);
        }
        CMD_INDEX_MODE_MMAP => {
            let mut st = app.state.borrow_mut();
            st.mode = StorageMode::SsdMmap;
            st.cfg.storage_mode = st.mode;
            st.save_config();
            trigger_mode_switch(&mut st);
            update_status_bar(&mut st);
        }
        CMD_INDEX_MODE_MEM => {
            let mut st = app.state.borrow_mut();
            st.mode = StorageMode::InMemory;
            st.cfg.storage_mode = st.mode;
            st.save_config();
            trigger_mode_switch(&mut st);
            update_status_bar(&mut st);
        }
        CMD_TOOLS_RUN_HISTORY => {
            let (hwnd_main, run_history, dark, i18n) = {
                let st = app.state.borrow();
                (
                    st.hwnd_main,
                    Arc::clone(&st.run_history),
                    st.dark,
                    st.i18n.clone(),
                )
            };
            dialogs::open_run_history_window(hwnd_main, run_history, dark, &i18n);
        }
        CMD_TOOLS_IME_OFF => {
            let mut st = app.state.borrow_mut();
            st.cfg.ime_default_off = !st.cfg.ime_default_off;
            st.sync_chrome();
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_TOOLS_CLOSE_ON_EXEC => {
            let mut st = app.state.borrow_mut();
            st.cfg.close_window_on_execute = !st.cfg.close_window_on_execute;
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_TOOLS_QUOTE_PATHS => {
            let mut st = app.state.borrow_mut();
            st.cfg.double_quote_copy_path = !st.cfg.double_quote_copy_path;
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_TOOLS_RUN_ENTER_TOP => {
            let mut st = app.state.borrow_mut();
            st.cfg.run_count_enter_top = !st.cfg.run_count_enter_top;
            st.save_config();
            trigger_query(&mut st);
        }
        CMD_TOOLS_ENTER_SCROLL_TOP | CMD_TOOLS_ENTER_SCROLL_CENTER | CMD_TOOLS_ENTER_SCROLL_BOTTOM => {
            let mut st = app.state.borrow_mut();
            st.cfg.enter_scroll_align = match cmd_id {
                CMD_TOOLS_ENTER_SCROLL_TOP => EnterScrollAlign::Top,
                CMD_TOOLS_ENTER_SCROLL_BOTTOM => EnterScrollAlign::Bottom,
                _ => EnterScrollAlign::Center,
            };
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_TOOLS_QUICK_10 => {
            let mut st = app.state.borrow_mut();
            st.cfg.quick_select_alt_mode = 10;
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_TOOLS_QUICK_36 => {
            let mut st = app.state.borrow_mut();
            st.cfg.quick_select_alt_mode = 36;
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_TOOLS_CTX_FULL => {
            let mut st = app.state.borrow_mut();
            st.cfg.context_menu_mode = ContextMenuMode::Full;
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_TOOLS_CTX_FAST => {
            let mut st = app.state.borrow_mut();
            st.cfg.context_menu_mode = ContextMenuMode::Fast;
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_TOOLS_CTX_WARMUP => {
            let mut st = app.state.borrow_mut();
            st.cfg.shell_menu_warmup = !st.cfg.shell_menu_warmup;
            st.save_config();
            sync_menu_checks(&st);
        }
        CMD_TOOLS_GLOBAL_HOTKEY => {
            let (hwnd_main, cfg, dark, i18n) = {
                let mut st = app.state.borrow_mut();
                if let Some(t) = st.tray.as_mut() {
                    t.suspend_all_hotkeys();
                }
                (st.hwnd_main, st.cfg.clone(), st.dark, st.i18n.clone())
            };
            options_dlg::open_options_window(
                hwnd_main,
                &cfg,
                options_dlg::OptionsTab::Keyboard,
                dark,
                &i18n,
            );
        }
        CMD_TOOLS_OPTIONS => {
            let (hwnd_main, cfg, dark, i18n) = {
                let mut st = app.state.borrow_mut();
                if let Some(t) = st.tray.as_mut() {
                    t.suspend_all_hotkeys();
                }
                (st.hwnd_main, st.cfg.clone(), st.dark, st.i18n.clone())
            };
            options_dlg::open_options_window(
                hwnd_main,
                &cfg,
                options_dlg::OptionsTab::General,
                dark,
                &i18n,
            );
        }
        CMD_TOOLS_EDIT_CONFIG => {
            let ini = AppConfig::ini_path();
            let hwnd_main = {
                let st = app.state.borrow();
                if !ini.exists() {
                    st.save_config();
                }
                st.hwnd_main
            };
            open_item(hwnd_main, &ini.to_string_lossy());
        }
        CMD_TOOLS_EDIT_APP_ALIASES => {
            let alias_path = apps::ensure_default_app_aliases_file();
            let hwnd_main = app.state.borrow().hwnd_main;
            open_item(hwnd_main, &alias_path.to_string_lossy());
        }
        CMD_TOOLS_EFU_EDITOR => {
            let (hwnd_main, dark, i18n) = {
                let st = app.state.borrow();
                (st.hwnd_main, st.dark, st.i18n.clone())
            };
            efu_editor::open_efu_editor_window(hwnd_main, None, dark, &i18n);
        }
        CMD_TOOLS_OPEN_CFG_DIR => {
            let hwnd_main = app.state.borrow().hwnd_main;
            open_folder(hwnd_main, &AppConfig::config_dir());
        }
        CMD_TOOLS_OPEN_PERF_LOG => {
            let (hwnd_main, log_path) = {
                let st = app.state.borrow();
                (st.hwnd_main, st.perf.log_path().to_string_lossy().into_owned())
            };
            open_item(hwnd_main, &log_path);
        }
        CMD_HELP_SHORTCUTS => {
            let (hwnd_main, cfg, dark, i18n) = {
                let st = app.state.borrow();
                (st.hwnd_main, st.cfg.clone(), st.dark, st.i18n.clone())
            };
            dialogs::show_shortcuts_window(hwnd_main, &cfg, dark, &i18n);
        }
        CMD_HELP_CHECK_UPDATE => {
            let action = {
                let mut st = app.state.borrow_mut();
                if let Some(info) = st.available_update.clone() {
                    Some(Ok((st.hwnd_main, st.dark, st.i18n.clone(), info)))
                } else if !st.update_check_in_flight {
                    st.update_check_in_flight = true;
                    Some(Err(st.hwnd_main))
                } else {
                    None
                }
            };
            match action {
                Some(Ok((hwnd_main, dark, i18n, info))) => {
                    updater::show_update_dialog(hwnd_main, dark, &i18n, APP_VERSION, info);
                }
                Some(Err(hwnd_main)) => {
                    updater::spawn_update_check(hwnd_main, APP_VERSION, true);
                }
                None => {}
            }
        }
        CMD_HELP_UPDATE_BADGE | ID_UPDATE_BTN => {
            let info_opt = {
                let st = app.state.borrow();
                st.available_update
                    .clone()
                    .map(|info| (st.hwnd_main, st.dark, st.i18n.clone(), info))
            };
            if let Some((hwnd_main, dark, i18n, info)) = info_opt {
                updater::show_update_dialog(hwnd_main, dark, &i18n, APP_VERSION, info);
            }
        }
        CMD_HELP_ABOUT => {
            let (hwnd_main, dark, i18n) = {
                let st = app.state.borrow();
                (st.hwnd_main, st.dark, st.i18n.clone())
            };
            dialogs::show_about_window(hwnd_main, dark, &i18n);
        }
        _ => {}
    }
}

unsafe fn current_osd_modifier(st: &GuiState) -> Option<osd::OsdModifier> {
    if !st.cfg.show_shortcut_osd || st.smoke_test || st.hwnd_main.is_null() {
        return None;
    }
    if IsWindowVisible(st.hwnd_main) == 0 || IsIconic(st.hwnd_main) != 0 {
        return None;
    }
    if GetForegroundWindow() != st.hwnd_main {
        return None;
    }
    let alt = (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0;
    let ctrl = (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
    let shift = (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0;
    if alt && !ctrl {
        Some(if shift { osd::OsdModifier::AltShift } else { osd::OsdModifier::Alt })
    } else if ctrl && !alt {
        Some(if shift { osd::OsdModifier::CtrlShift } else { osd::OsdModifier::Ctrl })
    } else {
        None
    }
}

fn dismiss_shortcut_osd(st: &mut GuiState) {
    unsafe {
        if !st.hwnd_main.is_null() {
            let _ = KillTimer(st.hwnd_main, TIMER_OSD_HOLD);
            let _ = KillTimer(st.hwnd_main, TIMER_OSD_POLL);
        }
    }
    if let Some(o) = st.osd.as_mut() {
        o.hide();
    }
}

unsafe fn update_osd_from_live_keys(st: &mut GuiState) {
    let Some(mod_kind) = current_osd_modifier(st) else {
        if (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) == 0 {
            st.osd_shown_for_alt = false;
        }
        dismiss_shortcut_osd(st);
        return;
    };
    if matches!(mod_kind, osd::OsdModifier::Alt | osd::OsdModifier::AltShift) {
        st.osd_shown_for_alt = true;
    }
    let dpi = window_dpi(st.hwnd_main);
    let status_h = if st.cfg.show_status_bar { status_bar_height(dpi) } else { 0 };
    let is_zh = st.i18n.lang_code().starts_with("zh");
    if let Some(o) = st.osd.as_mut() {
        o.show_for(
            st.hwnd_main,
            mod_kind,
            &st.cfg.shortcuts,
            st.dark,
            st.cfg.shortcut_osd_opacity,
            is_zh,
            st.cfg.quick_select_alt_mode,
            dpi,
            status_h,
            st.font,
            st.font_bold,
        );
    }
    SetTimer(st.hwnd_main, TIMER_OSD_POLL, 60, None);
}

/// Handles Alt/Ctrl hold-to-peek OSD lifecycle. Returns `true` when `VK_MENU` release should
/// be consumed to stop Windows from focusing the menu bar after closing the Alt OSD.
unsafe fn handle_osd_key_event(app: &Rc<GuiApp>, msg: &MSG) -> bool {
    let hwnd_main = app.state.borrow().hwnd_main;
    if msg.hwnd != hwnd_main && GetAncestor(msg.hwnd, GA_ROOT) != hwnd_main {
        return false;
    }
    let mut st = app.state.borrow_mut();
    if matches!(msg.message, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_NCLBUTTONDOWN) {
        st.osd_shown_for_alt = false;
        dismiss_shortcut_osd(&mut st);
        return false;
    }
    if !st.cfg.show_shortcut_osd || st.smoke_test {
        return false;
    }
    match msg.message {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = msg.wParam as u16;
            if vk == VK_MENU || vk == VK_CONTROL {
                if (msg.lParam & (1 << 30)) == 0 {
                    if vk == VK_MENU {
                        st.osd_shown_for_alt = false;
                    }
                    let already = st.osd.as_ref().is_some_and(|o| o.is_visible());
                    if already {
                        update_osd_from_live_keys(&mut st);
                    } else if current_osd_modifier(&st).is_some() {
                        SetTimer(st.hwnd_main, TIMER_OSD_HOLD, 280, None);
                    } else {
                        dismiss_shortcut_osd(&mut st);
                    }
                }
            } else if vk == VK_SHIFT {
                if st.osd.as_ref().is_some_and(|o| o.is_visible()) {
                    update_osd_from_live_keys(&mut st);
                }
            } else if vk != VK_LWIN && vk != VK_RWIN {
                st.osd_shown_for_alt = false;
                dismiss_shortcut_osd(&mut st);
            }
        }
        WM_KEYUP | WM_SYSKEYUP => {
            let vk = msg.wParam as u16;
            if vk == VK_MENU || vk == VK_CONTROL {
                let suppress_alt_menu = vk == VK_MENU && st.osd_shown_for_alt;
                st.osd_shown_for_alt = false;
                dismiss_shortcut_osd(&mut st);
                if suppress_alt_menu {
                    return true;
                }
            } else if vk == VK_SHIFT && st.osd.as_ref().is_some_and(|o| o.is_visible()) {
                update_osd_from_live_keys(&mut st);
            }
        }
        _ => {}
    }
    false
}

/// Centralized main-window keyboard accelerator handler called before `TranslateMessage`.
unsafe fn handle_accelerator(app: &Rc<GuiApp>, msg: &MSG) -> bool {
    if msg.message != WM_KEYDOWN && msg.message != WM_SYSKEYDOWN {
        return false;
    }
    let (hwnd_main, hwnd_edit, hwnd_list) = {
        let st = app.state.borrow();
        (st.hwnd_main, st.hwnd_edit, st.hwnd_list)
    };
    if msg.hwnd != hwnd_main && GetAncestor(msg.hwnd, GA_ROOT) != hwnd_main {
        return false;
    }

    let vk = msg.wParam as u16;
    let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
    let shift = GetKeyState(VK_SHIFT as i32) < 0;
    let alt = GetKeyState(VK_MENU as i32) < 0;

    // Delete word on Ctrl+Backspace / Ctrl+Delete in search edit before TranslateMessage
    // generates the Win32 0x7F control character.
    if msg.hwnd == hwnd_edit
        && msg.message == WM_KEYDOWN
        && ctrl
        && !alt
        && !shift
        && (vk == VK_BACK || vk == VK_DELETE)
        && dialogs::edit_delete_word(hwnd_edit, vk == VK_BACK)
    {
        return true;
    }

    // 0. Focused Preview Pane text shortcuts (Ctrl+C / Ctrl+A / Esc before file-level copy)
    {
        let mut st = app.state.borrow_mut();
        if st.cfg.show_preview_panel {
            let preview_focus = st
                .preview
                .as_ref()
                .is_some_and(|p| GetFocus() == p.hwnd());
            if preview_focus {
                if !alt
                    && st
                        .preview
                        .as_mut()
                        .is_some_and(|p| p.is_video_active() && p.handle_video_key(vk, ctrl, shift))
                {
                    return true;
                }
                if !alt
                    && st
                        .preview
                        .as_mut()
                        .is_some_and(|p| p.is_image_active() && p.handle_image_key(vk, ctrl, shift))
                {
                    return true;
                }
                if ctrl
                    && !alt
                    && !shift
                    && vk == b'C' as u16
                    && st.preview.as_ref().is_some_and(|p| p.copy_selection_to_clipboard())
                {
                    return true;
                }
                if ctrl && !alt && !shift && vk == b'A' as u16 {
                    if let Some(p) = st.preview.as_mut() {
                        p.select_all();
                    }
                    return true;
                }
                if !ctrl && !alt && !shift && vk == VK_ESCAPE {
                    if let Some(p) = st.preview.as_mut() {
                        p.clear_selection();
                    }
                    return true;
                }
            }
        }
    }

    // 1. User-configured [Shortcuts] from lighthing.ini (checked BEFORE Alt+A..Z quick-select)
    enum AccelAction {
        Command(usize),
        FocusSearch,
        OpenFilterSelector,
        SetFilter(usize),
        CheckCopyFile,
    }
    let accel_action = {
        let st = app.state.borrow();
        let sc = &st.cfg.shortcuts;
        let cmd_bindings = [
            (sc.copy_wsl_path.as_str(), CMD_EDIT_COPY_WSL),
            (sc.copy_name.as_str(), CMD_EDIT_COPY_NAME),
            (sc.copy_path.as_str(), CMD_EDIT_COPY_PATH),
            (sc.delete_by_wsl.as_str(), CMD_EDIT_DELETE_WSL),
            (sc.open_terminal.as_str(), CMD_FILE_TERMINAL),
            (sc.index_info.as_str(), CMD_INDEX_INFO),
            (sc.toggle_storage_mode.as_str(), CMD_INDEX_MODE_TOGGLE),
            (sc.toggle_pause_sync.as_str(), CMD_INDEX_PAUSE_SYNC),
            (sc.focus_filter.as_str(), CMD_FOCUS_FILTER),
            (sc.reset_search.as_str(), CMD_SEARCH_RESET_ALL),
            (sc.toggle_regex.as_str(), CMD_SEARCH_REGEX),
            (sc.toggle_match_path.as_str(), CMD_SEARCH_PATH),
            (sc.toggle_whole_word.as_str(), CMD_SEARCH_WHOLE_CYCLE),
            (sc.toggle_match_case.as_str(), CMD_SEARCH_CASE),
            (sc.toggle_pinyin.as_str(), CMD_SEARCH_PINYIN),
            (sc.open_index.as_str(), CMD_FILE_OPEN_INDEX),
            (sc.new_window.as_str(), CMD_FILE_NEW_WINDOW),
            (sc.export_results.as_str(), CMD_FILE_EXPORT),
            (sc.close_window.as_str(), CMD_FILE_CLOSE_WIN),
            (sc.exit_app.as_str(), CMD_FILE_EXIT),
            (sc.run_history.as_str(), CMD_TOOLS_RUN_HISTORY),
            (sc.open_path.as_str(), CMD_FILE_OPEN_PATH),
            (sc.properties.as_str(), CMD_FILE_PROPS),
            (sc.refresh.as_str(), CMD_VIEW_REFRESH),
            (sc.toggle_preview.as_str(), CMD_VIEW_PREVIEW_PANEL),
            (sc.flip_preview_side.as_str(), CMD_VIEW_PREVIEW_FLIP_SIDE),
            (sc.toggle_menu_bar.as_str(), CMD_VIEW_MENU_BAR),
            (sc.cycle_always_on_top.as_str(), CMD_VIEW_ONTOP_CYCLE),
            (sc.toggle_folders_first.as_str(), CMD_VIEW_SORT_FOLDERS_FIRST),
            (sc.invert_sort_order.as_str(), CMD_VIEW_SORT_INVERT),
            (sc.open_options.as_str(), CMD_TOOLS_OPTIONS),
            (sc.sort_name.as_str(), CMD_VIEW_SORT_NAME),
            (sc.sort_path.as_str(), CMD_VIEW_SORT_PATH),
            (sc.sort_size.as_str(), CMD_VIEW_SORT_SIZE),
            (sc.sort_modified.as_str(), CMD_VIEW_SORT_MOD),
        ];
        if let Some((_, cmd)) = cmd_bindings
            .iter()
            .find(|(spec, _)| config::chord_matches(spec, ctrl, alt, shift, vk))
        {
            Some(AccelAction::Command(*cmd))
        } else if config::chord_matches(&sc.focus_search, ctrl, alt, shift, vk) {
            Some(AccelAction::FocusSearch)
        } else if config::chord_matches(&sc.open_filter_dropdown, ctrl, alt, shift, vk) {
            Some(AccelAction::OpenFilterSelector)
        } else if config::chord_matches(&sc.toggle_folder_only, ctrl, alt, shift, vk) {
            Some(AccelAction::SetFilter(next_alt_f_filter(st.filter_idx)))
        } else if config::chord_matches(&sc.toggle_media_filter, ctrl, alt, shift, vk) {
            Some(AccelAction::SetFilter(next_alt_v_filter(st.filter_idx)))
        } else if config::chord_matches(&sc.toggle_work_filter, ctrl, alt, shift, vk) {
            Some(AccelAction::SetFilter(next_alt_d_work_filter(st.filter_idx)))
        } else if config::chord_matches(&sc.toggle_app_filter, ctrl, alt, shift, vk) {
            Some(AccelAction::SetFilter(next_alt_a_app_filter(st.filter_idx)))
        } else if config::chord_matches(&sc.copy_file, ctrl, alt, shift, vk) {
            Some(AccelAction::CheckCopyFile)
        } else {
            None
        }
    };
    match accel_action {
        Some(AccelAction::Command(cmd)) => {
            handle_command(app, cmd);
            return true;
        }
        Some(AccelAction::FocusSearch) => {
            let st = app.state.borrow_mut();
            focus_search_select_all(&st);
            return true;
        }
        Some(AccelAction::OpenFilterSelector) => {
            open_filter_selector(app);
            return true;
        }
        Some(AccelAction::SetFilter(next)) => {
            let mut st = app.state.borrow_mut();
            set_filter_index(&mut st, next);
            return true;
        }
        Some(AccelAction::CheckCopyFile) => {
            let focus = GetFocus();
            let mut copy_file = focus != hwnd_edit;
            if !copy_file {
                let mut s: u32 = 0;
                let mut e: u32 = 0;
                SendMessageW(
                    hwnd_edit,
                    EM_GETSEL,
                    &mut s as *mut _ as WPARAM,
                    &mut e as *mut _ as LPARAM,
                );
                if s == e {
                    copy_file = true;
                }
            }
            if copy_file {
                handle_command(app, CMD_EDIT_COPY_FILE);
                return true;
            }
        }
        None => {}
    }

    // 2. Standard file actions & secondary aliases
    if ctrl && !alt && !shift && vk == b'X' as u16 {
        let focus = GetFocus();
        let mut do_cut = focus != hwnd_edit;
        if !do_cut {
            let mut s: u32 = 0;
            let mut e: u32 = 0;
            SendMessageW(
                hwnd_edit,
                EM_GETSEL,
                &mut s as *mut _ as WPARAM,
                &mut e as *mut _ as LPARAM,
            );
            if s == e {
                do_cut = true;
            }
        }
        if do_cut {
            handle_command(app, CMD_EDIT_CUT_FILE);
            return true;
        }
    }
    if ctrl && !alt && !shift && vk == b'A' as u16 && GetFocus() != hwnd_edit {
        handle_command(app, CMD_EDIT_SELECT_ALL);
        return true;
    }
    if ctrl && !alt && !shift && vk == b'Z' as u16 && GetFocus() != hwnd_edit {
        handle_command(app, CMD_EDIT_UNDO);
        return true;
    }
    if ctrl && shift && !alt && vk == b'I' as u16 {
        handle_command(app, CMD_INDEX_INFO);
        return true;
    }
    if ctrl && !alt && !shift && vk == b'L' as u16 {
        let st = app.state.borrow_mut();
        focus_search_select_all(&st);
        return true;
    }
    if ctrl && !alt && !shift && vk == b'J' as u16 {
        handle_command(app, CMD_TOOLS_RUN_HISTORY);
        return true;
    }
    if alt && !ctrl && !shift && vk == b'D' as u16 {
        let st = app.state.borrow_mut();
        focus_search_select_all(&st);
        return true;
    }

    // 3. Alt + 0..9 / Alt + A..Z Quick Select (unclaimed Alt keys)
    if alt && !ctrl && !shift {
        let mut st = app.state.borrow_mut();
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
            let top = SendMessageW(hwnd_list, LVM_GETTOPINDEX, 0, 0).max(0) as usize;
            let open_path = row_full_path_and_meta(&mut st, top + rel).map(|(_, full, _)| full);
            drop(st);
            if let Some(full) = open_path {
                execute_open_path(app, &full, OpenMode::Open);
            }
            return true;
        }
    }
    // 4. Plain navigation & Two-step Enter & F2/Shift+F2 Rename & Delete/Shift+Delete
    if !ctrl && !alt && vk == VK_F2 {
        let batch = shift || {
            let st = app.state.borrow();
            active_selected_rows(&st).len() >= 2
        };
        if batch {
            handle_command(app, CMD_EDIT_BATCH_RENAME);
        } else {
            trigger_f2_rename(app);
        }
        return true;
    }
    if !ctrl && !alt && vk == VK_DELETE && GetFocus() != hwnd_edit {
        let mut st = app.state.borrow_mut();
        let items = action_targets(&mut st, false);
        if !items.is_empty() {
            let paths: Vec<String> = items.iter().map(|(_, p, _)| p.clone()).collect();
            let cands: Vec<(String, bool)> = items.iter().map(|(_, p, d)| (p.clone(), *d)).collect();
            spawn_delete_and_reconcile(&mut st, paths, cands, shift);
        }
        return true;
    }
    if !ctrl && !alt {
        match vk {
            VK_DOWN => {
                let mut st = app.state.borrow_mut();
                select_list_row_relative(&mut st, 1);
                return true;
            }
            VK_UP => {
                let mut st = app.state.borrow_mut();
                select_list_row_relative(&mut st, -1);
                return true;
            }
            VK_RETURN => {
                let mut st = app.state.borrow_mut();
                commit_current_query_to_history(&mut st);
                let has_sel = !active_selected_rows(&st).is_empty();
                let in_flight = should_wait_query_on_enter(
                    st.filter_idx == FILTER_APP_IDX,
                    st.debounce_pending,
                    st.app_supplement_in_flight,
                    has_sel,
                    st.snap.gen,
                    st.current_gen,
                    st.snap.is_refining,
                    st.best_run_eid.is_some(),
                    best_run_eid_in_result(&st).is_some(),
                );
                if in_flight {
                    KillTimer(st.hwnd_main, TIMER_DEBOUNCE);
                    if st.debounce_pending {
                        trigger_query(&mut st);
                    }
                    if st.filter_idx == FILTER_APP_IDX && !st.app_supplement_in_flight {
                        if !has_sel {
                            if let Some(r) = find_best_run_count_row(&st) {
                                let align = st.cfg.enter_scroll_align;
                                select_list_row_aligned(&mut st, r, Some(align));
                            }
                        }
                    } else {
                        st.pending_select_on_done = true;
                    }
                    return true;
                }
                if !has_sel {
                    if let Some(r) = find_best_run_count_row(&st) {
                        let align = st.cfg.enter_scroll_align;
                        select_list_row_aligned(&mut st, r, Some(align));
                    }
                } else {
                    let open_target = selected_items_info(&mut st)
                        .into_iter()
                        .next()
                        .map(|(_, p, _)| p);
                    drop(st);
                    if let Some(p) = open_target {
                        execute_open_path(app, &p, OpenMode::Open);
                    }
                }
                return true;
            }
            VK_F1 => {
                handle_command(app, CMD_HELP_SHORTCUTS);
                return true;
            }
            VK_ESCAPE => {
                if GetWindowTextLengthW(hwnd_edit) > 0 {
                    {
                        let _guard = SuppressEnChangeGuard::enter(&app.suppress_en_change);
                        SetWindowTextW(hwnd_edit, wide("").as_ptr());
                    }
                    let mut st = app.state.borrow_mut();
                    focus_search_select_all(&st);
                    trigger_query(&mut st);
                } else {
                    enum EscAction {
                        Hide,
                        Close,
                        None,
                    }
                    let act = {
                        let mut st = app.state.borrow_mut();
                        if st.cfg.run_in_background && st.tray.is_some() {
                            hide_main_window(&mut st);
                            EscAction::Hide
                        } else if !st.cfg.run_in_background {
                            EscAction::Close
                        } else {
                            EscAction::None
                        }
                    };
                    let _ = matches!(act, EscAction::Hide);
                    if matches!(act, EscAction::Close) {
                        PostMessageW(hwnd_main, WM_CLOSE, 0, 0);
                    }
                }
                return true;
            }
            _ => {}
        }
    }
    // 5. Menu bar Alt+<mnemonic>
    if alt && !ctrl && !shift {
        let menu_idx = {
            let mut st = app.state.borrow_mut();
            if st.cfg.show_menu_bar {
                if let Some(idx) = st
                    .menubar_items
                    .iter()
                    .position(|it| it.popup_index.is_some() && it.mnemonic == Some(vk))
                {
                    st.osd_shown_for_alt = false;
                    dismiss_shortcut_osd(&mut st);
                    Some(idx)
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(idx) = menu_idx {
            open_menubar_popup(app, idx);
            return true;
        }
    }
    false
}

unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    _dw_ref_data: usize,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if msg == WM_NCDESTROY {
            RemoveWindowSubclass(hwnd, Some(edit_subclass_proc), uid_subclass);
            return DefSubclassProc(hwnd, msg, wparam, lparam);
        }
        if msg == WM_CHAR && wparam == 0x7F {
            return 0;
        }
        if msg == WM_KEYDOWN {
            let vk = wparam as u16;
            let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
            let alt = GetKeyState(VK_MENU as i32) < 0;
            let shift = GetKeyState(VK_SHIFT as i32) < 0;
            if ctrl
                && !alt
                && !shift
                && (vk == VK_BACK || vk == VK_DELETE)
                && dialogs::edit_delete_word(hwnd, vk == VK_BACK)
            {
                return 0;
            }
        }
        if msg == WM_SETFOCUS {
            if let Some(app) = dialogs::clone_window_rc::<GuiApp>(GetParent(hwnd)) {
                if app.chrome.get().ime_default_off {
                    disable_ime_for_window(hwnd);
                }
            }
        }
        if msg == WM_LBUTTONDOWN {
            let had_focus = GetFocus() == hwnd;
            let res = DefSubclassProc(hwnd, msg, wparam, lparam);
            if !had_focus {
                if let Some(app) = dialogs::clone_window_rc::<GuiApp>(GetParent(hwnd)) {
                    if app.chrome.get().select_search_on_click {
                        SendMessageW(hwnd, EM_SETSEL, 0, -1);
                    }
                }
            }
            return res;
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }))
    .unwrap_or(0)
}

fn hide_search_tip(st: &mut GuiState) {
    if st.search_tip_key == 0 || st.hwnd_search_tip.is_null() {
        return;
    }
    st.search_tip_key = 0;
    unsafe {
        let mut ti: TTTOOLINFOW = std::mem::zeroed();
        ti.cbSize = std::mem::size_of::<TTTOOLINFOW>() as u32;
        ti.hwnd = st.hwnd_main;
        ti.uId = 1;
        SendMessageW(
            st.hwnd_search_tip,
            TTM_TRACKACTIVATE,
            0,
            &ti as *const _ as LPARAM,
        );
    }
}

unsafe fn show_search_tip(
    st: &mut GuiState,
    key: usize,
    text: &str,
    src_hwnd: HWND,
    client_x: i32,
    client_y: i32,
) {
    if st.hwnd_search_tip.is_null() || text.is_empty() || src_hwnd.is_null() {
        return;
    }
    let mut pt = POINT { x: client_x, y: client_y };
    ClientToScreen(src_hwnd, &mut pt);
    let lp = ((pt.x & 0xFFFF) as u32 | (((pt.y & 0xFFFF) as u32) << 16)) as LPARAM;
    if st.search_tip_key != key {
        st.search_tip_key = key;
        let mut wt = wide(text);
        let mut ti: TTTOOLINFOW = std::mem::zeroed();
        ti.cbSize = std::mem::size_of::<TTTOOLINFOW>() as u32;
        ti.hwnd = st.hwnd_main;
        ti.uId = 1;
        ti.lpszText = wt.as_mut_ptr();
        SendMessageW(
            st.hwnd_search_tip,
            TTM_UPDATETIPTEXTW,
            0,
            &ti as *const _ as LPARAM,
        );
        SendMessageW(st.hwnd_search_tip, TTM_TRACKPOSITION, 0, lp);
        SendMessageW(
            st.hwnd_search_tip,
            TTM_TRACKACTIVATE,
            1,
            &ti as *const _ as LPARAM,
        );
    } else {
        SendMessageW(st.hwnd_search_tip, TTM_TRACKPOSITION, 0, lp);
    }
}

fn refresh_splitter_tooltip(st: &GuiState) {
    if st.hwnd_splitter_tip.is_null() || st.hwnd_splitter.is_null() {
        return;
    }
    let tip = st
        .i18n
        .tf("splitter.tip", &[("key", &st.cfg.shortcuts.toggle_preview)]);
    unsafe {
        let mut wt = wide(&tip);
        let mut ti: TTTOOLINFOW = std::mem::zeroed();
        ti.cbSize = std::mem::size_of::<TTTOOLINFOW>() as u32;
        ti.uFlags = TTF_SUBCLASS | TTF_IDISHWND;
        ti.hwnd = st.hwnd_main;
        ti.uId = st.hwnd_splitter as usize;
        ti.lpszText = wt.as_mut_ptr();
        SendMessageW(
            st.hwnd_splitter_tip,
            TTM_UPDATETIPTEXTW,
            0,
            &ti as *const _ as LPARAM,
        );
    }
}

fn search_tag_tooltip(st: &GuiState, item: &SearchTagItem) -> String {
    let sc = &st.cfg.shortcuts;
    match item.kind {
        SearchTagKind::Filter(fidx) => {
            let fname = st.i18n.filter_name(fidx);
            let fkeys = format!(
                "{} / {} / {} / {}",
                sc.toggle_app_filter, sc.toggle_folder_only, sc.toggle_media_filter, sc.toggle_work_filter
            );
            st.i18n
                .tf("search.tip.tag_filter", &[("name", fname), ("keys", &fkeys)])
        }
        SearchTagKind::MatchCase => st.i18n.tf(
            "search.tip.tag_toggle",
            &[("label", "Aa"), ("key", &sc.toggle_match_case)],
        ),
        SearchTagKind::WholeWord => st.i18n.tf(
            "search.tip.tag_toggle",
            &[("label", &item.label), ("key", &sc.toggle_whole_word)],
        ),
        SearchTagKind::MatchPath => st.i18n.tf(
            "search.tip.tag_toggle",
            &[("label", "Path"), ("key", &sc.toggle_match_path)],
        ),
        SearchTagKind::Regex => st.i18n.tf(
            "search.tip.tag_toggle",
            &[("label", "Regex"), ("key", &sc.toggle_regex)],
        ),
        SearchTagKind::Pinyin => st.i18n.tf(
            "search.tip.tag_toggle",
            &[("label", "Pinyin"), ("key", &sc.toggle_pinyin)],
        ),
        SearchTagKind::DateFilter => {
            if st.i18n.lang_code().starts_with("zh") {
                format!("日期筛选：{}（点击移除）", item.label)
            } else {
                format!("Date filter: {} (click to clear)", item.label)
            }
        }
        SearchTagKind::Overflow(hidden) => {
            let start = st.all_search_tags.len().saturating_sub(hidden);
            let hidden_names: Vec<&str> = st.all_search_tags[start..]
                .iter()
                .map(|t| t.label.as_str())
                .collect();
            st.i18n.tf(
                "search.tip.tag_overflow",
                &[
                    ("count", &hidden.to_string()),
                    ("items", &hidden_names.join(", ")),
                ],
            )
        }
    }
}

unsafe fn toggle_search_tag_kind(app: &Rc<GuiApp>, kind: SearchTagKind) {
    match kind {
        SearchTagKind::Filter(_) => {
            let mut st = app.state.borrow_mut();
            set_filter_index(&mut st, 0);
        }
        SearchTagKind::MatchCase => handle_command(app, CMD_SEARCH_CASE),
        SearchTagKind::WholeWord => {
            let mut st = app.state.borrow_mut();
            st.whole_mode = WholeMatchMode::Off;
            st.cfg.whole_mode = WholeMatchMode::Off;
            st.save_config();
            layout_children(&mut st);
            trigger_query(&mut st);
            update_status_bar(&mut st);
            sync_menu_checks(&st);
        }
        SearchTagKind::MatchPath => handle_command(app, CMD_SEARCH_PATH),
        SearchTagKind::Regex => handle_command(app, CMD_SEARCH_REGEX),
        SearchTagKind::Pinyin => handle_command(app, CMD_SEARCH_PINYIN),
        SearchTagKind::DateFilter => {
            let (hwnd_edit, cleaned) = {
                let st = app.state.borrow();
                let raw = get_edit_text(st.hwnd_edit);
                let cleaned = strip_date_filter_tokens(&raw, &st.active_opts);
                (st.hwnd_edit, cleaned)
            };
            {
                let _guard = SuppressEnChangeGuard::enter(&app.suppress_en_change);
                SetWindowTextW(hwnd_edit, wide(&cleaned).as_ptr());
                let end_pos = cleaned.encode_utf16().count() as isize;
                SendMessageW(hwnd_edit, EM_SETSEL, end_pos as usize, end_pos);
            }
            let mut st = app.state.borrow_mut();
            trigger_query(&mut st);
        }
        SearchTagKind::Overflow(_) => {}
    }
}

unsafe fn show_overflow_tags_menu(app: &Rc<GuiApp>, rc: RECT) {
    let (hwnd_tag_strip, hwnd_main, tags, reset_shortcut) = {
        let st = app.state.borrow();
        (
            st.hwnd_tag_strip,
            st.hwnd_main,
            st.all_search_tags.clone(),
            st.cfg.shortcuts.reset_search.clone(),
        )
    };
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    for (idx, it) in tags.iter().enumerate() {
        AppendMenuW(menu, MF_STRING | MF_CHECKED, 100 + idx, wide(&it.label).as_ptr());
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    AppendMenuW(
        menu,
        MF_STRING,
        200,
        wide(&format!("Reset ({})", reset_shortcut)).as_ptr(),
    );
    let mut pt = POINT { x: rc.left, y: rc.bottom + 2 };
    ClientToScreen(hwnd_tag_strip, &mut pt);
    SetForegroundWindow(hwnd_main);
    let cmd = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
        pt.x,
        pt.y,
        0,
        hwnd_main,
        null(),
    ) as usize;
    DestroyMenu(menu);
    if cmd == 200 {
        handle_command(app, CMD_SEARCH_RESET_ALL);
    } else if (100..100 + tags.len()).contains(&cmd) {
        if let Some(it) = tags.get(cmd - 100) {
            toggle_search_tag_kind(app, it.kind);
        }
    }
}

unsafe extern "system" fn hist_btn_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    _dw_ref_data: usize,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if msg == WM_NCDESTROY {
            RemoveWindowSubclass(hwnd, Some(hist_btn_subclass_proc), uid_subclass);
            return DefSubclassProc(hwnd, msg, wparam, lparam);
        }
        if let Some(app) = dialogs::clone_window_rc::<GuiApp>(GetParent(hwnd)) {
            let mut st = app.state.borrow_mut();
            match msg {
                WM_MOUSEMOVE => {
                    if !st.hist_btn_tracking {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if TrackMouseEvent(&mut tme) != 0 {
                            st.hist_btn_tracking = true;
                        }
                    }
                    if !st.hist_btn_hot {
                        st.hist_btn_hot = true;
                        InvalidateRect(hwnd, null(), 0);
                    }
                    let mut cr: RECT = std::mem::zeroed();
                    GetClientRect(hwnd, &mut cr);
                    let tip = st.i18n.t("search.tip.history").to_string();
                    let dpi = window_dpi(st.hwnd_main);
                    show_search_tip(&mut st, 1, &tip, hwnd, cr.left, cr.bottom + scale(4, dpi));
                }
                WM_MOUSELEAVE => {
                    st.hist_btn_tracking = false;
                    if st.hist_btn_hot {
                        st.hist_btn_hot = false;
                        InvalidateRect(hwnd, null(), 0);
                    }
                    if st.search_tip_key == 1 {
                        hide_search_tip(&mut st);
                    }
                }
                WM_LBUTTONDOWN => {
                    hide_search_tip(&mut st);
                }
                _ => {}
            }
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }))
    .unwrap_or(0)
}

unsafe extern "system" fn update_btn_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    _dw_ref_data: usize,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if msg == WM_NCDESTROY {
            RemoveWindowSubclass(hwnd, Some(update_btn_subclass_proc), uid_subclass);
            return DefSubclassProc(hwnd, msg, wparam, lparam);
        }
        if msg == WM_SETCURSOR && (lparam & 0xFFFF) as u32 == HTCLIENT {
            SetCursor(LoadCursorW(null_mut(), IDC_HAND));
            return 1;
        }
        if let Some(app) = dialogs::clone_window_rc::<GuiApp>(GetParent(hwnd)) {
            let mut st = app.state.borrow_mut();
            match msg {
                WM_MOUSEMOVE => {
                    if !st.update_btn_tracking {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if TrackMouseEvent(&mut tme) != 0 {
                            st.update_btn_tracking = true;
                        }
                    }
                    if !st.update_btn_hot {
                        st.update_btn_hot = true;
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
                WM_MOUSELEAVE => {
                    st.update_btn_tracking = false;
                    if st.update_btn_hot {
                        st.update_btn_hot = false;
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
                _ => {}
            }
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }))
    .unwrap_or(0)
}

unsafe extern "system" fn list_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    _dw_ref_data: usize,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if msg == WM_NCDESTROY {
            uia::disconnect_listview_uia_if_loaded(hwnd);
            RemoveWindowSubclass(hwnd, Some(list_subclass_proc), uid_subclass);
            return DefSubclassProc(hwnd, msg, wparam, lparam);
        }
        if msg == uia::WM_GETOBJECT {
            let obj_id = lparam as i32;
            if obj_id == uia::UIA_ROOT_OBJECT_ID {
                return uia::handle_listview_wm_getobject(hwnd, wparam, lparam);
            }
            if obj_id == uia::OBJID_CLIENT {
                return 0;
            }
        }
        if msg == WM_PAINT {
            if let Some(app) = dialogs::clone_window_rc::<GuiApp>(GetParent(hwnd)) {
                if app.suppress_list_client_paint.get() {
                    let mut ps: PAINTSTRUCT = std::mem::zeroed();
                    BeginPaint(hwnd, &mut ps);
                    EndPaint(hwnd, &ps);
                    return 0;
                }
                let _guard = ListPaintDepthGuard::enter(&app.list_paint_depth);
                return DefSubclassProc(hwnd, msg, wparam, lparam);
            }
        }
        if matches!(msg, WM_PRINT | WM_PRINTCLIENT) {
            if let Some(app) = dialogs::clone_window_rc::<GuiApp>(GetParent(hwnd)) {
                let _guard = ListPaintDepthGuard::enter(&app.list_paint_depth);
                return DefSubclassProc(hwnd, msg, wparam, lparam);
            }
        }
        if msg == WM_ERASEBKGND {
            if let Some(app) = dialogs::clone_window_rc::<GuiApp>(GetParent(hwnd)) {
                if app.suppress_list_client_paint.get() || app.list_paint_depth.get() == 0 {
                    return 1;
                }
            }
        }
        if msg == WM_SETFOCUS || msg == WM_KILLFOCUS {
            let r = DefSubclassProc(hwnd, msg, wparam, lparam);
            invalidate_visible_selected_rows(hwnd);
            return r;
        }
        if msg == WM_MOUSEWHEEL {
            let delta = ((wparam >> 16) & 0xFFFF) as i16;
            let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
            if !ctrl && delta != 0 {
                if let Some(app) = dialogs::clone_window_rc::<GuiApp>(GetParent(hwnd)) {
                    if let Ok(mut st) = app.state.try_borrow_mut() {
                        if trigger_scroll_triggered_refresh(
                            &mut st,
                            PendingScrollAfterRefresh::DeltaLines(wheel_delta_to_scroll_lines(delta)),
                        ) {
                            return 0;
                        }
                    }
                }
            }
        }
        if msg == WM_VSCROLL {
            let code = (wparam & 0xFFFF) as i32;
            let page = SendMessageW(hwnd, LVM_GETCOUNTPERPAGE, 0, 0).max(1) as i32;
            let intent = match code {
                SB_LINEUP => Some(PendingScrollAfterRefresh::DeltaLines(-1)),
                SB_LINEDOWN => Some(PendingScrollAfterRefresh::DeltaLines(1)),
                SB_PAGEUP => Some(PendingScrollAfterRefresh::DeltaLines(-page)),
                SB_PAGEDOWN => Some(PendingScrollAfterRefresh::DeltaLines(page)),
                SB_TOP => Some(PendingScrollAfterRefresh::AbsoluteTop(0)),
                SB_BOTTOM => Some(PendingScrollAfterRefresh::Bottom),
                SB_THUMBTRACK | SB_THUMBPOSITION => {
                    let mut si: SCROLLINFO = std::mem::zeroed();
                    si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
                    si.fMask = SIF_TRACKPOS;
                    if GetScrollInfo(hwnd, SB_VERT, &mut si) != 0 {
                        Some(PendingScrollAfterRefresh::AbsoluteTop(si.nTrackPos.max(0) as usize))
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(intent) = intent {
                if let Some(app) = dialogs::clone_window_rc::<GuiApp>(GetParent(hwnd)) {
                    if let Ok(mut st) = app.state.try_borrow_mut() {
                        if trigger_scroll_triggered_refresh(&mut st, intent) {
                            return 0;
                        }
                    }
                }
            }
        }
        if msg == WM_KEYDOWN {
            let vk = wparam as u16;
            let intent = match vk {
                VK_HOME => Some(PendingScrollAfterRefresh::AbsoluteTop(0)),
                VK_END => Some(PendingScrollAfterRefresh::Bottom),
                VK_PRIOR => {
                    let page = SendMessageW(hwnd, LVM_GETCOUNTPERPAGE, 0, 0).max(1) as i32;
                    Some(PendingScrollAfterRefresh::DeltaLines(-page))
                }
                VK_NEXT => {
                    let page = SendMessageW(hwnd, LVM_GETCOUNTPERPAGE, 0, 0).max(1) as i32;
                    Some(PendingScrollAfterRefresh::DeltaLines(page))
                }
                VK_UP => {
                    let top = SendMessageW(hwnd, LVM_GETTOPINDEX, 0, 0).max(0) as usize;
                    let focused = focused_list_row(hwnd);
                    if top == 0 && focused.is_none_or(|f| f == 0) {
                        Some(PendingScrollAfterRefresh::DeltaLines(-1))
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(intent) = intent {
                if let Some(app) = dialogs::clone_window_rc::<GuiApp>(GetParent(hwnd)) {
                    if let Ok(mut st) = app.state.try_borrow_mut() {
                        if trigger_scroll_triggered_refresh(&mut st, intent) {
                            return 0;
                        }
                    }
                }
            }
        }
        if msg == WM_NOTIFY {
            if let Some(app) = dialogs::clone_window_rc::<GuiApp>(GetParent(hwnd)) {
                let chrome = app.chrome.get();
                let hdr = &*(lparam as *const NMHDR);
                if hdr.hwndFrom == chrome.hwnd_header && !chrome.hwnd_header.is_null() {
                    if hdr.code == NM_RCLICK {
                        let mut pt = POINT { x: 0, y: 0 };
                        GetCursorPos(&mut pt);
                        PostMessageW(chrome.hwnd_main, WM_HEADER_RCLICK, pt.x as WPARAM, pt.y as LPARAM);
                        return 1;
                    }
                    if hdr.code == HDN_ENDTRACKW || hdr.code == HDN_ENDDRAG {
                        schedule_deferred_repaint(
                            chrome.hwnd_main,
                            &app.pending_defer_flags,
                            DEFER_CAPTURE_COLS | DEFER_FIT_PATH,
                        );
                    }
                }
                if hdr.hwndFrom == chrome.hwnd_header && !chrome.hwnd_header.is_null() && hdr.code == NM_CUSTOMDRAW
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
                                if is_hot { chrome.brush_hdr_hot_bg } else { chrome.brush_hdr_bg },
                            );
                            // Crisp right & bottom 1px divider
                            let border_r = RECT {
                                left: (rc.right - 1).max(rc.left),
                                top: rc.top + 3,
                                right: rc.right,
                                bottom: (rc.bottom - 3).max(rc.top + 3),
                            };
                            FillRect(hdc, &border_r, chrome.brush_hdr_border);
                            let border_b = RECT {
                                left: rc.left,
                                top: (rc.bottom - 1).max(rc.top),
                                right: rc.right,
                                bottom: rc.bottom,
                            };
                            FillRect(hdc, &border_b, chrome.brush_hdr_border);

                            let mut text_buf = [0u16; 128];
                            let mut item: HDITEMW = std::mem::zeroed();
                            item.mask = HDI_TEXT | HDI_FORMAT;
                            item.pszText = text_buf.as_mut_ptr();
                            item.cchTextMax = text_buf.len() as i32;
                            SendMessageW(
                                chrome.hwnd_header,
                                HDM_GETITEMW,
                                cd.dwItemSpec,
                                &mut item as *mut _ as LPARAM,
                            );
                            let text_len = text_buf
                                .iter()
                                .position(|&c| c == 0)
                                .unwrap_or(text_buf.len());

                            SelectObject(hdc, chrome.font);
                            SetBkMode(hdc, TRANSPARENT as i32);
                            SetTextColor(hdc, chrome.pal.header_fg);

                            let pad_x = scale(6, window_dpi(chrome.hwnd_main));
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
                            if saved != 0 {
                                RestoreDC(hdc, saved);
                            }
                            return CDRF_SKIPDEFAULT as LRESULT;
                        }
                        _ => return CDRF_DODEFAULT as LRESULT,
                    }
                }
            }
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }))
    .unwrap_or(0)
}

unsafe extern "system" fn thumb_grid_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let parent = GetParent(hwnd);
        let Some(app) = dialogs::clone_window_rc::<GuiApp>(parent) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        match msg {
            WM_ERASEBKGND => 1,
            WM_SETFOCUS | WM_KILLFOCUS => {
                InvalidateRect(hwnd, null(), 0);
                0
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut cr: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut cr);
                let cw = cr.right - cr.left;
                let ch = cr.bottom - cr.top;
                let has_focus = GetFocus() == hwnd;
                if let Ok(mut st) = app.state.try_borrow_mut() {
                    let st = &mut *st;
                    let dpi = window_dpi(st.hwnd_main);
                    let dark = st.dark;
                    let pal = st.pal;
                    let font = st.font;
                    let filter_idx = st.filter_idx;
                    let app_hits = &st.app_hits;
                    let snap = &mut st.snap;
                    let cut_paths = &st.cut_paths;
                    st.thumb_grid.paint(
                        hwnd,
                        hdc,
                        cw,
                        ch,
                        dpi,
                        dark,
                        &pal,
                        font,
                        has_focus,
                        |idx| {
                            if filter_idx == FILTER_APP_IDX {
                                let h = app_hits.get(idx)?;
                                let fp = h.entry.launch_full_path();
                                Some(thumb_grid::ThumbItemView {
                                    name: h.entry.display_name.clone(),
                                    is_cut: !cut_paths.is_empty()
                                        && cut_paths.contains(&fp.to_lowercase()),
                                    full_path: fp,
                                    is_dir: false,
                                })
                            } else {
                                let h = snap.get_row(idx)?;
                                let fp = if h.path.is_empty() {
                                    h.name.clone()
                                } else if h.path.ends_with('\\') {
                                    format!("{}{}", h.path, h.name)
                                } else {
                                    format!("{}\\{}", h.path, h.name)
                                };
                                Some(thumb_grid::ThumbItemView {
                                    name: h.name.clone(),
                                    is_cut: !cut_paths.is_empty()
                                        && cut_paths.contains(&fp.to_lowercase()),
                                    full_path: fp,
                                    is_dir: h.is_dir,
                                })
                            }
                        },
                    );
                } else {
                    schedule_paint_retry(parent, &app, DEFER_REDRAW_MAIN);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_LBUTTONDOWN => {
                SetFocus(hwnd);
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                let shift = GetKeyState(VK_SHIFT as i32) < 0;
                let mut cr: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut cr);
                let act = if let Ok(mut st) = app.state.try_borrow_mut() {
                    let dpi = window_dpi(st.hwnd_main);
                    let r = st.thumb_grid.on_lbutton_down(
                        x,
                        y,
                        ctrl,
                        shift,
                        cr.right - cr.left,
                        dpi,
                    );
                    InvalidateRect(hwnd, null(), 0);
                    r
                } else {
                    None
                };
                if let Some(a) = act {
                    PostMessageW(parent, thumb_grid::WM_THUMB_ACTION, a, 0);
                }
                0
            }
            WM_MOUSEMOVE => {
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                let ldown = (wparam & 0x0001) != 0;
                let act = if let Ok(mut st) = app.state.try_borrow_mut() {
                    st.thumb_grid.on_mouse_move(x, y, ldown)
                } else {
                    None
                };
                if let Some(a) = act {
                    PostMessageW(parent, thumb_grid::WM_THUMB_ACTION, a, 0);
                }
                0
            }
            WM_LBUTTONUP => {
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                let shift = GetKeyState(VK_SHIFT as i32) < 0;
                let mut cr: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut cr);
                let act = if let Ok(mut st) = app.state.try_borrow_mut() {
                    let dpi = window_dpi(st.hwnd_main);
                    let single = st.cfg.single_click_open;
                    let r = st.thumb_grid.on_lbutton_up(
                        x,
                        y,
                        ctrl,
                        shift,
                        single,
                        cr.right - cr.left,
                        dpi,
                    );
                    InvalidateRect(hwnd, null(), 0);
                    r
                } else {
                    None
                };
                if let Some(a) = act {
                    PostMessageW(parent, thumb_grid::WM_THUMB_ACTION, a, 0);
                }
                0
            }
            WM_LBUTTONDBLCLK => {
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                let mut cr: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut cr);
                let act = if let Ok(mut st) = app.state.try_borrow_mut() {
                    let dpi = window_dpi(st.hwnd_main);
                    let r = st.thumb_grid.on_dblclk(x, y, cr.right - cr.left, dpi);
                    InvalidateRect(hwnd, null(), 0);
                    r
                } else {
                    None
                };
                if let Some(a) = act {
                    PostMessageW(parent, thumb_grid::WM_THUMB_ACTION, a, 0);
                }
                0
            }
            WM_RBUTTONDOWN => {
                SetFocus(hwnd);
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                let mut cr: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut cr);
                let act = if let Ok(mut st) = app.state.try_borrow_mut() {
                    let dpi = window_dpi(st.hwnd_main);
                    let r = st.thumb_grid.on_rbutton_down(x, y, cr.right - cr.left, dpi);
                    InvalidateRect(hwnd, null(), 0);
                    r
                } else {
                    None
                };
                if let Some(a) = act {
                    PostMessageW(parent, thumb_grid::WM_THUMB_ACTION, a, 0);
                }
                0
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam >> 16) & 0xFFFF) as i16;
                let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                let mut cr: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut cr);
                let act = if let Ok(mut st) = app.state.try_borrow_mut() {
                    let dpi = window_dpi(st.hwnd_main);
                    let r = st.thumb_grid.on_wheel(
                        hwnd,
                        delta,
                        ctrl,
                        cr.right - cr.left,
                        cr.bottom - cr.top,
                        dpi,
                    );
                    InvalidateRect(hwnd, null(), 0);
                    if !ctrl && delta != 0 && st.sync_refresh_deferred {
                        st.sync_refresh_deferred = false;
                        st.frozen_above_delta = 0;
                        st.frozen_total_delta = 0;
                        trigger_live_refresh_forced(&mut st);
                    }
                    r
                } else {
                    None
                };
                if let Some(a) = act {
                    PostMessageW(parent, thumb_grid::WM_THUMB_ACTION, a, 0);
                }
                0
            }
            WM_VSCROLL => {
                let mut cr: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut cr);
                if let Ok(mut st) = app.state.try_borrow_mut() {
                    let dpi = window_dpi(st.hwnd_main);
                    st.thumb_grid.on_vscroll(
                        hwnd,
                        wparam,
                        cr.right - cr.left,
                        cr.bottom - cr.top,
                        dpi,
                    );
                    InvalidateRect(hwnd, null(), 0);
                    if st.sync_refresh_deferred {
                        st.sync_refresh_deferred = false;
                        st.frozen_above_delta = 0;
                        st.frozen_total_delta = 0;
                        trigger_live_refresh_forced(&mut st);
                    }
                }
                0
            }
            WM_KEYDOWN => {
                let vk = wparam as u16;
                let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                let shift = GetKeyState(VK_SHIFT as i32) < 0;
                let mut cr: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut cr);
                let act = if let Ok(mut st) = app.state.try_borrow_mut() {
                    let dpi = window_dpi(st.hwnd_main);
                    let r = st.thumb_grid.on_keydown(
                        hwnd,
                        vk,
                        ctrl,
                        shift,
                        cr.right - cr.left,
                        cr.bottom - cr.top,
                        dpi,
                    );
                    InvalidateRect(hwnd, null(), 0);
                    if matches!(vk, VK_HOME | VK_END | VK_PRIOR | VK_NEXT | VK_UP | VK_DOWN)
                        && st.sync_refresh_deferred
                    {
                        st.sync_refresh_deferred = false;
                        st.frozen_above_delta = 0;
                        st.frozen_total_delta = 0;
                        trigger_live_refresh_forced(&mut st);
                    }
                    r
                } else {
                    None
                };
                if let Some(a) = act {
                    PostMessageW(parent, thumb_grid::WM_THUMB_ACTION, a, 0);
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }))
    .unwrap_or(0)
}

unsafe fn tag_hit_at(st: &GuiState, x: i32, y: i32) -> Option<usize> {
    st.search_tag_rects.iter().enumerate().find_map(|(idx, rc)| {
        if x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom {
            Some(idx)
        } else {
            None
        }
    })
}

unsafe extern "system" fn tag_strip_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(app) = dialogs::clone_window_rc::<GuiApp>(GetParent(hwnd)) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };

        match msg {
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut cr: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut cr);
                if let Ok(st) = app.state.try_borrow() {
                    paint_search_tag_strip(
                        hdc,
                        cr.right - cr.left,
                        cr.bottom - cr.top,
                        &st.search_tags,
                        &st.search_tag_rects,
                        st.tag_hot_idx,
                        st.dark,
                        window_dpi(st.hwnd_main),
                        st.font,
                        st.pal.win_bg,
                    );
                    if !app.in_deferred_repaint.get() {
                        app.paint_retry_count.set(0);
                    }
                } else {
                    schedule_paint_retry(GetParent(hwnd), &app, DEFER_REDRAW_MAIN);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_MOUSEMOVE => {
                let mut st = app.state.borrow_mut();
                if !st.tag_tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    if TrackMouseEvent(&mut tme) != 0 {
                        st.tag_tracking = true;
                    }
                }
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                let hot = tag_hit_at(&st, x, y);
                if st.tag_hot_idx != hot {
                    st.tag_hot_idx = hot;
                    InvalidateRect(hwnd, null(), 0);
                }
                if let Some(idx) = hot {
                    if let (Some(item), Some(rc)) =
                        (st.search_tags.get(idx).cloned(), st.search_tag_rects.get(idx).copied())
                    {
                        let tip = search_tag_tooltip(&st, &item);
                        let dpi = window_dpi(st.hwnd_main);
                        show_search_tip(&mut st, 100 + idx, &tip, hwnd, rc.left, rc.bottom + scale(4, dpi));
                    }
                } else if st.search_tip_key >= 100 {
                    hide_search_tip(&mut st);
                }
                0
            }
            WM_MOUSELEAVE => {
                let mut st = app.state.borrow_mut();
                st.tag_tracking = false;
                if st.tag_hot_idx.take().is_some() {
                    InvalidateRect(hwnd, null(), 0);
                }
                if st.search_tip_key >= 100 {
                    hide_search_tip(&mut st);
                }
                0
            }
            WM_LBUTTONDOWN => {
                let mut st = app.state.borrow_mut();
                hide_search_tip(&mut st);
                0
            }
            WM_SETCURSOR => {
                if (lparam & 0xFFFF) as u32 == HTCLIENT {
                    let mut pt = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut pt);
                    ScreenToClient(hwnd, &mut pt);
                    let cur = if app
                        .state
                        .try_borrow()
                        .ok()
                        .and_then(|st| tag_hit_at(&st, pt.x, pt.y))
                        .is_some()
                    {
                        IDC_HAND
                    } else {
                        IDC_ARROW
                    };
                    SetCursor(LoadCursorW(null_mut(), cur));
                    return 1;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_LBUTTONUP => {
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                let hit = {
                    let mut st = app.state.borrow_mut();
                    tag_hit_at(&st, x, y).and_then(|idx| {
                        let item = st.search_tags.get(idx).cloned()?;
                        let rc = st.search_tag_rects.get(idx).copied()?;
                        hide_search_tip(&mut st);
                        Some((item, rc, st.hwnd_edit))
                    })
                };
                if let Some((item, rc, hwnd_edit)) = hit {
                    if matches!(item.kind, SearchTagKind::Overflow(_)) {
                        show_overflow_tags_menu(&app, rc);
                    } else {
                        toggle_search_tag_kind(&app, item.kind);
                    }
                    SetFocus(hwnd_edit);
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }))
    .unwrap_or(0)
}

unsafe fn status_part_at(hwnd: HWND, st: &GuiState, x: i32, y: i32) -> (Option<usize>, bool) {
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    if x < 0 || y < 0 || x >= cr.right || y >= cr.bottom {
        return (None, false);
    }
    let dpi = window_dpi(st.hwnd_main);
    if IsZoomed(st.hwnd_main) == 0 && x >= cr.right - status_grip_width(dpi) {
        return (None, true);
    }
    let rects = status_part_rects(cr.right, cr.bottom, dpi);
    for (idx, rc) in rects.iter().enumerate() {
        if x >= rc.left && x < rc.right {
            return (Some(idx), false);
        }
    }
    (None, false)
}

unsafe extern "system" fn status_bar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(app) = dialogs::clone_window_rc::<GuiApp>(GetParent(hwnd)) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };

        match msg {
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut cr: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut cr);
                if let Ok(st) = app.state.try_borrow() {
                    let dpi = window_dpi(st.hwnd_main);
                    let ctx = StatusDrawContext {
                        dark: st.dark,
                        style: st.cfg.status_bar_style,
                        dpi,
                        font: st.font,
                        font_bold: st.font_bold,
                        font_micro_bold: st.font_micro_bold,
                        font_pinyin: st.font_pinyin,
                        app_icon: st.status_icon,
                        left_text: &st.status_left_text,
                        sync_phase: st.status_sync_phase,
                        sync_label: &st.status_sync_label,
                        ram_text: &st.status_ram_text,
                        match_case: st.match_case,
                        whole_mode: st.whole_mode,
                        match_path: st.match_path,
                        regex: st.regex,
                        pinyin: st.pinyin,
                        filter_idx: st.filter_idx,
                        filter_name: st.i18n.filter_name(st.filter_idx),
                        mode: st.mode,
                        hot_part: st.status_hot_part,
                        show_grip: IsZoomed(st.hwnd_main) == 0,
                    };
                    paint_status_bar(hdc, cr.right - cr.left, cr.bottom - cr.top, &ctx);
                    if !app.in_deferred_repaint.get() {
                        app.paint_retry_count.set(0);
                    }
                } else {
                    schedule_paint_retry(GetParent(hwnd), &app, DEFER_REDRAW_MAIN);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_MOUSEMOVE => {
                let mut st = app.state.borrow_mut();
                if !st.status_tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    if TrackMouseEvent(&mut tme) != 0 {
                        st.status_tracking_mouse = true;
                    }
                }
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                let (part_opt, _) = status_part_at(hwnd, &st, x, y);
                let new_hot = part_opt.filter(|&p| p >= 1);
                if st.status_hot_part != new_hot {
                    st.status_hot_part = new_hot;
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_MOUSELEAVE => {
                let mut st = app.state.borrow_mut();
                st.status_tracking_mouse = false;
                if st.status_hot_part.take().is_some() {
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_SETCURSOR => {
                if (lparam & 0xFFFF) as u32 == HTCLIENT {
                    let mut pt = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut pt);
                    ScreenToClient(hwnd, &mut pt);
                    let (part_opt, in_grip) = app
                        .state
                        .try_borrow()
                        .map(|st| status_part_at(hwnd, &st, pt.x, pt.y))
                        .unwrap_or((None, false));
                    let cursor_id = if in_grip {
                        IDC_SIZENWSE
                    } else if part_opt.is_some_and(|p| p >= 1) {
                        IDC_HAND
                    } else {
                        IDC_ARROW
                    };
                    SetCursor(LoadCursorW(null_mut(), cursor_id));
                    return 1;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_LBUTTONDOWN => {
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                let grip_target = {
                    let st = app.state.borrow();
                    let (_, in_grip) = status_part_at(hwnd, &st, x, y);
                    in_grip.then_some(st.hwnd_main)
                };
                if let Some(hwnd_main) = grip_target {
                    ReleaseCapture();
                    SendMessageW(hwnd_main, WM_NCLBUTTONDOWN, HTBOTTOMRIGHT as WPARAM, 0);
                }
                0
            }
            WM_LBUTTONUP => {
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                let hit = {
                    let st = app.state.borrow();
                    if let (Some(part), false) = status_part_at(hwnd, &st, x, y) {
                        Some((part, st.filter_idx, st.mode))
                    } else {
                        None
                    }
                };
                if let Some((part, filter_idx, mode)) = hit {
                    match part {
                        1 => handle_command(&app, CMD_SEARCH_CASE),
                        2 => handle_command(&app, CMD_SEARCH_WHOLE_CYCLE),
                        3 => handle_command(&app, CMD_SEARCH_PATH),
                        4 => handle_command(&app, CMD_SEARCH_REGEX),
                        5 => handle_command(&app, CMD_SEARCH_PINYIN),
                        6 => {
                            let next = next_status_bar_filter(filter_idx);
                            let mut st = app.state.borrow_mut();
                            set_filter_index(&mut st, next);
                        }
                        7 => {
                            let next_cmd = if mode == StorageMode::SsdMmap {
                                CMD_INDEX_MODE_MEM
                            } else {
                                CMD_INDEX_MODE_MMAP
                            };
                            handle_command(&app, next_cmd);
                        }
                        8 => handle_command(&app, CMD_INDEX_PAUSE_SYNC),
                        9 => handle_command(&app, CMD_INDEX_INFO),
                        _ => {}
                    }
                }
                0
            }
            WM_RBUTTONUP => {
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                let show = {
                    let st = app.state.borrow();
                    matches!(status_part_at(hwnd, &st, x, y), (Some(6), false))
                };
                if show {
                    show_status_filter_menu(&app);
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }))
    .unwrap_or(0)
}

unsafe extern "system" fn splitter_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(app) = dialogs::clone_window_rc::<GuiApp>(GetParent(hwnd)) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        match msg {
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                if let Ok(st) = app.state.try_borrow() {
                    let dpi = window_dpi(st.hwnd_main);
                    paint_preview_edge_bar(
                        hdc,
                        rc.right - rc.left,
                        rc.bottom - rc.top,
                        st.dark,
                        dpi,
                        st.cfg.preview_side,
                        st.cfg.show_preview_panel,
                        st.splitter_hot || st.splitter_dragging,
                    );
                    if !app.in_deferred_repaint.get() {
                        app.paint_retry_count.set(0);
                    }
                } else {
                    schedule_paint_retry(GetParent(hwnd), &app, DEFER_REDRAW_MAIN);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_SETCURSOR => {
                if (lparam & 0xFFFF) as u32 == HTCLIENT {
                    let cursor_id = app
                        .state
                        .try_borrow()
                        .map(|st| {
                            if !st.cfg.show_preview_panel {
                                IDC_HAND
                            } else if st.cfg.preview_side == PreviewDock::Bottom {
                                IDC_SIZENS
                            } else {
                                IDC_SIZEWE
                            }
                        })
                        .unwrap_or(IDC_ARROW);
                    SetCursor(LoadCursorW(null_mut(), cursor_id));
                    return 1;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_LBUTTONDOWN => {
                enum SplitterDownAction {
                    Expand,
                    StartDrag,
                }
                let action = {
                    let mut st = app.state.borrow_mut();
                    dismiss_splitter_tip(st.hwnd_splitter_tip);
                    if !st.cfg.show_preview_panel {
                        SplitterDownAction::Expand
                    } else {
                        let mut pt = POINT { x: 0, y: 0 };
                        GetCursorPos(&mut pt);
                        st.splitter_dragging = true;
                        st.splitter_moved = false;
                        st.splitter_drag_start_x = pt.x;
                        st.splitter_drag_start_y = pt.y;
                        st.splitter_drag_start_w = st.cfg.preview_panel_width;
                        st.splitter_drag_start_h = st.cfg.preview_panel_height;
                        SplitterDownAction::StartDrag
                    }
                };
                match action {
                    SplitterDownAction::Expand => set_preview_panel_visible(&app, true),
                    SplitterDownAction::StartDrag => {
                        SetCapture(hwnd);
                    }
                }
                0
            }
            WM_MOUSEMOVE => {
                let mut resized_hwnd_main: HWND = null_mut();
                {
                    let mut st = app.state.borrow_mut();
                    if !st.splitter_tracking_mouse {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if TrackMouseEvent(&mut tme) != 0 {
                            st.splitter_tracking_mouse = true;
                        }
                    }
                    if !st.splitter_hot {
                        st.splitter_hot = true;
                        InvalidateRect(hwnd, null(), 0);
                    }
                    if st.splitter_dragging && st.cfg.show_preview_panel {
                        let mut pt = POINT { x: 0, y: 0 };
                        GetCursorPos(&mut pt);
                        let dx = pt.x - st.splitter_drag_start_x;
                        let dy = pt.y - st.splitter_drag_start_y;
                        if dx.abs().max(dy.abs()) > 3 {
                            st.splitter_moved = true;
                        }
                        if st.splitter_moved {
                            let dpi = window_dpi(st.hwnd_main).max(96) as i32;
                            match st.cfg.preview_side {
                                PreviewDock::Left => {
                                    let delta_logical = (dx * 96) / dpi;
                                    let new_w =
                                        (st.splitter_drag_start_w + delta_logical).clamp(200, 1200);
                                    if new_w != st.cfg.preview_panel_width {
                                        st.cfg.preview_panel_width = new_w;
                                        layout_children(&mut st);
                                        resized_hwnd_main = st.hwnd_main;
                                    }
                                }
                                PreviewDock::Right => {
                                    let delta_logical = (dx * 96) / dpi;
                                    let new_w =
                                        (st.splitter_drag_start_w - delta_logical).clamp(200, 1200);
                                    if new_w != st.cfg.preview_panel_width {
                                        st.cfg.preview_panel_width = new_w;
                                        layout_children(&mut st);
                                        resized_hwnd_main = st.hwnd_main;
                                    }
                                }
                                PreviewDock::Bottom => {
                                    let delta_logical = (dy * 96) / dpi;
                                    let new_h =
                                        (st.splitter_drag_start_h - delta_logical).clamp(140, 800);
                                    if new_h != st.cfg.preview_panel_height {
                                        st.cfg.preview_panel_height = new_h;
                                        layout_children(&mut st);
                                        resized_hwnd_main = st.hwnd_main;
                                    }
                                }
                            }
                        }
                    }
                }
                if !resized_hwnd_main.is_null() {
                    apply_auto_fit_path_column(&app);
                    RedrawWindow(
                        resized_hwnd_main,
                        null(),
                        null_mut(),
                        RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                    );
                }
                0
            }
            WM_MOUSELEAVE => {
                let mut st = app.state.borrow_mut();
                st.splitter_tracking_mouse = false;
                if st.splitter_hot {
                    st.splitter_hot = false;
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_LBUTTONUP => {
                let was_dragging = {
                    let mut st = app.state.borrow_mut();
                    dismiss_splitter_tip(st.hwnd_splitter_tip);
                    if st.splitter_dragging {
                        let moved = st.splitter_moved;
                        st.splitter_dragging = false;
                        st.splitter_moved = false;
                        Some(moved)
                    } else {
                        None
                    }
                };
                if let Some(moved) = was_dragging {
                    ReleaseCapture();
                    if !moved {
                        set_preview_panel_visible(&app, false);
                    } else {
                        let hwnd_main = {
                            let st = app.state.borrow_mut();
                            st.save_config();
                            st.hwnd_main
                        };
                        apply_auto_fit_path_column(&app);
                        RedrawWindow(
                            hwnd_main,
                            null(),
                            null_mut(),
                            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                        );
                    }
                }
                0
            }
            WM_LBUTTONDBLCLK => {
                let hwnd_main_opt = {
                    let mut st = app.state.borrow_mut();
                    dismiss_splitter_tip(st.hwnd_splitter_tip);
                    if st.cfg.show_preview_panel {
                        match st.cfg.preview_side {
                            PreviewDock::Left | PreviewDock::Right => st.cfg.preview_panel_width = 380,
                            PreviewDock::Bottom => st.cfg.preview_panel_height = 260,
                        }
                        st.save_config();
                        layout_children(&mut st);
                        Some(st.hwnd_main)
                    } else {
                        None
                    }
                };
                if let Some(hwnd_main) = hwnd_main_opt {
                    apply_auto_fit_path_column(&app);
                    RedrawWindow(
                        hwnd_main,
                        null(),
                        null_mut(),
                        RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                    );
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }))
    .unwrap_or(0)
}

fn clamp_window_rect_to_visible_monitor(x: i32, y: i32, w: i32, h: i32) -> (i32, i32, i32, i32) {
    unsafe {
        let probe = RECT {
            left: x,
            top: y,
            right: x + w.max(640),
            bottom: y + h.max(400),
        };
        let mon = MonitorFromRect(&probe, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(mon, &mut mi) == 0 {
            return (x.max(0), y.max(0), w.clamp(640, 3840), h.clamp(400, 2160));
        }
        let work = mi.rcWork;
        let work_w = (work.right - work.left).max(640);
        let work_h = (work.bottom - work.top).max(400);
        let cw = w.clamp(640, work_w);
        let ch = h.clamp(400, work_h);
        let cx = x.clamp(work.left, (work.right - cw).max(work.left));
        let cy = y.clamp(work.top, (work.bottom - ch).max(work.top));
        (cx, cy, cw, ch)
    }
}

unsafe fn capture_window_geometry(st: &mut GuiState, save_now: bool) {
    if st.smoke_test || st.hwnd_main.is_null() || IsIconic(st.hwnd_main) != 0 {
        return;
    }
    let mut changed = false;
    if st.cfg.last_sort != st.sort || st.cfg.last_sort_ascending != st.ascending {
        st.cfg.last_sort = st.sort;
        st.cfg.last_sort_ascending = st.ascending;
        changed = true;
    }
    let zoomed = IsZoomed(st.hwnd_main) != 0;
    if st.cfg.window_maximized != zoomed {
        changed = true;
    }
    st.cfg.window_maximized = zoomed;

    if !zoomed {
        let mut rc: RECT = std::mem::zeroed();
        if GetWindowRect(st.hwnd_main, &mut rc) != 0 {
            let nx = Some(rc.left);
            let ny = Some(rc.top);
            let nw = (rc.right - rc.left).clamp(640, 3840);
            let nh = (rc.bottom - rc.top).clamp(400, 2160);
            if st.cfg.window_x != nx
                || st.cfg.window_y != ny
                || st.cfg.window_width != nw
                || st.cfg.window_height != nh
            {
                st.cfg.window_x = nx;
                st.cfg.window_y = ny;
                st.cfg.window_width = nw;
                st.cfg.window_height = nh;
                changed = true;
            }
        }
    }
    if changed && save_now {
        st.save_config();
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wnd_proc_inner(hwnd, msg, wparam, lparam)
    }))
    .unwrap_or(0)
}

unsafe fn wnd_proc_inner(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(res) = forward_menu_message(msg, wparam, lparam) {
        return res;
    }

    if msg == WM_CREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        let raw_app = cs.lpCreateParams as *const GuiApp;
        if raw_app.is_null() {
            return -1;
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_app as isize);
        let Some(app) = dialogs::clone_window_rc::<GuiApp>(hwnd) else {
            return -1;
        };
        let (hwnd_edit, ime_default_off) = {
            let mut st = app.state.borrow_mut();
            st.hwnd_main = hwnd;
            ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, null_mut());

            let dpi = window_dpi(hwnd);
            st.font = create_ui_font_family_sized(dpi, st.cfg.ui_font_size, &st.cfg.ui_font_family);
            st.font_bold = create_ui_font_family_bold_sized(dpi, st.cfg.ui_font_size, &st.cfg.ui_font_family);
            st.font_micro_bold = create_micro_font_bold(dpi);
            st.font_pinyin = create_pinyin_font(dpi);
            st.brush_win_bg = CreateSolidBrush(st.pal.win_bg);
            st.brush_edit_bg = CreateSolidBrush(st.pal.edit_bg);
            st.brush_sel_bg = CreateSolidBrush(st.pal.sel_bg);
            st.brush_sel_unfocused_bg = CreateSolidBrush(st.pal.sel_unfocused_bg);
            st.brush_list_bg = CreateSolidBrush(st.pal.list_bg);
            st.brush_list_alt_bg = CreateSolidBrush(st.pal.list_alt_bg);
            st.brush_hl_bg = CreateSolidBrush(st.pal.hl_bg);
            st.brush_hdr_bg = CreateSolidBrush(st.pal.header_bg);
            st.brush_hdr_hot_bg = CreateSolidBrush(st.pal.header_hot_bg);
            st.brush_hdr_border = CreateSolidBrush(st.pal.header_border);
            apply_window_dark_mode(hwnd, st.dark);
            let hinst = cs.hInstance;

            let sync_paused = st
                .live_sync
                .as_ref()
                .is_some_and(|l| l.is_paused())
                || !st.cfg.auto_refresh;
            let badge_tag = st.available_update.as_ref().map(|u| u.tag_name.as_str());
            st.hmenu_main = build_main_menu(&st.cfg, sync_paused, &st.i18n, badge_tag);
            st.hwnd_menubar = CreateWindowExW(
                0,
                wide("LighthingMenuBar").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_CLIPSIBLINGS | if st.cfg.show_menu_bar { WS_VISIBLE } else { 0 },
                0,
                0,
                100,
                23,
                hwnd,
                ID_MENUBAR as _,
                hinst,
                null(),
            );
            sync_menubar_items_from_hmenu(&mut st);

            st.hwnd_edit = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("EDIT").as_ptr(),
                wide(&st.initial_query).as_ptr(),
                WS_CHILD | WS_CLIPSIBLINGS | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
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
            SetWindowSubclass(st.hwnd_edit, Some(edit_subclass_proc), SUBCLASS_MAIN_EDIT, 0);

            st.hwnd_tag_strip = CreateWindowExW(
                0,
                wide("LighthingTagStrip").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_CLIPSIBLINGS,
                0,
                0,
                0,
                26,
                hwnd,
                ID_SEARCH_TAGS as _,
                hinst,
                null(),
            );

            st.hwnd_hist_btn = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_CLIPSIBLINGS | WS_VISIBLE | BS_OWNERDRAW,
                0,
                0,
                22,
                26,
                hwnd,
                ID_SEARCH_HIST as _,
                hinst,
                null(),
            );
            if !st.hwnd_hist_btn.is_null() {
                SetWindowSubclass(
                    st.hwnd_hist_btn,
                    Some(hist_btn_subclass_proc),
                    SUBCLASS_MAIN_HIST_BTN,
                    0,
                );
            }

            st.hwnd_update_btn = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_CLIPSIBLINGS | BS_OWNERDRAW,
                0,
                0,
                72,
                26,
                hwnd,
                ID_UPDATE_BTN as _,
                hinst,
                null(),
            );
            if !st.hwnd_update_btn.is_null() {
                SetWindowSubclass(
                    st.hwnd_update_btn,
                    Some(update_btn_subclass_proc),
                    SUBCLASS_MAIN_UPD_BTN,
                    0,
                );
            }

            st.hwnd_chip = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_CLIPSIBLINGS | BS_OWNERDRAW,
                0,
                0,
                80,
                23,
                hwnd,
                ID_FILTER_CHIP as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_chip, WM_SETFONT, st.font as WPARAM, 1);

            st.hwnd_filter = CreateWindowExW(
                0,
                wide("COMBOBOX").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD
                    | WS_CLIPSIBLINGS
                    | WS_VISIBLE
                    | WS_TABSTOP
                    | CBS_DROPDOWNLIST as u32
                    | CBS_OWNERDRAWFIXED
                    | CBS_HASSTRINGS,
                0,
                0,
                134,
                260,
                hwnd,
                ID_FILTER as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_filter, WM_SETFONT, st.font as WPARAM, 1);
            SendMessageW(
                st.hwnd_filter,
                CB_SETITEMHEIGHT,
                usize::MAX,
                scale(15, dpi) as LPARAM,
            );
            apply_combobox_theme(st.hwnd_filter, st.dark);
            for i in 0..FILTERS.len() {
                SendMessageW(
                    st.hwnd_filter,
                    CB_ADDSTRING,
                    0,
                    wide(st.i18n.filter_name(i)).as_ptr() as LPARAM,
                );
            }
            SendMessageW(st.hwnd_filter, CB_SETCURSEL, st.filter_idx, 0);

            st.hwnd_list = CreateWindowExW(
                0,
                WC_LISTVIEWW,
                wide("").as_ptr(),
                WS_CHILD
                    | WS_CLIPCHILDREN
                    | WS_CLIPSIBLINGS
                    | WS_VISIBLE
                    | WS_BORDER
                    | WS_VSCROLL
                    | LVS_REPORT
                    | LVS_OWNERDATA
                    | LVS_SHAREIMAGELISTS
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
            let mut lv_ex = LVS_EX_DOUBLEBUFFER | LVS_EX_LABELTIP | LVS_EX_HEADERDRAGDROP;
            if st.cfg.full_row_select {
                lv_ex |= LVS_EX_FULLROWSELECT;
            }
            SendMessageW(
                st.hwnd_list,
                LVM_SETEXTENDEDLISTVIEWSTYLE,
                0,
                lv_ex as LPARAM,
            );
            apply_listview_theme(st.hwnd_list, st.dark, &st.pal);
            st.hwnd_header = SendMessageW(st.hwnd_list, LVM_GETHEADER, 0, 0) as HWND;
            SetWindowSubclass(st.hwnd_list, Some(list_subclass_proc), SUBCLASS_MAIN_LIST, 0);
            st.icons = Some(IconCache::attach(
                st.hwnd_list,
                st.hwnd_main,
                WM_APP_ICONS_READY,
            ));

            let key_vis = st.cfg.show_quick_select_col && st.cfg.col_visible[1];
            st.cfg.col_visible[1] = key_vis;
            let cols = [
                (st.i18n.t("col.name"), LVCFMT_LEFT),
                (st.i18n.t("col.key"), LVCFMT_CENTER),
                (st.i18n.t("col.size"), LVCFMT_RIGHT),
                (st.i18n.t("col.modified"), LVCFMT_LEFT),
                (st.i18n.t("col.path"), LVCFMT_LEFT),
                (st.i18n.t("col.ext"), LVCFMT_LEFT),
                (st.i18n.t("col.created"), LVCFMT_LEFT),
                (st.i18n.t("col.run_count"), LVCFMT_RIGHT),
                (st.i18n.t("col.type"), LVCFMT_LEFT),
                (st.i18n.t("col.attrs"), LVCFMT_LEFT),
            ];
            for (idx, (title, fmt)) in cols.iter().enumerate() {
                let w = if st.cfg.col_visible[idx] {
                    scale(st.cfg.col_widths[idx].clamp(20, 2000), dpi)
                } else {
                    0
                };
                let mut wt = wide(title);
                let mut col: LVCOLUMNW = std::mem::zeroed();
                col.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_FMT;
                col.fmt = *fmt;
                col.cx = w;
                col.pszText = wt.as_mut_ptr();
                SendMessageW(st.hwnd_list, LVM_INSERTCOLUMNW, idx, &col as *const _ as LPARAM);
            }
            let order = if is_valid_col_order(&st.cfg.col_order) {
                st.cfg.col_order
            } else {
                DEFAULT_COL_ORDER
            };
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
            set_header_sort_arrow(st.hwnd_list, init_col, st.ascending, 10);

            st.hwnd_thumb = CreateWindowExW(
                0,
                wide("LighthingThumbGrid").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD
                    | WS_CLIPCHILDREN
                    | WS_CLIPSIBLINGS
                    | WS_BORDER
                    | WS_VSCROLL
                    | WS_TABSTOP,
                0,
                0,
                100,
                100,
                hwnd,
                ID_THUMB_GRID as _,
                hinst,
                null(),
            );
            st.thumb_grid.set_owner(hwnd);
            DragAcceptFiles(hwnd, 1);
            apply_window_opacity(hwnd, st.cfg.window_opacity);

            st.hwnd_status = CreateWindowExW(
                0,
                wide("LighthingStatusBar").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_CLIPSIBLINGS | WS_VISIBLE,
                0,
                0,
                100,
                status_bar_height(dpi),
                hwnd,
                ID_STATUS as _,
                hinst,
                null(),
            );
            st.hwnd_status_tip = CreateWindowExW(
                WS_EX_TOPMOST,
                TOOLTIPS_CLASSW,
                null(),
                WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX,
                0,
                0,
                0,
                0,
                hwnd,
                null_mut(),
                hinst,
                null(),
            );
            if !st.hwnd_status_tip.is_null() {
                apply_control_theme(st.hwnd_status_tip, st.dark);
                let mut empty = wide("");
                for idx in 1usize..=9 {
                    let mut ti: TTTOOLINFOW = std::mem::zeroed();
                    ti.cbSize = std::mem::size_of::<TTTOOLINFOW>() as u32;
                    ti.uFlags = TTF_SUBCLASS;
                    ti.hwnd = st.hwnd_status;
                    ti.uId = idx;
                    ti.lpszText = empty.as_mut_ptr();
                    SendMessageW(
                        st.hwnd_status_tip,
                        TTM_ADDTOOLW,
                        0,
                        &ti as *const _ as LPARAM,
                    );
                }
            }
            update_status_bar_icon(&mut st);
            st.status_left_text = st.i18n.t("status.initializing").to_string();

            if !st.smoke_test {
                st.hwnd_splitter = CreateWindowExW(
                    0,
                    wide("LighthingSplitter").as_ptr(),
                    wide("").as_ptr(),
                    WS_CHILD | WS_CLIPSIBLINGS,
                    0,
                    0,
                    5,
                    100,
                    hwnd,
                    ID_SPLITTER as _,
                    hinst,
                    null(),
                );
                if !st.hwnd_splitter.is_null() {
                    st.hwnd_splitter_tip = CreateWindowExW(
                        WS_EX_TOPMOST,
                        TOOLTIPS_CLASSW,
                        null(),
                        WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX,
                        0,
                        0,
                        0,
                        0,
                        hwnd,
                        null_mut(),
                        hinst,
                        null(),
                    );
                    if !st.hwnd_splitter_tip.is_null() {
                        apply_control_theme(st.hwnd_splitter_tip, st.dark);
                        let tip = st
                            .i18n
                            .tf("splitter.tip", &[("key", &st.cfg.shortcuts.toggle_preview)]);
                        let mut empty = wide(&tip);
                        let mut ti: TTTOOLINFOW = std::mem::zeroed();
                        ti.cbSize = std::mem::size_of::<TTTOOLINFOW>() as u32;
                        ti.uFlags = TTF_SUBCLASS | TTF_IDISHWND;
                        ti.hwnd = hwnd;
                        ti.uId = st.hwnd_splitter as usize;
                        ti.lpszText = empty.as_mut_ptr();
                        SendMessageW(
                            st.hwnd_splitter_tip,
                            TTM_ADDTOOLW,
                            0,
                            &ti as *const _ as LPARAM,
                        );
                    }
                }
                st.hwnd_search_tip = CreateWindowExW(
                    WS_EX_TOPMOST,
                    TOOLTIPS_CLASSW,
                    null(),
                    WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX,
                    0,
                    0,
                    0,
                    0,
                    hwnd,
                    null_mut(),
                    hinst,
                    null(),
                );
                if !st.hwnd_search_tip.is_null() {
                    apply_control_theme(st.hwnd_search_tip, st.dark);
                    SendMessageW(st.hwnd_search_tip, TTM_SETMAXTIPWIDTH, 0, scale(420, dpi) as LPARAM);
                    let mut empty_txt = wide("");
                    let mut ti: TTTOOLINFOW = std::mem::zeroed();
                    ti.cbSize = std::mem::size_of::<TTTOOLINFOW>() as u32;
                    ti.uFlags = TTF_TRACK | TTF_ABSOLUTE;
                    ti.hwnd = hwnd;
                    ti.uId = 1;
                    ti.lpszText = empty_txt.as_mut_ptr();
                    SendMessageW(
                        st.hwnd_search_tip,
                        TTM_ADDTOOLW,
                        0,
                        &ti as *const _ as LPARAM,
                    );
                }
                st.preview = preview::PreviewPane::create(
                    hwnd,
                    ID_PREVIEW,
                    CMD_VIEW_PREVIEW_PANEL,
                    CMD_VIEW_PREVIEW_FLIP_SIDE,
                    st.cfg.preview_word_wrap,
                    st.cfg.preview_hover_full_line,
                    st.dark,
                    dpi,
                    &st.i18n,
                    &st.cfg.shortcuts.flip_preview_side,
                    &st.cfg.shortcuts.toggle_preview,
                );
                st.tray = Some(TrayHandle::init(
                    hwnd,
                    &st.cfg.global_hotkey,
                    &st.cfg.global_hotkey_show,
                    &st.cfg.global_hotkey_new,
                    &st.cfg.global_hotkey_app,
                    st.cfg.show_tray_icon,
                ));
                if !st.smoke_test {
                    st.osd = osd::ShortcutOsd::create(hwnd);
                }
                if st.cfg.shell_menu_warmup {
                    SetTimer(hwnd, TIMER_WARMUP, 1500, None);
                }
                SetTimer(hwnd, TIMER_SYNC_PROGRESS, 1500, None);
                sync_folder_rescan_timer(&st);
            }

            layout_children(&mut st);
            update_status_bar(&mut st);
            sync_menu_checks(&st);
            st.sync_chrome();
            (st.hwnd_edit, st.cfg.ime_default_off)
        };
        SetFocus(hwnd_edit);
        if ime_default_off {
            disable_ime_for_window(hwnd_edit);
        }
        return 0;
    }

    if msg == WM_NCDESTROY {
        let _ = dialogs::take_window_rc::<GuiApp>(hwnd);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let Some(app) = dialogs::clone_window_rc::<GuiApp>(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };

    // Defer shell calls until Explorer has finished broadcasting TaskbarCreated.
    if msg >= 0xC000 && msg == tray::taskbar_created_message() {
        SetTimer(hwnd, TIMER_TRAY_RESTORE, 500, None);
        return 0;
    }

    match msg {
        WM_ACTIVATE => {
            let focus_target = if let Ok(mut st) = app.state.try_borrow_mut() {
                let active = (wparam & 0xFFFF) != 0;
                st.window_active = active;
                if !st.hwnd_menubar.is_null() {
                    InvalidateRect(st.hwnd_menubar, null(), 0);
                }
                if active {
                    st.inactive_since = None;
                    let _ = KillTimer(hwnd, TIMER_IDLE_RECLAIM);
                    let want_focus = if !st.smoke_test
                        && st.cfg.focus_search_on_activate
                        && !st.context_menu_open
                        && st.pending_open_select_path.is_none()
                        && !st.pending_open_focus_list
                        && ((wparam >> 16) & 0xFFFF) == 0
                        && !st.hwnd_edit.is_null()
                    {
                        Some(st.hwnd_edit)
                    } else {
                        None
                    };
                    if st.cfg.show_preview_panel
                        && st.preview.as_ref().is_some_and(|p| p.is_empty())
                    {
                        schedule_preview_debounce(&st, true);
                    }
                    flush_deferred_sync_if_live(&mut st, true);
                    if !st.smoke_test
                        && should_catchup_update_check(
                            st.cfg.auto_check_updates,
                            st.cfg.update_check_interval_hours,
                            st.update_check_in_flight,
                            st.last_update_check_at,
                            std::time::Instant::now(),
                        )
                    {
                        st.update_check_in_flight = true;
                        st.last_update_check_at = Some(std::time::Instant::now());
                        updater::spawn_update_check(hwnd, APP_VERSION, false);
                    }
                    want_focus
                } else {
                    st.inactive_since.get_or_insert_with(std::time::Instant::now);
                    st.osd_shown_for_alt = false;
                    dismiss_shortcut_osd(&mut st);
                    hide_search_tip(&mut st);
                    if let Some(p) = st.preview.as_mut() {
                        p.on_main_deactivate();
                    }
                    let _ = SetTimer(hwnd, TIMER_IDLE_RECLAIM, 5000, None);
                    None
                }
            } else {
                None
            };
            if let Some(hwnd_edit) = focus_target {
                SetFocus(hwnd_edit);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MEASUREITEM => {
            let mis = &mut *(lparam as *mut MEASUREITEMSTRUCT);
            if mis.CtlID == ID_FILTER as u32 {
                mis.itemHeight = scale(18, window_dpi(hwnd)) as u32;
                return 1;
            }
            0
        }
        WM_DRAWITEM => {
            if let Ok(st) = app.state.try_borrow() {
                let dis = &*(lparam as *const windows_sys::Win32::UI::Controls::DRAWITEMSTRUCT);
                let dpi = window_dpi(hwnd);
                if dis.CtlID == ID_FILTER as u32 {
                    let names: [&str; FILTERS.len()] =
                        std::array::from_fn(|i| st.i18n.filter_name(i));
                    draw_filter_combo_item(
                        dis.hDC,
                        &dis.rcItem,
                        dis.itemID,
                        dis.itemState,
                        st.dark,
                        dpi,
                        st.filter_idx,
                        st.cfg.filter_indicator,
                        st.font,
                        &names,
                    );
                    return 1;
                }
                if dis.CtlID == ID_FILTER_CHIP as u32 && st.filter_idx != 0 {
                    draw_filter_chip(
                        dis.hDC,
                        &dis.rcItem,
                        st.filter_idx,
                        st.i18n.filter_name(st.filter_idx),
                        st.dark,
                        dpi,
                        st.font,
                    );
                    return 1;
                }
                if dis.CtlID == ID_SEARCH_HIST as u32 {
                    draw_search_hist_button(
                        dis.hDC,
                        &dis.rcItem,
                        st.dark,
                        dpi,
                        st.hist_btn_hot,
                        !st.search_history.is_empty(),
                    );
                    return 1;
                }
                if dis.CtlID == ID_UPDATE_BTN as u32 {
                    if let Some(ref upd) = st.available_update {
                        let label = st.i18n.tf("upd.badge.label", &[("tag", &upd.tag_name)]);
                        let badge_font = if !st.font_bold.is_null() { st.font_bold } else { st.font };
                        draw_update_badge_pill(
                            dis.hDC,
                            &dis.rcItem,
                            &label,
                            st.pal.win_bg,
                            st.dark,
                            st.update_btn_hot,
                            dpi,
                            badge_font,
                        );
                    }
                    return 1;
                }
            } else {
                schedule_paint_retry(hwnd, &app, DEFER_REDRAW_MAIN);
            }
            0
        }
        WM_ERASEBKGND => {
            let chrome = app.chrome.get();
            if !chrome.brush_win_bg.is_null() {
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                FillRect(wparam as HDC, &rc, chrome.brush_win_bg);
                return 1;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CTLCOLOREDIT => {
            let chrome = app.chrome.get();
            if !chrome.brush_edit_bg.is_null() {
                let hdc = wparam as HDC;
                SetTextColor(hdc, chrome.pal.edit_fg);
                SetBkColor(hdc, chrome.pal.edit_bg);
                return chrome.brush_edit_bg as LRESULT;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CTLCOLORLISTBOX | WM_CTLCOLORSTATIC => {
            let chrome = app.chrome.get();
            if !chrome.brush_win_bg.is_null() {
                let hdc = wparam as HDC;
                SetTextColor(hdc, chrome.pal.list_fg);
                SetBkColor(hdc, chrome.pal.win_bg);
                return chrome.brush_win_bg as LRESULT;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SIZE => {
            let need_fit = if let Ok(mut st) = app.state.try_borrow_mut() {
                if wparam == SIZE_MINIMIZED {
                    st.was_minimized = true;
                    st.osd_shown_for_alt = false;
                    dismiss_shortcut_osd(&mut st);
                    hide_search_tip(&mut st);
                    if let Some(p) = st.preview.as_mut() {
                        p.unload_and_shutdown();
                    }
                    st.snap.clear_cache();
                    trim_process_memory(true);
                    let _ = SetTimer(hwnd, TIMER_IDLE_RECLAIM, 800, None);
                    return 0;
                }
                let restored_from_min = st.was_minimized;
                st.was_minimized = false;
                if restored_from_min {
                    let _ = KillTimer(hwnd, TIMER_IDLE_RECLAIM);
                }
                layout_children(&mut st);
                if restored_from_min
                    && st.cfg.show_preview_panel
                    && st.preview.as_ref().is_some_and(|p| p.is_empty())
                {
                    schedule_preview_debounce(&st, true);
                }
                if wparam == SIZE_MAXIMIZED as usize || (wparam == 0 && st.cfg.window_maximized) {
                    capture_window_geometry(&mut st, true);
                }
                true
            } else {
                if wparam != SIZE_MINIMIZED {
                    schedule_deferred_repaint(
                        hwnd,
                        &app.pending_defer_flags,
                        DEFER_FIT_PATH | DEFER_REDRAW_MAIN,
                    );
                }
                false
            };
            if need_fit {
                apply_auto_fit_path_column(&app);
            }
            0
        }
        WM_ENTERMENULOOP | WM_ENTERSIZEMOVE => {
            if let Ok(mut st) = app.state.try_borrow_mut() {
                st.osd_shown_for_alt = false;
                dismiss_shortcut_osd(&mut st);
                hide_search_tip(&mut st);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_EXITSIZEMOVE => {
            if let Ok(mut st) = app.state.try_borrow_mut() {
                capture_window_geometry(&mut st, true);
            }
            0
        }
        WM_COMMAND => {
            let id = wparam & 0xFFFF;
            let code = ((wparam >> 16) & 0xFFFF) as u32;
            if id == ID_EDIT && code == EN_CHANGE {
                if app.suppress_en_change.get() {
                    return 0;
                }
                let mut st = app.state.borrow_mut();
                st.search_hist_cursor = None;
                let t_en = std::time::Instant::now();
                st.priority_gate.note_user_input();
                st.req_gen.fetch_add(1, Ordering::SeqCst);
                st.manual_selection = false;
                st.debounce_pending = true;
                st.pending_select_on_done = false;
                st.pending_open_select_path = None;
                st.pending_open_focus_list = false;
                if st.sync_refresh_timer_armed {
                    KillTimer(hwnd, TIMER_SYNC_REFRESH);
                    st.sync_refresh_timer_armed = false;
                }
                let q_len = GetWindowTextLengthW(st.hwnd_edit);
                if q_len > 0 && st.cfg.enable_search_history {
                    SetTimer(hwnd, TIMER_HIST_COMMIT, 2500, None);
                } else {
                    KillTimer(hwnd, TIMER_HIST_COMMIT);
                }
                if st.cfg.search_as_you_type {
                    let debounce_ms = if st.cfg.search_delay_ms > 0 {
                        st.cfg.search_delay_ms.min(5000)
                    } else if q_len == 0 {
                        20
                    } else if q_len == 1 && st.snap.total_items >= 1_000_000 {
                        80
                    } else {
                        50
                    };
                    SetTimer(hwnd, TIMER_DEBOUNCE, debounce_ms, None);
                } else {
                    KillTimer(hwnd, TIMER_DEBOUNCE);
                    st.debounce_pending = true;
                }
                let ms = t_en.elapsed().as_secs_f64() * 1000.0;
                if ms >= 20.0 {
                    st.perf.log_ui_slow("en_change", ms);
                }
            } else if id == ID_FILTER && code == CBN_SELCHANGE {
                let mut st = app.state.borrow_mut();
                let sel = SendMessageW(st.hwnd_filter, CB_GETCURSEL, 0, 0).max(0) as usize;
                set_filter_index(&mut st, sel);
            } else if id == ID_FILTER_CHIP {
                let mut st = app.state.borrow_mut();
                set_filter_index(&mut st, 0);
                focus_search_select_all(&st);
            } else if id == ID_SEARCH_HIST {
                show_search_history_menu(&app);
            } else {
                handle_command(&app, id);
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_TRAY_RESTORE {
                // A nested message loop may still hold the state. Retry on the next tick.
                if let Ok(mut st) = app.state.try_borrow_mut() {
                    KillTimer(hwnd, TIMER_TRAY_RESTORE);
                    if st.cfg.show_tray_icon {
                        let st = &mut *st;
                        if let Some(t) = st.tray.as_mut() {
                            let tag = st.available_update.as_ref().map(|u| u.tag_name.as_str());
                            t.restore_icon(&st.cfg.global_hotkey, tag);
                        }
                    }
                }
                return 0;
            }
            if !app.in_deferred_repaint.get() {
                app.paint_retry_count.set(0);
            }
            if wparam == TIMER_WSL_PROGRESS {
                KillTimer(hwnd, TIMER_WSL_PROGRESS);
                let open_args = {
                    let st = app.state.borrow();
                    if let Some(ref cancel) = st.wsl_progress_cancel {
                        if st.wsl_progress_hwnd.is_null() {
                            let detail = if st.wsl_progress_detail.is_empty() {
                                st.i18n.t("dlg.progress.title").to_string()
                            } else {
                                st.i18n.tf(
                                    "dlg.progress.item",
                                    &[
                                        ("done", &(st.wsl_progress_done + 1).to_string()),
                                        ("total", &st.wsl_progress_total.max(1).to_string()),
                                        ("path", &st.wsl_progress_detail),
                                    ],
                                )
                            };
                            let pct = if st.wsl_progress_total > 1 {
                                Some(st.wsl_progress_done as f32 / st.wsl_progress_total as f32)
                            } else {
                                None
                            };
                            Some((
                                st.hwnd_main,
                                st.i18n.t("dlg.progress.title").to_string(),
                                detail,
                                Arc::clone(cancel),
                                st.dark,
                                st.i18n.t("dlg.wsl_delete.btn_cancel").to_string(),
                                st.i18n.t("dlg.progress.cancelling").to_string(),
                                pct,
                            ))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                if let Some((hwnd_main, title, detail, cancel, dark, btn_cancel, cancelling, pct)) =
                    open_args
                {
                    let prog_hwnd = dialogs::open_progress_window(
                        hwnd_main,
                        &title,
                        &detail,
                        "",
                        cancel,
                        dark,
                        &btn_cancel,
                        &cancelling,
                    );
                    dialogs::update_progress_window(prog_hwnd, &detail, "", pct);
                    app.state.borrow_mut().wsl_progress_hwnd = prog_hwnd;
                }
                return 0;
            }
            let mut st = app.state.borrow_mut();
            if wparam == TIMER_DEBOUNCE {
                KillTimer(hwnd, TIMER_DEBOUNCE);
                trigger_query(&mut st);
            } else if wparam == TIMER_HIST_COMMIT {
                KillTimer(hwnd, TIMER_HIST_COMMIT);
                commit_current_query_to_history(&mut st);
            } else if wparam == TIMER_WARMUP {
                KillTimer(hwnd, TIMER_WARMUP);
                spawn_shell_warmup(AppConfig::ini_path());
            } else if wparam == TIMER_SYNC_REFRESH {
                KillTimer(hwnd, TIMER_SYNC_REFRESH);
                if is_user_query_busy_for_live_refresh(&st)
                    || should_defer_auto_live_refresh(
                        IsWindowVisible(hwnd) != 0,
                        IsIconic(hwnd) != 0,
                        st.context_menu_open,
                        has_active_selection(&st),
                        is_viewport_scrolled_from_top(&st),
                    )
                {
                    st.sync_refresh_timer_armed = false;
                    st.sync_refresh_deferred = true;
                } else if GetKeyState(VK_LBUTTON as i32) < 0
                    || GetKeyState(VK_RBUTTON as i32) < 0
                {
                    st.sync_refresh_timer_armed = true;
                    SetTimer(hwnd, TIMER_SYNC_REFRESH, 350, None);
                } else {
                    st.sync_refresh_timer_armed = false;
                    trigger_live_refresh(&mut st);
                    update_status_bar(&mut st);
                }
            } else if wparam == TIMER_SYNC_PROGRESS {
                if IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 {
                    update_status_bar(&mut st);
                    if st.rebuild_busy.load(Ordering::Relaxed)
                        && st.snap.result.visible_count() == 0
                        && st.filter_idx != FILTER_APP_IDX
                        && !st.hwnd_list.is_null()
                    {
                        InvalidateRect(st.hwnd_list, null(), 0);
                    }
                }
                maybe_start_idle_compaction(&mut st);
                if st.last_sync_perf_sample.elapsed().as_secs() >= 60 {
                    st.last_sync_perf_sample = std::time::Instant::now();
                    if let Some(live) = &st.live_sync {
                        let s = live.snapshot();
                        let ov_snap = st.overlay.snapshot();
                        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
                            sync_stale_overlay_snap_while_hidden(&mut st, Arc::clone(&ov_snap));
                        }
                        let wal_bytes = st.wal.lock().map(|w| w.file_bytes()).unwrap_or(0);
                        let priv_mib = ProcessMem::current().private_mib();
                        st.perf.log_sync_sample(
                            st.i18n.t(sync_phase_label_key(s.phase)),
                            s.ops_per_sec,
                            s.coalesced_saved,
                            s.overflow_count,
                            ov_snap.live_added_count(),
                            ov_snap.deleted_count(),
                            wal_bytes,
                            priv_mib,
                        );
                    }
                }
            } else if wparam == TIMER_SHELL_RECONCILE {
                KillTimer(hwnd, TIMER_SHELL_RECONCILE);
                let candidates = std::mem::take(&mut st.pending_shell_reconcile_paths);
                spawn_reconcile_paths(&st, candidates);
            } else if wparam == TIMER_PREVIEW_DEBOUNCE {
                KillTimer(hwnd, TIMER_PREVIEW_DEBOUNCE);
                refresh_preview_now(&mut st, false);
            } else if wparam == TIMER_OSD_HOLD {
                KillTimer(hwnd, TIMER_OSD_HOLD);
                update_osd_from_live_keys(&mut st);
            } else if wparam == TIMER_OSD_POLL {
                update_osd_from_live_keys(&mut st);
            } else if wparam == TIMER_FOLDER_RESCAN {
                spawn_rescan_all_custom_folders(&st, false);
            } else if wparam == TIMER_UPDATE_CHECK {
                KillTimer(hwnd, TIMER_UPDATE_CHECK);
                if !st.smoke_test && !st.update_check_in_flight && st.cfg.auto_check_updates {
                    st.update_check_in_flight = true;
                    st.last_update_check_at = Some(std::time::Instant::now());
                    updater::spawn_update_check(hwnd, APP_VERSION, false);
                } else {
                    sync_update_check_timer(&st, false, false);
                }
            } else if wparam == TIMER_IDLE_RECLAIM {
                KillTimer(hwnd, TIMER_IDLE_RECLAIM);
                let hidden_or_min = IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0;
                if !st.window_active || hidden_or_min || !st.cfg.show_preview_panel {
                    perform_idle_reclaim(&mut st, hidden_or_min);
                }
            }
            0
        }
        WM_INDEX_UPDATED => {
            let mut st = app.state.borrow_mut();
            let (changes, overflow) = st
                .live_sync
                .as_ref()
                .map_or((Vec::new(), false), |l| l.drain_recent_changes());
            if !changes_affect_active_query(&st, &changes, overflow) {
                if IsWindowVisible(hwnd) != 0 {
                    update_status_bar(&mut st);
                }
                return 0;
            }
            let visible = IsWindowVisible(hwnd) != 0;
            let minimized = IsIconic(hwnd) != 0;
            let has_sel = has_active_selection(&st);
            let scrolled_away = is_viewport_scrolled_from_top(&st);
            if is_user_query_busy_for_live_refresh(&st) {
                st.sync_refresh_deferred = true;
                return 0;
            }
            if should_defer_auto_live_refresh(
                visible,
                minimized,
                st.context_menu_open,
                has_sel,
                scrolled_away,
            ) {
                st.sync_refresh_deferred = true;
                if visible && !minimized && !st.context_menu_open && (has_sel || scrolled_away) {
                    let (added_or_mod, removed) =
                        count_matching_live_changes(&st, &changes, overflow);
                    let net = added_or_mod - removed;
                    st.frozen_total_delta = st.frozen_total_delta.saturating_add(net);
                    if st.sort == SortKey::Modified && !st.ascending {
                        st.frozen_above_delta = st.frozen_above_delta.saturating_add(added_or_mod);
                    }
                    update_frozen_scrollbar_only(&st);
                    update_status_bar(&mut st);
                }
                return 0;
            }
            if !st.sync_refresh_timer_armed {
                let raw = composed_query_parts(&st).0;
                let delay_ms = live_refresh_delay_ms(&raw, st.snap.result.total_hits);
                st.sync_refresh_timer_armed = true;
                SetTimer(hwnd, TIMER_SYNC_REFRESH, delay_ms, None);
            }
            0
        }
        WM_REBUILD_DONE => {
            if lparam != 0 {
                let outcome = Box::from_raw(lparam as *mut RebuildOutcome);
                let mut st = app.state.borrow_mut();
                st.rebuild_stage
                    .store(REBUILD_STAGE_IDLE, Ordering::Release);
                st.rebuild_started = None;
                set_rebuild_progress_timer(hwnd, false);
                if let Some(live) = &st.live_sync {
                    live.set_busy_phase(None);
                }
                if !st.hwnd_list.is_null() {
                    InvalidateRect(st.hwnd_list, null(), 1);
                }
                if outcome.ok.is_ok() {
                    if let Some(live) = &st.live_sync {
                        live.notify_base_swapped_ex(outcome.reconcile_post_swap);
                    }
                    st.index_path = outcome.target_path.clone();
                    st.loaded_efu_paths.clear();
                    if !st.cfg.file_lists.is_empty() {
                        spawn_reload_efu_lists(&mut st);
                    }
                }
                st.has_bak = st.index_path.with_extension("lthg.bak").is_file();
                st.recovered_from_bak = false;
                st.snap.overlay_snap = st.overlay.snapshot();
                st.snap.clear_cache();
                rebuild_and_apply_menu(&mut st);
                let hidden_or_min = should_defer_rebuild_refresh(
                    IsWindowVisible(hwnd) != 0,
                    IsIconic(hwnd) != 0,
                );
                if hidden_or_min {
                    st.sync_refresh_deferred = true;
                    st.snap.prune_deleted_rows();
                    trim_process_memory(true);
                    request_bg_heap_reclaim(&st, true);
                } else {
                    trigger_live_refresh_forced(&mut st);
                    update_status_bar(&mut st);
                }
                if !st.smoke_test && !outcome.silent {
                    match outcome.ok {
                        Ok(entries) => {
                            let msg = st.i18n.tf(
                                "dlg.rebuild.done_msg",
                                &[
                                    ("kind", &outcome.kind),
                                    ("entries", &entries.to_string()),
                                    ("path", &outcome.target_path.display().to_string()),
                                ],
                            );
                            show_modeless_notice(
                                &st,
                                "rebuild_done",
                                st.i18n.t("dlg.rebuild.done_title"),
                                &msg,
                            );
                        }
                        Err(err) => {
                            let msg = st.i18n.tf("dlg.rebuild.fail_msg", &[("err", &err)]);
                            show_modeless_notice(
                                &st,
                                "rebuild_done",
                                st.i18n.t("dlg.rebuild.done_title"),
                                &msg,
                            );
                        }
                    }
                }
            }
            0
        }
        dialogs::WM_RUN_HISTORY_CHANGED => {
            let mut st = app.state.borrow_mut();
            trigger_live_refresh_forced(&mut st);
            0
        }
        options_dlg::WM_OPTIONS_APPLIED => {
            let res_opt = if lparam != 0 {
                Some(Box::from_raw(lparam as *mut options_dlg::OptionsResult))
            } else {
                None
            };
            if wparam != 0 {
                if let Some(res) = res_opt {
                    struct OptionsPostOps {
                        redraw_main: bool,
                        preview_vis_target: Option<bool>,
                        quick_col_width: Option<(HWND, i32)>,
                        notices: Vec<(&'static str, String, String)>,
                        elevate_prompt: Option<(String, String)>,
                    }
                    let post = {
                        let mut st = app.state.borrow_mut();
                        let old_cfg = st.cfg.clone();
                        let new_cfg = res.cfg;
                        let mut post = OptionsPostOps {
                            redraw_main: false,
                            preview_vis_target: None,
                            quick_col_width: None,
                            notices: Vec::new(),
                            elevate_prompt: None,
                        };
                        let mut gen_errs: Vec<String> = Vec::new();
                        if res.startup_changed
                            || (res.run_at_startup
                                && old_cfg.run_as_administrator != new_cfg.run_as_administrator)
                        {
                            if let Err(err_reg) = config::set_run_at_startup(
                                res.run_at_startup,
                                new_cfg.run_as_administrator,
                            ) {
                                gen_errs.push(err_reg);
                            }
                        }
                        if res.folder_ctx_changed {
                            let is_zh = st.i18n.lang_code().starts_with("zh");
                            if let Err(err_ctx) =
                                config::set_folder_context_menu(res.folder_context_menu, is_zh)
                            {
                                gen_errs.push(format!("Folder context menu error {err_ctx}"));
                            }
                        }
                        if res.file_assoc_changed {
                            let is_zh = st.i18n.lang_code().starts_with("zh");
                            if let Err(err_fa) =
                                file_assoc::set_file_assoc_registered(res.file_assoc_registered, is_zh)
                            {
                                gen_errs.push(format!("File association error {err_fa}"));
                            }
                        }
                        if res.media_ctx_changed {
                            let is_zh = st.i18n.lang_code().starts_with("zh");
                            if let Err(err_mc) =
                                file_assoc::set_media_context_menu(res.media_context_menu, is_zh)
                            {
                                gen_errs.push(format!("Media context menu error {err_mc}"));
                            }
                        }
                        if res.start_menu_changed {
                            if let Err(e) = config::set_start_menu_shortcut(res.start_menu_shortcut) {
                                gen_errs.push(e);
                            }
                        }
                        if res.desktop_changed {
                            if let Err(e) = config::set_desktop_shortcut(res.desktop_shortcut) {
                                gen_errs.push(e);
                            }
                        }
                        if !gen_errs.is_empty() {
                            post.notices.push((
                                "startup_reg_err",
                                st.i18n.t("opt.title").to_string(),
                                gen_errs.join("\n"),
                            ));
                        }
                        let lang_changed = old_cfg.language != new_cfg.language;
                        let font_changed = old_cfg.ui_font_size != new_cfg.ui_font_size
                            || old_cfg.ui_font_family != new_cfg.ui_font_family;
                        let theme_changed = old_cfg.theme != new_cfg.theme
                            || old_cfg.highlight_style != new_cfg.highlight_style
                            || old_cfg.color_list_bg != new_cfg.color_list_bg
                            || old_cfg.color_list_fg != new_cfg.color_list_fg
                            || old_cfg.color_sel_bg != new_cfg.color_sel_bg
                            || old_cfg.color_sel_fg != new_cfg.color_sel_fg
                            || old_cfg.color_hl_bg != new_cfg.color_hl_bg
                            || old_cfg.color_hl_fg != new_cfg.color_hl_fg
                            || old_cfg.color_edit_bg != new_cfg.color_edit_bg
                            || old_cfg.color_edit_fg != new_cfg.color_edit_fg;
                        let sb_changed = old_cfg.status_bar_style != new_cfg.status_bar_style;
                        let menu_bar_changed = old_cfg.show_menu_bar != new_cfg.show_menu_bar;
                        let status_bar_vis_changed =
                            old_cfg.show_status_bar != new_cfg.show_status_bar;
                        let tray_vis_changed = old_cfg.show_tray_icon != new_cfg.show_tray_icon;
                        let full_row_changed = old_cfg.full_row_select != new_cfg.full_row_select;
                        let alt_row_changed =
                            old_cfg.alternate_row_color != new_cfg.alternate_row_color;
                        let opacity_changed = old_cfg.window_opacity != new_cfg.window_opacity;
                        let search_hist_changed = old_cfg.enable_search_history
                            != new_cfg.enable_search_history
                            || old_cfg.max_search_history != new_cfg.max_search_history;
                        let quick_col_changed =
                            old_cfg.show_quick_select_col != new_cfg.show_quick_select_col;
                        let quick_mode_changed =
                            old_cfg.quick_select_alt_mode != new_cfg.quick_select_alt_mode;
                        let ontop_changed = old_cfg.always_on_top != new_cfg.always_on_top;
                        let pinyin_changed = old_cfg.pinyin_search != new_cfg.pinyin_search;
                        let filter_ind_changed =
                            old_cfg.filter_indicator != new_cfg.filter_indicator;
                        let preview_vis_changed =
                            old_cfg.show_preview_panel != new_cfg.show_preview_panel;
                        let preview_cfg_changed = old_cfg.preview_panel_width
                            != new_cfg.preview_panel_width
                            || old_cfg.preview_panel_height != new_cfg.preview_panel_height
                            || old_cfg.preview_side != new_cfg.preview_side
                            || old_cfg.preview_shell_handler != new_cfg.preview_shell_handler
                            || old_cfg.preview_max_text_kb != new_cfg.preview_max_text_kb
                            || old_cfg.preview_auto_fit_path != new_cfg.preview_auto_fit_path;
                        let preview_text_opts_changed =
                            old_cfg.preview_word_wrap != new_cfg.preview_word_wrap
                                || old_cfg.preview_hover_full_line
                                    != new_cfg.preview_hover_full_line;
                        let filter_pos_changed = old_cfg.filter_position
                            != new_cfg.filter_position
                            || old_cfg.show_filter_bar != new_cfg.show_filter_bar;
                        let mode_changed = old_cfg.storage_mode != new_cfg.storage_mode;
                        let query_changed = old_cfg.folders_first != new_cfg.folders_first
                            || old_cfg.future_mtime_sort != new_cfg.future_mtime_sort
                            || old_cfg.sort_boost_run_history != new_cfg.sort_boost_run_history
                            || old_cfg.enable_run_history != new_cfg.enable_run_history
                            || old_cfg.hide_results_when_empty != new_cfg.hide_results_when_empty
                            || old_cfg.match_whole_filename_wildcards
                                != new_cfg.match_whole_filename_wildcards
                            || old_cfg.allow_literal_operators != new_cfg.allow_literal_operators
                            || old_cfg.replace_forward_slashes != new_cfg.replace_forward_slashes
                            || old_cfg.natural_date_keywords != new_cfg.natural_date_keywords
                            || old_cfg.operator_or_precedence != new_cfg.operator_or_precedence
                            || pinyin_changed;
                        let sync_changed = old_cfg.auto_refresh != new_cfg.auto_refresh
                            || old_cfg.watched_drives != new_cfg.watched_drives
                            || old_cfg.custom_folders != new_cfg.custom_folders
                            || old_cfg.exclude != new_cfg.exclude
                            || old_cfg.sync_throttle != new_cfg.sync_throttle;
                        let rescan_iv_changed = old_cfg.folder_rescan_interval_mins
                            != new_cfg.folder_rescan_interval_mins
                            || old_cfg.custom_folders != new_cfg.custom_folders;
                        let update_cfg_changed = old_cfg.auto_check_updates
                            != new_cfg.auto_check_updates
                            || old_cfg.update_check_interval_hours
                                != new_cfg.update_check_interval_hours;
                        let efu_changed = old_cfg.file_lists != new_cfg.file_lists;
                        let app_catalog_changed = old_cfg.app_portable_exts
                            != new_cfg.app_portable_exts
                            || old_cfg.app_exclude_kbuild_cmd != new_cfg.app_exclude_kbuild_cmd
                            || old_cfg.app_exclude_patterns != new_cfg.app_exclude_patterns
                            || old_cfg.app_show_script_ext != new_cfg.app_show_script_ext
                            || old_cfg.app_preserve_version_name != new_cfg.app_preserve_version_name;
                        let app_query_changed = app_catalog_changed
                            || old_cfg.app_sort_by_run_count != new_cfg.app_sort_by_run_count
                            || old_cfg.app_supplement_limit != new_cfg.app_supplement_limit
                            || old_cfg.app_include_run_history != new_cfg.app_include_run_history
                            || old_cfg.run_count_enter_top != new_cfg.run_count_enter_top
                            || old_cfg.enable_run_history != new_cfg.enable_run_history;

                        st.cfg = new_cfg;
                        st.cfg.last_sort = st.sort;
                        st.cfg.last_sort_ascending = st.ascending;
                        st.mode = st.cfg.storage_mode;
                        if pinyin_changed {
                            st.pinyin = st.cfg.pinyin_search;
                        }
                        st.sync_chrome();

                        let (show_tray_icon, hk_main, hk_show, hk_new, hk_app) = (
                            st.cfg.show_tray_icon,
                            st.cfg.global_hotkey.clone(),
                            st.cfg.global_hotkey_show.clone(),
                            st.cfg.global_hotkey_new.clone(),
                            st.cfg.global_hotkey_app.clone(),
                        );
                        let conflict_errs = if let Some(t) = st.tray.as_mut() {
                            if tray_vis_changed {
                                t.set_icon_visible(show_tray_icon, &hk_main);
                            }
                            t.update_all_hotkeys(&hk_main, &hk_show, &hk_new, &hk_app)
                        } else {
                            Vec::new()
                        };
                        if !conflict_errs.is_empty() {
                            let details: Vec<String> = conflict_errs
                                .into_iter()
                                .map(|(slot, hk, code)| format!("[{slot}] '{hk}' (Win32 {code})"))
                                .collect();
                            let msg = st.i18n.tf(
                                "dlg.hotkey.conflict_msg",
                                &[
                                    ("hotkey", &details.join(", ")),
                                    ("err", "conflict"),
                                ],
                            );
                            post.notices.push((
                                "hotkey_conflict",
                                st.i18n.t("dlg.hotkey.conflict_title").to_string(),
                                msg,
                            ));
                        }

                        st.save_config();
                        if lang_changed {
                            apply_language_change(&mut st);
                        } else {
                            rebuild_and_apply_menu(&mut st);
                        }
                        if theme_changed {
                            st.rebuild_brushes_and_theme();
                        }
                        if font_changed {
                            st.rebuild_ui_fonts();
                        }
                        if quick_col_changed {
                            st.cfg.col_visible[1] = st.cfg.show_quick_select_col;
                            let dpi = window_dpi(st.hwnd_main);
                            let w = if st.cfg.show_quick_select_col {
                                scale(st.cfg.col_widths[1].clamp(20, 2000), dpi)
                            } else {
                                0
                            };
                            post.quick_col_width = Some((st.hwnd_list, w));
                        } else if (quick_mode_changed || alt_row_changed) && !st.hwnd_list.is_null() {
                            InvalidateRect(st.hwnd_list, null(), 0);
                        }
                        if opacity_changed {
                            apply_window_opacity(st.hwnd_main, st.cfg.window_opacity);
                        }
                        if full_row_changed && !st.hwnd_list.is_null() {
                            SendMessageW(
                                st.hwnd_list,
                                LVM_SETEXTENDEDLISTVIEWSTYLE,
                                LVS_EX_FULLROWSELECT as WPARAM,
                                if st.cfg.full_row_select {
                                    LVS_EX_FULLROWSELECT as LPARAM
                                } else {
                                    0
                                },
                            );
                            InvalidateRect(st.hwnd_list, null(), 0);
                        }
                        if search_hist_changed && !st.smoke_test {
                            let cap = st.cfg.max_search_history.clamp(1, 500);
                            if st.search_history.len() > cap {
                                st.search_history.truncate(cap);
                                save_search_history(&st.search_history);
                            }
                            if !st.hwnd_hist_btn.is_null() {
                                InvalidateRect(st.hwnd_hist_btn, null(), 0);
                            }
                        }
                        if ontop_changed {
                            st.sync_topmost();
                        }
                        if sb_changed && !st.hwnd_status.is_null() {
                            InvalidateRect(st.hwnd_status, null(), 0);
                        }
                        if st.cfg.ime_default_off && GetFocus() == st.hwnd_edit {
                            disable_ime_for_window(st.hwnd_edit);
                        }
                        let (p_wrap, p_hover, flip_k, tog_k, is_zh) = (
                            st.cfg.preview_word_wrap,
                            st.cfg.preview_hover_full_line,
                            st.cfg.shortcuts.flip_preview_side.clone(),
                            st.cfg.shortcuts.toggle_preview.clone(),
                            st.i18n.lang_code().starts_with("zh"),
                        );
                        if let Some(p) = st.preview.as_mut() {
                            if preview_text_opts_changed {
                                p.set_text_opts(p_wrap, p_hover);
                            }
                            p.update_shortcuts(&flip_k, &tog_k, is_zh);
                        }
                        if !st.cfg.show_shortcut_osd {
                            st.osd_shown_for_alt = false;
                            dismiss_shortcut_osd(&mut st);
                        }
                        if let Some(o) = st.osd.as_mut() {
                            o.invalidate_cache();
                        }
                        refresh_splitter_tooltip(&st);
                        if preview_vis_changed {
                            let target_vis = st.cfg.show_preview_panel;
                            st.cfg.show_preview_panel = old_cfg.show_preview_panel;
                            post.preview_vis_target = Some(target_vis);
                        } else if preview_cfg_changed
                            || filter_pos_changed
                            || menu_bar_changed
                            || status_bar_vis_changed
                            || filter_ind_changed
                            || theme_changed
                            || font_changed
                            || lang_changed
                        {
                            layout_children(&mut st);
                            post.redraw_main = true;
                            if st.cfg.show_preview_panel && preview_cfg_changed {
                                refresh_preview_now(&mut st, true);
                            }
                        }
                        if sync_changed {
                            restart_live_sync(&mut st);
                        }
                        if rescan_iv_changed {
                            sync_folder_rescan_timer(&st);
                        }
                        if update_cfg_changed {
                            sync_update_check_timer(&st, st.last_update_check_at.is_none(), false);
                        }
                        if efu_changed {
                            spawn_reload_efu_lists(&mut st);
                        }
                        if app_catalog_changed {
                            st.app_supplement_entries.clear();
                            st.app_supplement_query.clear();
                            let already_loaded = st.app_catalog.read().unwrap().loaded;
                            if st.filter_idx == FILTER_APP_IDX || already_loaded {
                                spawn_app_catalog_scan(&st);
                            }
                        }
                        if query_changed
                            || sync_changed
                            || (app_query_changed && st.filter_idx == FILTER_APP_IDX)
                        {
                            if app_query_changed {
                                st.app_supplement_entries.clear();
                                st.app_supplement_query.clear();
                            }
                            trigger_query(&mut st);
                        } else if mode_changed {
                            trigger_mode_switch(&mut st);
                        }
                        update_status_bar(&mut st);
                        if st.cfg.run_as_administrator
                            && !old_cfg.run_as_administrator
                            && !config::is_process_elevated()
                            && !st.smoke_test
                        {
                            post.elevate_prompt = Some((
                                st.i18n.t("dlg.elevate.prompt").to_string(),
                                st.i18n.t("dlg.elevate.title").to_string(),
                            ));
                        }
                        post
                    };

                    if let Some((hwnd_list, kw)) = post.quick_col_width {
                        if !hwnd_list.is_null() {
                            SendMessageW(hwnd_list, LVM_SETCOLUMNWIDTH, 1, kw as LPARAM);
                            apply_auto_fit_path_column(&app);
                            InvalidateRect(hwnd_list, null(), 0);
                        }
                    }
                    if let Some(target_vis) = post.preview_vis_target {
                        set_preview_panel_visible(&app, target_vis);
                    } else if post.redraw_main {
                        apply_auto_fit_path_column(&app);
                        RedrawWindow(
                            hwnd,
                            null(),
                            null_mut(),
                            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                        );
                    }
                    for (key, title, msg_body) in post.notices {
                        let st = app.state.borrow();
                        show_modeless_notice(&st, key, &title, &msg_body);
                    }
                    if let Some((prompt, title)) = post.elevate_prompt {
                        let choice = MessageBoxW(
                            hwnd,
                            wide(&prompt).as_ptr(),
                            wide(&title).as_ptr(),
                            MB_YESNO | MB_ICONINFORMATION,
                        );
                        if choice == IDYES {
                            {
                                let mut st = app.state.borrow_mut();
                                st.save_config();
                                st.pending_elevate_restart = true;
                            }
                            let _ = DestroyWindow(hwnd);
                            return 0;
                        }
                    }
                }
            } else {
                let mut st = app.state.borrow_mut();
                let gh = st.cfg.global_hotkey.clone();
                let gs = st.cfg.global_hotkey_show.clone();
                let gn = st.cfg.global_hotkey_new.clone();
                let ga = st.cfg.global_hotkey_app.clone();
                if let Some(t) = st.tray.as_mut() {
                    let _ = t.update_all_hotkeys(&gh, &gs, &gn, &ga);
                }
            }
            0
        }
        options_dlg::WM_OPTIONS_ACTION => {
            match wparam {
                options_dlg::OPT_ACT_REBUILD_NTFS => handle_command(&app, CMD_INDEX_REBUILD_NTFS),
                options_dlg::OPT_ACT_REBUILD_SCAN => handle_command(&app, CMD_INDEX_REBUILD_SCAN),
                options_dlg::OPT_ACT_COMPACT => handle_command(&app, CMD_INDEX_COMPACT),
                options_dlg::OPT_ACT_OPEN_RUN_HIST => handle_command(&app, CMD_TOOLS_RUN_HISTORY),
                options_dlg::OPT_ACT_CLEAR_SEARCH_HIST => {
                    let mut st = app.state.borrow_mut();
                    st.search_history.clear();
                    st.search_hist_cursor = None;
                    save_search_history(&st.search_history);
                }
                options_dlg::OPT_ACT_OPEN_INI => handle_command(&app, CMD_TOOLS_EDIT_CONFIG),
                options_dlg::OPT_ACT_OPEN_APP_ALIASES => handle_command(&app, CMD_TOOLS_EDIT_APP_ALIASES),
                options_dlg::OPT_ACT_CHECK_UPDATE => handle_command(&app, CMD_HELP_CHECK_UPDATE),
                options_dlg::OPT_ACT_OPEN_DEFAULT_APPS => {
                    let hwnd_main = app.state.borrow().hwnd_main;
                    file_assoc::open_windows_default_apps_settings(hwnd_main);
                }
                options_dlg::OPT_ACT_RESCAN_FOLDERS => {
                    let st = app.state.borrow_mut();
                    spawn_rescan_all_custom_folders(&st, true);
                }
                options_dlg::OPT_ACT_OPEN_EFU_EDITOR => {
                    let init_path = if lparam != 0 {
                        let s = *Box::from_raw(lparam as *mut String);
                        if s.trim().is_empty() {
                            None
                        } else {
                            Some(PathBuf::from(s))
                        }
                    } else {
                        None
                    };
                    let (hwnd_main, dark, i18n) = {
                        let st = app.state.borrow();
                        (st.hwnd_main, st.dark, st.i18n.clone())
                    };
                    efu_editor::open_efu_editor_window(hwnd_main, init_path, dark, &i18n);
                }
                _ => {}
            }
            0
        }
        preview::WM_PREVIEW_READY => {
            if lparam != 0 {
                let res = *Box::from_raw(lparam as *mut preview::PreviewWorkerResult);
                let mut st = app.state.borrow_mut();
                if let Some(p) = st.preview.as_mut() {
                    p.apply_worker_result(res);
                }
            }
            0
        }
        preview::WM_PREVIEW_OPTS_CHANGED => {
            let mut st = app.state.borrow_mut();
            st.cfg.preview_word_wrap = (wparam & 1) != 0;
            st.cfg.preview_hover_full_line = (wparam & 2) != 0;
            st.save_config();
            0
        }
        video::WM_VIDEO_EVENT => {
            if lparam != 0 {
                let ev = *Box::from_raw(lparam as *mut video::VideoEvent);
                let is_stopped = matches!(ev, video::VideoEvent::WorkerStopped);
                let mut st = app.state.borrow_mut();
                if let Some(p) = st.preview.as_mut() {
                    p.apply_video_event(ev);
                }
                if is_stopped {
                    let hidden_or_min = IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0;
                    trim_process_memory(!st.window_active || hidden_or_min);
                    if !hidden_or_min {
                        update_status_bar(&mut st);
                    }
                }
            }
            0
        }
        dialogs::WM_CONFIRM_SCAN_REBUILD => {
            if wparam != 0 {
                let mut st = app.state.borrow_mut();
                launch_confirmed_scan_rebuild_job(&mut st);
            }
            0
        }
        WM_WSL_SCAN_READY => {
            if lparam != 0 {
                let out = Box::from_raw(lparam as *mut WslScanOutcome);
                let (hwnd_main, dark, i18n) = {
                    let st = app.state.borrow();
                    (st.hwnd_main, st.dark, st.i18n.clone())
                };
                dialogs::open_wsl_delete_confirm(hwnd_main, out.targets, &out.scan, dark, &i18n);
            }
            0
        }
        dialogs::WM_CONFIRM_WSL_DELETE => {
            let pending = if lparam != 0 {
                Some(*Box::from_raw(lparam as *mut dialogs::PendingWslDelete))
            } else {
                None
            };
            if wparam != 0 {
                if let Some(p) = pending {
                    let targets = p.targets;
                    let allow_recursive = p.allow_recursive;
                    let total = targets.len();
                    let cancel = Arc::new(AtomicBool::new(false));
                    let first_detail =
                        targets.first().map(|(s, _)| s.clone()).unwrap_or_default();

                    let (old_hwnd, open_args, engine, overlay, wal, hwnd_slot, perf) = {
                        let mut st = app.state.borrow_mut();
                        st.wsl_progress_cancel = Some(Arc::clone(&cancel));
                        st.wsl_progress_started = Some(std::time::Instant::now());
                        st.wsl_progress_done = 0;
                        st.wsl_progress_total = total;
                        st.wsl_progress_detail = first_detail.clone();
                        let old_hwnd = if allow_recursive || total > 2 {
                            std::mem::replace(&mut st.wsl_progress_hwnd, null_mut())
                        } else {
                            null_mut()
                        };
                        let open_args = if allow_recursive || total > 2 {
                            let detail = st.i18n.tf(
                                "dlg.progress.item",
                                &[
                                    ("done", "1"),
                                    ("total", &total.max(1).to_string()),
                                    ("path", &first_detail),
                                ],
                            );
                            Some((
                                st.hwnd_main,
                                st.i18n.t("dlg.progress.title").to_string(),
                                detail,
                                st.dark,
                                st.i18n.t("dlg.wsl_delete.btn_cancel").to_string(),
                                st.i18n.t("dlg.progress.cancelling").to_string(),
                            ))
                        } else {
                            SetTimer(hwnd, TIMER_WSL_PROGRESS, 250, None);
                            None
                        };
                        (
                            old_hwnd,
                            open_args,
                            Arc::clone(&st.engine),
                            Arc::clone(&st.overlay),
                            Arc::clone(&st.wal),
                            Arc::clone(&st.hwnd_slot),
                            Arc::clone(&st.perf),
                        )
                    };

                    if !old_hwnd.is_null() {
                        dialogs::close_progress_window(old_hwnd);
                    }
                    if let Some((hwnd_main, title, detail, dark, btn_cancel, cancelling)) =
                        open_args
                    {
                        let prog_hwnd = dialogs::open_progress_window(
                            hwnd_main,
                            &title,
                            &detail,
                            "",
                            Arc::clone(&cancel),
                            dark,
                            &btn_cancel,
                            &cancelling,
                        );
                        if total > 1 {
                            dialogs::update_progress_window(prog_hwnd, &detail, "", Some(0.0));
                        }
                        app.state.borrow_mut().wsl_progress_hwnd = prog_hwnd;
                    }

                    thread::spawn(move || {
                        let t0 = std::time::Instant::now();
                        let target_cnt = targets.len();
                        let hwnd_slot_prog = Arc::clone(&hwnd_slot);
                        let report = delete_paths_by_wsl_with_progress(
                            &targets,
                            allow_recursive,
                            Some(&cancel),
                            move |prog| {
                                post_boxed_to_slot(
                                    &hwnd_slot_prog,
                                    WM_WSL_DELETE_PROGRESS,
                                    0,
                                    WslDeleteProgressOutcome(prog),
                                );
                            },
                        );
                        let op_ms = t0.elapsed().as_secs_f64() * 1000.0;
                        let t_rec = std::time::Instant::now();
                        let (new_overlay, changed) = apply_background_delete_reconcile(
                            &report.deleted,
                            &engine,
                            &overlay,
                            &wal,
                        );
                        let rec_ms = t_rec.elapsed().as_secs_f64() * 1000.0;
                        perf.log_mutation(
                            if allow_recursive {
                                "wsl_rm_rf"
                            } else {
                                "wsl_delete_safe"
                            },
                            target_cnt,
                            report.deleted.len(),
                            report.failed.len(),
                            report.cancelled,
                            op_ms,
                            rec_ms,
                        );
                        post_boxed_to_slot(
                            &hwnd_slot,
                            WM_WSL_DELETE_DONE,
                            0,
                            WslDeleteOutcome {
                                report,
                                new_overlay,
                                changed,
                            },
                        );
                    });
                }
            }
            0
        }
        WM_WSL_DELETE_PROGRESS => {
            if lparam != 0 {
                let prog = Box::from_raw(lparam as *mut WslDeleteProgressOutcome).0;
                let update_args = {
                    let mut st = app.state.borrow_mut();
                    st.wsl_progress_done = prog.done;
                    st.wsl_progress_total = prog.total;
                    if !prog.current_path.is_empty() {
                        st.wsl_progress_detail = prog.current_path;
                    }
                    if !st.wsl_progress_hwnd.is_null() {
                        let shown_done = (prog.done + 1).min(prog.total.max(1));
                        let detail = if st.wsl_progress_detail.is_empty() {
                            st.i18n.t("dlg.progress.title").to_string()
                        } else {
                            st.i18n.tf(
                                "dlg.progress.item",
                                &[
                                    ("done", &shown_done.to_string()),
                                    ("total", &prog.total.max(1).to_string()),
                                    ("path", &st.wsl_progress_detail),
                                ],
                            )
                        };
                        let pct = if prog.total > 1 {
                            Some(prog.done as f32 / prog.total as f32)
                        } else {
                            None
                        };
                        Some((st.wsl_progress_hwnd, detail, pct))
                    } else {
                        None
                    }
                };
                if let Some((prog_hwnd, detail, pct)) = update_args {
                    dialogs::update_progress_window(prog_hwnd, &detail, "", pct);
                }
            }
            0
        }
        WM_WSL_DELETE_DONE => {
            if lparam != 0 {
                let outcome = Box::from_raw(lparam as *mut WslDeleteOutcome);
                let old_prog = {
                    let mut st = app.state.borrow_mut();
                    let _ = KillTimer(hwnd, TIMER_WSL_PROGRESS);
                    let old_prog = std::mem::replace(&mut st.wsl_progress_hwnd, null_mut());
                    st.wsl_progress_cancel = None;
                    st.wsl_progress_started = None;
                    st.wsl_progress_detail.clear();
                    old_prog
                };
                if !old_prog.is_null() {
                    dialogs::close_progress_window(old_prog);
                }
                let mut st = app.state.borrow_mut();
                apply_instant_visual_prune(&mut st, outcome.new_overlay, outcome.changed);
                if !outcome.report.failed.is_empty() {
                    let errors = outcome
                        .report
                        .failed
                        .iter()
                        .map(|(p, e)| format!("{p}\n  -> {e}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let mut msg = st.i18n.tf(
                        "dlg.wsl_delete.fail_msg",
                        &[
                            ("count", &outcome.report.failed.len().to_string()),
                            ("errors", &errors),
                        ],
                    );
                    if outcome.report.has_non_empty_dir_error {
                        msg.push_str("\n\n");
                        msg.push_str(st.i18n.t("dlg.wsl_delete.non_empty_hint"));
                    }
                    show_modeless_notice(
                        &st,
                        "wsl_delete_err",
                        st.i18n.t("dlg.wsl_delete.title"),
                        &msg,
                    );
                }
            }
            0
        }
        dialogs::WM_RENAME_APPLY => {
            let payload = if lparam != 0 {
                Some(*Box::from_raw(lparam as *mut dialogs::RenameApplyPayload))
            } else {
                None
            };
            if wparam != 0 {
                if let Some(p) = payload {
                    let st = app.state.borrow();
                    spawn_rename_and_sync(&st, p);
                }
            }
            0
        }
        dialogs::WM_SET_RUN_COUNT => {
            let payload = if lparam != 0 {
                Some(*Box::from_raw(lparam as *mut (String, u32)))
            } else {
                None
            };
            if wparam != 0 {
                if let Some((path, count)) = payload {
                    let mut st = app.state.borrow_mut();
                    st.run_history
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .set_count(&path, count);
                    trigger_query(&mut st);
                }
            }
            0
        }
        WM_MUTATION_DONE => {
            if lparam != 0 {
                let outcome = Box::from_raw(lparam as *mut MutationOutcome);
                let mut st = app.state.borrow_mut();
                if outcome.from_delete_op {
                    st.active_bg_deletes = st.active_bg_deletes.saturating_sub(1);
                }
                apply_instant_visual_prune(&mut st, outcome.new_overlay, outcome.changed);
                if outcome.from_delete_op {
                    update_status_bar(&mut st);
                }
            }
            0
        }
        WM_RENAME_DONE => {
            if lparam != 0 {
                let outcome = Box::from_raw(lparam as *mut RenameOutcome);
                let mut st = app.state.borrow_mut();
                if let Some(new_path) = outcome.new_path {
                    if let Some(old_path) = outcome.old_path {
                        let lbl = strip_menu_mnemonic(st.i18n.t("menu.edit.rename"));
                        push_undo_entry(
                            &mut st,
                            UndoEntry {
                                label: lbl,
                                is_move: false,
                                pairs: vec![(old_path, new_path.clone(), outcome.is_dir)],
                            },
                        );
                    }
                    st.snap.overlay_snap = outcome.new_overlay;
                    let removed = st.snap.prune_deleted_rows();
                    if removed > 0 {
                        let cnt = st.snap.visible_count();
                        st.thumb_grid.set_item_count(cnt, false);
                        SendMessageW(
                            st.hwnd_list,
                            LVM_SETITEMCOUNT,
                            cnt,
                            (LVSICF_NOSCROLL | LVSICF_NOINVALIDATEALL) as LPARAM,
                        );
                        InvalidateRect(st.hwnd_list, null(), 0);
                        if !st.hwnd_thumb.is_null() {
                            InvalidateRect(st.hwnd_thumb, null(), 0);
                        }
                    }
                    st.snap.clear_cache();
                    st.preserved_sel_paths = vec![new_path];
                    trigger_live_refresh_forced(&mut st);
                    update_status_bar(&mut st);
                } else if let Some(err) = outcome.error {
                    let msg = st.i18n.tf("dlg.rename.fail_msg", &[("err", &err)]);
                    show_modeless_notice(
                        &st,
                        "rename_err",
                        st.i18n.t("dlg.rename.title"),
                        &msg,
                    );
                }
            }
            0
        }
        batch_rename::WM_BATCH_RENAME_DONE => {
            if lparam != 0 {
                let done = *Box::from_raw(lparam as *mut batch_rename::BatchRenameDone);
                let new_overlay = {
                    let st = app.state.borrow();
                    reconcile_transfer_pairs_into_overlay(
                        &done.pairs,
                        true,
                        &st.engine,
                        &st.overlay,
                        &st.wal,
                    )
                };
                let mut st = app.state.borrow_mut();
                if !done.pairs.is_empty() {
                    let lbl = strip_menu_mnemonic(st.i18n.t("menu.edit.batch_rename"));
                    push_undo_entry(
                        &mut st,
                        UndoEntry {
                            label: lbl,
                            is_move: false,
                            pairs: done.pairs.clone(),
                        },
                    );
                    st.preserved_sel_paths =
                        done.pairs.iter().map(|(_, n, _)| n.clone()).collect();
                    st.snap.overlay_snap = new_overlay;
                    let _ = st.snap.prune_deleted_rows();
                    st.snap.clear_cache();
                    trigger_live_refresh_forced(&mut st);
                    update_status_bar(&mut st);
                }
                if !done.failed.is_empty() {
                    let errs: String = done
                        .failed
                        .iter()
                        .map(|(p, e)| format!("{p}: {e}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let msg = st.i18n.tf("dlg.rename.fail_msg", &[("err", &errs)]);
                    let err_title = strip_menu_mnemonic(st.i18n.t("menu.edit.batch_rename"));
                    show_modeless_notice(
                        &st,
                        "batch_rename_err",
                        &err_title,
                        &msg,
                    );
                }
            }
            0
        }
        WM_TRANSFER_DONE => {
            if lparam != 0 {
                let outcome = *Box::from_raw(lparam as *mut TransferOutcome);
                let mut st = app.state.borrow_mut();
                if outcome.is_move {
                    st.cut_paths.clear();
                }
                if !outcome.pairs.is_empty() {
                    if outcome.push_undo && outcome.is_move {
                        push_undo_entry(
                            &mut st,
                            UndoEntry {
                                label: outcome.label.clone(),
                                is_move: true,
                                pairs: outcome.pairs.clone(),
                            },
                        );
                    }
                    st.preserved_sel_paths =
                        outcome.pairs.iter().map(|(_, n, _)| n.clone()).collect();
                    st.snap.overlay_snap = outcome.new_overlay;
                    let _ = st.snap.prune_deleted_rows();
                    st.snap.clear_cache();
                    trigger_live_refresh_forced(&mut st);
                    update_status_bar(&mut st);
                }
                if let Some(err) = outcome.error {
                    let msg = st.i18n.tf("dlg.transfer.fail_msg", &[("err", &err)]);
                    show_modeless_notice(&st, "transfer_err", &outcome.label, &msg);
                }
            }
            0
        }
        efu_editor::WM_EFU_SAVED => {
            if lparam != 0 {
                let saved_path = *Box::from_raw(lparam as *mut String);
                let mut st = app.state.borrow_mut();
                if !saved_path.trim().is_empty()
                    && !st
                        .cfg
                        .file_lists
                        .iter()
                        .any(|p| p.eq_ignore_ascii_case(&saved_path))
                {
                    st.cfg.file_lists.push(saved_path);
                    st.save_config();
                }
                spawn_reload_efu_lists(&mut st);
            }
            0
        }
        thumb_grid::WM_THUMB_READY => {
            if lparam != 0 {
                let ready = *Box::from_raw(lparam as *mut thumb_grid::ThumbReady);
                let mut st = app.state.borrow_mut();
                if st.thumb_grid.on_thumb_ready(ready) && !st.hwnd_thumb.is_null() {
                    InvalidateRect(st.hwnd_thumb, null(), 0);
                }
            }
            0
        }
        thumb_grid::WM_THUMB_ACTION => {
            match wparam {
                thumb_grid::THUMB_ACT_SEL_CHANGED => {
                    let mut st = app.state.borrow_mut();
                    let has_sel = has_active_selection(&st);
                    st.manual_selection = has_sel;
                    if has_sel {
                        if st.sync_refresh_timer_armed {
                            let _ = KillTimer(hwnd, TIMER_SYNC_REFRESH);
                            st.sync_refresh_timer_armed = false;
                            st.sync_refresh_deferred = true;
                        }
                    } else {
                        flush_deferred_sync_if_live(&mut st, false);
                    }
                    update_status_bar(&mut st);
                    schedule_preview_debounce(&st, false);
                }
                thumb_grid::THUMB_ACT_OPEN | thumb_grid::THUMB_ACT_CLICK_OPEN => {
                    let target = {
                        let mut st = app.state.borrow_mut();
                        commit_current_query_to_history(&mut st);
                        selected_items_info(&mut st)
                            .into_iter()
                            .next()
                            .map(|(_, p, _)| p)
                    };
                    if let Some(p) = target {
                        execute_open_path(&app, &p, OpenMode::Open);
                    }
                }
                thumb_grid::THUMB_ACT_CONTEXT_MENU => {
                    {
                        let mut st = app.state.borrow_mut();
                        st.context_menu_open = true;
                    }
                    show_list_context_menu(&app);
                    {
                        let mut st = app.state.borrow_mut();
                        st.context_menu_open = false;
                        flush_deferred_sync_if_live(&mut st, false);
                    }
                }
                thumb_grid::THUMB_ACT_ZOOM_CHANGED => {
                    let mut st = app.state.borrow_mut();
                    st.cfg.thumb_size = st.thumb_grid.thumb_size();
                    st.save_config();
                }
                thumb_grid::THUMB_ACT_BEGIN_DRAG => {
                    let drag_opt = {
                        let mut st = app.state.borrow_mut();
                        let items = selected_items_info(&mut st);
                        if items.is_empty() {
                            None
                        } else {
                            let paths: Vec<String> =
                                items.iter().map(|(_, p, _)| p.clone()).collect();
                            let cands: Vec<(String, bool)> =
                                items.iter().map(|(_, p, d)| (p.clone(), *d)).collect();
                            st.context_menu_open = true;
                            Some((st.hwnd_main, paths, cands))
                        }
                    };
                    if let Some((hwnd_main, paths, cands)) = drag_opt {
                        let effect = start_file_drag_drop(hwnd_main, &paths);
                        let mut st = app.state.borrow_mut();
                        st.context_menu_open = false;
                        if effect.is_some_and(|ef| (ef & DROPEFFECT_MOVE) != 0) {
                            st.pending_shell_reconcile_paths = cands.clone();
                            spawn_reconcile_paths(&st, cands);
                            SetTimer(hwnd, TIMER_SHELL_RECONCILE, 250, None);
                        } else {
                            flush_deferred_sync_if_live(&mut st, false);
                        }
                    }
                }
                thumb_grid::THUMB_ACT_KEY_DELETE => {
                    let permanent = GetKeyState(VK_SHIFT as i32) < 0;
                    let mut st = app.state.borrow_mut();
                    let items = action_targets(&mut st, false);
                    if !items.is_empty() {
                        let paths: Vec<String> =
                            items.iter().map(|(_, p, _)| p.clone()).collect();
                        let cands: Vec<(String, bool)> =
                            items.iter().map(|(_, p, d)| (p.clone(), *d)).collect();
                        spawn_delete_and_reconcile(&mut st, paths, cands, permanent);
                    }
                }
                thumb_grid::THUMB_ACT_KEY_F2 => trigger_f2_rename(&app),
                thumb_grid::THUMB_ACT_KEY_BATCH_RENAME => handle_command(&app, CMD_EDIT_BATCH_RENAME),
                thumb_grid::THUMB_ACT_KEY_TAB => {
                    let st = app.state.borrow_mut();
                    focus_search_select_all(&st);
                }
                _ => {}
            }
            0
        }
        WM_HEADER_RCLICK => {
            let (hwnd_main, hwnd_list, col_visible, i18n) = {
                let mut st = app.state.borrow_mut();
                capture_column_layout(&mut st);
                (st.hwnd_main, st.hwnd_list, st.cfg.col_visible, st.i18n.clone())
            };
            let keys = [
                "col.name",
                "col.key",
                "col.size",
                "col.modified",
                "col.path",
                "col.ext",
                "col.created",
                "col.run_count",
                "col.type",
                "col.attrs",
            ];
            let menu = CreatePopupMenu();
            if !menu.is_null() {
                for (i, k) in keys.iter().enumerate() {
                    let flags = MF_STRING
                        | if col_visible[i] { MF_CHECKED } else { MF_UNCHECKED }
                        | if i == 0 { MF_GRAYED } else { 0 };
                    AppendMenuW(menu, flags, 9100 + i, wide(i18n.t(k)).as_ptr());
                }
                AppendMenuW(menu, MF_SEPARATOR, 0, null());
                AppendMenuW(menu, MF_STRING, 9199, wide(i18n.t("col.reset_default")).as_ptr());
                let x = (wparam as i32).max(0);
                let y = (lparam as i32).max(0);
                let cmd = TrackPopupMenu(
                    menu,
                    TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
                    x,
                    y,
                    0,
                    hwnd_main,
                    null(),
                );
                DestroyMenu(menu);
                if (9101..9110).contains(&(cmd as usize)) {
                    let idx = (cmd as usize) - 9100;
                    {
                        let mut st = app.state.borrow_mut();
                        st.cfg.col_visible[idx] = !st.cfg.col_visible[idx];
                        if idx == 1 {
                            st.cfg.show_quick_select_col = st.cfg.col_visible[1];
                        }
                        apply_column_layout_to_listview(&st);
                        st.save_config();
                        sync_menu_checks(&st);
                    }
                    apply_auto_fit_path_column(&app);
                    InvalidateRect(hwnd_list, null(), 0);
                } else if cmd == 9199 {
                    {
                        let mut st = app.state.borrow_mut();
                        st.cfg.col_visible = DEFAULT_COL_VISIBLE;
                        st.cfg.col_widths = DEFAULT_COL_WIDTHS;
                        st.cfg.col_order = DEFAULT_COL_ORDER;
                        st.cfg.show_quick_select_col = st.cfg.col_visible[1];
                        apply_column_layout_to_listview(&st);
                        st.save_config();
                        sync_menu_checks(&st);
                    }
                    apply_auto_fit_path_column(&app);
                    InvalidateRect(hwnd_list, null(), 0);
                }
            }
            0
        }
        WM_DROPFILES => {
            let hdrop = wparam as HDROP;
            let count = DragQueryFileW(hdrop, u32::MAX, null_mut(), 0);
            let dropped = if count > 0 {
                let len = DragQueryFileW(hdrop, 0, null_mut(), 0) as usize;
                let mut buf = vec![0u16; len + 1];
                DragQueryFileW(hdrop, 0, buf.as_mut_ptr(), (len + 1) as u32);
                let path_s = String::from_utf16_lossy(&buf[..len]);
                Some(path_s)
            } else {
                None
            };
            DragFinish(hdrop);
            if let Some(p_str) = dropped {
                let p = Path::new(&p_str);
                let query = if p.is_dir() {
                    let clean = p_str.trim_end_matches(['\\', '/']);
                    if clean.contains(' ') {
                        format!("\"{clean}\\\" ")
                    } else {
                        format!("{clean}\\ ")
                    }
                } else {
                    p.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or(p_str)
                };
                let mut st = app.state.borrow_mut();
                {
                    let _guard = SuppressEnChangeGuard::enter(&st.suppress_en_change);
                    SetWindowTextW(st.hwnd_edit, wide(&query).as_ptr());
                }
                focus_search_select_all(&st);
                trigger_query(&mut st);
            }
            0
        }
        WM_EXPORT_DONE => {
            if lparam != 0 {
                let outcome = Box::from_raw(lparam as *mut ExportOutcome);
                let st = app.state.borrow();
                match outcome.result {
                    Ok(cnt) => {
                        let msg = st.i18n.tf(
                            "dlg.export.ok_msg",
                            &[
                                ("count", &cnt.to_string()),
                                ("path", &outcome.path.display().to_string()),
                            ],
                        );
                        show_modeless_notice(
                            &st,
                            "export_done",
                            st.i18n.t("dlg.export.ok_title"),
                            &msg,
                        );
                    }
                    Err(e) => {
                        let msg = st.i18n.tf(
                            "dlg.export.fail_msg",
                            &[
                                ("path", &outcome.path.display().to_string()),
                                ("err", &e.to_string()),
                            ],
                        );
                        show_modeless_notice(
                            &st,
                            "export_done",
                            st.i18n.t("dlg.export.title"),
                            &msg,
                        );
                    }
                }
            }
            0
        }
        WM_RESCAN_DONE => {
            if lparam != 0 {
                let outcome = Box::from_raw(lparam as *mut RescanOutcome);
                let mut st = app.state.borrow_mut();
                match outcome.result {
                    Ok(cnt) => {
                        let fstr = outcome.folder.to_string_lossy().into_owned();
                        if outcome.show_notice
                            && outcome.folder.is_dir()
                            && !st
                                .cfg
                                .custom_folders
                                .iter()
                                .any(|f| f.eq_ignore_ascii_case(&fstr))
                        {
                            st.cfg.custom_folders.push(fstr);
                            st.save_config();
                            restart_live_sync(&mut st);
                        }
                        st.snap.overlay_snap = st.overlay.snapshot();
                        st.snap.clear_cache();
                        if outcome.show_notice {
                            trigger_live_refresh_forced(&mut st);
                        } else {
                            trigger_live_refresh(&mut st);
                        }
                        update_status_bar(&mut st);
                        if outcome.show_notice {
                            let msg = st.i18n.tf(
                                "dlg.rescan.done_msg",
                                &[
                                    ("count", &cnt.to_string()),
                                    ("path", &outcome.folder.display().to_string()),
                                ],
                            );
                            show_modeless_notice(
                                &st,
                                "rescan_done",
                                st.i18n.t("dlg.rebuild.done_title"),
                                &msg,
                            );
                        }
                    }
                    Err(e) => {
                        if outcome.show_notice {
                            let msg = st
                                .i18n
                                .tf("dlg.rebuild.fail_msg", &[("err", &e.to_string())]);
                            show_modeless_notice(
                                &st,
                                "rescan_done",
                                st.i18n.t("dlg.rebuild.done_title"),
                                &msg,
                            );
                        }
                    }
                }
            }
            0
        }
        WM_EFU_LOADED => {
            if lparam != 0 {
                let paths = *Box::from_raw(lparam as *mut Vec<String>);
                let mut st = app.state.borrow_mut();
                st.loaded_efu_paths = paths;
                st.snap.overlay_snap = st.overlay.snapshot();
                st.snap.clear_cache();
                trigger_live_refresh_forced(&mut st);
                update_status_bar(&mut st);
            }
            0
        }
        WM_APPS_LOADED => {
            let mut st = app.state.borrow_mut();
            if !st.smoke_test && st.filter_idx == FILTER_APP_IDX {
                let to_prewarm: Vec<(String, shell::AppIconProbe)> = {
                    let cat = st.app_catalog.read().unwrap();
                    cat.entries
                        .iter()
                        .filter(|e| !e.query_only)
                        .take(64)
                        .map(|e| {
                            let probe = match &e.target {
                                apps::AppLaunchTarget::FilePath {
                                    launch_path,
                                    resolved_exe,
                                } => shell::AppIconProbe::FilePath {
                                    launch_path: launch_path.clone(),
                                    resolved_exe: resolved_exe.clone(),
                                },
                                apps::AppLaunchTarget::UwpAumid { aumid } => {
                                    shell::AppIconProbe::UwpAumid {
                                        aumid: aumid.clone(),
                                    }
                                }
                            };
                            (e.canonical_key.clone(), probe)
                        })
                        .collect()
                };
                if let Some(icons) = st.icons.as_mut() {
                    for (key, probe) in to_prewarm {
                        icons.prewarm_app_icon(&key, probe);
                    }
                }
            }
            if st.filter_idx == FILTER_APP_IDX {
                trigger_query(&mut st);
            }
            0
        }
        WM_APP_ICONS_READY => {
            let mut st = app.state.borrow_mut();
            let applied = st
                .icons
                .as_mut()
                .map(|ic| ic.drain_ready_icons())
                .unwrap_or(0);
            if applied > 0 && st.filter_idx == FILTER_APP_IDX {
                let _ = InvalidateRect(st.hwnd_list, null(), 0);
            }
            0
        }
        WM_APP_INDEX_SUPPLEMENT => {
            if lparam != 0 {
                let payload = *Box::from_raw(lparam as *mut AppIndexSupplementPayload);
                let mut st = app.state.borrow_mut();
                if st.filter_idx == FILTER_APP_IDX
                    && st.current_gen == payload.gen
                    && st.app_raw_query == payload.raw_query
                {
                    st.app_supplement_in_flight = false;
                    let prev_keys: Vec<String> = st
                        .app_hits
                        .iter()
                        .map(|h| h.entry.canonical_key.clone())
                        .collect();
                    let prev_sel_paths: Vec<String> = selected_items_info(&mut st)
                        .into_iter()
                        .map(|(_, p, _)| p)
                        .collect();
                    st.app_supplement_query = payload.raw_query.clone();
                    st.app_supplement_entries = payload.entries;
                    let new_hits = {
                        let cat = st.app_catalog.read().unwrap();
                        let rh = st.run_history.lock().unwrap_or_else(|e| e.into_inner());
                        let base_hits = cat.search_with_opts(
                            &payload.raw_query,
                            Some(&*rh),
                            st.cfg.app_sort_by_run_count,
                        );
                        apps::merge_supplement_hits_with_opts(
                            base_hits,
                            &st.app_supplement_entries,
                            &payload.raw_query,
                            Some(&*rh),
                            st.cfg.app_sort_by_run_count,
                        )
                    };
                    let same_order = new_hits.len() == prev_keys.len()
                        && new_hits
                            .iter()
                            .zip(prev_keys.iter())
                            .all(|(h, k)| h.entry.canonical_key == *k);
                    if same_order {
                        st.app_hits = new_hits;
                        st.best_run_hit = compute_app_best_run_hit(&st);
                        if st.pending_select_on_done {
                            st.pending_select_on_done = false;
                            if active_selected_rows(&st).is_empty() {
                                if let Some(r) = find_best_run_count_row(&st) {
                                    let align = st.cfg.enter_scroll_align;
                                    select_list_row_aligned(&mut st, r, Some(align));
                                    return 0;
                                }
                            }
                        }
                        update_status_bar(&mut st);
                        return 0;
                    }

                    st.app_hits = new_hits;
                    st.best_run_hit = compute_app_best_run_hit(&st);
                    let n = st.app_hits.len();
                    st.thumb_grid.set_item_count(n, false);
                    SendMessageW(
                        st.hwnd_list,
                        LVM_SETITEMCOUNT,
                        n,
                        (LVSICF_NOSCROLL | LVSICF_NOINVALIDATEALL) as LPARAM,
                    );
                    if n == 0 {
                        clear_list_selection(st.hwnd_list);
                        st.thumb_grid.clear_selection();
                        st.pending_select_on_done = false;
                    } else if !prev_sel_paths.is_empty() {
                        let _ = restore_app_selection_by_paths(&mut st, &prev_sel_paths);
                        st.pending_select_on_done = false;
                    } else if st.pending_select_on_done {
                        st.pending_select_on_done = false;
                        if let Some(r) = find_best_run_count_row(&st) {
                            let align = st.cfg.enter_scroll_align;
                            select_list_row_aligned(&mut st, r, Some(align));
                        }
                    }
                    let _ = InvalidateRect(st.hwnd_list, null(), 0);
                    if !st.hwnd_thumb.is_null() {
                        let _ = InvalidateRect(st.hwnd_thumb, null(), 0);
                    }
                    update_status_bar(&mut st);
                }
            }
            0
        }
        updater::WM_UPDATE_CHECK_DONE => {
            if lparam != 0 {
                let res = *Box::from_raw(lparam as *mut updater::UpdateCheckResult);
                enum UpdatePost {
                    ShowDialog(bool, i18n::I18n, Box<updater::ReleaseInfo>),
                    ShowNotice(&'static str, String, String),
                    None,
                }
                let post = {
                    let mut st = app.state.borrow_mut();
                    st.update_check_in_flight = false;
                    st.last_update_check_at = Some(std::time::Instant::now());
                    match res.outcome {
                        updater::UpdateCheckOutcome::Available(info) => {
                            let info = *info;
                            let tag_for_tip = info.tag_name.clone();
                            st.available_update = Some(info.clone());
                            apply_window_title_update_accent(st.hwnd_main, st.dark, true);
                            let gh = st.cfg.global_hotkey.clone();
                            if let Some(t) = st.tray.as_ref() {
                                t.set_update_tooltip(&gh, Some(&tag_for_tip));
                            }
                            rebuild_and_apply_menu(&mut st);
                            update_window_title(&st);
                            layout_children(&mut st);
                            sync_update_check_timer(&st, false, false);
                            if res.manual {
                                UpdatePost::ShowDialog(st.dark, st.i18n.clone(), Box::new(info))
                            } else {
                                UpdatePost::None
                            }
                        }
                        updater::UpdateCheckOutcome::UpToDate { latest_tag } => {
                            let had_badge = st.available_update.take().is_some();
                            if had_badge {
                                apply_window_title_update_accent(st.hwnd_main, st.dark, false);
                                let gh = st.cfg.global_hotkey.clone();
                                if let Some(t) = st.tray.as_ref() {
                                    t.set_update_tooltip(&gh, None);
                                }
                                rebuild_and_apply_menu(&mut st);
                                update_window_title(&st);
                                layout_children(&mut st);
                            }
                            sync_update_check_timer(&st, false, false);
                            if res.manual {
                                let cur = format!("v{APP_VERSION}");
                                let msg = st.i18n.tf(
                                    "upd.up_to_date.msg",
                                    &[("current", &cur), ("latest", &latest_tag)],
                                );
                                UpdatePost::ShowNotice(
                                    "update_check_status",
                                    st.i18n.t("upd.up_to_date.title").to_string(),
                                    msg,
                                )
                            } else {
                                UpdatePost::None
                            }
                        }
                        updater::UpdateCheckOutcome::Error(err) => {
                            sync_update_check_timer(&st, false, true);
                            if res.manual {
                                let msg = st.i18n.tf("upd.check_err.msg", &[("err", &err)]);
                                UpdatePost::ShowNotice(
                                    "update_check_status",
                                    st.i18n.t("upd.check_err.title").to_string(),
                                    msg,
                                )
                            } else {
                                UpdatePost::None
                            }
                        }
                    }
                };
                match post {
                    UpdatePost::ShowDialog(dark, i18n, info) => {
                        updater::show_update_dialog(hwnd, dark, &i18n, APP_VERSION, *info);
                    }
                    UpdatePost::ShowNotice(key, title, msg) => {
                        let st = app.state.borrow();
                        show_modeless_notice(&st, key, &title, &msg);
                    }
                    UpdatePost::None => {}
                }
            }
            0
        }
        updater::WM_UPDATE_READY_RESTART => {
            if lparam != 0 {
                let exe_box = Box::from_raw(lparam as *mut PathBuf);
                app.state.borrow_mut().pending_restart_exe = Some(*exe_box);
            }
            let _ = DestroyWindow(hwnd);
            0
        }
        WM_COPYDATA => {
            if lparam == 0 {
                return 0;
            }
            let cds = &*(lparam as *const COPYDATASTRUCT);
            if cds.dwData == COPYDATA_ACTIVATE {
                activate_window(hwnd);
                BringWindowToTop(hwnd);
                1
            } else if cds.dwData == COPYDATA_OPEN_FILE
                && cds.cbData > 0
                && cds.cbData <= 65_536
                && !cds.lpData.is_null()
            {
                let bytes = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
                let path_str = String::from_utf8_lossy(bytes).into_owned();
                if !path_str.trim().is_empty() {
                    open_external_file_in_lighthing(&app, Path::new(path_str.trim()));
                }
                1
            } else {
                0
            }
        }
        WM_HOTKEY => {
            match wparam as i32 {
                HOTKEY_TOGGLE_ID => {
                    if !try_hide_on_toggle_hotkey(hwnd, &app) {
                        activate_window(hwnd);
                        BringWindowToTop(hwnd);
                        let mut st = app.state.borrow_mut();
                        let switched_from_app = exit_app_filter_for_file_hotkey(&mut st);
                        focus_search_select_all(&st);
                        if switched_from_app {
                            st.sync_refresh_deferred = false;
                        } else {
                            flush_deferred_sync_if_live(&mut st, true);
                        }
                        schedule_preview_debounce(&st, true);
                    }
                }
                HOTKEY_SHOW_ID => {
                    activate_window(hwnd);
                    BringWindowToTop(hwnd);
                    let mut st = app.state.borrow_mut();
                    let switched_from_app = exit_app_filter_for_file_hotkey(&mut st);
                    focus_search_select_all(&st);
                    if switched_from_app {
                        st.sync_refresh_deferred = false;
                    } else {
                        flush_deferred_sync_if_live(&mut st, true);
                    }
                    schedule_preview_debounce(&st, true);
                }
                HOTKEY_NEW_ID => {
                    handle_command(&app, CMD_FILE_NEW_WINDOW);
                }
                HOTKEY_APP_TOGGLE_ID => {
                    if !try_hide_on_toggle_hotkey(hwnd, &app) {
                        activate_window(hwnd);
                        BringWindowToTop(hwnd);
                        let mut st = app.state.borrow_mut();
                        if st.filter_idx != FILTER_APP_IDX {
                            st.app_hotkey_prev_filter = Some(st.filter_idx);
                            set_filter_index(&mut st, FILTER_APP_IDX);
                        } else {
                            trigger_query(&mut st);
                        }
                        st.launched_from_app_hotkey = true;
                        focus_search_select_all(&st);
                    }
                }
                _ => {}
            }
            0
        }
        WM_TRAY => {
            let ev = lparam as u32;
            let (trigger_ev, new_win_tray, menu_info) = {
                let st = app.state.borrow();
                let trig = if st.cfg.single_click_tray {
                    0x0202 /* WM_LBUTTONUP */
                } else {
                    0x0203 /* WM_LBUTTONDBLCLK */
                };
                let menu = if ev == 0x0205 {
                    st.tray.as_ref().map(|t| {
                        (
                            t.hwnd(),
                            st.i18n.t("tray.show").to_string(),
                            st.i18n.t("tray.exit").to_string(),
                        )
                    })
                } else {
                    None
                };
                (trig, st.cfg.new_window_from_tray, menu)
            };
            if ev == trigger_ev {
                if new_win_tray && IsWindowVisible(hwnd) != 0 {
                    handle_command(&app, CMD_FILE_NEW_WINDOW);
                } else {
                    activate_window(hwnd);
                    let mut st = app.state.borrow_mut();
                    focus_search_select_all(&st);
                    flush_deferred_sync_if_live(&mut st, true);
                    schedule_preview_debounce(&st, true);
                }
            } else if ev == 0x0205 /* WM_RBUTTONUP */ {
                if let Some((tray_hwnd, show_lbl, exit_lbl)) = menu_info {
                    tray::TrayHandle::show_context_menu_for_hwnd(tray_hwnd, &show_lbl, &exit_lbl);
                }
            }
            0
        }
        WM_NOTIFY => {
            let hdr = &*(lparam as *const NMHDR);
            if hdr.idFrom == ID_LIST {
                match hdr.code {
                    NM_CUSTOMDRAW => {
                        let cd = &mut *(lparam as *mut NMLVCUSTOMDRAW);
                        let chrome = app.chrome.get();
                        match cd.nmcd.dwDrawStage {
                            CDDS_PREPAINT => {
                                if let Ok(st) = app.state.try_borrow() {
                                    if st.rebuild_busy.load(Ordering::Relaxed)
                                        && st.snap.result.visible_count() == 0
                                        && st.filter_idx != FILTER_APP_IDX
                                    {
                                        return (CDRF_NOTIFYITEMDRAW | CDRF_NOTIFYPOSTPAINT)
                                            as LRESULT;
                                    }
                                }
                                return CDRF_NOTIFYITEMDRAW as LRESULT;
                            }
                            CDDS_POSTPAINT => {
                                if let Ok(st) = app.state.try_borrow() {
                                    if st.rebuild_busy.load(Ordering::Relaxed)
                                        && st.snap.result.visible_count() == 0
                                        && st.filter_idx != FILTER_APP_IDX
                                    {
                                        let mut rc: RECT = std::mem::zeroed();
                                        GetClientRect(chrome.hwnd_list, &mut rc);
                                        let mut hdr_h = 0i32;
                                        if !chrome.hwnd_header.is_null() {
                                            let mut hrc: RECT = std::mem::zeroed();
                                            GetWindowRect(chrome.hwnd_header, &mut hrc);
                                            hdr_h = (hrc.bottom - hrc.top).max(0);
                                        }
                                        let draw_rc = RECT {
                                            left: rc.left,
                                            top: (rc.top + hdr_h).min(rc.bottom),
                                            right: rc.right,
                                            bottom: rc.bottom,
                                        };
                                        if draw_rc.bottom > draw_rc.top + 40 {
                                            let hdc = cd.nmcd.hdc;
                                            let saved = SaveDC(hdc);
                                            FillRect(hdc, &draw_rc, st.brush_list_bg);
                                            SetBkMode(hdc, TRANSPARENT as i32);
                                            let dpi = window_dpi(hwnd);
                                            let stage =
                                                st.rebuild_stage.load(Ordering::Acquire);
                                            let scanned =
                                                st.rebuild_scanned.load(Ordering::Relaxed);
                                            let elapsed = st
                                                .rebuild_started
                                                .map_or(0.0, |t| t.elapsed().as_secs_f64());
                                            let title = st.i18n.t("empty.rebuild.title");
                                            let detail = format_rebuild_status_text(
                                                &st.i18n, stage, scanned, elapsed,
                                            );
                                            let show_uac = stage == REBUILD_STAGE_UAC;
                                            let line_h = scale(24, dpi);
                                            let total_h =
                                                line_h * if show_uac { 3 } else { 2 };
                                            let top_y = draw_rc.top
                                                + ((draw_rc.bottom - draw_rc.top - total_h)
                                                    / 2)
                                                    .max(scale(16, dpi));

                                            if !st.font_bold.is_null() {
                                                SelectObject(hdc, st.font_bold as _);
                                            }
                                            SetTextColor(hdc, st.pal.list_fg);
                                            let mut r1 = RECT {
                                                left: draw_rc.left + scale(16, dpi),
                                                top: top_y,
                                                right: draw_rc.right - scale(16, dpi),
                                                bottom: top_y + line_h,
                                            };
                                            let mut wt = wide(title);
                                            DrawTextW(
                                                hdc,
                                                wt.as_mut_ptr(),
                                                -1,
                                                &mut r1,
                                                DT_CENTER | DT_SINGLELINE | DT_NOPREFIX,
                                            );

                                            if !st.font.is_null() {
                                                SelectObject(hdc, st.font as _);
                                            }
                                            SetTextColor(hdc, st.pal.key_fg);
                                            let mut r2 = RECT {
                                                left: r1.left,
                                                top: top_y + line_h,
                                                right: r1.right,
                                                bottom: top_y + line_h * 2,
                                            };
                                            let mut wd = wide(&detail);
                                            DrawTextW(
                                                hdc,
                                                wd.as_mut_ptr(),
                                                -1,
                                                &mut r2,
                                                DT_CENTER | DT_SINGLELINE | DT_NOPREFIX,
                                            );

                                            if show_uac {
                                                let mut r3 = RECT {
                                                    left: r1.left,
                                                    top: top_y + line_h * 2,
                                                    right: r1.right,
                                                    bottom: top_y + line_h * 3,
                                                };
                                                let mut wu =
                                                    wide(st.i18n.t("empty.rebuild.uac_hint"));
                                                DrawTextW(
                                                    hdc,
                                                    wu.as_mut_ptr(),
                                                    -1,
                                                    &mut r3,
                                                    DT_CENTER | DT_SINGLELINE | DT_NOPREFIX,
                                                );
                                            }
                                            RestoreDC(hdc, saved);
                                        }
                                    }
                                }
                                return CDRF_DODEFAULT as LRESULT;
                            }
                            CDDS_ITEMPREPAINT => {
                                let row = cd.nmcd.dwItemSpec;
                                let is_sel = !chrome.hwnd_list.is_null()
                                    && SendMessageW(
                                        chrome.hwnd_list,
                                        LVM_GETITEMSTATE,
                                        row,
                                        LVIS_SELECTED as LPARAM,
                                    ) != 0;
                                let Ok(st) = app.state.try_borrow() else {
                                    if app.list_paint_depth.get() > 0 {
                                        schedule_paint_retry(hwnd, &app, DEFER_INVALIDATE_LIST);
                                    }
                                    return CDRF_DODEFAULT as LRESULT;
                                };
                                cd.nmcd.uItemState &= !(CDIS_SELECTED | CDIS_HOT);
                                if is_sel {
                                    cd.clrTextBk = if GetFocus() == chrome.hwnd_list {
                                        st.pal.sel_bg
                                    } else {
                                        st.pal.sel_unfocused_bg
                                    };
                                    cd.clrText = st.pal.sel_fg;
                                } else {
                                    let is_alt =
                                        is_alt_list_row(row, st.zebra_parity_xor, st.cfg.alternate_row_color);
                                    cd.clrTextBk = if is_alt {
                                        st.pal.list_alt_bg
                                    } else {
                                        st.pal.list_bg
                                    };
                                    cd.clrText = st.pal.list_fg;
                                }
                                return CDRF_NOTIFYSUBITEMDRAW as LRESULT;
                            }
                            s if s == (CDDS_ITEMPREPAINT | CDDS_SUBITEM) => {
                                let row = cd.nmcd.dwItemSpec;
                                let is_sel = !chrome.hwnd_list.is_null()
                                    && SendMessageW(
                                        chrome.hwnd_list,
                                        LVM_GETITEMSTATE,
                                        row,
                                        LVIS_SELECTED as LPARAM,
                                    ) != 0;
                                let want_alt_fill = !is_sel
                                    && app.list_paint_depth.get() > 0
                                    && app.state.try_borrow().ok().is_some_and(|s| {
                                        is_alt_list_row(
                                            row,
                                            s.zebra_parity_xor,
                                            s.cfg.alternate_row_color,
                                        )
                                    });
                                let cell_rc = if (is_sel || want_alt_fill)
                                    && app.list_paint_depth.get() > 0
                                {
                                    list_subitem_cell_rect(
                                        chrome.hwnd_list,
                                        chrome.hwnd_header,
                                        row,
                                        cd.iSubItem,
                                    )
                                } else {
                                    None
                                };
                                let Ok(st) = app.state.try_borrow() else {
                                    if app.list_paint_depth.get() > 0 {
                                        schedule_paint_retry(hwnd, &app, DEFER_INVALIDATE_LIST);
                                    }
                                    return CDRF_DODEFAULT as LRESULT;
                                };
                                let is_alt = !is_sel
                                    && is_alt_list_row(
                                        row,
                                        st.zebra_parity_xor,
                                        st.cfg.alternate_row_color,
                                    );
                                let is_cut = if !st.cut_paths.is_empty() {
                                    if st.filter_idx == FILTER_APP_IDX {
                                        st.app_hits.get(row).is_some_and(|h| {
                                            st.cut_paths.contains(
                                                &h.entry.launch_full_path().to_lowercase(),
                                            )
                                        })
                                    } else {
                                        st.snap
                                            .cache
                                            .get(row & 255)
                                            .and_then(|o| o.as_ref())
                                            .filter(|(r, _)| *r == row)
                                            .is_some_and(|(_, h)| {
                                                let full = if h.path.is_empty() {
                                                    h.name.clone()
                                                } else if h.path.ends_with('\\') {
                                                    format!("{}{}", h.path, h.name)
                                                } else {
                                                    format!("{}\\{}", h.path, h.name)
                                                };
                                                st.cut_paths.contains(&full.to_lowercase())
                                            })
                                    }
                                } else {
                                    false
                                };
                                cd.nmcd.uItemState &= !(CDIS_SELECTED | CDIS_HOT);
                                if is_sel {
                                    let focused = GetFocus() == chrome.hwnd_list;
                                    cd.clrTextBk = if focused {
                                        st.pal.sel_bg
                                    } else {
                                        st.pal.sel_unfocused_bg
                                    };
                                    cd.clrText = if is_cut {
                                        st.pal.cut_fg
                                    } else if cd.iSubItem == 1 {
                                        st.pal.sel_key_fg
                                    } else {
                                        st.pal.sel_fg
                                    };
                                    if let Some(cell_rc) = cell_rc {
                                        let bg_brush = if focused {
                                            st.brush_sel_bg
                                        } else {
                                            st.brush_sel_unfocused_bg
                                        };
                                        FillRect(cd.nmcd.hdc, &cell_rc, bg_brush);
                                    }
                                } else {
                                    cd.clrTextBk = if is_alt {
                                        st.pal.list_alt_bg
                                    } else {
                                        st.pal.list_bg
                                    };
                                    cd.clrText = if is_cut {
                                        st.pal.cut_fg
                                    } else if cd.iSubItem == 1 {
                                        st.pal.key_fg
                                    } else {
                                        st.pal.list_fg
                                    };
                                    if is_alt {
                                        if let Some(cell_rc) = cell_rc {
                                            FillRect(cd.nmcd.hdc, &cell_rc, st.brush_list_alt_bg);
                                        }
                                    }
                                }
                                if app.list_paint_depth.get() > 0
                                    && is_subitem_highlight_active(&st, cd.iSubItem)
                                {
                                    return (CDRF_NEWFONT | CDRF_NOTIFYPOSTPAINT) as LRESULT;
                                }
                                return CDRF_NEWFONT as LRESULT;
                            }
                            s if s == (CDDS_ITEMPOSTPAINT | CDDS_SUBITEM) => {
                                if app.list_paint_depth.get() == 0
                                    || (cd.iSubItem != 0 && cd.iSubItem != 4)
                                {
                                    return CDRF_DODEFAULT as LRESULT;
                                }
                                let hl_active = match app.state.try_borrow() {
                                    Ok(st) => is_subitem_highlight_active(&st, cd.iSubItem),
                                    Err(_) => {
                                        schedule_paint_retry(hwnd, &app, DEFER_INVALIDATE_LIST);
                                        return CDRF_DODEFAULT as LRESULT;
                                    }
                                };
                                if !hl_active {
                                    return CDRF_DODEFAULT as LRESULT;
                                }
                                let row = cd.nmcd.dwItemSpec;
                                let col = cd.iSubItem;
                                let Some((hl_rc, is_selected)) = list_label_highlight_rect(
                                    chrome.hwnd_list,
                                    chrome.hwnd_main,
                                    row,
                                    col,
                                ) else {
                                    return CDRF_DODEFAULT as LRESULT;
                                };
                                let Ok(mut st) = app.state.try_borrow_mut() else {
                                    schedule_paint_retry(hwnd, &app, DEFER_INVALIDATE_LIST);
                                    return CDRF_DODEFAULT as LRESULT;
                                };
                                if is_subitem_highlight_active(&st, col) {
                                    let is_alt = !is_selected
                                        && is_alt_list_row(
                                            row,
                                            st.zebra_parity_xor,
                                            st.cfg.alternate_row_color,
                                        );
                                    let is_cut = if !st.cut_paths.is_empty() {
                                        if st.filter_idx == FILTER_APP_IDX {
                                            st.app_hits.get(row).is_some_and(|h| {
                                                st.cut_paths.contains(
                                                    &h.entry.launch_full_path().to_lowercase(),
                                                )
                                            })
                                        } else {
                                            let full_low = st.snap.get_row(row).map(|h| {
                                                let full = if h.path.is_empty() {
                                                    h.name.clone()
                                                } else if h.path.ends_with('\\') {
                                                    format!("{}{}", h.path, h.name)
                                                } else {
                                                    format!("{}\\{}", h.path, h.name)
                                                };
                                                full.to_lowercase()
                                            });
                                            full_low.is_some_and(|p| st.cut_paths.contains(&p))
                                        }
                                    } else {
                                        false
                                    };
                                    let text_opt = if st.filter_idx == FILTER_APP_IDX {
                                        if col == 0 {
                                            st.app_hits.get(row).map(|h| h.entry.display_name.clone())
                                        } else {
                                            None
                                        }
                                    } else {
                                        st.snap.get_row(row).map(|h| {
                                            if col == 0 {
                                                h.name.clone()
                                            } else {
                                                h.path.clone()
                                            }
                                        })
                                    };
                                    if let Some(text) = text_opt {
                                        draw_highlighted_subitem(
                                            &st,
                                            cd.nmcd.hdc,
                                            &hl_rc,
                                            is_selected,
                                            is_alt,
                                            is_cut,
                                            col == 4,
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
                        if di.item.iItem < 0 {
                            return 0;
                        }
                        let row = di.item.iItem as usize;
                        let col = di.item.iSubItem;
                        let can_write_text = (di.item.mask & LVIF_TEXT) != 0
                            && !di.item.pszText.is_null()
                            && di.item.cchTextMax > 0;
                        let painting = app.list_paint_depth.get() > 0;
                        let hwnd_list = app.chrome.get().hwnd_list;
                        let top = if !hwnd_list.is_null() && (!painting || (col == 1 && can_write_text)) {
                            SendMessageW(hwnd_list, LVM_GETTOPINDEX, 0, 0).max(0) as usize
                        } else {
                            0
                        };
                        if !painting && !hwnd_list.is_null() {
                            let page = SendMessageW(hwnd_list, LVM_GETCOUNTPERPAGE, 0, 0).max(1) as usize;
                            if !is_row_near_viewport(row, top, page) {
                                let sel_or_focus = SendMessageW(
                                    hwnd_list,
                                    LVM_GETITEMSTATE,
                                    row,
                                    (LVIS_SELECTED | LVIS_FOCUSED) as LPARAM,
                                ) != 0;
                                if !sel_or_focus {
                                    if can_write_text {
                                        *di.item.pszText = 0;
                                    }
                                    return 0;
                                }
                            }
                        }
                        let Ok(mut st) = app.state.try_borrow_mut() else {
                            if painting {
                                schedule_paint_retry(hwnd, &app, DEFER_INVALIDATE_LIST);
                            }
                            return 0;
                        };
                        if is_hidden_dispinfo_col(col, &st.cfg.col_visible) {
                            if can_write_text {
                                *di.item.pszText = 0;
                            }
                            return 0;
                        }
                        if !app.in_deferred_repaint.get() {
                            app.paint_retry_count.set(0);
                        }
                        if col == 1 {
                            if can_write_text {
                                let ch_str = if row >= top
                                    && (row - top) < QUICK_KEY_CHARS.len()
                                    && st.cfg.show_quick_select_col
                                {
                                    let ch = QUICK_KEY_CHARS[row - top] as char;
                                    ch.to_string()
                                } else {
                                    String::new()
                                };
                                st.snap.disp_buf.clear();
                                st.snap.disp_buf.extend(ch_str.encode_utf16());
                                st.snap.disp_buf.push(0);
                                let max_ch = (di.item.cchTextMax as usize).min(st.snap.disp_buf.len());
                                if max_ch > 0 {
                                    std::ptr::copy_nonoverlapping(
                                        st.snap.disp_buf.as_ptr(),
                                        di.item.pszText,
                                        max_ch - 1,
                                    );
                                    *di.item.pszText.add(max_ch - 1) = 0;
                                }
                            }
                            return 0;
                        }

                        if st.filter_idx == FILTER_APP_IDX {
                            let st = &mut *st;
                            if let Some(hit) = st.app_hits.get(row) {
                                if col == 0 && (di.item.mask & LVIF_IMAGE) != 0 {
                                    if let Some(icons) = st.icons.as_mut() {
                                        di.item.iImage = icons.app_icon_nonblocking(
                                            &hit.entry.canonical_key,
                                            || match &hit.entry.target {
                                                apps::AppLaunchTarget::FilePath {
                                                    launch_path,
                                                    resolved_exe,
                                                } => shell::AppIconProbe::FilePath {
                                                    launch_path: launch_path.clone(),
                                                    resolved_exe: resolved_exe.clone(),
                                                },
                                                apps::AppLaunchTarget::UwpAumid { aumid } => {
                                                    shell::AppIconProbe::UwpAumid {
                                                        aumid: aumid.clone(),
                                                    }
                                                }
                                            },
                                        );
                                    }
                                }
                                if can_write_text {
                                    st.snap.disp_buf.clear();
                                    match col {
                                        0 => st.snap.disp_buf.extend(hit.entry.display_name.encode_utf16()),
                                        2 => {
                                            let sz_s = format_size(hit.entry.size, false);
                                            st.snap.disp_buf.extend(sz_s.encode_utf16());
                                        }
                                        3 => {
                                            if hit.entry.mtime_sec > 0 {
                                                let mt_s = format_mtime(
                                                    hit.entry.mtime_sec.clamp(0, u32::MAX as i64) as u32,
                                                );
                                                st.snap.disp_buf.extend(mt_s.encode_utf16());
                                            }
                                        }
                                        4 => st.snap.disp_buf.extend(hit.entry.display_path.encode_utf16()),
                                        5 => {
                                            if let apps::AppLaunchTarget::FilePath { launch_path, .. } =
                                                &hit.entry.target
                                            {
                                                if let Some(ext) = std::path::Path::new(launch_path)
                                                    .file_name()
                                                    .and_then(|n| n.to_str())
                                                    .and_then(|n| n.rsplit_once('.'))
                                                    .filter(|(s, e)| !s.is_empty() && !e.is_empty())
                                                    .map(|(_, e)| e.to_ascii_lowercase())
                                                {
                                                    st.snap.disp_buf.extend(ext.encode_utf16());
                                                }
                                            }
                                        }
                                        7 => {
                                            let lp = hit.entry.launch_full_path();
                                            let cnt = {
                                                let rh = st
                                                    .run_history
                                                    .lock()
                                                    .unwrap_or_else(|e| e.into_inner());
                                                rh.count_of(&lp).max(rh.count_of(&hit.entry.canonical_key))
                                            };
                                            if cnt > 0 {
                                                st.snap.disp_buf.extend(cnt.to_string().encode_utf16());
                                            }
                                        }
                                        _ => {}
                                    }
                                    st.snap.disp_buf.push(0);
                                    let max_ch =
                                        (di.item.cchTextMax as usize).min(st.snap.disp_buf.len());
                                    if max_ch > 0 {
                                        std::ptr::copy_nonoverlapping(
                                            st.snap.disp_buf.as_ptr(),
                                            di.item.pszText,
                                            max_ch - 1,
                                        );
                                        *di.item.pszText.add(max_ch - 1) = 0;
                                    }
                                }
                            }
                        } else if let Some(hit) = st.snap.get_row(row).cloned() {
                            if col == 0 && (di.item.mask & LVIF_IMAGE) != 0 {
                                if let Some(icons) = st.icons.as_mut() {
                                    di.item.iImage = icons.icon_for(&hit.name, hit.is_dir);
                                }
                            }
                            if can_write_text {
                                let text = match col {
                                    0 => hit.name,
                                    2 => format_size(hit.size, hit.is_dir),
                                    3 => format_mtime(hit.mtime_sec),
                                    4 => hit.path,
                                    5 => {
                                        if hit.is_dir {
                                            String::new()
                                        } else {
                                            hit.name
                                                .rsplit_once('.')
                                                .filter(|(s, e)| !s.is_empty() && !e.is_empty())
                                                .map(|(_, e)| e.to_string())
                                                .unwrap_or_default()
                                        }
                                    }
                                    6 | 9 => {
                                        let full = if hit.path.is_empty() {
                                            hit.name.clone()
                                        } else if hit.path.ends_with('\\') {
                                            format!("{}{}", hit.path, hit.name)
                                        } else {
                                            format!("{}\\{}", hit.path, hit.name)
                                        };
                                        let (created, attrs) = if let Some(&v) = st.meta_cache.get(&full) {
                                            v
                                        } else {
                                            if st.meta_cache.len() >= 2048 {
                                                st.meta_cache.clear();
                                            }
                                            let v = query_file_created_and_attrs(&full).unwrap_or((0, 0));
                                            st.meta_cache.insert(full, v);
                                            v
                                        };
                                        if col == 6 {
                                            if created > 0 { format_mtime(created) } else { String::new() }
                                        } else if attrs != 0 {
                                            format_win_attributes(attrs)
                                        } else {
                                            String::new()
                                        }
                                    }
                                    7 => {
                                        let full = if hit.path.is_empty() {
                                            hit.name.clone()
                                        } else if hit.path.ends_with('\\') {
                                            format!("{}{}", hit.path, hit.name)
                                        } else {
                                            format!("{}\\{}", hit.path, hit.name)
                                        };
                                        let cnt = st
                                            .run_history
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .count_of(&full);
                                        if cnt > 0 { cnt.to_string() } else { String::new() }
                                    }
                                    8 => {
                                        let ext_key = if hit.is_dir {
                                            String::from("__DIR__")
                                        } else {
                                            hit.name
                                                .rsplit_once('.')
                                                .filter(|(s, e)| !s.is_empty() && !e.is_empty())
                                                .map(|(_, e)| format!(".{}", e.to_ascii_lowercase()))
                                                .unwrap_or_default()
                                        };
                                        if let Some(tname) = st.type_name_cache.get(&ext_key) {
                                            tname.clone()
                                        } else {
                                            if st.type_name_cache.len() >= 1024 {
                                                st.type_name_cache.clear();
                                            }
                                            let q = if hit.is_dir { "" } else { ext_key.as_str() };
                                            let tname = query_shell_type_name(q, hit.is_dir);
                                            st.type_name_cache.insert(ext_key, tname.clone());
                                            tname
                                        }
                                    }
                                    _ => String::new(),
                                };
                                st.snap.disp_buf.clear();
                                st.snap.disp_buf.extend(text.encode_utf16());
                                st.snap.disp_buf.push(0);
                                let max_ch =
                                    (di.item.cchTextMax as usize).min(st.snap.disp_buf.len());
                                if max_ch > 0 {
                                    std::ptr::copy_nonoverlapping(
                                        st.snap.disp_buf.as_ptr(),
                                        di.item.pszText,
                                        max_ch - 1,
                                    );
                                    *di.item.pszText.add(max_ch - 1) = 0;
                                }
                            }
                        }
                    }
                    LVN_ENDSCROLL => {
                        if app.suppress_list_sync_notify.get() {
                            return 0;
                        }
                        if let Ok(mut st) = app.state.try_borrow_mut() {
                            if st.cfg.show_quick_select_col {
                                InvalidateRect(st.hwnd_list, null(), 0);
                            }
                            flush_deferred_sync_if_live(&mut st, false);
                        } else {
                            schedule_paint_retry(hwnd, &app, DEFER_INVALIDATE_LIST);
                        }
                    }
                    LVN_COLUMNCLICK => {
                        let nmv = &*(lparam as *const NMLISTVIEW);
                        let new_sort = match nmv.iSubItem {
                            0 => SortKey::Name,
                            2 => SortKey::Size,
                            3 => SortKey::Modified,
                            4 => SortKey::Path,
                            _ => return 0,
                        };
                        let mut st = app.state.borrow_mut();
                        set_sort_column(&mut st, new_sort);
                    }
                    NM_CLICK => {
                        let nia = &*(lparam as *const NMITEMACTIVATE);
                        let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                        let shift = GetKeyState(VK_SHIFT as i32) < 0;
                        if !ctrl && !shift {
                            let open_req = {
                                let mut st = app.state.borrow_mut();
                                if st.cfg.single_click_open && nia.iItem >= 0 {
                                    commit_current_query_to_history(&mut st);
                                    row_full_path_and_meta(&mut st, nia.iItem as usize)
                                        .map(|(_, p, _)| p)
                                } else {
                                    None
                                }
                            };
                            if let Some(p) = open_req {
                                execute_open_path(&app, &p, OpenMode::Open);
                            }
                        }
                    }
                    NM_DBLCLK => {
                        let nia = &*(lparam as *const NMITEMACTIVATE);
                        let mut hti: LVHITTESTINFO = std::mem::zeroed();
                        hti.pt = nia.ptAction;
                        let open_req = {
                            let mut st = app.state.borrow_mut();
                            let hit_row = SendMessageW(
                                st.hwnd_list,
                                LVM_SUBITEMHITTEST,
                                0,
                                &mut hti as *mut _ as LPARAM,
                            );
                            let row_opt = if nia.iItem >= 0 {
                                Some(nia.iItem as usize)
                            } else if hit_row >= 0 {
                                Some(hit_row as usize)
                            } else {
                                None
                            };
                            let subitem = if hit_row >= 0 { hti.iSubItem } else { nia.iSubItem };
                            row_opt.and_then(|row| {
                                commit_current_query_to_history(&mut st);
                                row_full_path_and_meta(&mut st, row).map(|(_, p, _)| {
                                    let mode = if st.cfg.open_path_dblclk_path_col && subitem == 4 {
                                        OpenMode::Explorer
                                    } else {
                                        OpenMode::Open
                                    };
                                    (p, mode)
                                })
                            })
                        };
                        if let Some((p, mode)) = open_req {
                            execute_open_path(&app, &p, mode);
                        }
                    }
                    NM_RCLICK => {
                        let nia = &*(lparam as *const NMITEMACTIVATE);
                        if nia.iItem >= 0 {
                            let row = nia.iItem as usize;
                            {
                                let mut st = app.state.borrow_mut();
                                if !selected_rows(st.hwnd_list).contains(&row) {
                                    select_list_row(&mut st, row);
                                }
                                st.context_menu_open = true;
                            }
                            show_list_context_menu(&app);
                            {
                                let mut st = app.state.borrow_mut();
                                st.context_menu_open = false;
                                flush_deferred_sync_if_live(&mut st, false);
                            }
                        }
                    }
                    LVN_ITEMCHANGED => {
                        if app.suppress_list_sync_notify.get() {
                            return 0;
                        }
                        if let Ok(mut st) = app.state.try_borrow_mut() {
                            let has_sel = has_active_selection(&st);
                            st.manual_selection = has_sel;
                            if has_sel {
                                if st.sync_refresh_timer_armed {
                                    let _ = KillTimer(hwnd, TIMER_SYNC_REFRESH);
                                    st.sync_refresh_timer_armed = false;
                                    st.sync_refresh_deferred = true;
                                }
                            } else {
                                flush_deferred_sync_if_live(&mut st, false);
                            }
                            update_status_bar(&mut st);
                            schedule_preview_debounce(&st, false);
                        }
                    }
                    LVN_BEGINDRAG | LVN_BEGINRDRAG => {
                        let nmlv = &*(lparam as *const NMLISTVIEW);
                        let drag_opt = {
                            let mut st = app.state.borrow_mut();
                            if nmlv.iItem >= 0 {
                                let row = nmlv.iItem as usize;
                                if !selected_rows(st.hwnd_list).contains(&row) {
                                    select_list_row(&mut st, row);
                                }
                            }
                            let items = action_targets(&mut st, false);
                            if items.is_empty() {
                                None
                            } else {
                                let paths: Vec<String> =
                                    items.iter().map(|(_, p, _)| p.clone()).collect();
                                let cands: Vec<(String, bool)> =
                                    items.iter().map(|(_, p, d)| (p.clone(), *d)).collect();
                                st.context_menu_open = true;
                                Some((st.hwnd_main, paths, cands))
                            }
                        };
                        if let Some((hwnd_main, paths, cands)) = drag_opt {
                            let effect = start_file_drag_drop(hwnd_main, &paths);
                            let mut st = app.state.borrow_mut();
                            st.context_menu_open = false;
                            if effect.is_some_and(|ef| (ef & DROPEFFECT_MOVE) != 0) {
                                st.pending_shell_reconcile_paths = cands.clone();
                                spawn_reconcile_paths(&st, cands);
                                SetTimer(hwnd, TIMER_SHELL_RECONCILE, 250, None);
                            } else {
                                flush_deferred_sync_if_live(&mut st, false);
                            }
                        }
                    }
                    LVN_KEYDOWN => {
                        let kd = &*(lparam as *const NMLVKEYDOWN);
                        if kd.wVKey == VK_DELETE {
                            let permanent = GetKeyState(VK_SHIFT as i32) < 0;
                            let mut st = app.state.borrow_mut();
                            let items = action_targets(&mut st, false);
                            let paths: Vec<String> =
                                items.iter().map(|(_, p, _)| p.clone()).collect();
                            let cands: Vec<(String, bool)> =
                                items.iter().map(|(_, p, d)| (p.clone(), *d)).collect();
                            spawn_delete_and_reconcile(&mut st, paths, cands, permanent);
                        } else if kd.wVKey == VK_F2 {
                            let shift = GetKeyState(VK_SHIFT as i32) < 0;
                            let batch = shift || {
                                let st = app.state.borrow();
                                active_selected_rows(&st).len() >= 2
                            };
                            if batch {
                                handle_command(&app, CMD_EDIT_BATCH_RENAME);
                            } else {
                                trigger_f2_rename(&app);
                            }
                        } else if kd.wVKey == VK_TAB {
                            let st = app.state.borrow_mut();
                            focus_search_select_all(&st);
                        } else {
                            let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                            if ctrl && kd.wVKey == b'A' as u16 {
                                handle_command(&app, CMD_EDIT_SELECT_ALL);
                            } else if ctrl && kd.wVKey == b'X' as u16 {
                                handle_command(&app, CMD_EDIT_CUT_FILE);
                            } else if ctrl && kd.wVKey == b'Z' as u16 {
                                handle_command(&app, CMD_EDIT_UNDO);
                            }
                        }
                    }
                    _ => {}
                }
            }
            0
        }
        WM_QUERY_DONE => {
            let t_qd = std::time::Instant::now();
            let payload = if lparam != 0 {
                Some(Box::from_raw(lparam as *mut QueryResultPayload))
            } else {
                None
            };
            if let Some(p) = payload {
                enum QueryDoneOutcome {
                    Ignore,
                    Handled,
                    Apply {
                        plan: Box<ListSyncPlan>,
                        stage: LPARAM,
                        is_refining: bool,
                        show_n: usize,
                        want_preview: bool,
                        immediate_preview: bool,
                    },
                }

                let hwnd_list_pre = app.chrome.get().hwnd_list;
                let metrics = if p.stage != STAGE_MODE_ONLY {
                    Some(capture_list_viewport_metrics(hwnd_list_pre, hwnd))
                } else {
                    None
                };

                let outcome = {
                    let mut st = app.state.borrow_mut();
                    if (wparam as u64) != st.current_gen || p.gen != st.current_gen {
                        QueryDoneOutcome::Ignore
                    } else if p.stage == STAGE_MODE_ONLY {
                        st.snap.mode_label = p.mode_label;
                        st.snap.total_items = p.total_items;
                        st.snap.last_ov_added = p.live_added;
                        st.snap.last_ov_deleted = p.live_deleted;
                        sync_menu_checks(&st);
                        update_status_bar(&mut st);
                        QueryDoneOutcome::Handled
                    } else {
                        let metrics = metrics.unwrap();
                        let is_thumb_cur =
                            st.cfg.view_mode == ViewMode::Thumbnails && !st.hwnd_thumb.is_null();
                        let has_sel_now = if is_thumb_cur {
                            !st.thumb_grid.selected_rows().is_empty()
                        } else {
                            !metrics.old_sel_rows.is_empty()
                        };
                        let scrolled_away_now = if is_thumb_cur {
                            st.thumb_grid.scroll_y() > 0
                        } else {
                            metrics.old_top > 0
                        };
                        if should_drop_inflight_live_update(
                            p.stage,
                            p.force_live_update,
                            has_sel_now,
                            scrolled_away_now,
                        ) {
                            st.sync_refresh_deferred = true;
                            QueryDoneOutcome::Ignore
                        } else {
                            let stage = p.stage;
                        let cap = if stage == STAGE_RESET && p.is_refining {
                            FAST_PREVIEW_CAP
                        } else {
                            VIRTUAL_ID_CAP
                        };
                        let want_anchor = stage == STAGE_LIVE_UPDATE
                            || (stage == STAGE_EXPAND
                                && !st.pending_select_on_done
                                && st.manual_selection);
                        let live_anchor = if want_anchor {
                            Some(capture_live_selection_anchor_with_metrics(&mut st, &metrics))
                        } else {
                            None
                        };
                        let old_vis_fps = if stage == STAGE_LIVE_UPDATE && !live_anchor.as_ref().is_some_and(|a| a.is_thumb) {
                            st.snap.visible_row_fps(metrics.old_top, metrics.page_rows + 1)
                        } else {
                            Vec::new()
                        };
                        let old_zebra_xor = st.zebra_parity_xor;
                        if stage == STAGE_RESET {
                            st.zebra_parity_xor = 0;
                            st.pending_scroll_after_refresh = None;
                            st.frozen_viewport_anchor = None;
                            st.frozen_above_delta = 0;
                            st.frozen_total_delta = 0;
                        } else if stage == STAGE_LIVE_UPDATE {
                            st.frozen_above_delta = 0;
                            st.frozen_total_delta = 0;
                        }

                        st.snap.overlay_snap = p.overlay_snap;
                        st.snap.set_result(p.result, &p.boosted_eids, cap);
                        st.snap.mode_label = p.mode_label;
                        st.snap.total_items = p.total_items;
                        st.snap.first_paint_ms = p.first_paint_ms;
                        st.snap.is_refining = p.is_refining;
                        st.snap.gen = p.gen;
                        st.snap.last_ov_added = p.live_added;
                        st.snap.last_ov_deleted = p.live_deleted;
                        st.best_run_hit = p.best_run_hit;
                        st.best_run_eid = p.best_run_eid;

                        let show_n = st.snap.visible_count();
                        let is_refining = st.snap.is_refining;

                        if stage == STAGE_LIVE_UPDATE {
                            st.thumb_grid.set_item_count(show_n, false);
                            let explicit = std::mem::take(&mut st.preserved_sel_paths);
                            let anchor = live_anchor.unwrap();
                            let is_thumb = anchor.is_thumb;
                            let mut plan = compute_snap_live_sync(
                                &mut st,
                                &metrics,
                                &anchor,
                                &explicit,
                                show_n,
                                true,
                                &old_vis_fps,
                                old_zebra_xor,
                            );
                            let mut want_preview = false;
                            if st.pending_select_on_done {
                                st.pending_select_on_done = false;
                                if let Some(r) = find_best_run_count_row(&st) {
                                    st.manual_selection = true;
                                    want_preview = st.cfg.show_preview_panel;
                                    if is_thumb && !st.hwnd_thumb.is_null() {
                                        let hwnd_thumb = st.hwnd_thumb;
                                        let mut rc: RECT = std::mem::zeroed();
                                        GetClientRect(hwnd_thumb, &mut rc);
                                        let dpi = window_dpi(st.hwnd_main);
                                        st.thumb_grid.select_row_aligned(
                                            hwnd_thumb,
                                            r,
                                            rc.right - rc.left,
                                            rc.bottom - rc.top,
                                            dpi,
                                        );
                                        plan.select_aligned =
                                            Some((r, st.cfg.enter_scroll_align));
                                    } else {
                                        plan.clear_selection = true;
                                        plan.new_selection = None;
                                        plan.scroll_target_top = None;
                                        plan.select_aligned =
                                            Some((r, st.cfg.enter_scroll_align));
                                    }
                                }
                            }
                            QueryDoneOutcome::Apply {
                                plan: Box::new(plan),
                                stage,
                                is_refining,
                                show_n,
                                want_preview,
                                immediate_preview: false,
                            }
                        } else {
                            let is_thumb =
                                st.cfg.view_mode == ViewMode::Thumbnails && !st.hwnd_thumb.is_null();
                            st.thumb_grid.set_item_count(show_n, stage != STAGE_EXPAND);
                            let mut clear_selection = false;
                            let flags = if stage == STAGE_EXPAND {
                                (LVSICF_NOSCROLL | LVSICF_NOINVALIDATEALL) as LPARAM
                            } else {
                                if st.cfg.clear_selection_on_search {
                                    clear_selection = true;
                                    st.thumb_grid.clear_selection();
                                    st.manual_selection = false;
                                }
                                0
                            };

                            let mut plan = if stage == STAGE_EXPAND {
                                if let Some(ref anchor) = live_anchor {
                                    if !anchor.items.is_empty() {
                                        let mut p = compute_snap_live_sync(
                                            &mut st,
                                            &metrics,
                                            anchor,
                                            &[],
                                            show_n,
                                            false,
                                            &[],
                                            old_zebra_xor,
                                        );
                                        p.set_count_flags = Some(flags);
                                        p
                                    } else {
                                        ListSyncPlan {
                                            hwnd_list: st.hwnd_list,
                                            hwnd_thumb: st.hwnd_thumb,
                                            hwnd_main: st.hwnd_main,
                                            is_thumb,
                                            show_n,
                                            old_top: metrics.old_top,
                                            page_rows: metrics.page_rows,
                                            row_h: metrics.row_h,
                                            set_count_flags: Some(flags),
                                            old_sel_rows: metrics.old_sel_rows.clone(),
                                            old_focused: metrics.old_focused,
                                            clear_selection,
                                            new_selection: None,
                                            scroll_target_top: None,
                                            must_visible_row: None,
                                            select_aligned: None,
                                            client_repaint: LiveClientRepaint::Full,
                                            invalidate_thumb: is_thumb,
                                        }
                                    }
                                } else {
                                    ListSyncPlan {
                                        hwnd_list: st.hwnd_list,
                                        hwnd_thumb: st.hwnd_thumb,
                                        hwnd_main: st.hwnd_main,
                                        is_thumb,
                                        show_n,
                                        old_top: metrics.old_top,
                                        page_rows: metrics.page_rows,
                                        row_h: metrics.row_h,
                                        set_count_flags: Some(flags),
                                        old_sel_rows: metrics.old_sel_rows.clone(),
                                        old_focused: metrics.old_focused,
                                        clear_selection,
                                        new_selection: None,
                                        scroll_target_top: None,
                                        must_visible_row: None,
                                        select_aligned: None,
                                        client_repaint: LiveClientRepaint::Full,
                                        invalidate_thumb: is_thumb,
                                    }
                                }
                            } else {
                                ListSyncPlan {
                                    hwnd_list: st.hwnd_list,
                                    hwnd_thumb: st.hwnd_thumb,
                                    hwnd_main: st.hwnd_main,
                                    is_thumb,
                                    show_n,
                                    old_top: metrics.old_top,
                                    page_rows: metrics.page_rows,
                                    row_h: metrics.row_h,
                                    set_count_flags: Some(flags),
                                    old_sel_rows: metrics.old_sel_rows.clone(),
                                    old_focused: metrics.old_focused,
                                    clear_selection,
                                    new_selection: None,
                                    scroll_target_top: None,
                                    must_visible_row: None,
                                    select_aligned: None,
                                    client_repaint: LiveClientRepaint::Full,
                                    invalidate_thumb: is_thumb,
                                }
                            };

                            let mut want_preview = stage == STAGE_RESET && st.cfg.show_preview_panel;
                            let mut immediate_preview = false;
                            if (st.pending_open_select_path.is_some() || st.pending_open_focus_list)
                                && (stage == STAGE_RESET || stage == STAGE_EXPAND)
                            {
                                let target_opt = st.pending_open_select_path.clone();
                                if let Some(ref target_path) = target_opt {
                                    if let Some(r) = resolve_path_row_fast(&st.snap, target_path, show_n) {
                                        st.pending_open_select_path = None;
                                        st.pending_open_focus_list = false;
                                        st.manual_selection = true;
                                        immediate_preview = st.cfg.show_preview_panel;
                                        want_preview = false;
                                        if is_thumb && !st.hwnd_thumb.is_null() {
                                            let hwnd_thumb = st.hwnd_thumb;
                                            let mut rc: RECT = std::mem::zeroed();
                                            GetClientRect(hwnd_thumb, &mut rc);
                                            let dpi = window_dpi(st.hwnd_main);
                                            st.thumb_grid.select_row_aligned(
                                                hwnd_thumb,
                                                r,
                                                rc.right - rc.left,
                                                rc.bottom - rc.top,
                                                dpi,
                                            );
                                            plan.select_aligned = Some((r, EnterScrollAlign::Center));
                                        } else {
                                            plan.clear_selection = true;
                                            plan.new_selection = None;
                                            plan.select_aligned = Some((r, EnterScrollAlign::Center));
                                        }
                                    } else if !(stage == STAGE_RESET && is_refining) {
                                        st.pending_open_select_path = None;
                                        st.pending_open_focus_list = false;
                                        if show_n > 0 {
                                            st.manual_selection = true;
                                            immediate_preview = st.cfg.show_preview_panel;
                                            want_preview = false;
                                            if is_thumb && !st.hwnd_thumb.is_null() {
                                                let hwnd_thumb = st.hwnd_thumb;
                                                let mut rc: RECT = std::mem::zeroed();
                                                GetClientRect(hwnd_thumb, &mut rc);
                                                let dpi = window_dpi(st.hwnd_main);
                                                st.thumb_grid.select_row_aligned(
                                                    hwnd_thumb,
                                                    0,
                                                    rc.right - rc.left,
                                                    rc.bottom - rc.top,
                                                    dpi,
                                                );
                                                plan.select_aligned = Some((0, EnterScrollAlign::Top));
                                            } else {
                                                plan.clear_selection = true;
                                                plan.new_selection = None;
                                                plan.select_aligned = Some((0, EnterScrollAlign::Top));
                                            }
                                        }
                                    }
                                } else {
                                    st.pending_open_focus_list = false;
                                    if show_n > 0 {
                                        st.manual_selection = true;
                                        immediate_preview = st.cfg.show_preview_panel;
                                        want_preview = false;
                                        if is_thumb && !st.hwnd_thumb.is_null() {
                                            let hwnd_thumb = st.hwnd_thumb;
                                            let mut rc: RECT = std::mem::zeroed();
                                            GetClientRect(hwnd_thumb, &mut rc);
                                            let dpi = window_dpi(st.hwnd_main);
                                            st.thumb_grid.select_row_aligned(
                                                hwnd_thumb,
                                                0,
                                                rc.right - rc.left,
                                                rc.bottom - rc.top,
                                                dpi,
                                            );
                                            plan.select_aligned = Some((0, EnterScrollAlign::Top));
                                        } else {
                                            plan.clear_selection = true;
                                            plan.new_selection = None;
                                            plan.select_aligned = Some((0, EnterScrollAlign::Top));
                                        }
                                    }
                                }
                            } else if st.pending_select_on_done
                                && (stage == STAGE_RESET || stage == STAGE_EXPAND)
                            {
                                let wait_expand = stage == STAGE_RESET
                                    && is_refining
                                    && st.best_run_eid.is_some()
                                    && best_run_eid_in_result(&st).is_none();
                                if !wait_expand {
                                    st.pending_select_on_done = false;
                                    if let Some(r) = find_best_run_count_row(&st) {
                                        st.manual_selection = true;
                                        want_preview = st.cfg.show_preview_panel;
                                        if is_thumb && !st.hwnd_thumb.is_null() {
                                            let hwnd_thumb = st.hwnd_thumb;
                                            let mut rc: RECT = std::mem::zeroed();
                                            GetClientRect(hwnd_thumb, &mut rc);
                                            let dpi = window_dpi(st.hwnd_main);
                                            st.thumb_grid.select_row_aligned(
                                                hwnd_thumb,
                                                r,
                                                rc.right - rc.left,
                                                rc.bottom - rc.top,
                                                dpi,
                                            );
                                            plan.select_aligned =
                                                Some((r, st.cfg.enter_scroll_align));
                                        } else {
                                            plan.clear_selection = true;
                                            plan.new_selection = None;
                                            plan.select_aligned =
                                                Some((r, st.cfg.enter_scroll_align));
                                        }
                                    }
                                }
                            }

                            QueryDoneOutcome::Apply {
                                plan: Box::new(plan),
                                stage,
                                is_refining,
                                show_n,
                                want_preview,
                                immediate_preview,
                            }
                        }
                        }
                    }
                };

                match outcome {
                    QueryDoneOutcome::Ignore | QueryDoneOutcome::Handled => return 0,
                    QueryDoneOutcome::Apply {
                        plan,
                        stage,
                        is_refining,
                        show_n,
                        want_preview,
                        immediate_preview,
                    } => {
                        apply_list_sync_plan(&app, &plan);
                        let smoke_destroy = {
                            let mut st = app.state.borrow_mut();
                            update_status_bar(&mut st);
                            if immediate_preview {
                                refresh_preview_now(&mut st, true);
                            } else if want_preview {
                                schedule_preview_debounce(&st, false);
                            }
                            let ui_ms = t_qd.elapsed().as_secs_f64() * 1000.0;
                            if stage == STAGE_LIVE_UPDATE {
                                if ui_ms >= 20.0 {
                                    st.perf.log_ui_slow("live_update", ui_ms);
                                }
                            } else if !st.smoke_test && !is_refining {
                                let mem = ProcessMem::current();
                                st.perf.log_query(
                                    st.active_opts.query.chars().count(),
                                    st.active_opts.query.trim().is_empty(),
                                    false,
                                    &format!("{:?}", st.sort),
                                    st.pinyin,
                                    st.snap.first_paint_ms,
                                    st.snap.result.elapsed_ms,
                                    st.snap.result.total_hits,
                                    show_n,
                                    st.snap.result.blocks_scanned,
                                    st.snap.result.blocks_total,
                                    st.snap.result.ssd_bytes_read,
                                    mem.private_mib(),
                                );
                                if ui_ms >= 20.0 {
                                    st.perf.log_ui_slow("query_done", ui_ms);
                                }
                            }
                            if stage != STAGE_LIVE_UPDATE && st.smoke_test && !is_refining {
                                let mem = ProcessMem::current();
                                let eng = st.engine.read().unwrap();
                                let py_n = eng.pinyin_indexed_entries().unwrap_or(0);
                                let py_mib = eng.pinyin_memory_bytes() as f64 / 1048576.0;
                                drop(eng);
                                println!(
                                    "GUI_SMOKE_OK|{}|sort={:?}|asc={}|pinyin={}|py_n={}|py_mib={:.2}|total={}|hits={}|view={}|first_ms={:.2}|full_ms={:.2}|priv_mib={:.1}|ws_mib={:.1}",
                                    st.snap.mode_label,
                                    st.sort,
                                    st.ascending,
                                    st.pinyin,
                                    py_n,
                                    py_mib,
                                    st.snap.total_items,
                                    st.snap.result.total_hits,
                                    show_n,
                                    st.snap.first_paint_ms,
                                    st.snap.result.elapsed_ms,
                                    mem.private_mib(),
                                    mem.working_set_mib(),
                                );
                                true
                            } else {
                                false
                            }
                        };
                        if smoke_destroy {
                            DestroyWindow(hwnd);
                        }
                    }
                }
            }
            0
        }
        WM_DEFERRED_REPAINT => {
            let _guard = DeferredRepaintGuard::enter(&app.in_deferred_repaint);
            let flags = app.pending_defer_flags.replace(0);
            if (flags & DEFER_FRAMECHANGED) != 0 {
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
            if (flags & DEFER_CAPTURE_COLS) != 0 {
                let mut st = app.state.borrow_mut();
                capture_column_layout(&mut st);
                st.save_config();
            }
            if (flags & DEFER_FIT_PATH) != 0 {
                apply_auto_fit_path_column(&app);
            }
            if (flags & DEFER_REDRAW_MAIN) != 0 {
                RedrawWindow(
                    hwnd,
                    null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
                );
            } else if (flags & DEFER_INVALIDATE_LIST) != 0 {
                let hwnd_list = app
                    .state
                    .try_borrow()
                    .map(|st| st.hwnd_list)
                    .unwrap_or(null_mut());
                if !hwnd_list.is_null() {
                    InvalidateRect(hwnd_list, null(), 0);
                }
            }
            0
        }
        WM_RAM_REFRESH => {
            if IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 {
                if let Ok(mut st) = app.state.try_borrow_mut() {
                    update_status_bar(&mut st);
                }
            }
            0
        }
        WM_CLOSE => {
            let should_destroy = {
                let mut st = app.state.borrow_mut();
                capture_column_layout(&mut st);
                capture_window_geometry(&mut st, true);
                dismiss_shortcut_osd(&mut st);
                if st.cfg.run_in_background && st.tray.is_some() && !st.smoke_test {
                    hide_main_window(&mut st);
                    false
                } else {
                    true
                }
            };
            if should_destroy {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            dialogs::close_all_open_dialogs();
            release_shell_cache();
            {
                let mut st = app.state.borrow_mut();
                capture_column_layout(&mut st);
                capture_window_geometry(&mut st, true);
                dismiss_shortcut_osd(&mut st);
                st.osd = None;
                st.meta_cache.clear();
                st.type_name_cache.clear();
                st.thumb_grid.clear_and_reclaim();
                if let Some(p) = st.preview.as_mut() {
                    p.unload_and_clear();
                }
                if !st.hwnd_thumb.is_null() {
                    let _ = DestroyWindow(st.hwnd_thumb);
                    st.hwnd_thumb = null_mut();
                }
                *st.hwnd_slot.lock().unwrap_or_else(|e| e.into_inner()) = 0;
                let _ = KillTimer(hwnd, TIMER_DEBOUNCE);
                let _ = KillTimer(hwnd, TIMER_WARMUP);
                st.sync_refresh_timer_armed = false;
                let _ = KillTimer(hwnd, TIMER_SYNC_REFRESH);
                let _ = KillTimer(hwnd, TIMER_SYNC_PROGRESS);
                let _ = KillTimer(hwnd, TIMER_SHELL_RECONCILE);
                let _ = KillTimer(hwnd, TIMER_WSL_PROGRESS);
                let _ = KillTimer(hwnd, TIMER_PREVIEW_DEBOUNCE);
                let _ = KillTimer(hwnd, TIMER_HIST_COMMIT);
                let _ = KillTimer(hwnd, TIMER_FOLDER_RESCAN);
                let _ = KillTimer(hwnd, TIMER_UPDATE_CHECK);
                let _ = KillTimer(hwnd, TIMER_IDLE_RECLAIM);
                let _ = KillTimer(hwnd, TIMER_TRAY_RESTORE);
                if !st.smoke_test && st.cfg.enable_search_history {
                    commit_current_query_to_history(&mut st);
                    save_search_history(&st.search_history);
                }
                st.live_sync = None;
                st.tray = None;
                st.preview = None;
                if !st.hmenu_main.is_null() {
                    let _ = DestroyMenu(st.hmenu_main);
                    st.hmenu_main = null_mut();
                }
                if !st.status_icon.is_null() {
                    let _ = DestroyIcon(st.status_icon);
                    st.status_icon = null_mut();
                }
                if !st.hwnd_status_tip.is_null() {
                    let _ = DestroyWindow(st.hwnd_status_tip);
                    st.hwnd_status_tip = null_mut();
                }
                if !st.hwnd_splitter_tip.is_null() {
                    let _ = DestroyWindow(st.hwnd_splitter_tip);
                    st.hwnd_splitter_tip = null_mut();
                }
                if !st.hwnd_search_tip.is_null() {
                    let _ = DestroyWindow(st.hwnd_search_tip);
                    st.hwnd_search_tip = null_mut();
                }
                for f in [st.font, st.font_bold, st.font_micro_bold, st.font_pinyin] {
                    if !f.is_null() {
                        DeleteObject(f);
                    }
                }
                st.font = null_mut();
                st.font_bold = null_mut();
                st.font_micro_bold = null_mut();
                st.font_pinyin = null_mut();
                for b in [
                    st.brush_win_bg,
                    st.brush_edit_bg,
                    st.brush_sel_bg,
                    st.brush_sel_unfocused_bg,
                    st.brush_list_bg,
                    st.brush_list_alt_bg,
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
                st.brush_sel_unfocused_bg = null_mut();
                st.brush_list_bg = null_mut();
                st.brush_list_alt_bg = null_mut();
                st.brush_hl_bg = null_mut();
                st.brush_hdr_bg = null_mut();
                st.brush_hdr_hot_bg = null_mut();
                st.brush_hdr_border = null_mut();
                st.sync_chrome();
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

fn pick_index_file_dialog(owner: HWND, i18n: &I18n) -> Option<PathBuf> {
    let mut filter: Vec<u16> = "Lighthing Index (*.lthg)\0*.lthg\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    if !filter.ends_with(&[0, 0]) {
        filter.push(0);
        filter.push(0);
    }
    let title = wide(i18n.t("dlg.open_index.title"));
    let mut file_buf = vec![0u16; 32768];
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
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

unsafe fn send_copydata_to_existing(existing: HWND, kind: usize, payload: &[u8]) -> bool {
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(existing, &mut pid);
    if pid != 0 {
        let _ = AllowSetForegroundWindow(pid);
    }
    let cds = COPYDATASTRUCT {
        dwData: kind,
        cbData: payload.len() as u32,
        lpData: if payload.is_empty() {
            null_mut()
        } else {
            payload.as_ptr() as *mut std::ffi::c_void
        },
    };
    let mut res: usize = 0;
    let ok = SendMessageTimeoutW(
        existing,
        WM_COPYDATA,
        0,
        &cds as *const _ as LPARAM,
        SMTO_ABORTIFHUNG | SMTO_BLOCK,
        3000,
        &mut res,
    );
    ok != 0 && res == 1
}

fn ensure_external_dir_in_overlay(
    parent_dir: &Path,
    target_file: Option<&Path>,
    engine: &Arc<RwLock<HybridEngine>>,
    overlay: &Arc<SharedOverlay>,
) {
    let parent_str = parent_dir.to_string_lossy();
    let dir_in_base = {
        let eng = engine.read().unwrap();
        eng.find_dir_id_by_path(&parent_str).is_some()
    };
    let ov_snap = overlay.snapshot();
    let path_is_present = |p_str: &str| -> bool {
        let norm = lighthing_core::overlay::normalize_win_path(p_str);
        if norm.is_empty() {
            return false;
        }
        if ov_snap.has_live_added() {
            for idx in (0..ov_snap.added_len()).rev() {
                if let Some(de) = ov_snap.added_get(idx) {
                    if !de.deleted && de.full_path().eq_ignore_ascii_case(&norm) {
                        return true;
                    }
                }
            }
        }
        let base_ids = {
            let eng = engine.read().unwrap();
            eng.find_all_entry_ids_by_path(&norm)
        };
        base_ids.into_iter().any(|gid| !ov_snap.is_deleted(gid as usize))
    };

    struct PendingOverlayUpsert {
        path: String,
        is_dir: bool,
        size: Option<u64>,
        mtime_sec: u32,
        ext_id: u16,
        base_ids: Vec<u32>,
    }
    let mut to_upsert: Vec<PendingOverlayUpsert> = Vec::new();
    let collect_item = |p: &Path, out: &mut Vec<PendingOverlayUpsert>| {
        let s = p.to_string_lossy().into_owned();
        if path_is_present(&s) {
            return;
        }
        let ext_p = shell::extended_win_path(&s);
        let Ok(meta) = std::fs::symlink_metadata(&ext_p) else {
            return;
        };
        let is_dir = meta.is_dir();
        let size = (!is_dir).then_some(meta.len());
        let mtime_sec = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs().min(u32::MAX as u64) as u32);
        let leaf = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (ext_id, base_ids) = {
            let eng = engine.read().unwrap();
            let eid = if is_dir { 0 } else { eng.find_ext_id(&leaf) };
            let ids = eng.find_all_entry_ids_by_path(&s);
            (eid, ids)
        };
        out.push(PendingOverlayUpsert {
            path: s,
            is_dir,
            size,
            mtime_sec,
            ext_id,
            base_ids,
        });
    };

    if dir_in_base {
        if let Some(tf) = target_file {
            collect_item(tf, &mut to_upsert);
        }
    } else {
        const MAX_DIR_INJECT: usize = 5_000;
        let mut injected_target = false;
        let target_norm = target_file
            .map(|p| lighthing_core::overlay::normalize_win_path(&p.to_string_lossy()));
        if let Ok(rd) = std::fs::read_dir(shell::extended_win_path(&parent_str)) {
            for entry in rd.flatten().take(MAX_DIR_INJECT) {
                let p = entry.path();
                if let Some(ref tn) = target_norm {
                    let pn = lighthing_core::overlay::normalize_win_path(&p.to_string_lossy());
                    if pn.eq_ignore_ascii_case(tn) {
                        injected_target = true;
                    }
                }
                collect_item(&p, &mut to_upsert);
            }
        }
        if !injected_target {
            if let Some(tf) = target_file {
                collect_item(tf, &mut to_upsert);
            }
        }
    }

    if !to_upsert.is_empty() {
        overlay.mutate(|ov| {
            for item in &to_upsert {
                let _ = ov.apply_upsert_prepared(
                    &item.path,
                    item.is_dir,
                    item.size,
                    item.mtime_sec,
                    item.ext_id,
                    &item.base_ids,
                );
            }
        });
    }
}

fn open_external_file_in_lighthing(app: &Rc<GuiApp>, raw_path: &Path) {
    let norm = file_assoc::normalize_external_path(raw_path);
    if norm.as_os_str().is_empty() {
        return;
    }
    let (parent_dir, target_file_opt, target_path_buf) = if norm.is_dir() {
        (norm.clone(), None, None)
    } else {
        let Some(parent) = norm.parent() else {
            return;
        };
        let fp = norm.to_string_lossy().into_owned();
        (parent.to_path_buf(), Some(fp), Some(norm.clone()))
    };
    let query = file_assoc::build_parent_dir_query(&parent_dir);
    let (engine, overlay, hwnd_main) = {
        let st = app.state.borrow();
        (Arc::clone(&st.engine), Arc::clone(&st.overlay), st.hwnd_main)
    };
    ensure_external_dir_in_overlay(&parent_dir, target_path_buf.as_deref(), &engine, &overlay);

    {
        let mut st = app.state.borrow_mut();
        unsafe {
            KillTimer(st.hwnd_main, TIMER_DEBOUNCE);
        }
        st.debounce_pending = false;
        st.regex = false;
        st.launched_from_app_hotkey = false;
        st.app_hotkey_prev_filter = None;
        st.filter_idx = 0;
        st.cfg.filter_index = 0;
        unsafe {
            SendMessageW(st.hwnd_filter, CB_SETCURSEL, 0, 0);
            if !st.hwnd_filter.is_null() {
                InvalidateRect(st.hwnd_filter, null(), 1);
            }
            if !st.hwnd_chip.is_null() {
                InvalidateRect(st.hwnd_chip, null(), 1);
            }
            let _guard = SuppressEnChangeGuard::enter(&st.suppress_en_change);
            SetWindowTextW(st.hwnd_edit, wide(&query).as_ptr());
        }
        st.pending_open_select_path = target_file_opt;
        st.pending_open_focus_list = true;
        st.pending_select_on_done = false;
        st.manual_selection = false;
        st.sync_refresh_deferred = false;
        update_window_title(&st);
        sync_menu_checks(&st);
        layout_children(&mut st);
        trigger_query(&mut st);
    }

    set_preview_panel_visible(app, true);
    unsafe {
        activate_window(hwnd_main);
        BringWindowToTop(hwnd_main);
    }
}

fn main() {
    configure_mimalloc_for_desktop();
    register_heap_trim_hook(collect_mimalloc_heap);
    enable_dpi_awareness();
    configure_desktop_thread_pool();

    {
        let cli_args: Vec<String> = std::env::args().collect();
        if let Some(pos) = cli_args.iter().position(|a| a == "--build-ntfs-index") {
            let out_path = cli_args
                .get(pos + 1)
                .map(PathBuf::from)
                .unwrap_or_else(|| process::exit(2));
            let mut config_ini: Option<PathBuf> = None;
            let mut progress_file: Option<PathBuf> = None;
            let mut usn_out: Option<PathBuf> = None;
            let mut idx = 1usize;
            while idx < cli_args.len() {
                match cli_args[idx].as_str() {
                    "--config-ini" => {
                        idx += 1;
                        if idx < cli_args.len() {
                            config_ini = Some(PathBuf::from(&cli_args[idx]));
                        }
                    }
                    "--progress-file" => {
                        idx += 1;
                        if idx < cli_args.len() {
                            progress_file = Some(PathBuf::from(&cli_args[idx]));
                        }
                    }
                    "--usn-out" => {
                        idx += 1;
                        if idx < cli_args.len() {
                            usn_out = Some(PathBuf::from(&cli_args[idx]));
                        }
                    }
                    _ => {}
                }
                idx += 1;
            }
            match run_headless_ntfs_index_builder(
                &out_path,
                config_ini.as_deref(),
                progress_file.as_deref(),
                usn_out.as_deref(),
            ) {
                Ok(_) => process::exit(0),
                Err(e) => {
                    eprintln!("NTFS index build failed: {e}");
                    process::exit(1);
                }
            }
        }
        if cli_args.iter().any(|a| a == "--preview-host") {
            let exit_code = preview_host::run_preview_host_process();
            process::exit(exit_code);
        }
    }

    updater::cleanup_old_update_backup();
    let ole_ok = unsafe { OleInitialize(null()) >= 0 };
    let mut cfg = AppConfig::load();
    let i18n = I18n::load(&cfg.language);

    let args: Vec<String> = std::env::args().collect();
    let mut explicit_index: Option<PathBuf> = None;
    let mut mode = cfg.storage_mode;
    let mut sort = cfg.last_sort;
    let mut cli_sort_set = false;
    let mut cli_desc_set = false;
    let mut ascending = cfg.last_sort_ascending;
    let mut initial_query = String::new();
    let mut smoke_test = false;
    let mut new_window = false;
    let mut enable_ipc = true;
    let mut start_hidden = false;
    let mut updated_relaunch = false;
    let mut elevated_attempt = false;
    let mut pinyin = cfg.pinyin_search;
    let mut import_history: Option<Option<PathBuf>> = None;
    let mut open_file_target: Option<PathBuf> = None;
    let mut reg_file_assoc: Option<bool> = None;
    let mut reg_media_ctx: Option<bool> = None;

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--register-file-assoc" => reg_file_assoc = Some(true),
            "--unregister-file-assoc" => reg_file_assoc = Some(false),
            "--register-media-ctx" => reg_media_ctx = Some(true),
            "--unregister-media-ctx" => reg_media_ctx = Some(false),
            "--open-file" => {
                i += 1;
                if i < args.len() {
                    open_file_target = Some(PathBuf::from(args[i].trim().trim_matches('"')));
                }
            }
            arg if arg.starts_with("--open-file=") => {
                open_file_target = Some(PathBuf::from(arg[12..].trim().trim_matches('"')));
            }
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
                    cli_sort_set = true;
                    sort = match args[i].to_ascii_lowercase().as_str() {
                        "path" => SortKey::Path,
                        "size" => SortKey::Size,
                        "modified" | "dm" => SortKey::Modified,
                        _ => SortKey::Name,
                    };
                    ascending = match sort {
                        SortKey::Name | SortKey::Path => true,
                        SortKey::Size => !cfg.sort_size_desc_first,
                        SortKey::Modified => !cfg.sort_date_desc_first,
                    };
                }
            }
            "--desc" => {
                cli_desc_set = true;
                ascending = false;
            }
            "--query" => {
                i += 1;
                if i < args.len() {
                    initial_query = args[i].clone();
                }
            }
            "--pinyin" => pinyin = true,
            "--no-pinyin" => pinyin = false,
            "--smoke-test" => smoke_test = true,
            "--new-window" => new_window = true,
            "--no-ipc" => enable_ipc = false,
            "--minimized" | "--startup" => start_hidden = true,
            "--updated" => updated_relaunch = true,
            "--elevated-attempt" => elevated_attempt = true,
            "--search-folder" => {
                i += 1;
                if i < args.len() {
                    let trimmed = args[i].trim().trim_matches('"').trim_end_matches(['\\', '/']);
                    if !trimmed.is_empty() {
                        initial_query = format!("\"{trimmed}\" ");
                    }
                }
            }
            _ => {
                if open_file_target.is_none()
                    && initial_query.is_empty()
                    && file_assoc::looks_like_external_path_arg(&args[i])
                {
                    open_file_target = Some(PathBuf::from(args[i].trim().trim_matches('"')));
                }
            }
        }
        i += 1;
    }
    if open_file_target.is_some() {
        start_hidden = false;
    }
    if cli_desc_set {
        ascending = false;
    }
    if smoke_test && !cli_sort_set {
        sort = SortKey::Name;
        ascending = !cli_desc_set;
    }

    if reg_file_assoc.is_some() || reg_media_ctx.is_some() {
        let is_zh = i18n.lang_code().starts_with("zh");
        let mut reg_err: Option<String> = None;
        if let Some(en) = reg_file_assoc {
            if let Err(code) = file_assoc::set_file_assoc_registered(en, is_zh) {
                reg_err = Some(format!("set_file_assoc_registered({en}) failed: error {code}"));
            }
        }
        if reg_err.is_none() {
            if let Some(en) = reg_media_ctx {
                if let Err(code) = file_assoc::set_media_context_menu(en, is_zh) {
                    reg_err = Some(format!("set_media_context_menu({en}) failed: error {code}"));
                }
            }
        }
        if ole_ok {
            unsafe {
                OleUninitialize();
            }
        }
        if let Some(e) = reg_err {
            attach_parent_console_if_needed();
            eprintln!("{e}");
            process::exit(1);
        }
        return;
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
    if !smoke_test && !new_window && !updated_relaunch && import_history.is_none() {
        let existing = unsafe { FindWindowW(cls_name.as_ptr(), null()) };
        if !existing.is_null() {
            let handed_off = if let Some(ref target) = open_file_target {
                let norm = file_assoc::normalize_external_path(target);
                let s = norm.to_string_lossy();
                unsafe { send_copydata_to_existing(existing, COPYDATA_OPEN_FILE, s.as_bytes()) }
            } else if initial_query.is_empty() {
                unsafe { send_copydata_to_existing(existing, COPYDATA_ACTIVATE, &[]) }
            } else {
                false
            };
            if handed_off {
                if ole_ok {
                    unsafe {
                        OleUninitialize();
                    }
                }
                return;
            }
        }
    }

    if !smoke_test
        && import_history.is_none()
        && cfg.run_as_administrator
        && !config::is_process_elevated()
        && !elevated_attempt
    {
        let mut fwd_args: Vec<String> = args.iter().skip(1).cloned().collect();
        fwd_args.push(String::from("--elevated-attempt"));
        if config::relaunch_as_administrator(&fwd_args).is_ok() {
            if ole_ok {
                unsafe {
                    OleUninitialize();
                }
            }
            return;
        }
    }

    let mutex_handle = if !smoke_test && !new_window {
        unsafe {
            let max_tries = if updated_relaunch { 25 } else { 1 };
            let mut acquired = null_mut();
            for attempt in 0..max_tries {
                let h = CreateMutexW(null(), 0, wide("Local\\LighthingGuiSingleInstance").as_ptr());
                if !h.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
                    CloseHandle(h);
                    if attempt + 1 < max_tries {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        continue;
                    }
                    let existing = FindWindowW(cls_name.as_ptr(), null());
                    if !existing.is_null() {
                        let handed_off = if let Some(ref target) = open_file_target {
                            let norm = file_assoc::normalize_external_path(target);
                            let s = norm.to_string_lossy();
                            send_copydata_to_existing(existing, COPYDATA_OPEN_FILE, s.as_bytes())
                        } else {
                            false
                        };
                        if !handed_off {
                            activate_window(existing);
                        }
                    }
                    return;
                }
                acquired = h;
                break;
            }
            acquired
        }
    } else {
        null_mut()
    };

    if !smoke_test && !new_window {
        config::spawn_repair_startup_task_if_needed();
    }

    let had_explicit_index = explicit_index.is_some();
    let mut bootstrapped_empty_index = false;
    let index_path = if let Some(p) = explicit_index {
        p
    } else if let Some(p) = resolve_configured_index_path(&cfg).filter(|p| p.is_file()) {
        p
    } else if let Some(p) = lighthing_core::discover_index_path() {
        p
    } else if smoke_test {
        eprintln!("No .lthg index found. Pass --index <file.lthg>.");
        process::exit(1);
    } else {
        let preferred = resolve_configured_index_path(&cfg);
        match bootstrap_empty_index_at(preferred) {
            Ok(p) => {
                bootstrapped_empty_index = true;
                p
            }
            Err(e) => {
                show_error_box(
                    i18n.t("dlg.open_index.fail_title"),
                    &format!("Failed to initialize index file:\n{e}"),
                );
                if !mutex_handle.is_null() {
                    unsafe {
                        CloseHandle(mutex_handle);
                    }
                }
                return;
            }
        }
    };

    let t_boot = std::time::Instant::now();
    let t_open = std::time::Instant::now();
    let (engine, recovered_from_bak) =
        HybridEngine::open_with_fallback(&index_path, mode).unwrap_or_else(|e| {
            if smoke_test {
                eprintln!("Failed to open {}: {e}", index_path.display());
            } else {
                show_error_box(
                    i18n.t("dlg.open_index.fail_title"),
                    &i18n.tf(
                        "dlg.open_index.fail_msg",
                        &[
                            ("path", &index_path.display().to_string()),
                            ("err", &e.to_string()),
                        ],
                    ),
                );
            }
            process::exit(1);
        });
    let open_ms = t_open.elapsed().as_secs_f64() * 1000.0;
    let has_bak = index_path.with_extension("lthg.bak").is_file();
    if !smoke_test {
        cfg.push_recent_index(&index_path);
        cfg.save();
    }
    let total_entries = engine.total_entries();
    let mut overlay = DeltaOverlay::new(total_entries);
    overlay.set_base_signature(engine.snapshot_signature());
    let wal_path = IndexWal::default_wal_path_for(&index_path);
    let init_filter = CompiledExclude::from_config(&cfg.exclude);
    let t_wal = std::time::Instant::now();
    let (wal, _) = IndexWal::open_and_replay(&wal_path, &engine, &mut overlay, &init_filter)
        .or_else(|_| {
            let fb = std::env::temp_dir().join("lighthing_fallback.wal");
            IndexWal::open_and_replay(&fb, &engine, &mut overlay, &init_filter)
        })
        .unwrap_or_else(|e| {
            eprintln!("WAL init failed: {e}");
            process::exit(1);
        });
    let wal_replay_ms = t_wal.elapsed().as_secs_f64() * 1000.0;
    let init_wal_bytes = wal.file_bytes();
    trim_process_heap_thorough();
    let perf = Arc::new(perf_log::PerfLogger::new(
        perf_log::PerfLogger::default_path(),
        !smoke_test,
    ));

    let shared_engine = Arc::new(RwLock::new(engine));
    let shared_overlay = Arc::new(SharedOverlay::new(overlay));
    let shared_wal = Arc::new(Mutex::new(wal));
    let priority_gate = Arc::new(SearchPriorityGate::new());
    let rebuild_busy = Arc::new(AtomicBool::new(false));

    let mut ipc_server = if enable_ipc && !smoke_test {
        IpcServer::start_with_overlay(
            DEFAULT_PIPE_NAME,
            Arc::clone(&shared_engine),
            Some(Arc::clone(&shared_overlay)),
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

    let run_history = Arc::new(Mutex::new(RunHistory::load_default()));
    let hist_bg = Arc::clone(&run_history);

    let (req_tx, req_rx) = mpsc::channel::<QueryReq>();
    let req_gen = Arc::new(AtomicU64::new(0));
    let req_gen_bg = Arc::clone(&req_gen);
    let snap = VirtualSnapshot::new(Arc::clone(&shared_engine), shared_overlay.snapshot());
    let eng_bg = Arc::clone(&shared_engine);
    let ov_bg = Arc::clone(&shared_overlay);
    let gate_bg = Arc::clone(&priority_gate);
    let hwnd_slot = Arc::new(Mutex::new(0isize));
    let hwnd_bg = Arc::clone(&hwnd_slot);

    struct SearchFlightGuard(Arc<SearchPriorityGate>);
    impl Drop for SearchFlightGuard {
        fn drop(&mut self) {
            self.0.set_search_in_flight(false);
        }
    }

    let resolve_matching_run_history = move |eng: &HybridEngine,
                                             ov: &DeltaSnapshot,
                                             opts: &SearchOptions,
                                             max_n: usize|
     -> Vec<(RunRecord, u32)> {
        if max_n == 0 {
            return Vec::new();
        }
        let recs = hist_bg
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sorted_entries("");
        if recs.is_empty() {
            return Vec::new();
        }
        let matcher = CompiledPathMatcher::from_opts(opts);
        let cand_recs: Vec<(RunRecord, String)> = recs
            .into_iter()
            .filter_map(|rec| {
                let norm = lighthing_core::overlay::normalize_win_path(&rec.full_path);
                if matcher.may_match_path_without_meta(&norm) {
                    Some((rec, norm))
                } else {
                    None
                }
            })
            .collect();
        if cand_recs.is_empty() {
            return Vec::new();
        }
        let has_live_added = ov.has_live_added();

        let mut out: Vec<(RunRecord, u32)> = Vec::with_capacity(max_n.min(cand_recs.len()));
        let mut seen_eids: Vec<u32> = Vec::with_capacity(max_n);
        for chunk in cand_recs.chunks(64) {
            let refs: Vec<&str> = chunk.iter().map(|(_, norm)| norm.as_str()).collect();
            let base_lists = eng.find_all_entry_ids_by_paths_batch(&refs);
            for (idx, (rec, norm)) in chunk.iter().enumerate() {
                let mut eid_opt: Option<u32> = None;
                if let Some(ids) = base_lists.get(idx) {
                    for &gid in ids {
                        if !ov.is_deleted(gid as usize) {
                            eid_opt = Some(gid);
                            break;
                        }
                    }
                }
                if eid_opt.is_none() && has_live_added {
                    if let Some(ov_idx) = (0..ov.added_len()).rev().find(|&k| {
                        ov.added_get(k)
                            .is_some_and(|e| !e.deleted && e.full_path().eq_ignore_ascii_case(norm))
                    }) {
                        eid_opt = Some(DELTA_BIT | (ov_idx as u32));
                    }
                }
                let Some(eid) = eid_opt else {
                    continue;
                };
                if seen_eids.contains(&eid) {
                    continue;
                }
                let matched = matches_path_query_lazy(opts, norm, || {
                    let h = eng.materialize_entry(eid, Some(ov));
                    Some((h.is_dir, h.size, h.mtime_sec))
                });
                if matched {
                    seen_eids.push(eid);
                    out.push((rec.clone(), eid));
                    if out.len() >= max_n {
                        return out;
                    }
                }
            }
        }
        out
    };

    let worker = thread::spawn(move || {
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), 1);
        }
        let post_ram_refresh = || {
            let hv = *hwnd_bg.lock().unwrap_or_else(|e| e.into_inner());
            if hv != 0 {
                unsafe {
                    let _ = PostMessageW(hv as HWND, WM_RAM_REFRESH, 0, 0);
                }
            }
        };
        let mut heap_dirty = false;
        let mut pending_trim_ws = false;
        let mut live_queries_since_trim: u32 = 0;
        let mut last_heap_trim = std::time::Instant::now();

        loop {
            let mut req = if heap_dirty {
                match req_rx.recv_timeout(std::time::Duration::from_millis(600)) {
                    Ok(r) => r,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        trim_process_heap_thorough();
                        if pending_trim_ws {
                            trim_working_set();
                            pending_trim_ws = false;
                        }
                        heap_dirty = false;
                        live_queries_since_trim = 0;
                        last_heap_trim = std::time::Instant::now();
                        post_ram_refresh();
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            } else {
                match req_rx.recv() {
                    Ok(r) => r,
                    Err(_) => break,
                }
            };

            let mut any_user_query = !req.is_live_refresh && !req.mode_switch_only && !req.reclaim_only;
            let mut all_mode_only = req.mode_switch_only;
            while let Ok(newer) = req_rx.try_recv() {
                if newer.reclaim_only {
                    pending_trim_ws |= newer.trim_ws;
                    heap_dirty = true;
                } else if req.reclaim_only {
                    pending_trim_ws |= req.trim_ws;
                    req = newer;
                    any_user_query = !req.is_live_refresh && !req.mode_switch_only;
                    all_mode_only = req.mode_switch_only;
                } else if !newer.mode_switch_only {
                    all_mode_only = false;
                    if !newer.is_live_refresh {
                        any_user_query = true;
                    }
                    req = newer;
                } else {
                    req.gen = newer.gen;
                    req.mode = newer.mode;
                }
            }

            if req.reclaim_only {
                trim_process_heap_thorough();
                if req.trim_ws || pending_trim_ws {
                    trim_working_set();
                }
                pending_trim_ws = false;
                heap_dirty = false;
                live_queries_since_trim = 0;
                last_heap_trim = std::time::Instant::now();
                post_ram_refresh();
                continue;
            }

            req.mode_switch_only = all_mode_only;
            req.is_live_refresh = !all_mode_only && !any_user_query;
            if !req.is_live_refresh {
                pending_trim_ws = false;
            }
            if req.gen != req_gen_bg.load(Ordering::Acquire) {
                continue;
            }

            let _flight_guard = if !req.is_live_refresh {
                gate_bg.set_search_in_flight(true);
                Some(SearchFlightGuard(Arc::clone(&gate_bg)))
            } else {
                None
            };

            let cur_mode = eng_bg.read().unwrap().mode();
            if cur_mode != req.mode {
                let prep = if req.mode == StorageMode::InMemory {
                    eng_bg.read().unwrap().prepare_in_ram()
                } else {
                    None
                };
                {
                    let mut eng = eng_bg.write().unwrap();
                    eng.apply_mode_switch(req.mode, prep);
                }
                if req.mode != StorageMode::InMemory {
                    trim_process_heap_thorough();
                    heap_dirty = false;
                    live_queries_since_trim = 0;
                    last_heap_trim = std::time::Instant::now();
                } else {
                    heap_dirty = true;
                }
            }

            let post_payload = |payload: QueryResultPayload| {
                let wparam = payload.gen as WPARAM;
                post_boxed_to_slot(&hwnd_bg, WM_QUERY_DONE, wparam, payload);
            };

            if req.mode_switch_only {
                let ov_snap = ov_bg.snapshot();
                let (mode_label, total_items) = {
                    let eng = eng_bg.read().unwrap();
                    (eng.mode().label(), eng.total_entries())
                };
                if req.gen != req_gen_bg.load(Ordering::Acquire) {
                    continue;
                }
                let live_added = ov_snap.live_added_count();
                let live_deleted = ov_snap.deleted_count();
                post_payload(QueryResultPayload {
                    gen: req.gen,
                    stage: STAGE_MODE_ONLY,
                    force_live_update: false,
                    result: VirtualSearchResult {
                        backing: VirtualBacking::HitIds(Vec::new()),
                        total_hits: 0,
                        elapsed_ms: 0.0,
                        blocks_scanned: 0,
                        blocks_total: 0,
                        ssd_bytes_read: 0,
                    },
                    overlay_snap: ov_snap,
                    mode_label,
                    total_items,
                    first_paint_ms: 0.0,
                    is_refining: false,
                    live_added,
                    live_deleted,
                    best_run_hit: None,
                    best_run_eid: None,
                    boosted_eids: Vec::new(),
                });
                continue;
            }

            if req.is_live_refresh {
                let ov_snap = ov_bg.snapshot();
                let has_delta = ov_snap.has_live_added() || ov_snap.deleted_count() > 0;
                let live_added = ov_snap.live_added_count();
                let live_deleted = ov_snap.deleted_count();
                let hist_need = if req.boost_history || req.want_best_run {
                    32
                } else {
                    0
                };
                let max_valid_mtime = effective_max_valid_mtime_for_opts(&req.opts);
                heap_dirty = true;
                let search_res = {
                    let eng = eng_bg.read().unwrap();
                    let ov_ref = if has_delta { Some(&*ov_snap) } else { None };
                    let res = eng.search_virtual_cancellable(
                        &req.opts,
                        VIRTUAL_ID_CAP,
                        ov_ref,
                        Some((&req_gen_bg, req.gen)),
                    );
                    res.map(|mut r| {
                        let matched =
                            resolve_matching_run_history(&eng, &ov_snap, &req.opts, hist_need);
                        let best_pair = if req.want_best_run {
                            select_best_run_for_result(&matched, &mut r, false, |eid| {
                                is_entry_allowed_by_future_mtime(
                                    &eng,
                                    &ov_snap,
                                    eid,
                                    &req.opts,
                                    max_valid_mtime,
                                )
                            })
                        } else {
                            None
                        };
                        let boosted = if req.boost_history {
                            matched.into_iter().map(|(_, id)| id).collect()
                        } else {
                            Vec::new()
                        };
                        (r, eng.mode().label(), eng.total_entries(), best_pair, boosted)
                    })
                };
                let Some((res, mode_label, total_items, best_pair, boosted)) = search_res else {
                    continue;
                };
                if req.gen != req_gen_bg.load(Ordering::Acquire) {
                    continue;
                }
                let (best_hit, best_eid) = match best_pair {
                    Some((h, id)) => (Some(h), Some(id)),
                    None => (None, None),
                };
                post_payload(QueryResultPayload {
                    gen: req.gen,
                    stage: STAGE_LIVE_UPDATE,
                    force_live_update: req.force_live_update,
                    result: res,
                    overlay_snap: ov_snap,
                    mode_label,
                    total_items,
                    first_paint_ms: 0.0,
                    is_refining: false,
                    live_added,
                    live_deleted,
                    best_run_hit: best_hit,
                    best_run_eid: best_eid,
                    boosted_eids: boosted,
                });
                live_queries_since_trim = live_queries_since_trim.saturating_add(1);
                if live_queries_since_trim >= 6
                    || last_heap_trim.elapsed() >= std::time::Duration::from_secs(3)
                {
                    trim_process_heap_thorough();
                    heap_dirty = false;
                    live_queries_since_trim = 0;
                    last_heap_trim = std::time::Instant::now();
                    post_ram_refresh();
                }
                continue;
            }

            let ov_snap1 = ov_bg.snapshot();
            let has_delta1 = ov_snap1.has_live_added() || ov_snap1.deleted_count() > 0;
            let live_added1 = ov_snap1.live_added_count();
            let live_deleted1 = ov_snap1.deleted_count();
            let hist_need = if req.boost_history || req.want_best_run {
                32
            } else {
                0
            };
            let max_valid_mtime = effective_max_valid_mtime_for_opts(&req.opts);
            heap_dirty = true;
            let stage1 = {
                let eng = eng_bg.read().unwrap();
                let ov_ref = if has_delta1 { Some(&*ov_snap1) } else { None };
                let res = eng.search_virtual_cancellable(
                    &req.opts,
                    FAST_PREVIEW_CAP,
                    ov_ref,
                    Some((&req_gen_bg, req.gen)),
                );
                res.map(|mut r| {
                    let needs_stage2 = r.total_hits > FAST_PREVIEW_CAP
                        && matches!(r.backing, VirtualBacking::HitIds(_))
                        && r.visible_count() == FAST_PREVIEW_CAP;
                    let matched =
                        resolve_matching_run_history(&eng, &ov_snap1, &req.opts, hist_need);
                    let best_pair = if req.want_best_run {
                        select_best_run_for_result(&matched, &mut r, needs_stage2, |eid| {
                            is_entry_allowed_by_future_mtime(
                                &eng,
                                &ov_snap1,
                                eid,
                                &req.opts,
                                max_valid_mtime,
                            )
                        })
                    } else {
                        None
                    };
                    let boosted = if req.boost_history {
                        matched.iter().map(|(_, id)| *id).collect()
                    } else {
                        Vec::new()
                    };
                    (
                        r,
                        needs_stage2,
                        eng.mode().label(),
                        eng.total_entries(),
                        best_pair,
                        boosted,
                        matched,
                    )
                })
            };
            let Some((res1, needs_stage2, mode_label, total_items, best_pair1, boosted1, matched)) =
                stage1
            else {
                continue;
            };
            if req.gen != req_gen_bg.load(Ordering::Acquire) {
                continue;
            }
            let (best_hit1, best_eid1) = match best_pair1 {
                Some((h, id)) => (Some(h), Some(id)),
                None => (None, None),
            };
            let first_ms = res1.elapsed_ms;

            post_payload(QueryResultPayload {
                gen: req.gen,
                stage: STAGE_RESET,
                force_live_update: false,
                result: res1,
                overlay_snap: ov_snap1.clone(),
                mode_label,
                total_items,
                first_paint_ms: first_ms,
                is_refining: needs_stage2,
                live_added: live_added1,
                live_deleted: live_deleted1,
                best_run_hit: best_hit1,
                best_run_eid: best_eid1,
                boosted_eids: boosted1.clone(),
            });

            if needs_stage2 {
                if req.gen != req_gen_bg.load(Ordering::Acquire) {
                    continue;
                }
                let stage2_opt = {
                    let eng = eng_bg.read().unwrap();
                    let ov_ref = if has_delta1 { Some(&*ov_snap1) } else { None };
                    eng.search_virtual_cancellable(
                        &req.opts,
                        VIRTUAL_ID_CAP,
                        ov_ref,
                        Some((&req_gen_bg, req.gen)),
                    )
                    .map(|mut res2| {
                        let best_pair2 = if req.want_best_run {
                            select_best_run_for_result(&matched, &mut res2, false, |eid| {
                                is_entry_allowed_by_future_mtime(
                                    &eng,
                                    &ov_snap1,
                                    eid,
                                    &req.opts,
                                    max_valid_mtime,
                                )
                            })
                        } else {
                            None
                        };
                        (res2, best_pair2)
                    })
                };
                let Some((res2, best_pair2)) = stage2_opt else {
                    continue;
                };
                if req.gen != req_gen_bg.load(Ordering::Acquire) {
                    continue;
                }
                let (best_hit2, best_eid2) = match best_pair2 {
                    Some((h, id)) => (Some(h), Some(id)),
                    None => (None, None),
                };
                post_payload(QueryResultPayload {
                    gen: req.gen,
                    stage: STAGE_EXPAND,
                    force_live_update: false,
                    result: res2,
                    overlay_snap: ov_snap1,
                    mode_label,
                    total_items,
                    first_paint_ms: first_ms,
                    is_refining: false,
                    live_added: live_added1,
                    live_deleted: live_deleted1,
                    best_run_hit: best_hit2,
                    best_run_eid: best_eid2,
                    boosted_eids: boosted1,
                });
                if req.gen == req_gen_bg.load(Ordering::Acquire) {
                    trim_process_heap_thorough();
                    heap_dirty = false;
                    live_queries_since_trim = 0;
                    last_heap_trim = std::time::Instant::now();
                    post_ram_refresh();
                }
            }
        }
    });

    let live_sync = if !smoke_test {
        start_live_sync(
            &cfg,
            &shared_engine,
            &shared_overlay,
            &shared_wal,
            &index_path,
            &hwnd_slot,
            &priority_gate,
        )
    } else {
        None
    };

    let init_sync_phase = if smoke_test || !cfg.auto_refresh || live_sync.is_none() {
        SyncPhase::Off
    } else {
        SyncPhase::Live
    };
    let init_sync_label = i18n.t(sync_phase_label_key(init_sync_phase)).to_string();

    let dark = match cfg.theme {
        ThemeMode::System => is_system_dark_mode(),
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
    };
    enable_dark_menus(dark);
    let pal = ThemePalette::for_config(dark, &cfg);

    if !smoke_test {
        if !cli_sort_set && cfg.home_sort >= 0 {
            match cfg.home_sort {
                0 => {
                    sort = SortKey::Name;
                    ascending = true;
                }
                1 => {
                    sort = SortKey::Path;
                    ascending = true;
                }
                2 => {
                    sort = SortKey::Size;
                    ascending = !cfg.sort_size_desc_first;
                }
                3 => {
                    sort = SortKey::Modified;
                    ascending = !cfg.sort_date_desc_first;
                }
                _ => {}
            }
        }
        pinyin = match cfg.home_pinyin {
            HomeTriState::On => true,
            HomeTriState::Off => false,
            HomeTriState::UseLast => pinyin,
        };
        if initial_query.is_empty() && !cfg.home_search.is_empty() {
            initial_query = cfg.home_search.clone();
        }
    }

    let init_filter_idx = if smoke_test {
        0
    } else if cfg.home_filter >= 0 {
        (cfg.home_filter as usize).min(FILTERS.len() - 1)
    } else {
        cfg.filter_index.min(FILTERS.len() - 1)
    };
    let init_last_active = if smoke_test {
        1
    } else {
        cfg.last_active_filter.clamp(1, FILTERS.len() - 1)
    };
    let init_match_case = if smoke_test {
        false
    } else {
        match cfg.home_match_case {
            HomeTriState::On => true,
            HomeTriState::Off => false,
            HomeTriState::UseLast => cfg.match_case,
        }
    };
    let init_whole_mode = if smoke_test {
        WholeMatchMode::Off
    } else {
        match cfg.home_whole_word {
            HomeTriState::On => WholeMatchMode::Word,
            HomeTriState::Off => WholeMatchMode::Off,
            HomeTriState::UseLast => cfg.whole_mode,
        }
    };
    let init_match_path = if smoke_test {
        false
    } else {
        match cfg.home_match_path {
            HomeTriState::On => true,
            HomeTriState::Off => false,
            HomeTriState::UseLast => cfg.match_path,
        }
    };
    let init_regex = if smoke_test {
        false
    } else {
        match cfg.home_regex {
            HomeTriState::On => true,
            HomeTriState::Off => false,
            HomeTriState::UseLast => cfg.regex,
        }
    };

    let init_preview_w = cfg.preview_panel_width;
    let init_preview_h = cfg.preview_panel_height;
    let init_thumb_size = cfg.thumb_size;
    let init_win_w = cfg.window_width.clamp(640, 3840);
    let init_win_h = cfg.window_height.clamp(400, 2160);
    let init_left = i18n.t("status.initializing").to_string();
    let chrome = Rc::new(Cell::new(GuiChrome::empty()));
    let list_paint_depth = Rc::new(Cell::new(0u32));
    let pending_defer_flags = Rc::new(Cell::new(0u32));
    let suppress_en_change = Rc::new(Cell::new(false));
    let suppress_list_sync_notify = Rc::new(Cell::new(false));
    let suppress_list_client_paint = Rc::new(Cell::new(false));
    let app = Rc::new(GuiApp {
        state: RefCell::new(GuiState {
            hwnd_main: null_mut(),
            hwnd_menubar: null_mut(),
            menubar_items: Vec::new(),
            menubar_hot_idx: None,
            menubar_open_idx: None,
            menubar_tracking: false,
            menubar_show_accel: false,
            hwnd_edit: null_mut(),
            hwnd_tag_strip: null_mut(),
            hwnd_hist_btn: null_mut(),
            hwnd_filter: null_mut(),
            hwnd_chip: null_mut(),
            hwnd_list: null_mut(),
            hwnd_thumb: null_mut(),
            hwnd_header: null_mut(),
            hwnd_status: null_mut(),
            hwnd_status_tip: null_mut(),
            status_icon: null_mut(),
            hmenu_main: null_mut(),
            hist_btn_hot: false,
            hist_btn_tracking: false,
            hwnd_update_btn: null_mut(),
            update_btn_hot: false,
            update_btn_tracking: false,
            available_update: None,
            update_check_in_flight: false,
            last_update_check_at: None,
            pending_restart_exe: None,
            pending_elevate_restart: false,
            active_date_tag_label: None,
            all_search_tags: Vec::new(),
            search_tags: Vec::new(),
            search_tag_rects: Vec::new(),
            tag_hot_idx: None,
            tag_tracking: false,
            search_history: if smoke_test {
                Vec::new()
            } else {
                load_search_history(cfg.max_search_history)
            },
            search_hist_cursor: None,
            search_hist_draft: String::new(),
            font: null_mut(),
            font_bold: null_mut(),
            font_micro_bold: null_mut(),
            font_pinyin: null_mut(),
            dark,
            pal,
            brush_win_bg: null_mut(),
            brush_edit_bg: null_mut(),
            brush_sel_bg: null_mut(),
            brush_sel_unfocused_bg: null_mut(),
            brush_list_bg: null_mut(),
            brush_list_alt_bg: null_mut(),
            brush_hl_bg: null_mut(),
            brush_hdr_bg: null_mut(),
            brush_hdr_hot_bg: null_mut(),
            brush_hdr_border: null_mut(),
            cfg,
            i18n,
            run_history,
            engine: shared_engine,
            overlay: shared_overlay,
            wal: shared_wal,
            priority_gate,
            live_sync,
            rebuild_busy,
            rebuild_scanned: Arc::new(AtomicU64::new(0)),
            rebuild_stage: Arc::new(AtomicU8::new(REBUILD_STAGE_IDLE)),
            rebuild_started: None,
            recovered_from_bak,
            has_bak,
            hwnd_slot: Arc::clone(&hwnd_slot),
            index_path,
            req_tx,
            req_gen,
            current_gen: 0,
            initial_query,
            mode,
            sort,
            ascending,
            filter_idx: init_filter_idx,
            last_active_filter: init_last_active,
            app_catalog: Arc::new(RwLock::new(apps::AppCatalog::default())),
            app_catalog_loading: Arc::new(AtomicBool::new(false)),
            app_hits: Vec::new(),
            app_raw_query: String::new(),
            app_supplement_query: String::new(),
            app_supplement_entries: Vec::new(),
            app_supplement_in_flight: false,
            app_query_ms: 0.0,
            app_hotkey_prev_filter: None,
            launched_from_app_hotkey: false,
            match_case: init_match_case,
            whole_mode: init_whole_mode,
            match_path: init_match_path,
            regex: init_regex,
            pinyin,
            debounce_pending: false,
            pending_select_on_done: false,
            pending_open_select_path: None,
            pending_open_focus_list: false,
            matcher: HighlightMatcher::default(),
            active_opts: SearchOptions::default(),
            best_run_hit: None,
            best_run_eid: None,
            manual_selection: false,
            status_left_text: init_left,
            status_sync_phase: init_sync_phase,
            status_sync_label: init_sync_label,
            status_ram_text: String::from("RAM 0.0M"),
            last_status_tips: std::array::from_fn(|_| String::new()),
            last_status_paint_key: String::new(),
            status_hot_part: None,
            status_tracking_mouse: false,
            context_menu_open: false,
            sync_refresh_deferred: false,
            window_active: true,
            was_minimized: false,
            inactive_since: None,
            last_auto_compact: None,
            perf: Arc::clone(&perf),
            active_bg_deletes: 0,
            wsl_progress_hwnd: null_mut(),
            wsl_progress_cancel: None,
            wsl_progress_started: None,
            wsl_progress_detail: String::new(),
            wsl_progress_done: 0,
            wsl_progress_total: 0,
            last_sync_perf_sample: std::time::Instant::now(),
            preserved_sel_paths: Vec::new(),
            sync_refresh_timer_armed: false,
            zebra_parity_xor: 0,
            frozen_above_delta: 0,
            frozen_total_delta: 0,
            pending_scroll_after_refresh: None,
            frozen_viewport_anchor: None,
            pending_shell_reconcile_paths: Vec::new(),
            smoke_test,
            tray: None,
            icons: None,
            loaded_efu_paths: Vec::new(),
            hwnd_splitter: null_mut(),
            hwnd_splitter_tip: null_mut(),
            hwnd_search_tip: null_mut(),
            search_tip_key: 0,
            preview: None,
            osd: None,
            osd_shown_for_alt: false,
            pre_preview_window_rect: None,
            splitter_hot: false,
            splitter_tracking_mouse: false,
            splitter_dragging: false,
            splitter_moved: false,
            splitter_drag_start_x: 0,
            splitter_drag_start_y: 0,
            splitter_drag_start_w: init_preview_w,
            splitter_drag_start_h: init_preview_h,
            chrome: Rc::clone(&chrome),
            pending_defer_flags: Rc::clone(&pending_defer_flags),
            suppress_en_change: Rc::clone(&suppress_en_change),
            suppress_list_sync_notify: Rc::clone(&suppress_list_sync_notify),
            suppress_list_client_paint: Rc::clone(&suppress_list_client_paint),
            thumb_grid: thumb_grid::ThumbGrid::new(null_mut(), init_thumb_size),
            cut_paths: hashbrown::HashSet::new(),
            undo_stack: Vec::new(),
            meta_cache: hashbrown::HashMap::new(),
            type_name_cache: hashbrown::HashMap::new(),
            snap,
        }),
        chrome,
        list_paint_depth,
        pending_defer_flags,
        in_deferred_repaint: Cell::new(false),
        paint_retry_count: Cell::new(0),
        suppress_en_change,
        suppress_list_sync_notify,
        suppress_list_client_paint,
    });

    unsafe {
        let hinst = GetModuleHandleW(null());
        let sp_cls_name = wide("LighthingSplitter");
        let sp_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0x0008 | CS_HREDRAW | CS_VREDRAW, // CS_DBLCLKS + redraw on resize
            lpfnWndProc: Some(splitter_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: sp_cls_name.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&sp_wc);

        let sb_cls_name = wide("LighthingStatusBar");
        let sb_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(status_bar_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: sb_cls_name.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&sb_wc);

        let tag_cls_name = wide("LighthingTagStrip");
        let tag_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(tag_strip_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: tag_cls_name.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&tag_wc);

        let mb_cls_name = wide("LighthingMenuBar");
        let mb_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(menubar_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: mb_cls_name.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&mb_wc);

        let tg_cls_name = wide("LighthingThumbGrid");
        let tg_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | 0x0008, // CS_DBLCLKS
            lpfnWndProc: Some(thumb_grid_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: tg_cls_name.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&tg_wc);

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

        let title = wide(&app_brand_title());
        let (init_maximized, raw_pos) = {
            let st = app.state.borrow();
            (!smoke_test && st.cfg.window_maximized, (st.cfg.window_x, st.cfg.window_y))
        };
        let (raw_x, raw_y) = match raw_pos {
            (Some(x), Some(y)) => {
                if new_window {
                    (x + 28, y + 28)
                } else {
                    (x, y)
                }
            }
            _ => (120, 100),
        };
        let (init_x, init_y, init_w, init_h) = if smoke_test {
            (120, 100, init_win_w, init_win_h)
        } else {
            clamp_window_rect_to_visible_monitor(raw_x, raw_y, init_win_w, init_win_h)
        };
        let raw_app = Rc::into_raw(Rc::clone(&app));
        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            init_x,
            init_y,
            init_w,
            init_h,
            null_mut(),
            null_mut(),
            hinst,
            raw_app as *const _,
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
        *hwnd_slot.lock().unwrap_or_else(|e| e.into_inner()) = hwnd as isize;
        let (mode_label, need_efu, need_upd) = {
            let st = app.state.borrow();
            update_window_title(&st);
            (
                st.snap.mode_label,
                !smoke_test && !st.cfg.file_lists.is_empty(),
                !smoke_test && st.cfg.auto_check_updates,
            )
        };

        if !smoke_test {
            if !start_hidden {
                ShowWindow(hwnd, if init_maximized { SW_SHOWMAXIMIZED } else { SW_SHOW });
                UpdateWindow(hwnd);
            }
            perf.log_startup(
                mode_label,
                total_entries,
                open_ms,
                init_wal_bytes,
                wal_replay_ms,
                t_boot.elapsed().as_secs_f64() * 1000.0,
                ProcessMem::current().private_mib(),
            );
        }
        if need_efu {
            let mut st = app.state.borrow_mut();
            spawn_reload_efu_lists(&mut st);
        }
        if need_upd {
            let st = app.state.borrow();
            sync_update_check_timer(&st, true, false);
        }
        if let Some(ref open_p) = open_file_target {
            open_external_file_in_lighthing(&app, open_p);
            let mut st = app.state.borrow_mut();
            let need_initial_scan = !smoke_test
                && (bootstrapped_empty_index
                    || (!had_explicit_index
                        && total_entries == 0
                        && st.cfg.file_lists.is_empty()));
            if need_initial_scan {
                start_initial_auto_scan(&mut st);
            }
        } else {
            let mut st = app.state.borrow_mut();
            if st.filter_idx == FILTER_APP_IDX {
                spawn_app_catalog_scan(&st);
            }
            trigger_query(&mut st);
            let need_initial_scan = !smoke_test
                && (bootstrapped_empty_index
                    || (!had_explicit_index
                        && total_entries == 0
                        && st.cfg.file_lists.is_empty()));
            if need_initial_scan {
                start_initial_auto_scan(&mut st);
            }
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if dialogs::handle_modeless_key(&msg) {
                continue;
            }
            if handle_osd_key_event(&app, &msg) {
                continue;
            }
            if handle_hover_mouse_wheel(&app, &msg) {
                continue;
            }
            if handle_accelerator(&app, &msg) {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    let (restart_exe, elevate_restart) = {
        let mut st = app.state.borrow_mut();
        (st.pending_restart_exe.take(), st.pending_elevate_restart)
    };
    if let Some(mut srv) = ipc_server.take() {
        srv.stop();
    }
    drop(app);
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
    if elevate_restart {
        let _ = config::relaunch_as_administrator(&[
            String::from("--updated"),
            String::from("--elevated-attempt"),
        ]);
    } else if let Some(exe) = restart_exe {
        let _ = process::Command::new(exe).arg("--updated").spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_all_folder_file_and_cycle() {
        assert_eq!(FILTERS[0], ("All", ""));
        assert_eq!(FILTERS[1], ("Folder", "folder:"));
        assert_eq!(FILTERS[2], ("File", "file:"));
        assert_eq!(FILTERS[9].0, "Code");
        assert_eq!(FILTERS[10], ("Application", ""));

        let tags = build_active_search_tags(
            9,
            "代码 (Code)",
            true,
            WholeMatchMode::Word,
            true,
            true,
            true,
        );
        let labels: Vec<&str> = tags.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, vec!["代码", "Aa", "ab", "Path", "Regex", "拼"]);

        assert_eq!(next_status_bar_filter(0), 1);
        assert_eq!(next_status_bar_filter(1), 2);
        assert_eq!(next_status_bar_filter(2), 0);
        assert_eq!(next_status_bar_filter(3), 0);
        assert_eq!(next_status_bar_filter(10), 0);

        assert_eq!(next_alt_f_filter(0), 1);
        assert_eq!(next_alt_f_filter(1), 2);
        assert_eq!(next_alt_f_filter(2), 0);
        assert_eq!(next_alt_f_filter(4), 1);

        // Alt+V: Video (8) -> Image (7) -> Audio (3) -> All (0)
        assert_eq!(next_alt_v_filter(0), 8);
        assert_eq!(next_alt_v_filter(8), 7);
        assert_eq!(next_alt_v_filter(7), 3);
        assert_eq!(next_alt_v_filter(3), 0);
        assert_eq!(next_alt_v_filter(1), 8);

        // Alt+A: Application / APP (10) <-> All (0)
        assert_eq!(next_alt_a_app_filter(0), 10);
        assert_eq!(next_alt_a_app_filter(10), 0);
        assert_eq!(next_alt_a_app_filter(5), 10);

        // Alt+D: Document (5) -> Code (9) -> Compressed (4) -> All (0)
        assert_eq!(next_alt_d_work_filter(0), 5);
        assert_eq!(next_alt_d_work_filter(5), 9);
        assert_eq!(next_alt_d_work_filter(9), 4);
        assert_eq!(next_alt_d_work_filter(4), 0);
        assert_eq!(next_alt_d_work_filter(8), 5);
    }

    #[test]
    fn search_history_mru_dedup_and_cap() {
        let mut h = Vec::new();
        assert!(!push_search_history(&mut h, "   ", 50));
        assert!(h.is_empty());

        assert!(push_search_history(&mut h, "alpha", 50));
        assert!(push_search_history(&mut h, "beta", 50));
        assert!(push_search_history(&mut h, "alpha", 50));
        assert_eq!(h, vec!["alpha", "beta"]);

        for i in 0..60 {
            push_search_history(&mut h, &format!("item-{i}"), 50);
        }
        assert_eq!(h.len(), 50);
        assert_eq!(h[0], "item-59");
        assert!(push_search_history(&mut h, "item-59", 10));
        assert_eq!(h.len(), 10);
    }

    #[test]
    fn tag_strip_overflow_prevents_half_clipped_pills() {
        let tags = build_active_search_tags(
            9,
            "Code",
            true,
            WholeMatchMode::Word,
            true,
            true,
            true,
        );
        let max_w = 180;
        let (fitted, rects, used_w) = fit_search_tags_to_width(&tags, max_w, 21, 96, null_mut());
        assert!(!fitted.is_empty());
        assert!(used_w <= max_w, "used_w {used_w} exceeded max_w {max_w}");
        assert!(rects.iter().all(|r| r.right <= used_w), "every pill must fit cleanly inside used_w");
        assert!(
            matches!(fitted.last().map(|t| t.kind), Some(SearchTagKind::Overflow(n)) if n >= 1),
            "expected trailing Overflow badge when constrained, got {fitted:?}"
        );
    }

    #[test]
    fn menu_mnemonic_parsing() {
        assert_eq!(parse_menu_mnemonic("&File"), ("File".to_string(), Some(b'F' as u16)));
        assert_eq!(parse_menu_mnemonic("文件(&F)"), ("文件(F)".to_string(), Some(b'F' as u16)));
        assert_eq!(parse_menu_mnemonic("A && B"), ("A & B".to_string(), None));
        assert_eq!(parse_menu_mnemonic("  ↑ v0.5.0  "), ("  ↑ v0.5.0  ".to_string(), None));
    }

    #[test]
    fn side_dock_preview_preserves_main_pane_screen_coords() {
        let strip = 10;
        let preview_w_px = 380;
        let main_w_goal = 900;
        let closed_w = main_w_goal + strip;
        let open_w = preview_w_px + strip + main_w_goal;
        let content_h = 600;
        let list_y = 52;
        let list_h = content_h - list_y;

        // Left dock: closed at x=500 -> open at x=500 - 380 = 120
        let left_closed = compute_dock_rects(
            closed_w,
            content_h,
            list_y,
            list_h,
            strip,
            PreviewDock::Left,
            false,
            preview_w_px,
            260,
            260,
            200,
            140,
        );
        let left_open = compute_dock_rects(
            open_w,
            content_h,
            list_y,
            list_h,
            strip,
            PreviewDock::Left,
            true,
            preview_w_px,
            260,
            260,
            200,
            140,
        );
        assert_eq!(500 + left_closed.main_x, (500 - preview_w_px) + left_open.main_x);
        assert_eq!(left_closed.main_w, left_open.main_w);
        assert_eq!(left_open.preview_rect, Some((0, 0, preview_w_px, content_h)));
        assert_eq!(left_open.splitter_rect, (preview_w_px, 0, strip, content_h));

        // Right dock: closed at x=120 -> open at x=120
        let right_closed = compute_dock_rects(
            closed_w,
            content_h,
            list_y,
            list_h,
            strip,
            PreviewDock::Right,
            false,
            preview_w_px,
            260,
            260,
            200,
            140,
        );
        let right_open = compute_dock_rects(
            open_w,
            content_h,
            list_y,
            list_h,
            strip,
            PreviewDock::Right,
            true,
            preview_w_px,
            260,
            260,
            200,
            140,
        );
        assert_eq!(120 + right_closed.main_x, 120 + right_open.main_x);
        assert_eq!(right_closed.main_w, right_open.main_w);
        assert_eq!(
            right_open.preview_rect,
            Some((main_w_goal + strip, 0, preview_w_px, content_h))
        );
    }

    #[test]
    fn pinned_history_snapshot_all_by_id_and_hit_ids_bijection() {
        let dir = std::env::temp_dir().join(format!(
            "lighthing_snap_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let idx_p = dir.join("test.lthg");
        let items = vec![
            lighthing_core::RawInputEntry {
                full_path: r"C:\a.txt".into(),
                is_dir: false,
                size: Some(10),
                mtime_sec: 100,
            },
            lighthing_core::RawInputEntry {
                full_path: r"C:\b.txt".into(),
                is_dir: false,
                size: Some(20),
                mtime_sec: 200,
            },
            lighthing_core::RawInputEntry {
                full_path: r"C:\c.txt".into(),
                is_dir: false,
                size: Some(30),
                mtime_sec: 300,
            },
        ];
        lighthing_core::IndexBuilder::build(items, &idx_p).unwrap();
        let (eng, _) = HybridEngine::open_with_fallback(&idx_p, StorageMode::SsdMmap).unwrap();
        let ov = DeltaOverlay::new(eng.total_entries());
        let shared_eng = Arc::new(RwLock::new(eng));
        let shared_ov = Arc::new(SharedOverlay::new(ov));

        // 1. AllById ascending (total = 6): pin eids [4, 1, DELTA|0]
        let mut snap = VirtualSnapshot::new(Arc::clone(&shared_eng), shared_ov.snapshot());
        snap.set_result(
            VirtualSearchResult {
                backing: VirtualBacking::AllById { total: 6, ascending: true },
                total_hits: 6,
                elapsed_ms: 0.0,
                blocks_scanned: 1,
                blocks_total: 1,
                ssd_bytes_read: 0,
            },
            &[4, 1, DELTA_BIT],
            100,
        );
        // Expected order: [4, 1, DELTA|0, 0, 2, 3, 5] (7 items total)
        assert_eq!(snap.visible_count(), 7);
        let got: Vec<u32> = (0..7).map(|r| snap.entry_id_at(r).unwrap()).collect();
        assert_eq!(got, vec![4, 1, DELTA_BIT, 0, 2, 3, 5]);
        assert_eq!(snap.entry_id_at(7), None);
        for (row, &eid) in got.iter().enumerate() {
            assert_eq!(snap.row_of_eid(eid), Some(row));
        }

        // 2. AllById descending (total = 5): original order [4, 3, 2, 1, 0], pin [0, 3]
        snap.set_result(
            VirtualSearchResult {
                backing: VirtualBacking::AllById { total: 5, ascending: false },
                total_hits: 5,
                elapsed_ms: 0.0,
                blocks_scanned: 1,
                blocks_total: 1,
                ssd_bytes_read: 0,
            },
            &[0, 3],
            100,
        );
        let got_desc: Vec<u32> = (0..5).map(|r| snap.entry_id_at(r).unwrap()).collect();
        assert_eq!(got_desc, vec![0, 3, 4, 2, 1]);
        for (row, &eid) in got_desc.iter().enumerate() {
            assert_eq!(snap.row_of_eid(eid), Some(row));
        }

        // 3. HitIds dedup + prepend
        snap.set_result(
            VirtualSearchResult {
                backing: VirtualBacking::HitIds(vec![10, 20, 30, 40]),
                total_hits: 4,
                elapsed_ms: 0.0,
                blocks_scanned: 1,
                blocks_total: 1,
                ssd_bytes_read: 0,
            },
            &[30, 99, 10],
            100,
        );
        let got_hits: Vec<u32> = (0..snap.visible_count())
            .map(|r| snap.entry_id_at(r).unwrap())
            .collect();
        assert_eq!(got_hits, vec![30, 99, 10, 20, 40]);

        drop(snap);
        drop(shared_eng);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn suppress_en_change_guard_restores_nested_state() {
        let flag = Rc::new(Cell::new(false));
        {
            let _g1 = SuppressEnChangeGuard::enter(&flag);
            assert!(flag.get());
            {
                let _g2 = SuppressEnChangeGuard::enter(&flag);
                assert!(flag.get());
            }
            assert!(flag.get());
        }
        assert!(!flag.get());
    }

    #[test]
    fn list_paint_depth_guard_tracks_nesting_and_saturates() {
        let depth = Rc::new(Cell::new(0u32));
        assert_eq!(depth.get(), 0);
        {
            let _g1 = ListPaintDepthGuard::enter(&depth);
            assert_eq!(depth.get(), 1);
            {
                let _g2 = ListPaintDepthGuard::enter(&depth);
                assert_eq!(depth.get(), 2);
            }
            assert_eq!(depth.get(), 1);
        }
        assert_eq!(depth.get(), 0);
    }

    #[test]
    fn merge_defer_flags_coalesces_bits_and_tracks_first_set() {
        let cell = Cell::new(0u32);
        assert!(!merge_defer_flags(&cell, 0));
        assert!(merge_defer_flags(&cell, DEFER_FIT_PATH));
        assert_eq!(cell.get(), DEFER_FIT_PATH);
        // Subsequent schedules before flush coalesce without re-posting
        assert!(!merge_defer_flags(&cell, DEFER_INVALIDATE_LIST));
        assert!(!merge_defer_flags(&cell, DEFER_REDRAW_MAIN));
        assert_eq!(
            cell.get(),
            DEFER_FIT_PATH | DEFER_INVALIDATE_LIST | DEFER_REDRAW_MAIN
        );
        // Taking clears pending mask so next schedule posts again
        let taken = cell.replace(0);
        assert_eq!(
            taken,
            DEFER_FIT_PATH | DEFER_INVALIDATE_LIST | DEFER_REDRAW_MAIN
        );
        assert!(merge_defer_flags(&cell, DEFER_FRAMECHANGED));
        assert_eq!(cell.get(), DEFER_FRAMECHANGED);
    }

    #[test]
    fn paint_retry_budget_caps_and_blocks_reentrancy() {
        let in_def = Cell::new(false);
        let cnt = Cell::new(0u8);
        assert!(try_consume_paint_retry(&in_def, &cnt));
        assert!(try_consume_paint_retry(&in_def, &cnt));
        assert!(!try_consume_paint_retry(&in_def, &cnt));
        cnt.set(0);
        in_def.set(true);
        assert!(!try_consume_paint_retry(&in_def, &cnt));
        assert_eq!(cnt.get(), 0);
        in_def.set(false);
        assert!(try_consume_paint_retry(&in_def, &cnt));
    }

    #[test]
    fn gui_chrome_empty_initializes_null_handles() {
        let chrome = GuiChrome::empty();
        assert!(chrome.hwnd_main.is_null());
        assert!(chrome.hwnd_list.is_null());
        assert!(chrome.hwnd_header.is_null());
        assert!(chrome.font.is_null());
        assert!(chrome.brush_win_bg.is_null());
        assert!(chrome.brush_edit_bg.is_null());
        assert!(chrome.brush_hdr_bg.is_null());
        assert!(chrome.brush_hdr_hot_bg.is_null());
        assert!(chrome.brush_hdr_border.is_null());
        assert!(!chrome.ime_default_off);
        assert!(!chrome.select_search_on_click);
    }

    #[test]
    fn mimalloc_desktop_tuning_reclaims_rayon_burst_memory() {
        configure_mimalloc_for_desktop();
        register_heap_trim_hook(collect_mimalloc_heap);
        configure_desktop_thread_pool();

        unsafe {
            assert_eq!(libmimalloc_sys::mi_option_get(MI_OPTION_PURGE_DELAY), 0);
            assert_eq!(libmimalloc_sys::mi_option_get(MI_OPTION_ARENA_PURGE_MULT), 1);
            assert_eq!(libmimalloc_sys::mi_option_get(MI_OPTION_GENERIC_COLLECT), 2000);
            assert_eq!(libmimalloc_sys::mi_option_get(MI_OPTION_PAGE_COMMIT_ON_DEMAND), 1);
            assert_eq!(libmimalloc_sys::mi_option_get(MI_OPTION_PAGE_FULL_RETAIN), 0);
            assert_eq!(libmimalloc_sys::mi_option_get(MI_OPTION_PAGE_RECLAIM_ON_FREE), 1);
            assert_eq!(libmimalloc_sys::mi_option_get(MI_OPTION_ARENA_MAX_OBJECT_SIZE), 512);
        }

        trim_process_heap_thorough();
        let before = ProcessMem::current().private_bytes;

        const WORKERS: usize = 12;
        let b_alloc = Arc::new(std::sync::Barrier::new(WORKERS + 1));
        let b_do_drop = Arc::new(std::sync::Barrier::new(WORKERS + 1));
        let b_dropped = Arc::new(std::sync::Barrier::new(WORKERS + 1));
        let b_do_trim = Arc::new(std::sync::Barrier::new(WORKERS + 1));
        let b_trimmed = Arc::new(std::sync::Barrier::new(WORKERS + 1));

        let mut handles = Vec::with_capacity(WORKERS);
        for t in 0..WORKERS {
            let ba = Arc::clone(&b_alloc);
            let bdd = Arc::clone(&b_do_drop);
            let bdp = Arc::clone(&b_dropped);
            let bdt = Arc::clone(&b_do_trim);
            let btm = Arc::clone(&b_trimmed);
            handles.push(thread::spawn(move || {
                let mut bufs = Vec::new();
                for &sz in &[64 * 1024usize, 128 * 1024, 256 * 1024, 512 * 1024, 2 * 1024 * 1024] {
                    let mut v = vec![0u8; sz];
                    for off in (0..sz).step_by(4096) {
                        v[off] = (t as u8).wrapping_add(1);
                    }
                    std::hint::black_box(&v);
                    bufs.push(v);
                }
                ba.wait();
                bdd.wait();
                drop(bufs);
                bdp.wait();
                bdt.wait();
                collect_mimalloc_heap();
                btm.wait();
            }));
        }

        b_alloc.wait();
        let peak = ProcessMem::current().private_bytes;
        b_do_drop.wait();
        b_dropped.wait();
        let after_drop = ProcessMem::current().private_bytes;
        b_do_trim.wait();
        b_trimmed.wait();
        trim_process_heap_thorough();
        let after_trim = ProcessMem::current().private_bytes;

        for h in handles {
            h.join().unwrap();
        }

        let to_mib = |b: u64| b as f64 / (1024.0 * 1024.0);
        let d_drop = after_drop.saturating_sub(before);
        let d_trim = after_trim.saturating_sub(before);
        eprintln!(
            "mimalloc burst test: before={:.2} MiB, peak={:.2} MiB, after_drop={:.2} MiB (+{:.2}), after_trim={:.2} MiB (+{:.2})",
            to_mib(before),
            to_mib(peak),
            to_mib(after_drop),
            to_mib(d_drop),
            to_mib(after_trim),
            to_mib(d_trim),
        );
        assert!(
            d_trim < 16 * 1024 * 1024,
            "expected delta after_trim < 16 MiB, got {:.2} MiB",
            to_mib(d_trim)
        );
    }

    #[test]
    fn file_hotkey_exits_app_filter_to_prev_or_all() {
        assert_eq!(file_hotkey_exit_app_target(FILTER_APP_IDX, None), Some(0));
        assert_eq!(file_hotkey_exit_app_target(FILTER_APP_IDX, Some(1)), Some(1));
        assert_eq!(
            file_hotkey_exit_app_target(FILTER_APP_IDX, Some(FILTER_APP_IDX)),
            Some(0)
        );
        assert_eq!(file_hotkey_exit_app_target(0, None), None);
        assert_eq!(file_hotkey_exit_app_target(2, Some(1)), None);
    }

    #[test]
    fn hidden_zero_width_subitem_never_falls_back_to_full_row_rect() {
        let row_rc = RECT {
            left: 0,
            top: 20,
            right: 900,
            bottom: 42,
        };
        let zero_hdr = RECT {
            left: 900,
            top: 0,
            right: 900,
            bottom: 24,
        };
        let zero_sub = RECT {
            left: 900,
            top: 20,
            right: 900,
            bottom: 42,
        };
        assert!(resolve_subitem_cell_rect(row_rc, 5, Some(zero_hdr), None).is_none());
        assert!(resolve_subitem_cell_rect(row_rc, 1, Some(zero_hdr), None).is_none());
        assert!(resolve_subitem_cell_rect(row_rc, 5, None, Some(zero_sub)).is_none());
        assert!(resolve_subitem_cell_rect(row_rc, 5, None, None).is_none());

        let vis_hdr_0 = RECT {
            left: 0,
            top: 0,
            right: 265,
            bottom: 24,
        };
        let got_0 = resolve_subitem_cell_rect(row_rc, 0, Some(vis_hdr_0), None).unwrap();
        assert_eq!((got_0.left, got_0.top, got_0.right, got_0.bottom), (0, 20, 265, 42));

        let vis_hdr_2 = RECT {
            left: 265,
            top: 0,
            right: 347,
            bottom: 24,
        };
        let got_2 = resolve_subitem_cell_rect(row_rc, 2, Some(vis_hdr_2), None).unwrap();
        assert_eq!((got_2.left, got_2.top, got_2.right, got_2.bottom), (265, 20, 347, 42));
    }

    #[test]
    fn strip_menu_mnemonic_handles_en_and_zh() {
        assert_eq!(strip_menu_mnemonic("Batch &Rename...\tShift+F2"), "Batch Rename");
        assert_eq!(strip_menu_mnemonic("批量重命名(&B)..."), "批量重命名");
        assert_eq!(strip_menu_mnemonic("&Move To Folder..."), "Move To Folder");
        assert_eq!(strip_menu_mnemonic("移动到文件夹(&V)..."), "移动到文件夹");
        assert_eq!(strip_menu_mnemonic("Cut && Paste(&C)"), "Cut & Paste");
    }

    #[test]
    fn app_mode_ignores_non_exe_live_sync_changes() {
        let wal_change = ChangedItem {
            full_path: r"C:\Users\demo\AppData\Local\Lighthing\run_history.wal".into(),
            is_dir: false,
            size: Some(256),
            mtime_sec: 100,
            is_remove: false,
        };
        let pf_change = ChangedItem {
            full_path: r"C:\Windows\Prefetch\CLIPPI.EXE-1234ABCD.pf".into(),
            is_dir: false,
            size: Some(4096),
            mtime_sec: 100,
            is_remove: false,
        };
        let log_change = ChangedItem {
            full_path: r"D:\Tools\clippi\debug.log".into(),
            is_dir: false,
            size: Some(64),
            mtime_sec: 100,
            is_remove: false,
        };
        let exe_change = ChangedItem {
            full_path: r"D:\Tools\clippi\clippi.exe".into(),
            is_dir: false,
            size: Some(4096),
            mtime_sec: 100,
            is_remove: false,
        };
        let bat_change = ChangedItem {
            full_path: r"D:\Tools\clippi\run_v2.bat".into(),
            is_dir: false,
            size: Some(256),
            mtime_sec: 100,
            is_remove: false,
        };
        let cmd_script_change = ChangedItem {
            full_path: r"D:\Tools\clippi\X31_GUI_v2.cmd".into(),
            is_dir: false,
            size: Some(128),
            mtime_sec: 100,
            is_remove: false,
        };
        let kbuild_cmd_change = ChangedItem {
            full_path: r"D:\kernel\.capture_v20.o.cmd".into(),
            is_dir: false,
            size: Some(42265),
            mtime_sec: 100,
            is_remove: false,
        };
        let dir_remove = ChangedItem {
            full_path: r"D:\Tools\clippi".into(),
            is_dir: true,
            size: None,
            mtime_sec: 0,
            is_remove: true,
        };

        let exts = vec!["exe".to_string(), "bat".to_string(), "cmd".to_string()];
        assert!(!app_changes_may_affect_supplement(
            "clipp",
            &exts,
            true,
            &[wal_change.clone(), pf_change, log_change, kbuild_cmd_change.clone()],
            false
        ));
        assert!(app_changes_may_affect_supplement(
            "clipp",
            &exts,
            false,
            &[kbuild_cmd_change],
            false
        ));
        assert!(!app_changes_may_affect_supplement(
            "c",
            &exts,
            true,
            std::slice::from_ref(&exe_change),
            true
        ));
        assert!(!app_changes_may_affect_supplement(
            "clipp",
            &[],
            true,
            std::slice::from_ref(&exe_change),
            false
        ));
        assert!(app_changes_may_affect_supplement("clipp", &exts, true, &[wal_change, exe_change], false));
        assert!(app_changes_may_affect_supplement("clipp", &exts, true, &[bat_change], false));
        assert!(app_changes_may_affect_supplement("clipp", &exts, true, &[cmd_script_change], false));
        assert!(app_changes_may_affect_supplement("clipp", &exts, true, &[dir_remove], false));
        assert!(app_changes_may_affect_supplement("clipp", &exts, true, &[], true));
    }

    #[test]
    fn find_best_app_run_row_picks_highest_run_count_then_recency_then_rank() {
        let mk = |name: &str, path: &str| -> apps::AppHit {
            apps::AppHit {
                entry: apps::AppEntry {
                    display_name: name.into(),
                    display_path: path.into(),
                    canonical_key: path.to_ascii_lowercase(),
                    target: apps::AppLaunchTarget::FilePath {
                        launch_path: path.into(),
                        resolved_exe: None,
                    },
                    size: None,
                    mtime_sec: 0,
                    search_terms: vec![name.to_ascii_lowercase()],
                    acronyms: Vec::new(),
                    has_hanzi: false,
                    letter_mask: 0,
                    priority: 0,
                    query_only: false,
                },
                score: 100,
                strong_match: true,
            }
        };

        let dir = std::env::temp_dir().join("lighthing_find_best_app_run_row_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut rh = RunHistory::load_from(dir.join("rh.wal"));

        let hits = vec![
            mk("ClipZero", r"C:\Apps\clipzero.exe"),
            mk("ClipOne", r"C:\Apps\clipone.exe"),
            mk("ClipThree", r"D:\Tools\clipthree.exe"),
        ];

        assert!(find_best_app_run_row(&hits, &rh).is_none());

        rh.record_run(r"C:\Apps\clipone.exe");
        rh.record_run(r"D:\Tools\clipthree.exe");
        rh.record_run(r"D:\Tools\clipthree.exe");
        rh.record_run(r"D:\Tools\clipthree.exe");

        let (best_idx, rec) = find_best_app_run_row(&hits, &rh).expect("best row");
        assert_eq!(best_idx, 2);
        assert_eq!(rec.run_count, 3);
        assert_eq!(rec.full_path, r"D:\Tools\clipthree.exe");

        // Tie on run_count prefers higher recency (`set_count` sets current unix timestamp, so compare >=).
        rh.set_count(r"C:\Apps\clipone.exe", 3);
        let (tied_idx, _) = find_best_app_run_row(&hits, &rh).expect("tied row");
        assert!(tied_idx == 1 || tied_idx == 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hidden_or_minimized_rebuild_defers_live_refresh() {
        assert!(!should_defer_rebuild_refresh(true, false));
        assert!(should_defer_rebuild_refresh(false, false));
        assert!(should_defer_rebuild_refresh(true, true));
        assert!(should_defer_rebuild_refresh(false, true));
    }

    #[test]
    fn bootstrap_empty_index_creates_valid_zero_entry_lthg() {
        let dir = std::env::temp_dir().join("lighthing_bootstrap_empty_index_test");
        let _ = std::fs::remove_dir_all(&dir);
        let target = dir.join("nested").join("index.lthg");

        let created = bootstrap_empty_index_at(Some(target.clone())).unwrap();
        assert_eq!(created, target);
        assert!(created.is_file());

        let (eng, recovered) =
            HybridEngine::open_with_fallback(&created, StorageMode::SsdMmap).unwrap();
        assert!(!recovered);
        assert_eq!(eng.total_entries(), 0);
        drop(eng);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rebuild_progress_parse_and_status_formatting() {
        assert_eq!(parse_rebuild_progress_text("2|123456\n"), Some((2, 123456)));
        assert_eq!(parse_rebuild_progress_text("3|9876543"), Some((3, 9876543)));
        assert_eq!(parse_rebuild_progress_text("bad"), None);

        let en = I18n::load("en-US");
        let zh = I18n::load("zh-CN");
        assert!(format_rebuild_status_text(&en, REBUILD_STAGE_UAC, 0, 1.0).contains("Administrator"));
        assert!(format_rebuild_status_text(&zh, REBUILD_STAGE_UAC, 0, 1.0).contains("管理员"));
        assert_eq!(
            format_rebuild_status_text(&en, REBUILD_STAGE_NTFS, 1_234_567, 2.34),
            "Scanning NTFS MFT... 1,234,567 items (2.3s)"
        );
        assert!(format_rebuild_status_text(&zh, REBUILD_STAGE_BUILD, 50_000, 4.5).contains("50,000"));
        assert!(format_rebuild_status_text(&en, REBUILD_STAGE_SCAN, 42, 0.9).contains("42 items"));
        assert!(format_rebuild_status_text(&en, REBUILD_STAGE_COMPACT, 0, 1.2).contains("1.2s"));
    }

    #[test]
    fn update_check_schedule_and_wake_catchup() {
        assert_eq!(compute_next_update_check_delay_ms(false, 6, false, true), None);
        assert_eq!(compute_next_update_check_delay_ms(false, 6, false, false), None);
        assert_eq!(
            compute_next_update_check_delay_ms(true, 0, false, true),
            Some(UPDATE_INITIAL_DELAY_MS)
        );
        assert_eq!(compute_next_update_check_delay_ms(true, 0, false, false), None);
        assert_eq!(compute_next_update_check_delay_ms(true, 0, true, false), None);
        assert_eq!(
            compute_next_update_check_delay_ms(true, 6, false, false),
            Some(6 * 3_600_000)
        );
        assert_eq!(
            compute_next_update_check_delay_ms(true, 6, true, false),
            Some(UPDATE_ERROR_RETRY_MS)
        );

        let t0 = std::time::Instant::now();
        assert!(!should_catchup_update_check(false, 6, false, Some(t0), t0));
        assert!(!should_catchup_update_check(true, 0, false, Some(t0), t0 + std::time::Duration::from_secs(7200)));
        assert!(!should_catchup_update_check(true, 6, true, Some(t0), t0 + std::time::Duration::from_secs(25_000)));
        assert!(!should_catchup_update_check(true, 6, false, None, t0 + std::time::Duration::from_secs(25_000)));
        assert!(!should_catchup_update_check(
            true,
            6,
            false,
            Some(t0),
            t0 + std::time::Duration::from_secs(6 * 3600 - 1)
        ));
        assert!(should_catchup_update_check(
            true,
            6,
            false,
            Some(t0),
            t0 + std::time::Duration::from_secs(6 * 3600)
        ));
    }

    #[test]
    fn live_viewport_anchor_preserves_visual_row_offset() {
        // Selected row 15 while viewport top=0 (offset=15). 40 new items arrive above it -> now row 55.
        assert_eq!(compute_anchored_top_index(55, 15, 5000, 34), 40);
        // Large burst (10,000 items arrive above selected row) -> shifts viewport right down to keep offset 15.
        assert_eq!(compute_anchored_top_index(10_015, 15, 250_000, 34), 10_000);
        // Selected item itself gets modified and jumps to row 0 -> clamps cleanly to top 0.
        assert_eq!(compute_anchored_top_index(0, 15, 5000, 34), 0);
        // Anchored at row 0 of viewport (offset=0) -> viewport tracks exact top of item.
        assert_eq!(compute_anchored_top_index(27, 0, 5000, 34), 27);
        // Near end of list -> clamps cleanly to max_top = show_n - page_rows.
        assert_eq!(compute_anchored_top_index(99, 5, 100, 30), 70);
    }

    #[test]
    fn live_anchor_picker_prefers_focused_then_visible_then_first() {
        // Viewport shows rows 20..54 (top=20, page=34). Focused row 28 wins.
        assert_eq!(pick_selection_anchor_idx(&[12, 28, 35], Some(28), 20, 34), Some((1, true)));
        // Focused row 12 is scrolled off-screen; picker tracks focused item as off-screen.
        assert_eq!(pick_selection_anchor_idx(&[12, 28, 35], Some(12), 20, 34), Some((0, false)));
        // No focused row -> picks first visible selected row (28).
        assert_eq!(pick_selection_anchor_idx(&[12, 28, 35], None, 20, 34), Some((1, true)));
        // All selected rows off-screen -> falls back to first selected, was_visible=false.
        assert_eq!(pick_selection_anchor_idx(&[2, 5], None, 20, 34), Some((0, false)));
        assert_eq!(pick_selection_anchor_idx(&[], Some(0), 20, 34), None);
    }

    #[test]
    fn live_viewport_visually_identical_allows_scrollbar_only_update() {
        let fps: Vec<VisRowFp> = (0..35)
            .map(|i| VisRowFp {
                eid: 1000 + i,
                delta_size: u64::MAX,
                delta_mtime: 0,
            })
            .collect();
        // 101 new items arrived above row 0; pinned selection shifted 15 -> 116, parity XOR flipped by 1.
        let new_xor = updated_zebra_parity_xor(0, 0, 101);
        assert!(is_live_viewport_visually_identical(
            false,
            5000,
            4899,
            true,
            &fps,
            &fps,
            0,
            101,
            34,
            &[15],
            &[116],
            Some(15),
            Some(116),
            true,
            0,
            new_xor,
        ));

        // If a delta entry updated size/mtime in-place inside the viewport -> must repaint.
        let mut altered_fps = fps.clone();
        altered_fps[3].delta_size = 4096;
        altered_fps[3].delta_mtime = 1797158000;
        assert!(!is_live_viewport_visually_identical(
            false,
            5000,
            5000,
            true,
            &fps,
            &altered_fps,
            0,
            0,
            34,
            &[15],
            &[15],
            Some(15),
            Some(15),
            true,
            0,
            0,
        ));

        // Dirty update rect beforehand -> must repaint.
        assert!(!is_live_viewport_visually_identical(
            false,
            5000,
            4899,
            false,
            &fps,
            &fps,
            0,
            101,
            34,
            &[15],
            &[116],
            Some(15),
            Some(116),
            true,
            0,
            new_xor,
        ));

        // Changed selection -> must repaint.
        assert!(!is_live_viewport_visually_identical(
            false,
            5000,
            4899,
            true,
            &fps,
            &fps,
            0,
            101,
            34,
            &[15],
            &[117],
            Some(15),
            Some(117),
            true,
            0,
            new_xor,
        ));
    }

    #[test]
    fn zebra_parity_xor_keeps_pinned_rows_stable_on_odd_and_even_shifts() {
        let mut xor = 0usize;
        let was_alt = is_alt_list_row(15, xor, true);
        // Shift by odd delta (+7 rows: 0 -> 7, item 15 -> 22)
        xor = updated_zebra_parity_xor(xor, 0, 7);
        assert_eq!(is_alt_list_row(22, xor, true), was_alt);
        // Shift again by odd delta (+3 rows: 7 -> 10, item 22 -> 25)
        xor = updated_zebra_parity_xor(xor, 7, 10);
        assert_eq!(is_alt_list_row(25, xor, true), was_alt);
        // Shift by even delta (+12 rows: 10 -> 22, item 25 -> 37)
        xor = updated_zebra_parity_xor(xor, 10, 22);
        assert_eq!(is_alt_list_row(37, xor, true), was_alt);
    }

    #[test]
    fn live_refresh_delay_throttles_chip_only_empty_search_and_large_views() {
        // Empty user search box with File filter chip active -> 1200 ms even if hits < 100k.
        assert_eq!(live_refresh_delay_ms("", 100), 1200);
        assert_eq!(live_refresh_delay_ms("   ", 500), 1200);
        // Broad typed query with >100k hits -> 1200 ms.
        assert_eq!(live_refresh_delay_ms("log", 250_000), 1200);
        // Narrow typed query -> 100 ms.
        assert_eq!(live_refresh_delay_ms("stats.json", 42), 100);
    }

    #[test]
    fn listview_setredraw_scroll_updates_top_and_leaves_client_clean() {
        unsafe {
            let icc = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_LISTVIEW_CLASSES,
            };
            InitCommonControlsEx(&icc);

            let hinst = GetModuleHandleW(null());
            let host = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("").as_ptr(),
                WS_POPUP,
                0,
                0,
                640,
                480,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            assert!(!host.is_null());

            let lv = CreateWindowExW(
                0,
                WC_LISTVIEWW,
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_VSCROLL | LVS_REPORT | LVS_OWNERDATA | LVS_SHOWSELALWAYS,
                0,
                0,
                620,
                440,
                host,
                null_mut(),
                hinst,
                null(),
            );
            assert!(!lv.is_null());
            SendMessageW(lv, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, LVS_EX_DOUBLEBUFFER as LPARAM);

            let mut wt = wide("Name");
            let mut col: LVCOLUMNW = std::mem::zeroed();
            col.mask = LVCF_TEXT | LVCF_WIDTH;
            col.cx = 300;
            col.pszText = wt.as_mut_ptr();
            SendMessageW(lv, LVM_INSERTCOLUMNW, 0, &col as *const _ as LPARAM);

            SendMessageW(lv, LVM_SETITEMCOUNT, 250_000, 0);
            let set_init = LVITEMW {
                stateMask: LVIS_SELECTED | LVIS_FOCUSED,
                state: LVIS_SELECTED | LVIS_FOCUSED,
                ..std::mem::zeroed()
            };
            SendMessageW(lv, LVM_SETITEMSTATE, 15, &set_init as *const _ as LPARAM);
            ValidateRect(lv, null());

            let page = SendMessageW(lv, LVM_GETCOUNTPERPAGE, 0, 0).max(1) as usize;
            let row_h = measure_list_row_height(lv, host, 0, 250_000);

            SendMessageW(lv, WM_SETREDRAW, 0, 0);
            SendMessageW(
                lv,
                LVM_SETITEMCOUNT,
                250_100,
                (LVSICF_NOSCROLL | LVSICF_NOINVALIDATEALL) as LPARAM,
            );
            clear_list_selection(lv);
            let set_new = LVITEMW {
                stateMask: LVIS_SELECTED | LVIS_FOCUSED,
                state: LVIS_SELECTED | LVIS_FOCUSED,
                ..std::mem::zeroed()
            };
            SendMessageW(lv, LVM_SETITEMSTATE, 115, &set_new as *const _ as LPARAM);
            SendMessageW(lv, LVM_SETSELECTIONMARK, 0, 115);

            let scrolled_top = scroll_list_to_top_index_with_row_h(
                lv,
                100,
                Some(115),
                250_100,
                page,
                row_h,
            );
            ValidateRect(lv, null());
            SendMessageW(lv, WM_SETREDRAW, 1, 0);
            SendMessageW(lv, WM_NCPAINT, 1, 0);

            assert_eq!(scrolled_top, 100);
            assert_eq!(SendMessageW(lv, LVM_GETTOPINDEX, 0, 0) as usize, 100);
            assert_eq!(selected_rows(lv), vec![115]);
            assert_eq!(focused_list_row(lv), Some(115));
            assert_eq!(GetUpdateRect(lv, null_mut(), 0), 0);

            DestroyWindow(host);
        }
    }

    #[test]
    fn hidden_dispinfo_col_skips_hidden_subitems_only() {
        let mut vis = [true; 10];
        vis[6] = false; // Created
        vis[8] = false; // Type
        vis[9] = false; // Attrs
        vis[0] = false; // Column 0 carries row icon & label and is never treated as hidden subitem.
        assert!(!is_hidden_dispinfo_col(0, &vis));
        assert!(!is_hidden_dispinfo_col(-1, &vis));
        assert!(!is_hidden_dispinfo_col(1, &vis));
        assert!(is_hidden_dispinfo_col(6, &vis));
        assert!(is_hidden_dispinfo_col(8, &vis));
        assert!(is_hidden_dispinfo_col(9, &vis));
        assert!(!is_hidden_dispinfo_col(99, &vis));
    }

    #[test]
    fn row_near_viewport_bounds_rejects_offscreen_crawlers() {
        // top=100, page=30 -> allowed [96..=138]
        assert!(!is_row_near_viewport(0, 100, 30));
        assert!(!is_row_near_viewport(95, 100, 30));
        assert!(is_row_near_viewport(96, 100, 30));
        assert!(is_row_near_viewport(115, 100, 30));
        assert!(is_row_near_viewport(138, 100, 30));
        assert!(!is_row_near_viewport(139, 100, 30));
        assert!(!is_row_near_viewport(249_999, 100, 30));
        // top=0 saturates cleanly without underflow.
        assert!(is_row_near_viewport(0, 0, 30));
        assert!(!is_row_near_viewport(50, 0, 30));
    }

    #[test]
    fn compute_live_client_repaint_distinguishes_none_partial_and_full() {
        let fps: Vec<VisRowFp> = (0..35)
            .map(|i| VisRowFp {
                eid: 1000 + i,
                delta_size: u64::MAX,
                delta_mtime: 0,
            })
            .collect();
        // Identical viewport with shifted selection offset -> None.
        let xor1 = updated_zebra_parity_xor(0, 0, 10);
        assert_eq!(
            compute_live_client_repaint(
                false,
                5000,
                4990,
                true,
                &fps,
                &fps,
                0,
                10,
                true,
                0,
                xor1,
                &[15],
                &[25],
                Some(15),
                Some(25),
            ),
            LiveClientRepaint::None
        );

        // Two rows below selected row 15 changed in-place -> only rows 17 & 19 dirty.
        let mut partial = fps.clone();
        partial[17].delta_mtime = 12345;
        partial[19].delta_size = 512;
        assert_eq!(
            compute_live_client_repaint(
                false,
                5000,
                5000,
                true,
                &fps,
                &partial,
                0,
                0,
                true,
                0,
                0,
                &[15],
                &[15],
                Some(15),
                Some(15),
            ),
            LiveClientRepaint::Rows(vec![17, 19])
        );

        // If all rows changed -> collapses to Full.
        let all_diff: Vec<VisRowFp> = (0..35)
            .map(|i| VisRowFp {
                eid: 2000 + i,
                delta_size: u64::MAX,
                delta_mtime: 0,
            })
            .collect();
        assert_eq!(
            compute_live_client_repaint(
                false,
                5000,
                5000,
                true,
                &fps,
                &all_diff,
                0,
                0,
                true,
                0,
                0,
                &[15],
                &[15],
                Some(15),
                Some(15),
            ),
            LiveClientRepaint::Full
        );
    }

    #[test]
    fn selected_rows_and_targeted_clear_on_250k_listview() {
        unsafe {
            let icc = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_LISTVIEW_CLASSES,
            };
            InitCommonControlsEx(&icc);

            let hinst = GetModuleHandleW(null());
            let host = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("").as_ptr(),
                WS_POPUP,
                0,
                0,
                640,
                480,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            assert!(!host.is_null());

            let lv = CreateWindowExW(
                0,
                WC_LISTVIEWW,
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | LVS_REPORT | LVS_OWNERDATA | LVS_SHOWSELALWAYS,
                0,
                0,
                620,
                440,
                host,
                null_mut(),
                hinst,
                null(),
            );
            assert!(!lv.is_null());
            SendMessageW(lv, LVM_SETITEMCOUNT, 250_000, 0);

            for (idx, r) in [12usize, 140_000usize].into_iter().enumerate() {
                let it = LVITEMW {
                    stateMask: LVIS_SELECTED | LVIS_FOCUSED,
                    state: if idx == 1 {
                        LVIS_SELECTED | LVIS_FOCUSED
                    } else {
                        LVIS_SELECTED
                    },
                    ..std::mem::zeroed()
                };
                SendMessageW(lv, LVM_SETITEMSTATE, r, &it as *const _ as LPARAM);
            }
            assert_eq!(selected_rows(lv), vec![12, 140_000]);
            assert_eq!(focused_list_row(lv), Some(140_000));

            clear_list_selection_targeted(lv, &[12, 140_000], Some(140_000));
            assert!(selected_rows(lv).is_empty());
            assert_eq!(focused_list_row(lv), None);

            DestroyWindow(host);
        }
    }

    #[test]
    fn listview_suppressed_setredraw_triggers_zero_client_paints() {
        struct ProbeCtx {
            suppress_paint: Rc<Cell<bool>>,
            paint_calls: Cell<u32>,
        }

        unsafe extern "system" fn probe_subclass_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
            uid_subclass: usize,
            dw_ref_data: usize,
        ) -> LRESULT {
            if msg == WM_NCDESTROY {
                RemoveWindowSubclass(hwnd, Some(probe_subclass_proc), uid_subclass);
                return DefSubclassProc(hwnd, msg, wparam, lparam);
            }
            let ctx = &*(dw_ref_data as *const ProbeCtx);
            if msg == WM_PAINT {
                if ctx.suppress_paint.get() {
                    let mut ps: PAINTSTRUCT = std::mem::zeroed();
                    BeginPaint(hwnd, &mut ps);
                    EndPaint(hwnd, &ps);
                    return 0;
                }
                ctx.paint_calls.set(ctx.paint_calls.get() + 1);
            } else if msg == WM_ERASEBKGND && ctx.suppress_paint.get() {
                return 1;
            }
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }

        unsafe {
            let icc = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_LISTVIEW_CLASSES,
            };
            InitCommonControlsEx(&icc);

            let hinst = GetModuleHandleW(null());
            let host = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("").as_ptr(),
                WS_POPUP | WS_CLIPCHILDREN,
                -3000,
                -3000,
                640,
                480,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            assert!(!host.is_null());

            let lv = CreateWindowExW(
                0,
                WC_LISTVIEWW,
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_VSCROLL | LVS_REPORT | LVS_OWNERDATA | LVS_SHOWSELALWAYS,
                0,
                0,
                620,
                440,
                host,
                null_mut(),
                hinst,
                null(),
            );
            assert!(!lv.is_null());
            SendMessageW(lv, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, LVS_EX_DOUBLEBUFFER as LPARAM);

            let mut wt = wide("Name");
            let mut col: LVCOLUMNW = std::mem::zeroed();
            col.mask = LVCF_TEXT | LVCF_WIDTH;
            col.cx = 300;
            col.pszText = wt.as_mut_ptr();
            SendMessageW(lv, LVM_INSERTCOLUMNW, 0, &col as *const _ as LPARAM);

            let ctx = Box::new(ProbeCtx {
                suppress_paint: Rc::new(Cell::new(false)),
                paint_calls: Cell::new(0),
            });
            let ctx_ptr = (&*ctx as *const ProbeCtx) as usize;
            assert_ne!(
                SetWindowSubclass(lv, Some(probe_subclass_proc), 9001, ctx_ptr),
                0
            );

            SendMessageW(lv, LVM_SETITEMCOUNT, 250_000, 0);
            ShowWindow(host, 4 /* SW_SHOWNOACTIVATE */);
            UpdateWindow(lv);
            ctx.paint_calls.set(0);

            let page = SendMessageW(lv, LVM_GETCOUNTPERPAGE, 0, 0).max(1) as usize;
            let row_h = measure_list_row_height(lv, host, 0, 250_000);

            SendMessageW(lv, WM_SETREDRAW, 0, 0);
            SendMessageW(
                lv,
                LVM_SETITEMCOUNT,
                250_100,
                (LVSICF_NOSCROLL | LVSICF_NOINVALIDATEALL) as LPARAM,
            );
            let set_sel = LVITEMW {
                stateMask: LVIS_SELECTED | LVIS_FOCUSED,
                state: LVIS_SELECTED | LVIS_FOCUSED,
                ..std::mem::zeroed()
            };
            SendMessageW(lv, LVM_SETITEMSTATE, 115, &set_sel as *const _ as LPARAM);
            let scrolled_top = scroll_list_to_top_index_with_row_h(
                lv,
                100,
                Some(115),
                250_100,
                page,
                row_h,
            );
            finish_list_redraw_suppress_paint(lv, &ctx.suppress_paint, &LiveClientRepaint::None);
            UpdateWindow(lv);

            assert_eq!(scrolled_top, 100);
            assert_eq!(SendMessageW(lv, LVM_GETTOPINDEX, 0, 0) as usize, 100);
            assert_eq!(ctx.paint_calls.get(), 0);
            assert_eq!(GetUpdateRect(lv, null_mut(), 0), 0);

            DestroyWindow(host);
            drop(ctx);
        }
    }

    #[test]
    fn auto_live_refresh_defers_while_any_item_selected() {
        // Live auto-follow runs ONLY when visible, unminimized, no menu, no selection, and at top (top == 0).
        assert!(!should_defer_auto_live_refresh(true, false, false, false, false));
        // Selecting an item freezes auto-follow even at top == 0.
        assert!(should_defer_auto_live_refresh(true, false, false, true, false));
        // Scrolling away from top (top > 0) freezes auto-follow even with NO selection.
        assert!(should_defer_auto_live_refresh(true, false, false, false, true));
        assert!(should_defer_auto_live_refresh(true, false, false, true, true));
        assert!(should_defer_auto_live_refresh(false, false, false, false, false));
        assert!(should_defer_auto_live_refresh(true, true, false, false, false));
        assert!(should_defer_auto_live_refresh(true, false, true, false, false));
    }

    #[test]
    fn inflight_auto_live_update_dropped_while_selected_but_forced_mutations_apply() {
        assert!(should_drop_inflight_live_update(STAGE_LIVE_UPDATE, false, true, false));
        assert!(should_drop_inflight_live_update(STAGE_LIVE_UPDATE, false, false, true));
        assert!(!should_drop_inflight_live_update(STAGE_LIVE_UPDATE, true, true, true));
        assert!(!should_drop_inflight_live_update(STAGE_LIVE_UPDATE, false, false, false));
        assert!(!should_drop_inflight_live_update(STAGE_RESET, false, true, true));
        assert!(!should_drop_inflight_live_update(STAGE_EXPAND, false, true, true));
    }

    #[test]
    fn pending_scroll_merge_and_target_math() {
        assert_eq!(wheel_delta_to_scroll_lines(120), -3);
        assert_eq!(wheel_delta_to_scroll_lines(-120), 3);
        assert_eq!(wheel_delta_to_scroll_lines(30), -1);
        assert_eq!(wheel_delta_to_scroll_lines(-30), 1);
        assert_eq!(wheel_delta_to_scroll_lines(0), 0);

        let m1 = merge_pending_scroll(
            PendingScrollAfterRefresh::DeltaLines(-3),
            PendingScrollAfterRefresh::DeltaLines(-3),
        );
        assert_eq!(m1, PendingScrollAfterRefresh::DeltaLines(-6));

        let m2 = merge_pending_scroll(m1, PendingScrollAfterRefresh::AbsoluteTop(40));
        assert_eq!(m2, PendingScrollAfterRefresh::AbsoluteTop(40));
        assert_eq!(
            merge_pending_scroll(m2, PendingScrollAfterRefresh::DeltaLines(5)),
            PendingScrollAfterRefresh::AbsoluteTop(45)
        );
        assert_eq!(
            merge_pending_scroll(
                PendingScrollAfterRefresh::Bottom,
                PendingScrollAfterRefresh::DeltaLines(-2)
            ),
            PendingScrollAfterRefresh::DeltaLines(-2)
        );

        assert_eq!(
            apply_pending_scroll_target(100, Some(PendingScrollAfterRefresh::DeltaLines(-10)), 5000),
            90
        );
        assert_eq!(
            apply_pending_scroll_target(5, Some(PendingScrollAfterRefresh::DeltaLines(-20)), 5000),
            0
        );
        assert_eq!(
            apply_pending_scroll_target(100, Some(PendingScrollAfterRefresh::Bottom), 5000),
            5000
        );

        // Frozen scrollbar expands nMax & shifts thumb position without moving list top index.
        let (n_max, n_pos, n_page) = compute_frozen_scrollbar_metrics(1000, 50, 30, 120, 40);
        assert_eq!(n_max, 1119);
        assert_eq!(n_pos, 90);
        assert_eq!(n_page, 30);
    }

    #[test]
    fn frozen_scrollbar_setscrollinfo_updates_thumb_with_zero_client_paints() {
        struct SbPaintCtx {
            paint_calls: Cell<u32>,
        }
        unsafe extern "system" fn sb_subclass_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
            uid_subclass: usize,
            dw_ref_data: usize,
        ) -> LRESULT {
            if msg == WM_NCDESTROY {
                RemoveWindowSubclass(hwnd, Some(sb_subclass_proc), uid_subclass);
                return DefSubclassProc(hwnd, msg, wparam, lparam);
            }
            let ctx = &*(dw_ref_data as *const SbPaintCtx);
            if msg == WM_PAINT {
                ctx.paint_calls.set(ctx.paint_calls.get() + 1);
            }
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }

        unsafe {
            let icc = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_LISTVIEW_CLASSES,
            };
            InitCommonControlsEx(&icc);

            let hinst = GetModuleHandleW(null());
            let host = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("").as_ptr(),
                WS_POPUP | WS_CLIPCHILDREN,
                -3000,
                -3000,
                640,
                480,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            assert!(!host.is_null());

            let lv = CreateWindowExW(
                0,
                WC_LISTVIEWW,
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_VSCROLL | LVS_REPORT | LVS_OWNERDATA | LVS_SHOWSELALWAYS,
                0,
                0,
                620,
                440,
                host,
                null_mut(),
                hinst,
                null(),
            );
            assert!(!lv.is_null());

            let mut wt = wide("Name");
            let mut col: LVCOLUMNW = std::mem::zeroed();
            col.mask = LVCF_TEXT | LVCF_WIDTH;
            col.cx = 300;
            col.pszText = wt.as_mut_ptr();
            SendMessageW(lv, LVM_INSERTCOLUMNW, 0, &col as *const _ as LPARAM);

            let ctx = Box::new(SbPaintCtx {
                paint_calls: Cell::new(0),
            });
            let ctx_ptr = (&*ctx as *const SbPaintCtx) as usize;
            assert_ne!(SetWindowSubclass(lv, Some(sb_subclass_proc), 9002, ctx_ptr), 0);

            SendMessageW(lv, LVM_SETITEMCOUNT, 500, 0);
            ShowWindow(host, 4 /* SW_SHOWNOACTIVATE */);
            UpdateWindow(lv);
            ctx.paint_calls.set(0);

            let page = SendMessageW(lv, LVM_GETCOUNTPERPAGE, 0, 0).max(1) as usize;
            let (n_max, n_pos, n_page) = compute_frozen_scrollbar_metrics(500, 0, page, 120, 40);
            let si = SCROLLINFO {
                cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                nMin: 0,
                nMax: n_max,
                nPage: n_page,
                nPos: n_pos,
                nTrackPos: 0,
            };
            SetScrollInfo(lv, SB_VERT, &si, 1);
            UpdateWindow(lv);

            let mut got: SCROLLINFO = std::mem::zeroed();
            got.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
            got.fMask = SIF_RANGE | SIF_PAGE | SIF_POS;
            assert_ne!(GetScrollInfo(lv, SB_VERT, &mut got), 0);
            assert_eq!(got.nMax, n_max);
            assert_eq!(got.nPos, n_pos);
            assert_eq!(ctx.paint_calls.get(), 0);
            assert_eq!(GetUpdateRect(lv, null_mut(), 0), 0);
            assert_eq!(SendMessageW(lv, LVM_GETTOPINDEX, 0, 0), 0);

            DestroyWindow(host);
            drop(ctx);
        }
    }

    #[test]
    fn enter_waits_while_refining_when_best_run_missing_from_preview() {
        // Refining Stage 1 finished with best_run_eid outside FAST_PREVIEW_CAP -> must wait.
        assert!(should_wait_query_on_enter(
            false, false, false, false, 7, 7, true, true, false
        ));
        // Already in preview stage -> can select immediately without waiting for Stage 2.
        assert!(!should_wait_query_on_enter(
            false, false, false, false, 7, 7, true, true, true
        ));
        // Finalized Stage 2 -> do not wait even if missing.
        assert!(!should_wait_query_on_enter(
            false, false, false, false, 7, 7, false, true, false
        ));
        // Already has a manual selection -> pressing Enter should open it right away.
        assert!(!should_wait_query_on_enter(
            false, false, false, true, 7, 7, true, true, false
        ));
        // Generation mismatch or debounce pending always waits.
        assert!(should_wait_query_on_enter(
            false, true, false, true, 7, 7, false, false, false
        ));
        assert!(should_wait_query_on_enter(
            false, false, false, true, 6, 7, false, false, false
        ));
        // APP mode only waits on debounce or in-flight supplement with empty selection.
        assert!(should_wait_query_on_enter(
            true, false, true, false, 7, 7, false, false, false
        ));
        assert!(!should_wait_query_on_enter(
            true, false, true, true, 7, 7, false, false, false
        ));
    }

    #[test]
    fn select_best_run_for_result_handles_cap_truncation_and_fallback() {
        let mk_rec = |name: &str, rc: u32| RunRecord {
            full_path: format!(r"D:\Tools\{name}.exe"),
            run_count: rc,
            last_run_unix: 1_797_900_000,
        };
        let mk_res = |ids: Vec<u32>, total_hits: usize| VirtualSearchResult {
            backing: VirtualBacking::HitIds(ids),
            total_hits,
            elapsed_ms: 0.0,
            blocks_scanned: 0,
            blocks_total: 0,
            ssd_bytes_read: 0,
        };

        let matched = vec![(mk_rec("top1", 50), 999), (mk_rec("second", 20), 42)];

        // 1. Truncated result (`total_hits > ids.len()`): appends candidate #1 so row_of_eid works.
        let mut trunc = mk_res((0..10).collect(), 500_000);
        let picked = select_best_run_for_result(&matched, &mut trunc, false, |_| true);
        assert_eq!(picked.as_ref().map(|(_, eid)| *eid), Some(999));
        match &trunc.backing {
            VirtualBacking::HitIds(ids) => {
                assert_eq!(ids.len(), 11);
                assert_eq!(ids[10], 999);
            }
            _ => panic!("expected HitIds"),
        }

        // 2. Complete result (`total_hits <= ids.len()`): falls back to #2 present in `ids`.
        let mut complete = mk_res(vec![10, 42, 77], 3);
        let picked2 = select_best_run_for_result(&matched, &mut complete, false, |_| true);
        assert_eq!(picked2.as_ref().map(|(_, eid)| *eid), Some(42));
        match &complete.backing {
            VirtualBacking::HitIds(ids) => assert_eq!(ids.len(), 3),
            _ => panic!("expected HitIds"),
        }

        // 3. Excluded candidate #1 (`allow_eid(999) == false`) falls back to #2 even when truncated.
        let mut excl = mk_res((0..10).collect(), 500_000);
        let picked3 = select_best_run_for_result(&matched, &mut excl, false, |eid| eid != 999);
        assert_eq!(picked3.as_ref().map(|(_, eid)| *eid), Some(42));
        match &excl.backing {
            VirtualBacking::HitIds(ids) => assert_eq!(ids.last().copied(), Some(42)),
            _ => panic!("expected HitIds"),
        }

        // 4. Preview stage returns #1 allowed without mutating `ids`.
        let mut preview = mk_res((0..10).collect(), 1000);
        let picked4 = select_best_run_for_result(&matched, &mut preview, true, |_| true);
        assert_eq!(picked4.as_ref().map(|(_, eid)| *eid), Some(999));
        match &preview.backing {
            VirtualBacking::HitIds(ids) => assert_eq!(ids.len(), 10),
            _ => panic!("expected HitIds"),
        }

        // 5. Complete result with no candidates in `ids` returns None.
        let mut disjoint = mk_res(vec![1, 2, 3], 3);
        assert!(select_best_run_for_result(&matched, &mut disjoint, false, |_| true).is_none());
    }
}
