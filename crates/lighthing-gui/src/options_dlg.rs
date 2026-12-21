use std::cell::{Cell, RefCell};
use std::fs;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::Once;

use lighthing_core::{FutureMtimeMode, StorageMode};
use lighthing_ntfs::{is_ntfs_admin_available, list_local_volumes};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, RedrawWindow, SetBkColor, SetTextColor, HBRUSH, HDC,
    HFONT, RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE, RDW_UPDATENOW,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::{
    ChooseColorW, GetOpenFileNameW, GetSaveFileNameW, CHOOSECOLORW, OFN_FILEMUSTEXIST,
    OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Controls::{
    LVCF_FMT, LVCF_TEXT, LVCF_WIDTH, LVCFMT_LEFT, LVCOLUMNW, LVIF_PARAM, LVIF_STATE, LVIF_TEXT,
    LVIS_FOCUSED, LVIS_SELECTED, LVITEMW, LVM_DELETEALLITEMS, LVM_GETNEXTITEM, LVM_INSERTCOLUMNW,
    LVM_INSERTITEMW, LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMSTATE, LVM_SETITEMTEXTW,
    LVNI_SELECTED, LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT, LVS_REPORT, LVS_SHOWSELALWAYS,
    LVS_SINGLESEL, LVN_ITEMCHANGED, NMHDR, NMLISTVIEW, WC_LISTVIEWW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetKeyState, SetFocus, VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_MENU, VK_RWIN,
    VK_SHIFT,
};
use windows_sys::Win32::UI::Shell::{
    DefSubclassProc, RemoveWindowSubclass, SHBrowseForFolderW, SHGetPathFromIDListW,
    SetWindowSubclass, BROWSEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, GetClientRect, GetWindowRect,
    IsWindow, LoadCursorW, MessageBoxW, PostMessageW, RegisterClassExW, SendMessageW,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowTextW, ShowWindow, TrackPopupMenu,
    AppendMenuW, CreatePopupMenu, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON,
    BS_PUSHBUTTON, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL, CBN_SELCHANGE, CBS_DROPDOWNLIST,
    CREATESTRUCTW, DLGC_WANTALLKEYS, EN_CHANGE, EN_SETFOCUS, ES_AUTOHSCROLL, ES_CENTER, ES_NUMBER,
    ES_READONLY, GWLP_USERDATA, IDC_ARROW, IDYES, LB_ADDSTRING, LB_GETCURSEL, LB_SETCURSEL,
    LBN_SELCHANGE, LBS_NOINTEGRALHEIGHT, LBS_NOTIFY, MB_ICONERROR, MB_ICONINFORMATION,
    MB_ICONQUESTION, MB_OK, MB_YESNO, MF_SEPARATOR, MF_STRING, SW_HIDE, SW_SHOW, TPM_LEFTALIGN,
    TPM_RETURNCMD, TPM_TOPALIGN, WM_APP, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CREATE,
    WM_CTLCOLORBTN, WM_CTLCOLORDLG, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX, WM_CTLCOLORSTATIC,
    WM_ERASEBKGND, WM_GETDLGCODE, WM_HSCROLL, WM_KEYDOWN, WM_NCDESTROY, WM_NOTIFY, WM_SETFONT,
    WM_SETREDRAW, WM_SYSCHAR, WM_SYSKEYDOWN, WM_USER, WNDCLASSEXW, WS_CAPTION, WS_CHILD,
    WS_CLIPCHILDREN, WS_EX_CLIENTEDGE, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    WS_VSCROLL,
};

use crate::config::{
    append_chord_spec, colorref_to_hex, is_desktop_shortcut_installed,
    is_folder_context_menu_enabled, is_run_at_startup, is_start_menu_shortcut_installed,
    parse_chord_list, AppConfig, ContextMenuMode, CtxItemVis, EnterScrollAlign,
    FilterIndicatorStyle, HighlightStyle, HomeTriState, KeyChord, OnTopMode, PreviewDock,
    ShortcutConfig, SidePos, StatusBarStyle, ThemeMode,
};
use crate::dialogs::{
    center_on_parent, clone_window_rc, edit_text, find_existing_dialog,
    register_hotkey_capture_edit, register_modeless_hwnd, take_window_rc,
    unregister_hotkey_capture_edit, unregister_modeless_hwnd,
};
use crate::i18n::I18n;
use crate::theme::{
    apply_combobox_theme, apply_control_theme, apply_listview_theme, apply_window_dark_mode,
    create_ui_font, create_ui_font_bold, load_app_icon, scale, wide, ThemePalette,
};

const BST_UNCHECKED: WPARAM = 0;
const BST_CHECKED: WPARAM = 1;
const NUM_PAGES: usize = 17;
const CC_RGBINIT_FLAG: u32 = 0x0000_0001;
const CC_FULLOPEN_FLAG: u32 = 0x0000_0002;
const CB_GETLBTEXT: u32 = 0x0148;
const CB_GETLBTEXTLEN: u32 = 0x0149;
const WS_BORDER_STYLE: u32 = 0x0080_0000;

// Trackbar messages / styles (msctls_trackbar32)
const TBS_AUTOTICKS: u32 = 0x0001;
const TBM_GETPOS: u32 = WM_USER;
const TBM_SETPOS: u32 = WM_USER + 5;
const TBM_SETRANGEMIN: u32 = WM_USER + 7;
const TBM_SETRANGEMAX: u32 = WM_USER + 8;
const TBM_SETTICFREQ: u32 = WM_USER + 20;

// ListBox extra messages
const LB_DELETESTRING: u32 = 0x0182;
const LB_RESETCONTENT: u32 = 0x0184;
const LB_GETTEXT: u32 = 0x0189;
const LB_GETTEXTLEN: u32 = 0x018A;
const LB_GETCOUNT: u32 = 0x018B;

// Folder picker flags
const BIF_RETURNONLYFSDIRS: u32 = 0x0001;
const BIF_NEWDIALOGSTYLE: u32 = 0x0040;

pub const WM_OPTIONS_APPLIED: u32 = WM_APP + 18;
pub const WM_OPTIONS_ACTION: u32 = WM_APP + 21;

pub const OPT_ACT_REBUILD_NTFS: usize = 1;
pub const OPT_ACT_REBUILD_SCAN: usize = 2;
pub const OPT_ACT_COMPACT: usize = 3;
pub const OPT_ACT_OPEN_RUN_HIST: usize = 4;
pub const OPT_ACT_CLEAR_SEARCH_HIST: usize = 5;
pub const OPT_ACT_OPEN_INI: usize = 6;
pub const OPT_ACT_RESCAN_FOLDERS: usize = 7;
pub const OPT_ACT_OPEN_EFU_EDITOR: usize = 8;
pub const OPT_ACT_OPEN_APP_ALIASES: usize = 9;
pub const OPT_ACT_CHECK_UPDATE: usize = 10;
pub const OPT_ACT_OPEN_DEFAULT_APPS: usize = 11;

pub struct OptionsResult {
    pub cfg: AppConfig,
    pub run_at_startup: bool,
    pub startup_changed: bool,
    pub folder_context_menu: bool,
    pub folder_ctx_changed: bool,
    pub file_assoc_registered: bool,
    pub file_assoc_changed: bool,
    pub media_context_menu: bool,
    pub media_ctx_changed: bool,
    pub start_menu_shortcut: bool,
    pub start_menu_changed: bool,
    pub desktop_shortcut: bool,
    pub desktop_changed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum OptionsTab {
    General = 0,
    Ui = 1,
    Home = 2,
    Search = 3,
    Results = 4,
    AppLauncher = 5,
    FontsAndColors = 6,
    Preview = 7,
    ContextMenu = 8,
    Keyboard = 9,
    History = 10,
    Indexes = 11,
    Ntfs = 12,
    Folders = 13,
    FileLists = 14,
    Exclude = 15,
    Advanced = 16,
}

const CLS_OPTIONS: &str = "LighthingOptionsDlg";
const SUBCLASS_OPT_HK_EDIT: usize = 201;
static REG_OPTIONS_CLS: Once = Once::new();

#[inline]
fn tr<'a>(is_zh: bool, en: &'a str, zh: &'a str) -> &'a str {
    if is_zh { zh } else { en }
}

const ID_CAT_LIST: usize = 1001;
const ID_BTN_DEFAULTS: usize = 1002;
const ID_BTN_OK: usize = 1003;
const ID_BTN_CANCEL: usize = 1004;
const ID_BTN_APPLY: usize = 1005;
const ID_BTN_IMPORT: usize = 1006;
const ID_BTN_EXPORT: usize = 1007;

// Page 0: General
const ID_GEN_LANG: usize = 1101;
const ID_GEN_QUICK_MODE: usize = 1102;
const ID_GEN_STARTUP: usize = 1103;
const ID_GEN_IME: usize = 1104;
const ID_GEN_PINYIN: usize = 1105;
const ID_GEN_QUICK_COL: usize = 1106;
const ID_GEN_AUTO_UPDATE: usize = 1107;
const ID_GEN_RUN_ADMIN: usize = 1108;
const ID_GEN_FOLDER_CTX: usize = 1109;
const ID_GEN_START_MENU_LNK: usize = 1110;
const ID_GEN_DESKTOP_LNK: usize = 1111;
const ID_GEN_UPDATE_INTERVAL: usize = 1112;
const ID_GEN_CHECK_UPDATE_NOW: usize = 1113;
const ID_GEN_FILE_ASSOC: usize = 1114;
const ID_GEN_MEDIA_CTX: usize = 1115;
const ID_GEN_DEFAULT_APPS_BTN: usize = 1116;

// Page 1: UI
const ID_UI_THEME: usize = 1121;
const ID_UI_FONT_SIZE: usize = 1122;
const ID_UI_HL: usize = 1123;
const ID_UI_SB: usize = 1124;
const ID_UI_ONTOP: usize = 1125;
const ID_UI_FILTER_POS: usize = 1126;
const ID_UI_FILTER_IND: usize = 1127;
const ID_UI_MENU_BAR: usize = 1128;
const ID_UI_STATUS_BAR: usize = 1129;
const ID_UI_SHORTCUT_OSD: usize = 1130;
const ID_UI_OSD_SLIDER: usize = 1131;
const ID_UI_OSD_OPACITY_EDIT: usize = 1132;
const ID_UI_RUN_BG: usize = 1133;
const ID_UI_TRAY_ICON: usize = 1134;
const ID_UI_SINGLE_TRAY: usize = 1135;
const ID_UI_NEW_WIN_TRAY: usize = 1136;
const ID_UI_WIN_OPACITY_SLIDER: usize = 1137;
const ID_UI_WIN_OPACITY_EDIT: usize = 1138;

// Page 2: Home
const ID_HOME_CASE: usize = 1141;
const ID_HOME_WHOLE: usize = 1142;
const ID_HOME_PATH: usize = 1143;
const ID_HOME_REGEX: usize = 1144;
const ID_HOME_PINYIN: usize = 1145;
const ID_HOME_FILTER: usize = 1146;
const ID_HOME_SORT: usize = 1147;
const ID_HOME_SEARCH: usize = 1148;
const ID_HOME_BOOST_HIST: usize = 1149;

// Page 3: Search
const ID_SRC_AS_TYPE: usize = 1161;
const ID_SRC_DELAY: usize = 1162;
const ID_SRC_SEL_CLICK: usize = 1163;
const ID_SRC_FOCUS_ACT: usize = 1164;
const ID_SRC_WHOLE_WC: usize = 1165;
const ID_SRC_LIT_OPS: usize = 1166;
const ID_SRC_SLASHES: usize = 1167;
const ID_SRC_OP_PREC: usize = 1168;
const ID_SRC_DATE_KW: usize = 1169;

// Page 4: Results
const ID_RES_SCROLL: usize = 1151;
const ID_RES_FUTURE_MTIME: usize = 1152;
const ID_RES_CLOSE_EXEC: usize = 1153;
const ID_RES_ENTER_TOP: usize = 1154;
const ID_RES_QUOTE_PATH: usize = 1155;
const ID_RES_FOLDERS_FIRST: usize = 1156;
const ID_RES_HIDE_EMPTY: usize = 1157;
const ID_RES_CLEAR_SEL: usize = 1158;
const ID_RES_DBL_PATH: usize = 1159;
const ID_RES_REN_SKIP_EXT: usize = 1160;
const ID_RES_DATE_DESC: usize = 1171;
const ID_RES_SIZE_DESC: usize = 1172;
const ID_RES_FULL_ROW: usize = 1173;
const ID_RES_ALT_ROW: usize = 1174;
const ID_RES_SINGLE_CLICK: usize = 1175;

// Page 5: APP Launcher
const ID_APP_SORT_RUN_COUNT: usize = 1191;
const ID_APP_PORTABLE_EXTS: usize = 1192;
const ID_APP_EXCL_PATTERNS: usize = 1193;
const ID_APP_SUPP_LIMIT: usize = 1194;
const ID_APP_INC_RUN_HIST: usize = 1195;
const ID_APP_EXCL_KBUILD: usize = 1196;
const ID_APP_SHOW_SCRIPT_EXT: usize = 1197;
const ID_APP_PRESERVE_VER: usize = 1198;
const ID_APP_BTN_ALIASES: usize = 1199;

// Page 6: Fonts & Colors
const ID_FC_FONT_FAMILY: usize = 1181;
const ID_FC_COLOR_LIST: usize = 1182;
const ID_FC_SWATCH: usize = 1183;
const ID_FC_CHOOSE: usize = 1184;
const ID_FC_RESET_ITEM: usize = 1185;
const ID_FC_RESET_ALL: usize = 1186;

// Page 6: Preview
const ID_PRV_SHOW: usize = 1301;
const ID_PRV_SHELL: usize = 1302;
const ID_PRV_FIT_PATH: usize = 1303;
const ID_PRV_WIDTH: usize = 1304;
const ID_PRV_MAXKB: usize = 1305;
const ID_PRV_DOCK: usize = 1306;
const ID_PRV_HEIGHT: usize = 1307;
const ID_PRV_WRAP: usize = 1308;
const ID_PRV_HOVER: usize = 1309;

// Page 7: Context Menu
const ID_CTX_MODE: usize = 1351;
const ID_CTX_WARMUP: usize = 1352;
const ID_CTX_TERMINAL: usize = 1353;
const ID_CTX_ITEM_LIST: usize = 1354;
const ID_CTX_ITEM_VIS: usize = 1355;

// Page 8: Keyboard
const ID_KB_TOGGLE_EDIT: usize = 1201;
const ID_KB_TOGGLE_CLR: usize = 1202;
const ID_KB_SHOW_EDIT: usize = 1203;
const ID_KB_SHOW_CLR: usize = 1204;
const ID_KB_NEW_EDIT: usize = 1205;
const ID_KB_NEW_CLR: usize = 1206;
const ID_KB_MOD_CTRL: usize = 1207;
const ID_KB_MOD_ALT: usize = 1208;
const ID_KB_MOD_SHIFT: usize = 1209;
const ID_KB_MOD_WIN: usize = 1210;
const ID_KB_WIN_GRAVE: usize = 1211;
const ID_KB_FILTER: usize = 1212;
const ID_KB_LIST: usize = 1213;
const ID_KB_CMD_EDIT: usize = 1214;
const ID_KB_CMD_CLR: usize = 1215;
const ID_KB_CMD_DEF: usize = 1216;
const ID_KB_CMD_ADD: usize = 1217;
const ID_KB_APP_EDIT: usize = 1218;
const ID_KB_APP_CLR: usize = 1219;

// Page 9: History
const ID_HIST_ENABLE_RUN: usize = 1451;
const ID_HIST_BTN_OPEN_RUN: usize = 1452;
const ID_HIST_BTN_CLEAR_SEARCH: usize = 1453;
const ID_HIST_ENABLE_SEARCH: usize = 1454;
const ID_HIST_MAX_SEARCH: usize = 1455;

// Page 10: Indexes
const ID_IDX_MODE: usize = 1401;
const ID_IDX_LIVE: usize = 1402;
const ID_IDX_DRIVES: usize = 1403;
const ID_IDX_BTN_REBUILD_NTFS: usize = 1404;
const ID_IDX_BTN_REBUILD_SCAN: usize = 1405;
const ID_IDX_BTN_COMPACT: usize = 1406;
const ID_IDX_DB_LOC: usize = 1407;
const ID_IDX_DB_BROWSE: usize = 1408;

// Page 11: NTFS
const ID_NTFS_AUTO: usize = 1411;
const ID_NTFS_LIST: usize = 1412;
const ID_NTFS_INCLUDE: usize = 1413;
const ID_NTFS_MONITOR: usize = 1414;

// Page 12: Folders
const ID_FLD_LIST: usize = 1421;
const ID_FLD_ADD: usize = 1422;
const ID_FLD_REM: usize = 1423;
const ID_FLD_RESCAN: usize = 1424;
const ID_FLD_INTERVAL: usize = 1425;

// Page 13: File Lists (EFU)
const ID_EFU_LIST: usize = 1431;
const ID_EFU_ADD: usize = 1432;
const ID_EFU_REM: usize = 1433;
const ID_EFU_EDIT: usize = 1434;

// Page 14: Exclude
const ID_EXCL_EN: usize = 1501;
const ID_EXCL_HIDDEN: usize = 1502;
const ID_EXCL_FOLDERS_LIST: usize = 1503;
const ID_EXCL_ADD_FOLDER: usize = 1504;
const ID_EXCL_REM_FOLDER: usize = 1505;
const ID_EXCL_PAT_EDIT: usize = 1506;
const ID_EXCL_ADD_PAT: usize = 1507;
const ID_EXCL_INCLUDE_ONLY: usize = 1508;
const ID_EXCL_FILES: usize = 1509;
const ID_EXCL_DEV_PRESETS: usize = 1510;

// Page 9: Advanced ([SyncThrottle])
const ID_ADV_BURST_EN: usize = 1601;
const ID_ADV_TRACK_SIZE: usize = 1602;
const ID_ADV_COALESCE: usize = 1603;
const ID_ADV_BURST_OPS: usize = 1604;
const ID_ADV_BURST_SETTLE: usize = 1605;
const ID_ADV_BURST_MAX: usize = 1606;
const ID_ADV_MOD_MS: usize = 1607;
const ID_ADV_CPU_THROTTLE: usize = 1608;
const ID_ADV_CPU_DEFER: usize = 1609;
const ID_ADV_IDLE_COMPACT: usize = 1610;
const ID_ADV_BTN_OPEN_INI: usize = 1611;

struct CmdDesc {
    label: &'static str,
    get: fn(&ShortcutConfig) -> &str,
    set: fn(&mut ShortcutConfig, String),
}

const COMMANDS: &[CmdDesc] = &[
    CmdDesc { label: "File | New Window", get: |s| &s.new_window, set: |s, v| s.new_window = v },
    CmdDesc { label: "File | Open Index...", get: |s| &s.open_index, set: |s, v| s.open_index = v },
    CmdDesc { label: "File | Export Results...", get: |s| &s.export_results, set: |s, v| s.export_results = v },
    CmdDesc { label: "File | Close Window", get: |s| &s.close_window, set: |s, v| s.close_window = v },
    CmdDesc { label: "File | Exit", get: |s| &s.exit_app, set: |s, v| s.exit_app = v },
    CmdDesc { label: "Edit | Open Parent Folder", get: |s| &s.open_path, set: |s, v| s.open_path = v },
    CmdDesc { label: "Edit | Open Terminal Here", get: |s| &s.open_terminal, set: |s, v| s.open_terminal = v },
    CmdDesc { label: "Edit | Properties", get: |s| &s.properties, set: |s, v| s.properties = v },
    CmdDesc { label: "Edit | Copy File(s)", get: |s| &s.copy_file, set: |s, v| s.copy_file = v },
    CmdDesc { label: "Edit | Copy Full Path(s)", get: |s| &s.copy_path, set: |s, v| s.copy_path = v },
    CmdDesc { label: "Edit | Copy Name(s)", get: |s| &s.copy_name, set: |s, v| s.copy_name = v },
    CmdDesc { label: "Edit | Copy WSL Path(s)", get: |s| &s.copy_wsl_path, set: |s, v| s.copy_wsl_path = v },
    CmdDesc { label: "Edit | Force Delete via WSL...", get: |s| &s.delete_by_wsl, set: |s, v| s.delete_by_wsl = v },
    CmdDesc { label: "Edit | Focus Search Box", get: |s| &s.focus_search, set: |s, v| s.focus_search = v },
    CmdDesc { label: "View | Preview Panel", get: |s| &s.toggle_preview, set: |s, v| s.toggle_preview = v },
    CmdDesc { label: "View | Cycle Preview Dock (Left / Bottom / Right)", get: |s| &s.flip_preview_side, set: |s, v| s.flip_preview_side = v },
    CmdDesc { label: "View | Toggle Menu Bar", get: |s| &s.toggle_menu_bar, set: |s, v| s.toggle_menu_bar = v },
    CmdDesc { label: "View | Always on Top (Cycle)", get: |s| &s.cycle_always_on_top, set: |s, v| s.cycle_always_on_top = v },
    CmdDesc { label: "View | Folders First", get: |s| &s.toggle_folders_first, set: |s, v| s.toggle_folders_first = v },
    CmdDesc { label: "View | Invert Sort Direction", get: |s| &s.invert_sort_order, set: |s, v| s.invert_sort_order = v },
    CmdDesc { label: "View | Sort by Name", get: |s| &s.sort_name, set: |s, v| s.sort_name = v },
    CmdDesc { label: "View | Sort by Path", get: |s| &s.sort_path, set: |s, v| s.sort_path = v },
    CmdDesc { label: "View | Sort by Size", get: |s| &s.sort_size, set: |s, v| s.sort_size = v },
    CmdDesc { label: "View | Sort by Date Modified", get: |s| &s.sort_modified, set: |s, v| s.sort_modified = v },
    CmdDesc { label: "View | Refresh", get: |s| &s.refresh, set: |s, v| s.refresh = v },
    CmdDesc { label: "Search | Focus Filter", get: |s| &s.focus_filter, set: |s, v| s.focus_filter = v },
    CmdDesc { label: "Search | Open Filter Dropdown", get: |s| &s.open_filter_dropdown, set: |s, v| s.open_filter_dropdown = v },
    CmdDesc { label: "Search | Cycle Filter (Folder / File / All)", get: |s| &s.toggle_folder_only, set: |s, v| s.toggle_folder_only = v },
    CmdDesc { label: "Search | Cycle Media Filter (Video / Image / Audio / All)", get: |s| &s.toggle_media_filter, set: |s, v| s.toggle_media_filter = v },
    CmdDesc { label: "Search | Cycle Work Filter (Doc / Code / Zip / All)", get: |s| &s.toggle_work_filter, set: |s, v| s.toggle_work_filter = v },
    CmdDesc { label: "Search | Toggle Application (APP) Filter", get: |s| &s.toggle_app_filter, set: |s, v| s.toggle_app_filter = v },
    CmdDesc { label: "Search | Reset Search & Modifiers", get: |s| &s.reset_search, set: |s, v| s.reset_search = v },
    CmdDesc { label: "Search | Match Path", get: |s| &s.toggle_match_path, set: |s, v| s.toggle_match_path = v },
    CmdDesc { label: "Search | Cycle Whole Match (Off / Word / Full Name)", get: |s| &s.toggle_whole_word, set: |s, v| s.toggle_whole_word = v },
    CmdDesc { label: "Search | Match Case", get: |s| &s.toggle_match_case, set: |s, v| s.toggle_match_case = v },
    CmdDesc { label: "Search | Regular Expressions", get: |s| &s.toggle_regex, set: |s, v| s.toggle_regex = v },
    CmdDesc { label: "Search | Pinyin Search", get: |s| &s.toggle_pinyin, set: |s, v| s.toggle_pinyin = v },
    CmdDesc { label: "History | Run History...", get: |s| &s.run_history, set: |s, v| s.run_history = v },
    CmdDesc { label: "Index | Toggle Hybrid / In-RAM Mode", get: |s| &s.toggle_storage_mode, set: |s, v| s.toggle_storage_mode = v },
    CmdDesc { label: "Index | Pause / Resume Live Sync", get: |s| &s.toggle_pause_sync, set: |s, v| s.toggle_pause_sync = v },
    CmdDesc { label: "Index | Index Statistics...", get: |s| &s.index_info, set: |s, v| s.index_info = v },
    CmdDesc { label: "Tools | Options...", get: |s| &s.open_options, set: |s, v| s.open_options = v },
];

#[derive(Clone, Copy)]
struct OptionsChrome {
    pal: ThemePalette,
    brush_bg: HBRUSH,
    brush_edit: HBRUSH,
    hwnd_fc_swatch: HWND,
    brush_swatch: HBRUSH,
}

impl OptionsChrome {
    fn empty() -> Self {
        Self {
            pal: ThemePalette::for_mode(false, HighlightStyle::BoldSubtle),
            brush_bg: null_mut(),
            brush_edit: null_mut(),
            hwnd_fc_swatch: null_mut(),
            brush_swatch: null_mut(),
        }
    }
}

struct OptionsWindow {
    state: RefCell<OptionsState>,
    chrome: Rc<Cell<OptionsChrome>>,
    syncing_ui: Rc<Cell<bool>>,
}

struct SyncingUiGuard(Rc<Cell<bool>>, bool);

impl SyncingUiGuard {
    fn enter(cell: &Rc<Cell<bool>>) -> Self {
        let prev = cell.replace(true);
        Self(Rc::clone(cell), prev)
    }
}

impl Drop for SyncingUiGuard {
    fn drop(&mut self) {
        self.0.set(self.1);
    }
}

struct OptionsState {
    owner: HWND,
    hwnd: HWND,
    dark: bool,
    is_zh: bool,
    pal: ThemePalette,
    chrome: Rc<Cell<OptionsChrome>>,
    syncing_ui: Rc<Cell<bool>>,
    font: HFONT,
    font_bold: HFONT,
    brush_bg: HBRUSH,
    brush_edit: HBRUSH,
    cfg: AppConfig,
    run_at_startup: bool,
    orig_run_at_startup: bool,
    folder_context_menu: bool,
    orig_folder_context_menu: bool,
    file_assoc_registered: bool,
    orig_file_assoc_registered: bool,
    media_context_menu: bool,
    orig_media_context_menu: bool,
    start_menu_shortcut: bool,
    orig_start_menu_shortcut: bool,
    desktop_shortcut: bool,
    orig_desktop_shortcut: bool,
    active_tab: usize,
    active_global_slot: usize, // 0 = toggle, 1 = show, 2 = new, 3 = app
    selected_cmd_idx: Option<usize>,
    selected_ctx_item: usize,
    selected_color_item: usize,
    selected_ntfs_idx: usize,
    kb_append_next: bool,
    ntfs_volumes: Vec<(char, String, bool, bool)>,
    ntfs_volumes_loaded: bool,
    custom_colors: [u32; 16],
    brush_swatch: HBRUSH,
    dirty: bool,
    closed_via_ok: bool,

    tab_titles: [String; NUM_PAGES],

    hwnd_cat: HWND,
    hwnd_page_title: HWND,
    hwnd_apply: HWND,

    page_ctrls: [Vec<HWND>; NUM_PAGES],
    page_created: [bool; NUM_PAGES],
    prev_shown_tab: Option<usize>,
    layout_dpi: u32,
    layout_px: i32,
    layout_pw: i32,
    layout_top_y: i32,
    layout_body_h: i32,
    layout_pad: i32,

    // Page 0: General
    hwnd_lang: HWND,
    hwnd_quick_mode: HWND,
    hwnd_startup: HWND,
    hwnd_ime: HWND,
    hwnd_pinyin: HWND,
    hwnd_quick_col: HWND,
    hwnd_auto_update: HWND,
    hwnd_update_interval: HWND,
    hwnd_check_update_now: HWND,
    hwnd_run_admin: HWND,
    hwnd_folder_ctx: HWND,
    hwnd_file_assoc: HWND,
    hwnd_media_ctx: HWND,
    hwnd_default_apps_btn: HWND,
    hwnd_start_menu_lnk: HWND,
    hwnd_desktop_lnk: HWND,

    // Page 1: UI
    hwnd_theme: HWND,
    hwnd_hl: HWND,
    hwnd_sb: HWND,
    hwnd_ontop: HWND,
    hwnd_filter_pos: HWND,
    hwnd_filter_ind: HWND,
    hwnd_menu_bar: HWND,
    hwnd_status_bar: HWND,
    hwnd_shortcut_osd: HWND,
    hwnd_osd_slider: HWND,
    hwnd_osd_opacity_edit: HWND,
    hwnd_ui_run_bg: HWND,
    hwnd_ui_tray_icon: HWND,
    hwnd_ui_single_tray: HWND,
    hwnd_ui_new_win_tray: HWND,
    hwnd_win_opacity_slider: HWND,
    hwnd_win_opacity_edit: HWND,

    // Page 2: Home
    hwnd_home_case: HWND,
    hwnd_home_whole: HWND,
    hwnd_home_path: HWND,
    hwnd_home_regex: HWND,
    hwnd_home_pinyin: HWND,
    hwnd_home_filter: HWND,
    hwnd_home_sort: HWND,
    hwnd_home_search: HWND,
    hwnd_home_boost_hist: HWND,

    // Page 3: Search
    hwnd_src_as_type: HWND,
    hwnd_src_delay: HWND,
    hwnd_src_sel_click: HWND,
    hwnd_src_focus_act: HWND,
    hwnd_src_whole_wc: HWND,
    hwnd_src_lit_ops: HWND,
    hwnd_src_slashes: HWND,
    hwnd_src_date_kw: HWND,
    hwnd_src_op_prec: HWND,

    // Page 4: Results
    hwnd_scroll: HWND,
    hwnd_future_mtime: HWND,
    hwnd_close_exec: HWND,
    hwnd_enter_top: HWND,
    hwnd_quote_path: HWND,
    hwnd_folders_first: HWND,
    hwnd_res_hide_empty: HWND,
    hwnd_res_clear_sel: HWND,
    hwnd_res_dbl_path: HWND,
    hwnd_res_ren_skip_ext: HWND,
    hwnd_res_date_desc: HWND,
    hwnd_res_size_desc: HWND,
    hwnd_res_full_row: HWND,
    hwnd_res_alt_row: HWND,
    hwnd_res_single_click: HWND,

    // Page 5: APP Launcher
    hwnd_app_sort_run_count: HWND,
    hwnd_app_portable_exts: HWND,
    hwnd_app_excl_patterns: HWND,
    hwnd_app_supp_limit: HWND,
    hwnd_app_inc_run_hist: HWND,
    hwnd_app_excl_kbuild: HWND,
    hwnd_app_show_script_ext: HWND,
    hwnd_app_preserve_ver: HWND,

    // Page 5: Fonts & Colors
    hwnd_fc_font_family: HWND,
    hwnd_font_size: HWND,
    hwnd_fc_color_list: HWND,
    hwnd_fc_swatch: HWND,
    hwnd_fc_hex: HWND,

    // Page 6: Preview
    hwnd_prv_show: HWND,
    hwnd_prv_dock: HWND,
    hwnd_prv_shell: HWND,
    hwnd_prv_fit: HWND,
    hwnd_prv_wrap: HWND,
    hwnd_prv_hover: HWND,
    hwnd_prv_width: HWND,
    hwnd_prv_height: HWND,
    hwnd_prv_maxkb: HWND,

    // Page 7: Context Menu
    hwnd_ctx_mode: HWND,
    hwnd_ctx_warmup: HWND,
    hwnd_ctx_terminal: HWND,
    hwnd_ctx_item_list: HWND,
    hwnd_ctx_item_vis: HWND,

    // Page 8: Keyboard
    hwnd_hk_toggle: HWND,
    hwnd_hk_show: HWND,
    hwnd_hk_new: HWND,
    hwnd_hk_app: HWND,
    hwnd_mod_ctrl: HWND,
    hwnd_mod_alt: HWND,
    hwnd_mod_shift: HWND,
    hwnd_mod_win: HWND,
    hwnd_kb_filter: HWND,
    hwnd_kb_list: HWND,
    hwnd_kb_cmd_edit: HWND,

    // Page 9: History
    hwnd_hist_enable_run: HWND,
    hwnd_hist_enable_search: HWND,
    hwnd_hist_max_search: HWND,

    // Page 10: Indexes
    hwnd_idx_mode: HWND,
    hwnd_idx_live: HWND,
    hwnd_idx_drives: HWND,
    hwnd_idx_db_loc: HWND,

    // Page 11: NTFS
    hwnd_ntfs_auto: HWND,
    hwnd_ntfs_list: HWND,
    hwnd_ntfs_include: HWND,
    hwnd_ntfs_monitor: HWND,

    // Page 12: Folders
    hwnd_fld_list: HWND,
    hwnd_fld_interval: HWND,

    // Page 13: File Lists
    hwnd_efu_list: HWND,

    // Page 14: Exclude
    hwnd_excl_en: HWND,
    hwnd_excl_hidden: HWND,
    hwnd_excl_folders_list: HWND,
    hwnd_excl_pat_edit: HWND,
    hwnd_excl_include_only: HWND,
    hwnd_excl_files: HWND,

    // Page 9: Advanced ([SyncThrottle])
    hwnd_adv_burst_en: HWND,
    hwnd_adv_track_size: HWND,
    hwnd_adv_coalesce: HWND,
    hwnd_adv_burst_ops: HWND,
    hwnd_adv_burst_settle: HWND,
    hwnd_adv_burst_max: HWND,
    hwnd_adv_mod_ms: HWND,
    hwnd_adv_cpu_throttle: HWND,
    hwnd_adv_cpu_defer: HWND,
    hwnd_adv_idle_compact: HWND,
}

impl OptionsState {
    fn sync_chrome(&self) {
        self.chrome.set(OptionsChrome {
            pal: self.pal,
            brush_bg: self.brush_bg,
            brush_edit: self.brush_edit,
            hwnd_fc_swatch: self.hwnd_fc_swatch,
            brush_swatch: self.brush_swatch,
        });
    }
}

impl Drop for OptionsState {
    fn drop(&mut self) {
        self.chrome.set(OptionsChrome::empty());
        unsafe {
            for f in [self.font, self.font_bold] {
                if !f.is_null() {
                    DeleteObject(f as _);
                }
            }
            for b in [self.brush_bg, self.brush_edit, self.brush_swatch] {
                if !b.is_null() {
                    DeleteObject(b as _);
                }
            }
        }
    }
}

fn global_slot_ref(cfg: &AppConfig, slot: usize) -> &str {
    match slot {
        1 => &cfg.global_hotkey_show,
        2 => &cfg.global_hotkey_new,
        3 => &cfg.global_hotkey_app,
        _ => &cfg.global_hotkey,
    }
}

fn global_slot_set(cfg: &mut AppConfig, slot: usize, val: String) {
    match slot {
        1 => cfg.global_hotkey_show = val,
        2 => cfg.global_hotkey_new = val,
        3 => cfg.global_hotkey_app = val,
        _ => cfg.global_hotkey = val,
    }
}

fn fmt_hotkey_display(spec: &str) -> String {
    let list = parse_chord_list(spec);
    if list.is_empty() {
        String::new()
    } else {
        list.into_iter()
            .map(KeyChord::format)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

const FONT_PRESETS: &[&str] = &[
    "",
    "Microsoft YaHei UI",
    "Consolas",
    "Cascadia Mono",
    "Cascadia Code",
    "Sarasa Mono SC",
    "Arial",
    "Tahoma",
    "SimSun",
];

const INTERVAL_MINS: [u32; 5] = [0, 15, 60, 360, 1440];

fn color_slot_get(cfg: &AppConfig, idx: usize) -> Option<u32> {
    match idx {
        0 => cfg.color_list_bg,
        1 => cfg.color_list_fg,
        2 => cfg.color_sel_bg,
        3 => cfg.color_sel_fg,
        4 => cfg.color_hl_bg,
        5 => cfg.color_hl_fg,
        6 => cfg.color_edit_bg,
        7 => cfg.color_edit_fg,
        _ => None,
    }
}

fn color_slot_mut(cfg: &mut AppConfig, idx: usize) -> Option<&mut Option<u32>> {
    match idx {
        0 => Some(&mut cfg.color_list_bg),
        1 => Some(&mut cfg.color_list_fg),
        2 => Some(&mut cfg.color_sel_bg),
        3 => Some(&mut cfg.color_sel_fg),
        4 => Some(&mut cfg.color_hl_bg),
        5 => Some(&mut cfg.color_hl_fg),
        6 => Some(&mut cfg.color_edit_bg),
        7 => Some(&mut cfg.color_edit_fg),
        _ => None,
    }
}

fn color_slot_default(pal: &ThemePalette, idx: usize) -> u32 {
    match idx {
        0 => pal.list_bg,
        1 => pal.list_fg,
        2 => pal.sel_bg,
        3 => pal.sel_fg,
        4 => pal.hl_bg,
        5 => pal.hl_fg,
        6 => pal.edit_bg,
        7 => pal.edit_fg,
        _ => pal.win_bg,
    }
}

unsafe fn sync_color_swatch(st: &mut OptionsState) {
    let base_pal = ThemePalette::for_mode(st.dark, st.cfg.highlight_style);
    let idx = st.selected_color_item.min(7);
    let custom = color_slot_get(&st.cfg, idx);
    let shown = custom.unwrap_or_else(|| color_slot_default(&base_pal, idx));
    let old = st.brush_swatch;
    st.brush_swatch = CreateSolidBrush(shown);
    st.sync_chrome();
    if !old.is_null() {
        DeleteObject(old as _);
    }
    if !st.hwnd_fc_swatch.is_null() {
        windows_sys::Win32::Graphics::Gdi::InvalidateRect(st.hwnd_fc_swatch, null(), 1);
    }
    if !st.hwnd_fc_hex.is_null() {
        let hex = colorref_to_hex(shown);
        let txt = match (custom.is_some(), st.is_zh) {
            (true, true) => format!("{hex}（自定义）"),
            (true, false) => format!("{hex} (Custom)"),
            (false, true) => format!("{hex}（主题默认）"),
            (false, false) => format!("{hex} (Theme Default)"),
        };
        let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
        SetWindowTextW(st.hwnd_fc_hex, wide(&txt).as_ptr());
    }
}

unsafe fn combobox_item_text(hwnd: HWND, idx: usize) -> Option<String> {
    let len = SendMessageW(hwnd, CB_GETLBTEXTLEN, idx, 0);
    if len < 0 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let got = SendMessageW(hwnd, CB_GETLBTEXT, idx, buf.as_mut_ptr() as LPARAM);
    if got < 0 {
        return None;
    }
    let nul = buf.iter().position(|&c| c == 0).unwrap_or(got as usize);
    Some(String::from_utf16_lossy(&buf[..nul]))
}

unsafe fn sync_font_controls(st: &mut OptionsState) {
    if !st.hwnd_fc_font_family.is_null() {
        let cur = st.cfg.ui_font_family.trim();
        let preset_idx = FONT_PRESETS
            .iter()
            .position(|p| p.eq_ignore_ascii_case(cur));
        if let Some(i) = preset_idx {
            SendMessageW(st.hwnd_fc_font_family, CB_SETCURSEL, i, 0);
        } else {
            let mut found = None;
            let count = SendMessageW(st.hwnd_fc_font_family, 0x0146 /* CB_GETCOUNT */, 0, 0).max(0) as usize;
            for i in FONT_PRESETS.len()..count {
                if combobox_item_text(st.hwnd_fc_font_family, i)
                    .is_some_and(|t| t.eq_ignore_ascii_case(cur))
                {
                    found = Some(i);
                    break;
                }
            }
            let sel = if let Some(i) = found {
                i
            } else {
                SendMessageW(st.hwnd_fc_font_family, CB_ADDSTRING, 0, wide(cur).as_ptr() as LPARAM)
                    .max(0) as usize
            };
            SendMessageW(st.hwnd_fc_font_family, CB_SETCURSEL, sel, 0);
        }
    }
    if !st.hwnd_font_size.is_null() {
        let fs_idx = (st.cfg.ui_font_size - 9).clamp(0, 7) as usize;
        SendMessageW(st.hwnd_font_size, CB_SETCURSEL, fs_idx, 0);
    }
}

unsafe fn refresh_ntfs_list_ui(st: &mut OptionsState) {
    if st.hwnd_ntfs_list.is_null() {
        return;
    }
    let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
    let spec = st.cfg.watched_drives.trim();
    let is_auto = spec.is_empty() || spec.eq_ignore_ascii_case("auto");
    let explicit: Vec<char> = spec
        .split([',', ';', '|'])
        .filter_map(|t| t.trim().chars().next())
        .filter(|c| c.is_ascii_alphabetic())
        .map(|c| c.to_ascii_uppercase())
        .collect();

    SendMessageW(st.hwnd_ntfs_list, LB_RESETCONTENT, 0, 0);
    for (drive, label, is_fixed, inc) in &mut st.ntfs_volumes {
        *inc = if is_auto {
            *is_fixed
        } else {
            explicit.contains(drive)
        };
        let tag = match (*is_fixed, st.is_zh) {
            (true, true) => "本地固定",
            (true, false) => "Fixed",
            (false, true) => "可移动",
            (false, false) => "Removable",
        };
        let state = match (*inc, st.is_zh) {
            (true, true) => "已包含",
            (true, false) => "Included",
            (false, true) => "已排除",
            (false, false) => "Excluded",
        };
        let line = if label.is_empty() {
            format!("{drive}:\\ [{tag}] — {state}")
        } else {
            format!("{drive}:\\ ({label}) [{tag}] — {state}")
        };
        SendMessageW(st.hwnd_ntfs_list, LB_ADDSTRING, 0, wide(&line).as_ptr() as LPARAM);
    }
    if !st.ntfs_volumes.is_empty() {
        st.selected_ntfs_idx = st.selected_ntfs_idx.min(st.ntfs_volumes.len() - 1);
        SendMessageW(st.hwnd_ntfs_list, LB_SETCURSEL, st.selected_ntfs_idx, 0);
    }
    if !st.hwnd_ntfs_auto.is_null() {
        SendMessageW(
            st.hwnd_ntfs_auto,
            BM_SETCHECK,
            if is_auto { BST_CHECKED } else { BST_UNCHECKED },
            0,
        );
    }
    if !st.hwnd_ntfs_include.is_null() {
        let sel_inc = st
            .ntfs_volumes
            .get(st.selected_ntfs_idx)
            .is_some_and(|v| v.3);
        SendMessageW(
            st.hwnd_ntfs_include,
            BM_SETCHECK,
            if sel_inc { BST_CHECKED } else { BST_UNCHECKED },
            0,
        );
        EnableWindow(
            st.hwnd_ntfs_include,
            if !is_auto && !st.ntfs_volumes.is_empty() { 1 } else { 0 },
        );
    }
    if !st.hwnd_ntfs_monitor.is_null() {
        SendMessageW(
            st.hwnd_ntfs_monitor,
            BM_SETCHECK,
            if st.cfg.auto_refresh { BST_CHECKED } else { BST_UNCHECKED },
            0,
        );
    }
}

unsafe fn apply_ntfs_selection_to_cfg(st: &mut OptionsState) {
    let is_auto = SendMessageW(st.hwnd_ntfs_auto, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
    if is_auto {
        st.cfg.watched_drives = String::from("auto");
    } else {
        if let Some(v) = st.ntfs_volumes.get_mut(st.selected_ntfs_idx) {
            v.3 = SendMessageW(st.hwnd_ntfs_include, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
        }
        let letters: Vec<String> = st
            .ntfs_volumes
            .iter()
            .filter(|v| v.3)
            .map(|v| v.0.to_string())
            .collect();
        st.cfg.watched_drives = if letters.is_empty() {
            String::from("none")
        } else {
            letters.join(",")
        };
    }
    {
        let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
        if !st.hwnd_idx_drives.is_null() {
            SetWindowTextW(st.hwnd_idx_drives, wide(&st.cfg.watched_drives).as_ptr());
        }
    }
    refresh_ntfs_list_ui(st);
    mark_dirty(st);
}

unsafe fn pick_folder_with_prompt(owner: HWND, prompt: &str) -> Option<String> {
    let wt = wide(prompt);
    let mut bi: BROWSEINFOW = std::mem::zeroed();
    bi.hwndOwner = owner;
    bi.lpszTitle = wt.as_ptr();
    bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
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
    let s = String::from_utf16_lossy(&buf[..nul]);
    if s.trim().is_empty() {
        None
    } else {
        Some(s)
    }
}

unsafe fn pick_efu_file(owner: HWND, is_zh: bool) -> Option<String> {
    let mut buf = [0u16; 1024];
    let filter: Vec<u16> = "Everything File List (*.efu)\0*.efu\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title = wide(tr(is_zh, "Select EFU File List — Lighthing", "选择 EFU 文件列表 — Lighthing"));
    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if GetOpenFileNameW(&mut ofn) != 0 {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    } else {
        None
    }
}

unsafe fn open_color_picker(hwnd: HWND, initial: u32, custom: &mut [u32; 16]) -> Option<u32> {
    let mut cc: CHOOSECOLORW = std::mem::zeroed();
    cc.lStructSize = std::mem::size_of::<CHOOSECOLORW>() as u32;
    cc.hwndOwner = hwnd;
    cc.rgbResult = initial;
    cc.lpCustColors = custom.as_mut_ptr();
    cc.Flags = CC_RGBINIT_FLAG | CC_FULLOPEN_FLAG;
    if ChooseColorW(&mut cc) != 0 {
        Some(cc.rgbResult)
    } else {
        None
    }
}

unsafe fn sync_keyboard_controls(st: &mut OptionsState) {
    let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
    SetWindowTextW(st.hwnd_hk_toggle, wide(&fmt_hotkey_display(&st.cfg.global_hotkey)).as_ptr());
    SetWindowTextW(st.hwnd_hk_show, wide(&fmt_hotkey_display(&st.cfg.global_hotkey_show)).as_ptr());
    SetWindowTextW(st.hwnd_hk_new, wide(&fmt_hotkey_display(&st.cfg.global_hotkey_new)).as_ptr());
    SetWindowTextW(st.hwnd_hk_app, wide(&fmt_hotkey_display(&st.cfg.global_hotkey_app)).as_ptr());

    let active_spec = global_slot_ref(&st.cfg, st.active_global_slot);
    let (c, a, s, w) = KeyChord::parse(active_spec)
        .map_or((false, false, false, false), |k| (k.ctrl, k.alt, k.shift, k.win));
    SendMessageW(st.hwnd_mod_ctrl, BM_SETCHECK, if c { BST_CHECKED } else { BST_UNCHECKED }, 0);
    SendMessageW(st.hwnd_mod_alt, BM_SETCHECK, if a { BST_CHECKED } else { BST_UNCHECKED }, 0);
    SendMessageW(st.hwnd_mod_shift, BM_SETCHECK, if s { BST_CHECKED } else { BST_UNCHECKED }, 0);
    SendMessageW(st.hwnd_mod_win, BM_SETCHECK, if w { BST_CHECKED } else { BST_UNCHECKED }, 0);

    let cmd_text = st
        .selected_cmd_idx
        .and_then(|i| COMMANDS.get(i))
        .map(|d| fmt_hotkey_display((d.get)(&st.cfg.shortcuts)))
        .unwrap_or_default();
    SetWindowTextW(st.hwnd_kb_cmd_edit, wide(&cmd_text).as_ptr());
}

unsafe fn populate_command_list(st: &mut OptionsState) {
    let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
    let filter = edit_text(st.hwnd_kb_filter).trim().to_ascii_lowercase();
    SendMessageW(st.hwnd_kb_list, LVM_DELETEALLITEMS, 0, 0);

    let mut first_row: Option<(i32, usize)> = None;
    let mut matched_sel_row: Option<i32> = None;
    let mut row = 0i32;

    for (cmd_idx, desc) in COMMANDS.iter().enumerate() {
        let sc_text = fmt_hotkey_display((desc.get)(&st.cfg.shortcuts));
        if !filter.is_empty()
            && !desc.label.to_ascii_lowercase().contains(&filter)
            && !sc_text.to_ascii_lowercase().contains(&filter)
        {
            continue;
        }
        let mut w_lbl = wide(desc.label);
        let mut lvi: LVITEMW = std::mem::zeroed();
        lvi.mask = LVIF_TEXT | LVIF_PARAM;
        lvi.iItem = row;
        lvi.pszText = w_lbl.as_mut_ptr();
        lvi.lParam = cmd_idx as isize;
        let inserted = SendMessageW(st.hwnd_kb_list, LVM_INSERTITEMW, 0, &lvi as *const _ as LPARAM) as i32;
        if inserted >= 0 {
            let mut w_sc = wide(&sc_text);
            let mut sub: LVITEMW = std::mem::zeroed();
            sub.mask = LVIF_TEXT;
            sub.iItem = inserted;
            sub.iSubItem = 1;
            sub.pszText = w_sc.as_mut_ptr();
            SendMessageW(st.hwnd_kb_list, LVM_SETITEMTEXTW, inserted as usize, &sub as *const _ as LPARAM);

            if first_row.is_none() {
                first_row = Some((inserted, cmd_idx));
            }
            if st.selected_cmd_idx == Some(cmd_idx) {
                matched_sel_row = Some(inserted);
            }
        }
        row += 1;
    }

    if let Some(target_row) = matched_sel_row.or_else(|| {
        first_row.map(|(r, cidx)| {
            st.selected_cmd_idx = Some(cidx);
            r
        })
    }) {
        let mut st_lvi: LVITEMW = std::mem::zeroed();
        st_lvi.mask = LVIF_STATE;
        st_lvi.stateMask = LVIS_SELECTED | LVIS_FOCUSED;
        st_lvi.state = LVIS_SELECTED | LVIS_FOCUSED;
        SendMessageW(st.hwnd_kb_list, LVM_SETITEMSTATE, target_row as usize, &st_lvi as *const _ as LPARAM);
    }
}

unsafe fn sync_osd_opacity_enabled(st: &OptionsState) {
    let en = if SendMessageW(st.hwnd_shortcut_osd, BM_GETCHECK, 0, 0) == BST_CHECKED as isize {
        1
    } else {
        0
    };
    if !st.hwnd_osd_slider.is_null() {
        EnableWindow(st.hwnd_osd_slider, en);
    }
    if !st.hwnd_osd_opacity_edit.is_null() {
        EnableWindow(st.hwnd_osd_opacity_edit, en);
    }
}

fn interval_hours_to_combo_idx(hours: u32) -> isize {
    match hours {
        0 => 0,
        1 => 1,
        12 => 3,
        24 => 4,
        _ => 2,
    }
}

fn combo_idx_to_interval_hours(idx: isize) -> u32 {
    match idx {
        0 => 0,
        1 => 1,
        3 => 12,
        4 => 24,
        _ => 6,
    }
}

unsafe fn sync_update_interval_enabled(st: &OptionsState) {
    let en = if SendMessageW(st.hwnd_auto_update, BM_GETCHECK, 0, 0) == BST_CHECKED as isize {
        1
    } else {
        0
    };
    if !st.hwnd_update_interval.is_null() {
        EnableWindow(st.hwnd_update_interval, en);
    }
}

unsafe fn listbox_text_at(hwnd: HWND, idx: usize) -> Option<String> {
    let len = SendMessageW(hwnd, LB_GETTEXTLEN, idx, 0);
    if len < 0 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let got = SendMessageW(hwnd, LB_GETTEXT, idx, buf.as_mut_ptr() as LPARAM);
    if got < 0 {
        return None;
    }
    let nul = buf.iter().position(|&c| c == 0).unwrap_or(got as usize);
    Some(String::from_utf16_lossy(&buf[..nul]))
}

unsafe fn sync_excl_folders_listbox(hwnd: HWND, folders: &[String]) {
    if hwnd.is_null() {
        return;
    }
    SendMessageW(hwnd, LB_RESETCONTENT, 0, 0);
    for f in folders {
        if !f.trim().is_empty() {
            SendMessageW(hwnd, LB_ADDSTRING, 0, wide(f.trim()).as_ptr() as LPARAM);
        }
    }
}

unsafe fn read_excl_folders_listbox(hwnd: HWND) -> Vec<String> {
    if hwnd.is_null() {
        return Vec::new();
    }
    let count = SendMessageW(hwnd, LB_GETCOUNT, 0, 0).max(0) as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        if let Some(s) = listbox_text_at(hwnd, i) {
            let t = s.trim();
            if !t.is_empty() {
                out.push(t.to_string());
            }
        }
    }
    out
}

unsafe fn pick_exclude_folder(owner: HWND, is_zh: bool) -> Option<String> {
    pick_folder_with_prompt(
        owner,
        tr(is_zh, "Select folder to exclude:", "选择要排除的目录："),
    )
}

#[inline]
fn tri_to_idx(v: HomeTriState) -> usize {
    match v {
        HomeTriState::UseLast => 0,
        HomeTriState::Off => 1,
        HomeTriState::On => 2,
    }
}

#[inline]
fn idx_to_tri(idx: isize) -> HomeTriState {
    match idx {
        1 => HomeTriState::Off,
        2 => HomeTriState::On,
        _ => HomeTriState::UseLast,
    }
}

#[inline]
fn vis_to_idx(v: CtxItemVis) -> usize {
    match v {
        CtxItemVis::Show => 0,
        CtxItemVis::ShiftOnly => 1,
        CtxItemVis::Hide => 2,
    }
}

#[inline]
fn idx_to_vis(idx: isize) -> CtxItemVis {
    match idx {
        1 => CtxItemVis::ShiftOnly,
        2 => CtxItemVis::Hide,
        _ => CtxItemVis::Show,
    }
}

fn ctx_item_vis_mut(cfg: &mut AppConfig, idx: usize) -> Option<&mut CtxItemVis> {
    match idx {
        0 => Some(&mut cfg.ctx_vis_open_path),
        1 => Some(&mut cfg.ctx_vis_terminal),
        2 => Some(&mut cfg.ctx_vis_copy_name),
        3 => Some(&mut cfg.ctx_vis_copy_path),
        4 => Some(&mut cfg.ctx_vis_copy_wsl),
        5 => Some(&mut cfg.ctx_vis_set_run_count),
        6 => Some(&mut cfg.ctx_vis_delete_wsl),
        _ => None,
    }
}

fn ctx_item_vis_get(cfg: &AppConfig, idx: usize) -> CtxItemVis {
    match idx {
        0 => cfg.ctx_vis_open_path,
        1 => cfg.ctx_vis_terminal,
        2 => cfg.ctx_vis_copy_name,
        3 => cfg.ctx_vis_copy_path,
        4 => cfg.ctx_vis_copy_wsl,
        5 => cfg.ctx_vis_set_run_count,
        6 => cfg.ctx_vis_delete_wsl,
        _ => CtxItemVis::Show,
    }
}

unsafe fn sync_ctx_item_vis_combo(st: &mut OptionsState) {
    let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
    let vis = ctx_item_vis_get(&st.cfg, st.selected_ctx_item);
    SendMessageW(st.hwnd_ctx_item_vis, CB_SETCURSEL, vis_to_idx(vis), 0);
}

unsafe fn sync_page_controls_from_cfg(st: &mut OptionsState, page: usize) {
    let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
    let set_chk = |h: HWND, b: bool| {
        if !h.is_null() {
            SendMessageW(h, BM_SETCHECK, if b { BST_CHECKED } else { BST_UNCHECKED }, 0);
        }
    };

    match page {
        0 => {
            let lang_idx = if st.cfg.language.eq_ignore_ascii_case("en-US") {
                1
            } else if st.cfg.language.eq_ignore_ascii_case("zh-CN") {
                2
            } else {
                0
            };
            SendMessageW(st.hwnd_lang, CB_SETCURSEL, lang_idx, 0);
            let qm_idx = if st.cfg.quick_select_alt_mode >= 36 { 1 } else { 0 };
            SendMessageW(st.hwnd_quick_mode, CB_SETCURSEL, qm_idx, 0);
            set_chk(st.hwnd_startup, st.run_at_startup);
            set_chk(st.hwnd_run_admin, st.cfg.run_as_administrator);
            set_chk(st.hwnd_folder_ctx, st.folder_context_menu);
            set_chk(st.hwnd_file_assoc, st.file_assoc_registered);
            set_chk(st.hwnd_media_ctx, st.media_context_menu);
            set_chk(st.hwnd_start_menu_lnk, st.start_menu_shortcut);
            set_chk(st.hwnd_desktop_lnk, st.desktop_shortcut);
            set_chk(st.hwnd_ime, st.cfg.ime_default_off);
            set_chk(st.hwnd_pinyin, st.cfg.pinyin_search);
            set_chk(st.hwnd_quick_col, st.cfg.show_quick_select_col);
            set_chk(st.hwnd_auto_update, st.cfg.auto_check_updates);
            SendMessageW(
                st.hwnd_update_interval,
                CB_SETCURSEL,
                interval_hours_to_combo_idx(st.cfg.update_check_interval_hours) as WPARAM,
                0,
            );
            sync_update_interval_enabled(st);
        }
        1 => {
            let th_idx = match st.cfg.theme {
                ThemeMode::System => 0,
                ThemeMode::Dark => 1,
                ThemeMode::Light => 2,
            };
            SendMessageW(st.hwnd_theme, CB_SETCURSEL, th_idx, 0);
            let hl_idx = match st.cfg.highlight_style {
                HighlightStyle::BoldSubtle => 0,
                HighlightStyle::AmberBlock => 1,
            };
            SendMessageW(st.hwnd_hl, CB_SETCURSEL, hl_idx, 0);
            let sb_idx = match st.cfg.status_bar_style {
                StatusBarStyle::Underline => 0,
                StatusBarStyle::Blue => 1,
                StatusBarStyle::Orange => 2,
            };
            SendMessageW(st.hwnd_sb, CB_SETCURSEL, sb_idx, 0);
            let top_idx = match st.cfg.always_on_top {
                OnTopMode::Never => 0,
                OnTopMode::Always => 1,
                OnTopMode::WhileSearching => 2,
            };
            SendMessageW(st.hwnd_ontop, CB_SETCURSEL, top_idx, 0);
            let fpos_idx = if !st.cfg.show_filter_bar {
                0
            } else if st.cfg.filter_position == SidePos::Left {
                1
            } else {
                2
            };
            SendMessageW(st.hwnd_filter_pos, CB_SETCURSEL, fpos_idx, 0);
            let find_idx = match st.cfg.filter_indicator {
                FilterIndicatorStyle::Compact => 0,
                FilterIndicatorStyle::Chip => 1,
            };
            SendMessageW(st.hwnd_filter_ind, CB_SETCURSEL, find_idx, 0);
            set_chk(st.hwnd_menu_bar, st.cfg.show_menu_bar);
            set_chk(st.hwnd_status_bar, st.cfg.show_status_bar);
            set_chk(st.hwnd_shortcut_osd, st.cfg.show_shortcut_osd);
            let op = st.cfg.shortcut_osd_opacity.clamp(10, 95);
            SendMessageW(st.hwnd_osd_slider, TBM_SETPOS, 1, op as isize);
            SetWindowTextW(st.hwnd_osd_opacity_edit, wide(&op.to_string()).as_ptr());
            sync_osd_opacity_enabled(st);
            set_chk(st.hwnd_ui_run_bg, st.cfg.run_in_background);
            set_chk(st.hwnd_ui_tray_icon, st.cfg.show_tray_icon);
            set_chk(st.hwnd_ui_single_tray, st.cfg.single_click_tray);
            set_chk(st.hwnd_ui_new_win_tray, st.cfg.new_window_from_tray);
            let wop = (st.cfg.window_opacity as i32).clamp(30, 100);
            SendMessageW(st.hwnd_win_opacity_slider, TBM_SETPOS, 1, wop as isize);
            SetWindowTextW(st.hwnd_win_opacity_edit, wide(&wop.to_string()).as_ptr());
        }
        2 => {
            SendMessageW(st.hwnd_home_case, CB_SETCURSEL, tri_to_idx(st.cfg.home_match_case), 0);
            SendMessageW(st.hwnd_home_whole, CB_SETCURSEL, tri_to_idx(st.cfg.home_whole_word), 0);
            SendMessageW(st.hwnd_home_path, CB_SETCURSEL, tri_to_idx(st.cfg.home_match_path), 0);
            SendMessageW(st.hwnd_home_regex, CB_SETCURSEL, tri_to_idx(st.cfg.home_regex), 0);
            SendMessageW(st.hwnd_home_pinyin, CB_SETCURSEL, tri_to_idx(st.cfg.home_pinyin), 0);
            let hf_idx = if st.cfg.home_filter < 0 { 0 } else { (st.cfg.home_filter as usize + 1).min(11) };
            SendMessageW(st.hwnd_home_filter, CB_SETCURSEL, hf_idx, 0);
            let hs_idx = if st.cfg.home_sort < 0 { 0 } else { (st.cfg.home_sort as usize + 1).min(4) };
            SendMessageW(st.hwnd_home_sort, CB_SETCURSEL, hs_idx, 0);
            SetWindowTextW(st.hwnd_home_search, wide(&st.cfg.home_search).as_ptr());
            set_chk(st.hwnd_home_boost_hist, st.cfg.sort_boost_run_history);
        }
        3 => {
            set_chk(st.hwnd_src_as_type, st.cfg.search_as_you_type);
            SetWindowTextW(st.hwnd_src_delay, wide(&st.cfg.search_delay_ms.to_string()).as_ptr());
            set_chk(st.hwnd_src_sel_click, st.cfg.select_search_on_click);
            set_chk(st.hwnd_src_focus_act, st.cfg.focus_search_on_activate);
            set_chk(st.hwnd_src_whole_wc, st.cfg.match_whole_filename_wildcards);
            set_chk(st.hwnd_src_lit_ops, st.cfg.allow_literal_operators);
            set_chk(st.hwnd_src_slashes, st.cfg.replace_forward_slashes);
            set_chk(st.hwnd_src_date_kw, st.cfg.natural_date_keywords);
            SendMessageW(st.hwnd_src_op_prec, CB_SETCURSEL, if st.cfg.operator_or_precedence { 1 } else { 0 }, 0);
        }
        4 => {
            let sc_idx = match st.cfg.enter_scroll_align {
                EnterScrollAlign::Top => 0,
                EnterScrollAlign::Center => 1,
                EnterScrollAlign::Bottom => 2,
            };
            SendMessageW(st.hwnd_scroll, CB_SETCURSEL, sc_idx, 0);
            let fm_idx = match st.cfg.future_mtime_sort {
                FutureMtimeMode::PushToEnd => 0,
                FutureMtimeMode::Exclude => 1,
                FutureMtimeMode::Normal => 2,
            };
            SendMessageW(st.hwnd_future_mtime, CB_SETCURSEL, fm_idx, 0);
            set_chk(st.hwnd_close_exec, st.cfg.close_window_on_execute);
            set_chk(st.hwnd_enter_top, st.cfg.run_count_enter_top);
            set_chk(st.hwnd_quote_path, st.cfg.double_quote_copy_path);
            set_chk(st.hwnd_folders_first, st.cfg.folders_first);
            set_chk(st.hwnd_res_hide_empty, st.cfg.hide_results_when_empty);
            set_chk(st.hwnd_res_clear_sel, st.cfg.clear_selection_on_search);
            set_chk(st.hwnd_res_dbl_path, st.cfg.open_path_dblclk_path_col);
            set_chk(st.hwnd_res_ren_skip_ext, st.cfg.rename_skip_ext);
            set_chk(st.hwnd_res_date_desc, st.cfg.sort_date_desc_first);
            set_chk(st.hwnd_res_size_desc, st.cfg.sort_size_desc_first);
            set_chk(st.hwnd_res_full_row, st.cfg.full_row_select);
            set_chk(st.hwnd_res_alt_row, st.cfg.alternate_row_color);
            set_chk(st.hwnd_res_single_click, st.cfg.single_click_open);
        }
        5 => {
            set_chk(st.hwnd_app_sort_run_count, st.cfg.app_sort_by_run_count);
            SetWindowTextW(st.hwnd_app_portable_exts, wide(&st.cfg.app_portable_exts).as_ptr());
            SetWindowTextW(st.hwnd_app_excl_patterns, wide(&st.cfg.app_exclude_patterns).as_ptr());
            SetWindowTextW(
                st.hwnd_app_supp_limit,
                wide(&st.cfg.app_supplement_limit.to_string()).as_ptr(),
            );
            set_chk(st.hwnd_app_inc_run_hist, st.cfg.app_include_run_history);
            set_chk(st.hwnd_app_excl_kbuild, st.cfg.app_exclude_kbuild_cmd);
            set_chk(st.hwnd_app_show_script_ext, st.cfg.app_show_script_ext);
            set_chk(st.hwnd_app_preserve_ver, st.cfg.app_preserve_version_name);
        }
        6 => {
            sync_font_controls(st);
            SendMessageW(st.hwnd_fc_color_list, LB_SETCURSEL, st.selected_color_item.min(7), 0);
            sync_color_swatch(st);
        }
        7 => {
            set_chk(st.hwnd_prv_show, st.cfg.show_preview_panel);
            let dock_idx = match st.cfg.preview_side {
                PreviewDock::Left => 0,
                PreviewDock::Bottom => 1,
                PreviewDock::Right => 2,
            };
            SendMessageW(st.hwnd_prv_dock, CB_SETCURSEL, dock_idx, 0);
            set_chk(st.hwnd_prv_shell, st.cfg.preview_shell_handler);
            set_chk(st.hwnd_prv_fit, st.cfg.preview_auto_fit_path);
            set_chk(st.hwnd_prv_wrap, st.cfg.preview_word_wrap);
            set_chk(st.hwnd_prv_hover, st.cfg.preview_hover_full_line);
            SetWindowTextW(st.hwnd_prv_width, wide(&st.cfg.preview_panel_width.to_string()).as_ptr());
            SetWindowTextW(st.hwnd_prv_height, wide(&st.cfg.preview_panel_height.to_string()).as_ptr());
            SetWindowTextW(st.hwnd_prv_maxkb, wide(&st.cfg.preview_max_text_kb.to_string()).as_ptr());
        }
        8 => {
            let cm_idx = if st.cfg.context_menu_mode == ContextMenuMode::Fast { 1 } else { 0 };
            SendMessageW(st.hwnd_ctx_mode, CB_SETCURSEL, cm_idx, 0);
            set_chk(st.hwnd_ctx_warmup, st.cfg.shell_menu_warmup);
            SetWindowTextW(st.hwnd_ctx_terminal, wide(&st.cfg.terminal_cmd).as_ptr());
            SendMessageW(st.hwnd_ctx_item_list, LB_SETCURSEL, st.selected_ctx_item, 0);
            sync_ctx_item_vis_combo(st);
        }
        9 => {
            sync_keyboard_controls(st);
            populate_command_list(st);
        }
        10 => {
            set_chk(st.hwnd_hist_enable_run, st.cfg.enable_run_history);
            set_chk(st.hwnd_hist_enable_search, st.cfg.enable_search_history);
            SetWindowTextW(st.hwnd_hist_max_search, wide(&st.cfg.max_search_history.to_string()).as_ptr());
        }
        11 => {
            let mode_idx = if st.cfg.storage_mode == StorageMode::InMemory { 1 } else { 0 };
            SendMessageW(st.hwnd_idx_mode, CB_SETCURSEL, mode_idx, 0);
            set_chk(st.hwnd_idx_live, st.cfg.auto_refresh);
            SetWindowTextW(st.hwnd_idx_drives, wide(&st.cfg.watched_drives).as_ptr());
            SetWindowTextW(st.hwnd_idx_db_loc, wide(&st.cfg.database_location).as_ptr());
        }
        12 => {
            refresh_ntfs_list_ui(st);
        }
        13 => {
            sync_excl_folders_listbox(st.hwnd_fld_list, &st.cfg.custom_folders);
            let iv_idx = INTERVAL_MINS
                .iter()
                .position(|&m| m >= st.cfg.folder_rescan_interval_mins)
                .unwrap_or(4);
            SendMessageW(st.hwnd_fld_interval, CB_SETCURSEL, iv_idx, 0);
        }
        14 => {
            sync_excl_folders_listbox(st.hwnd_efu_list, &st.cfg.file_lists);
        }
        15 => {
            set_chk(st.hwnd_excl_en, st.cfg.exclude.enable_exclude);
            set_chk(st.hwnd_excl_hidden, st.cfg.exclude.exclude_hidden_and_system);
            sync_excl_folders_listbox(st.hwnd_excl_folders_list, &st.cfg.exclude.exclude_folders);
            SetWindowTextW(st.hwnd_excl_pat_edit, wide("").as_ptr());
            SetWindowTextW(st.hwnd_excl_include_only, wide(&st.cfg.exclude.include_only_files).as_ptr());
            SetWindowTextW(st.hwnd_excl_files, wide(&st.cfg.exclude.exclude_files).as_ptr());
        }
        16 => {
            let t = &st.cfg.sync_throttle;
            set_chk(st.hwnd_adv_burst_en, t.enable_burst_cooldown);
            set_chk(st.hwnd_adv_track_size, t.track_size_updates);
            set_chk(st.hwnd_adv_coalesce, t.enable_frn_coalescing);
            SetWindowTextW(st.hwnd_adv_burst_ops, wide(&t.burst_ops_per_sec_threshold.to_string()).as_ptr());
            SetWindowTextW(st.hwnd_adv_burst_settle, wide(&t.burst_settle_secs.to_string()).as_ptr());
            SetWindowTextW(st.hwnd_adv_burst_max, wide(&t.burst_max_wait_secs.to_string()).as_ptr());
            SetWindowTextW(st.hwnd_adv_mod_ms, wide(&t.modify_debounce_ms.to_string()).as_ptr());
            SetWindowTextW(st.hwnd_adv_cpu_throttle, wide(&t.cpu_throttle_pct.to_string()).as_ptr());
            SetWindowTextW(st.hwnd_adv_cpu_defer, wide(&t.cpu_defer_pct.to_string()).as_ptr());
            SetWindowTextW(st.hwnd_adv_idle_compact, wide(&t.idle_compact_secs.to_string()).as_ptr());
        }
        _ => {}
    }
}

unsafe fn sync_all_controls_from_cfg(st: &mut OptionsState) {
    for page in 0..NUM_PAGES {
        if st.page_created[page] {
            sync_page_controls_from_cfg(st, page);
        }
    }
}

unsafe fn read_controls_into_cfg(st: &mut OptionsState) {
    let get_chk = |h: HWND| SendMessageW(h, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;

    if st.page_created[0] {
        let l_idx = SendMessageW(st.hwnd_lang, CB_GETCURSEL, 0, 0);
        st.cfg.language = match l_idx {
            1 => String::from("en-US"),
            2 => String::from("zh-CN"),
            _ => String::from("auto"),
        };
        st.cfg.quick_select_alt_mode = if SendMessageW(st.hwnd_quick_mode, CB_GETCURSEL, 0, 0) == 1 {
            36
        } else {
            10
        };
        st.run_at_startup = get_chk(st.hwnd_startup);
        st.cfg.run_as_administrator = get_chk(st.hwnd_run_admin);
        st.folder_context_menu = get_chk(st.hwnd_folder_ctx);
        st.file_assoc_registered = get_chk(st.hwnd_file_assoc);
        st.media_context_menu = get_chk(st.hwnd_media_ctx);
        st.start_menu_shortcut = get_chk(st.hwnd_start_menu_lnk);
        st.desktop_shortcut = get_chk(st.hwnd_desktop_lnk);
        st.cfg.ime_default_off = get_chk(st.hwnd_ime);
        st.cfg.pinyin_search = get_chk(st.hwnd_pinyin);
        st.cfg.show_quick_select_col = get_chk(st.hwnd_quick_col);
        st.cfg.auto_check_updates = get_chk(st.hwnd_auto_update);
        st.cfg.update_check_interval_hours = combo_idx_to_interval_hours(SendMessageW(
            st.hwnd_update_interval,
            CB_GETCURSEL,
            0,
            0,
        ));
    }

    if st.page_created[1] {
        st.cfg.theme = match SendMessageW(st.hwnd_theme, CB_GETCURSEL, 0, 0) {
            1 => ThemeMode::Dark,
            2 => ThemeMode::Light,
            _ => ThemeMode::System,
        };
        st.cfg.highlight_style = match SendMessageW(st.hwnd_hl, CB_GETCURSEL, 0, 0) {
            1 => HighlightStyle::AmberBlock,
            _ => HighlightStyle::BoldSubtle,
        };
        st.cfg.status_bar_style = match SendMessageW(st.hwnd_sb, CB_GETCURSEL, 0, 0) {
            1 => StatusBarStyle::Blue,
            2 => StatusBarStyle::Orange,
            _ => StatusBarStyle::Underline,
        };
        st.cfg.always_on_top = match SendMessageW(st.hwnd_ontop, CB_GETCURSEL, 0, 0) {
            1 => OnTopMode::Always,
            2 => OnTopMode::WhileSearching,
            _ => OnTopMode::Never,
        };
        match SendMessageW(st.hwnd_filter_pos, CB_GETCURSEL, 0, 0) {
            1 => {
                st.cfg.show_filter_bar = true;
                st.cfg.filter_position = SidePos::Left;
            }
            2 => {
                st.cfg.show_filter_bar = true;
                st.cfg.filter_position = SidePos::Right;
            }
            _ => {
                st.cfg.show_filter_bar = false;
            }
        };
        st.cfg.filter_indicator = if SendMessageW(st.hwnd_filter_ind, CB_GETCURSEL, 0, 0) == 1 {
            FilterIndicatorStyle::Chip
        } else {
            FilterIndicatorStyle::Compact
        };
        st.cfg.show_menu_bar = get_chk(st.hwnd_menu_bar);
        st.cfg.show_status_bar = get_chk(st.hwnd_status_bar);
        st.cfg.show_shortcut_osd = get_chk(st.hwnd_shortcut_osd);
        if let Ok(op) = edit_text(st.hwnd_osd_opacity_edit).trim().parse::<u8>() {
            st.cfg.shortcut_osd_opacity = op.clamp(10, 95);
        } else {
            let pos = SendMessageW(st.hwnd_osd_slider, TBM_GETPOS, 0, 0);
            st.cfg.shortcut_osd_opacity = (pos as i32).clamp(10, 95) as u8;
        }
        st.cfg.run_in_background = get_chk(st.hwnd_ui_run_bg);
        st.cfg.show_tray_icon = get_chk(st.hwnd_ui_tray_icon);
        st.cfg.single_click_tray = get_chk(st.hwnd_ui_single_tray);
        st.cfg.new_window_from_tray = get_chk(st.hwnd_ui_new_win_tray);
        let wop_txt = edit_text(st.hwnd_win_opacity_edit);
        let wop = wop_txt
            .trim()
            .parse::<i32>()
            .ok()
            .unwrap_or_else(|| SendMessageW(st.hwnd_win_opacity_slider, TBM_GETPOS, 0, 0) as i32)
            .clamp(30, 100) as u8;
        st.cfg.window_opacity = wop;
    }

    if st.page_created[2] {
        st.cfg.home_match_case = idx_to_tri(SendMessageW(st.hwnd_home_case, CB_GETCURSEL, 0, 0));
        st.cfg.home_whole_word = idx_to_tri(SendMessageW(st.hwnd_home_whole, CB_GETCURSEL, 0, 0));
        st.cfg.home_match_path = idx_to_tri(SendMessageW(st.hwnd_home_path, CB_GETCURSEL, 0, 0));
        st.cfg.home_regex = idx_to_tri(SendMessageW(st.hwnd_home_regex, CB_GETCURSEL, 0, 0));
        st.cfg.home_pinyin = idx_to_tri(SendMessageW(st.hwnd_home_pinyin, CB_GETCURSEL, 0, 0));
        let hf_sel = SendMessageW(st.hwnd_home_filter, CB_GETCURSEL, 0, 0);
        st.cfg.home_filter = if hf_sel <= 0 { -1 } else { (hf_sel as i32 - 1).clamp(0, 10) };
        let hs_sel = SendMessageW(st.hwnd_home_sort, CB_GETCURSEL, 0, 0);
        st.cfg.home_sort = if hs_sel <= 0 { -1 } else { (hs_sel as i32 - 1).clamp(0, 3) };
        st.cfg.home_search = edit_text(st.hwnd_home_search);
        st.cfg.sort_boost_run_history = get_chk(st.hwnd_home_boost_hist);
    }

    if st.page_created[3] {
        st.cfg.search_as_you_type = get_chk(st.hwnd_src_as_type);
        if let Ok(d) = edit_text(st.hwnd_src_delay).trim().parse::<u32>() {
            st.cfg.search_delay_ms = d.min(5000);
        }
        st.cfg.select_search_on_click = get_chk(st.hwnd_src_sel_click);
        st.cfg.focus_search_on_activate = get_chk(st.hwnd_src_focus_act);
        st.cfg.match_whole_filename_wildcards = get_chk(st.hwnd_src_whole_wc);
        st.cfg.allow_literal_operators = get_chk(st.hwnd_src_lit_ops);
        st.cfg.replace_forward_slashes = get_chk(st.hwnd_src_slashes);
        st.cfg.natural_date_keywords = get_chk(st.hwnd_src_date_kw);
        st.cfg.operator_or_precedence = SendMessageW(st.hwnd_src_op_prec, CB_GETCURSEL, 0, 0) == 1;
    }

    if st.page_created[4] {
        st.cfg.enter_scroll_align = match SendMessageW(st.hwnd_scroll, CB_GETCURSEL, 0, 0) {
            0 => EnterScrollAlign::Top,
            2 => EnterScrollAlign::Bottom,
            _ => EnterScrollAlign::Center,
        };
        st.cfg.future_mtime_sort = match SendMessageW(st.hwnd_future_mtime, CB_GETCURSEL, 0, 0) {
            1 => FutureMtimeMode::Exclude,
            2 => FutureMtimeMode::Normal,
            _ => FutureMtimeMode::PushToEnd,
        };
        st.cfg.close_window_on_execute = get_chk(st.hwnd_close_exec);
        st.cfg.run_count_enter_top = get_chk(st.hwnd_enter_top);
        st.cfg.double_quote_copy_path = get_chk(st.hwnd_quote_path);
        st.cfg.folders_first = get_chk(st.hwnd_folders_first);
        st.cfg.hide_results_when_empty = get_chk(st.hwnd_res_hide_empty);
        st.cfg.clear_selection_on_search = get_chk(st.hwnd_res_clear_sel);
        st.cfg.open_path_dblclk_path_col = get_chk(st.hwnd_res_dbl_path);
        st.cfg.rename_skip_ext = get_chk(st.hwnd_res_ren_skip_ext);
        st.cfg.sort_date_desc_first = get_chk(st.hwnd_res_date_desc);
        st.cfg.sort_size_desc_first = get_chk(st.hwnd_res_size_desc);
        st.cfg.full_row_select = get_chk(st.hwnd_res_full_row);
        st.cfg.alternate_row_color = get_chk(st.hwnd_res_alt_row);
        st.cfg.single_click_open = get_chk(st.hwnd_res_single_click);
    }

    if st.page_created[5] {
        st.cfg.app_sort_by_run_count = get_chk(st.hwnd_app_sort_run_count);
        st.cfg.app_portable_exts = edit_text(st.hwnd_app_portable_exts).trim().to_string();
        st.cfg.app_exclude_patterns = edit_text(st.hwnd_app_excl_patterns).trim().to_string();
        if let Ok(lim) = edit_text(st.hwnd_app_supp_limit).trim().parse::<usize>() {
            st.cfg.app_supplement_limit = lim.clamp(32, 2000);
        }
        st.cfg.app_include_run_history = get_chk(st.hwnd_app_inc_run_hist);
        st.cfg.app_exclude_kbuild_cmd = get_chk(st.hwnd_app_excl_kbuild);
        st.cfg.app_show_script_ext = get_chk(st.hwnd_app_show_script_ext);
        st.cfg.app_preserve_version_name = get_chk(st.hwnd_app_preserve_ver);
    }

    if st.page_created[6] {
        let ff_sel = SendMessageW(st.hwnd_fc_font_family, CB_GETCURSEL, 0, 0);
        if ff_sel >= 0 {
            let idx = ff_sel as usize;
            st.cfg.ui_font_family = if let Some(&preset) = FONT_PRESETS.get(idx) {
                preset.to_string()
            } else {
                combobox_item_text(st.hwnd_fc_font_family, idx).unwrap_or_default()
            };
        }
        let fs_sel = SendMessageW(st.hwnd_font_size, CB_GETCURSEL, 0, 0);
        if (0..=7).contains(&fs_sel) {
            st.cfg.ui_font_size = 9 + fs_sel as i32;
        }
    }

    if st.page_created[7] {
        st.cfg.show_preview_panel = get_chk(st.hwnd_prv_show);
        st.cfg.preview_side = match SendMessageW(st.hwnd_prv_dock, CB_GETCURSEL, 0, 0) {
            1 => PreviewDock::Bottom,
            2 => PreviewDock::Right,
            _ => PreviewDock::Left,
        };
        st.cfg.preview_shell_handler = get_chk(st.hwnd_prv_shell);
        st.cfg.preview_auto_fit_path = get_chk(st.hwnd_prv_fit);
        st.cfg.preview_word_wrap = get_chk(st.hwnd_prv_wrap);
        st.cfg.preview_hover_full_line = get_chk(st.hwnd_prv_hover);
        if let Ok(pw) = edit_text(st.hwnd_prv_width).trim().parse::<i32>() {
            st.cfg.preview_panel_width = pw.clamp(200, 1200);
        }
        if let Ok(ph) = edit_text(st.hwnd_prv_height).trim().parse::<i32>() {
            st.cfg.preview_panel_height = ph.clamp(140, 800);
        }
        if let Ok(kb) = edit_text(st.hwnd_prv_maxkb).trim().parse::<usize>() {
            st.cfg.preview_max_text_kb = kb.clamp(16, 1024);
        }
    }

    if st.page_created[8] {
        st.cfg.context_menu_mode = if SendMessageW(st.hwnd_ctx_mode, CB_GETCURSEL, 0, 0) == 1 {
            ContextMenuMode::Fast
        } else {
            ContextMenuMode::Full
        };
        st.cfg.shell_menu_warmup = get_chk(st.hwnd_ctx_warmup);
        let term = edit_text(st.hwnd_ctx_terminal).trim().to_string();
        if !term.is_empty() {
            st.cfg.terminal_cmd = term;
        }
    }

    if st.page_created[10] {
        st.cfg.enable_run_history = get_chk(st.hwnd_hist_enable_run);
        st.cfg.enable_search_history = get_chk(st.hwnd_hist_enable_search);
        if let Ok(m) = edit_text(st.hwnd_hist_max_search).trim().parse::<usize>() {
            st.cfg.max_search_history = m.clamp(5, 500);
        }
    }

    if st.page_created[11] {
        st.cfg.storage_mode = if SendMessageW(st.hwnd_idx_mode, CB_GETCURSEL, 0, 0) == 1 {
            StorageMode::InMemory
        } else {
            StorageMode::SsdMmap
        };
        st.cfg.auto_refresh = get_chk(st.hwnd_idx_live);
        let drv = edit_text(st.hwnd_idx_drives).trim().to_string();
        st.cfg.watched_drives = if drv.is_empty() {
            String::from("auto")
        } else {
            drv
        };
        st.cfg.database_location = edit_text(st.hwnd_idx_db_loc).trim().to_string();
    }

    if st.page_created[13] {
        st.cfg.custom_folders = read_excl_folders_listbox(st.hwnd_fld_list);
        let iv_sel = SendMessageW(st.hwnd_fld_interval, CB_GETCURSEL, 0, 0);
        st.cfg.folder_rescan_interval_mins = *INTERVAL_MINS
            .get(iv_sel.max(0) as usize)
            .unwrap_or(&0);
    }

    if st.page_created[14] {
        st.cfg.file_lists = read_excl_folders_listbox(st.hwnd_efu_list);
    }

    if st.page_created[15] {
        st.cfg.exclude.enable_exclude = get_chk(st.hwnd_excl_en);
        st.cfg.exclude.exclude_hidden_and_system = get_chk(st.hwnd_excl_hidden);
        st.cfg.exclude.exclude_folders = read_excl_folders_listbox(st.hwnd_excl_folders_list);
        st.cfg.exclude.include_only_files = edit_text(st.hwnd_excl_include_only).trim().to_string();
        st.cfg.exclude.exclude_files = edit_text(st.hwnd_excl_files).trim().to_string();
    }

    if st.page_created[16] {
        let t = &mut st.cfg.sync_throttle;
        t.enable_burst_cooldown = get_chk(st.hwnd_adv_burst_en);
        t.track_size_updates = get_chk(st.hwnd_adv_track_size);
        t.enable_frn_coalescing = get_chk(st.hwnd_adv_coalesce);
        if let Ok(v) = edit_text(st.hwnd_adv_burst_ops).trim().parse::<u32>() {
            t.burst_ops_per_sec_threshold = v.clamp(10, 100_000);
        }
        if let Ok(v) = edit_text(st.hwnd_adv_burst_settle).trim().parse::<u32>() {
            t.burst_settle_secs = v.clamp(1, 120);
        }
        if let Ok(v) = edit_text(st.hwnd_adv_burst_max).trim().parse::<u32>() {
            t.burst_max_wait_secs = v.clamp(2, 300);
        }
        if let Ok(v) = edit_text(st.hwnd_adv_mod_ms).trim().parse::<u32>() {
            t.modify_debounce_ms = v.clamp(100, 30_000);
        }
        if let Ok(v) = edit_text(st.hwnd_adv_cpu_throttle).trim().parse::<u8>() {
            t.cpu_throttle_pct = v.clamp(10, 95);
        }
        if let Ok(v) = edit_text(st.hwnd_adv_cpu_defer).trim().parse::<u8>() {
            t.cpu_defer_pct = v.clamp(20, 100);
        }
        if let Ok(v) = edit_text(st.hwnd_adv_idle_compact).trim().parse::<u32>() {
            t.idle_compact_secs = v.clamp(5, 3600);
        }
    }
}

unsafe fn show_tab(win: &Rc<OptionsWindow>, tab: usize) {
    let tab = tab.min(NUM_PAGES - 1);
    let hwnd = {
        let Ok(mut st) = win.state.try_borrow_mut() else {
            return;
        };
        st.active_tab = tab;
        {
            let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
            SendMessageW(st.hwnd_cat, LB_SETCURSEL, tab, 0);
            SetWindowTextW(st.hwnd_page_title, wide(st.tab_titles[tab].trim()).as_ptr());
        }

        SendMessageW(st.hwnd, WM_SETREDRAW, 0, 0);
        ensure_page_created(&mut st, tab);
        if let Some(prev) = st.prev_shown_tab {
            if prev != tab {
                for &h in &st.page_ctrls[prev] {
                    ShowWindow(h, SW_HIDE);
                }
            }
        }
        for &h in &st.page_ctrls[tab] {
            ShowWindow(h, SW_SHOW);
        }
        st.prev_shown_tab = Some(tab);
        st.sync_chrome();
        st.hwnd
    };
    SendMessageW(hwnd, WM_SETREDRAW, 1, 0);
    RedrawWindow(
        hwnd,
        null(),
        null_mut(),
        RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
    );
}

unsafe fn mark_dirty(st: &mut OptionsState) {
    if !st.syncing_ui.get() && !st.dirty {
        st.dirty = true;
        if !st.hwnd_apply.is_null() {
            EnableWindow(st.hwnd_apply, 1);
        }
    }
}

unsafe extern "system" fn opt_hk_edit_proc(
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
                let _ = RemoveWindowSubclass(hwnd, Some(opt_hk_edit_proc), uid_subclass);
                return DefSubclassProc(hwnd, msg, wparam, lparam);
            }
            WM_GETDLGCODE => return DLGC_WANTALLKEYS as LRESULT,
            WM_CHAR | WM_SYSCHAR => return 0,
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let vk = wparam as u16;
                if matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5) {
                    return 0;
                }
                let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                let alt = GetKeyState(VK_MENU as i32) < 0;
                let shift = GetKeyState(VK_SHIFT as i32) < 0;
                let win_key = GetKeyState(VK_LWIN as i32) < 0 || GetKeyState(VK_RWIN as i32) < 0;
                let dlg_hwnd = dw_ref_data as HWND;
                if let Some(win) = clone_window_rc::<OptionsWindow>(dlg_hwnd) {
                    let close_dlg = {
                        let Ok(mut st) = win.state.try_borrow_mut() else {
                            return 0;
                        };
                        if vk == VK_ESCAPE && !ctrl && !alt && !shift && !win_key {
                            if st.kb_append_next {
                                st.kb_append_next = false;
                                sync_keyboard_controls(&mut st);
                                false
                            } else {
                                true
                            }
                        } else {
                            let cid =
                                windows_sys::Win32::UI::WindowsAndMessaging::GetDlgCtrlID(hwnd)
                                    as usize;
                            if cid == ID_KB_CMD_EDIT {
                                if let Some(cmd_idx) = st.selected_cmd_idx {
                                    if let Some(desc) = COMMANDS.get(cmd_idx) {
                                        let ch = KeyChord {
                                            ctrl,
                                            alt,
                                            shift,
                                            win: false,
                                            vk,
                                        };
                                        let fmt = ch.format();
                                        let new_val = if st.kb_append_next {
                                            st.kb_append_next = false;
                                            append_chord_spec((desc.get)(&st.cfg.shortcuts), &fmt)
                                        } else {
                                            fmt
                                        };
                                        (desc.set)(&mut st.cfg.shortcuts, new_val);
                                        mark_dirty(&mut st);
                                        sync_keyboard_controls(&mut st);
                                        populate_command_list(&mut st);
                                    }
                                }
                            } else {
                                let slot = match cid {
                                    ID_KB_SHOW_EDIT => 1,
                                    ID_KB_NEW_EDIT => 2,
                                    ID_KB_APP_EDIT => 3,
                                    _ => 0,
                                };
                                st.active_global_slot = slot;
                                // Preserve Win modifier if user toggled the Win checkbox ahead of pressing the key
                                let keep_win = win_key
                                    || SendMessageW(st.hwnd_mod_win, BM_GETCHECK, 0, 0)
                                        == BST_CHECKED as isize;
                                let ch = KeyChord {
                                    ctrl,
                                    alt,
                                    shift,
                                    win: keep_win,
                                    vk,
                                };
                                global_slot_set(&mut st.cfg, slot, ch.format());
                                mark_dirty(&mut st);
                                sync_keyboard_controls(&mut st);
                            }
                            false
                        }
                    };
                    if close_dlg {
                        PostMessageW(dlg_hwnd, WM_CLOSE, 0, 0);
                    }
                }
                return 0;
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }))
    .unwrap_or(0)
}

unsafe fn submit_options(st: &mut OptionsState, close_after: bool) {
    read_controls_into_cfg(st);
    st.closed_via_ok = close_after;
    st.dirty = false;
    if !st.hwnd_apply.is_null() {
        EnableWindow(st.hwnd_apply, 0);
    }
    let startup_changed = st.run_at_startup != st.orig_run_at_startup;
    let folder_ctx_changed = st.folder_context_menu != st.orig_folder_context_menu;
    let file_assoc_changed = st.file_assoc_registered != st.orig_file_assoc_registered;
    let media_ctx_changed = st.media_context_menu != st.orig_media_context_menu;
    let start_menu_changed = st.start_menu_shortcut != st.orig_start_menu_shortcut;
    let desktop_changed = st.desktop_shortcut != st.orig_desktop_shortcut;
    st.orig_run_at_startup = st.run_at_startup;
    st.orig_folder_context_menu = st.folder_context_menu;
    st.orig_file_assoc_registered = st.file_assoc_registered;
    st.orig_media_context_menu = st.media_context_menu;
    st.orig_start_menu_shortcut = st.start_menu_shortcut;
    st.orig_desktop_shortcut = st.desktop_shortcut;

    let res = Box::new(OptionsResult {
        cfg: st.cfg.clone(),
        run_at_startup: st.run_at_startup,
        startup_changed,
        folder_context_menu: st.folder_context_menu,
        folder_ctx_changed,
        file_assoc_registered: st.file_assoc_registered,
        file_assoc_changed,
        media_context_menu: st.media_context_menu,
        media_ctx_changed,
        start_menu_shortcut: st.start_menu_shortcut,
        start_menu_changed,
        desktop_shortcut: st.desktop_shortcut,
        desktop_changed,
    });
    let wp = if close_after { 2 } else { 1 };
    let raw_res = Box::into_raw(res);
    if PostMessageW(st.owner, WM_OPTIONS_APPLIED, wp, raw_res as LPARAM) == 0 {
        drop(Box::from_raw(raw_res));
    }
}

unsafe fn ensure_page_created(st: &mut OptionsState, page: usize) {
    if page >= NUM_PAGES || st.page_created[page] {
        return;
    }
    let hwnd = st.hwnd;
    let hinst = GetModuleHandleW(null());
    let dpi = st.layout_dpi;
    let px = st.layout_px;
    let pw = st.layout_pw;
    let top_y = st.layout_top_y;
    let body_h = st.layout_body_h;
    let pad = st.layout_pad;
    let is_zh = st.is_zh;
    let dark = st.dark;
    let font = st.font;
    let pal = st.pal;

    let lbl_w = scale(186, dpi);
    let ctrl_x = px + lbl_w + scale(8, dpi);
    let ctrl_w = (pw - lbl_w - scale(8, dpi)).max(scale(180, dpi));
    let row_h = scale(28, dpi);
    let combo_w = scale(240, dpi).min(ctrl_w);
    let mut ctrls: Vec<HWND> = Vec::new();

    let make_lbl = |x: i32, y: i32, w: i32, h: i32, text: &str, list: &mut Vec<HWND>| -> HWND {
        let h_ctrl = CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide(text).as_ptr(),
            WS_CHILD,
            x,
            y,
            w,
            h,
            hwnd,
            null_mut(),
            hinst,
            null(),
        );
        SendMessageW(h_ctrl, WM_SETFONT, font as WPARAM, 0);
        list.push(h_ctrl);
        h_ctrl
    };
    let make_combo = |id: usize, x: i32, y: i32, w: i32, items: &[&str], list: &mut Vec<HWND>| -> HWND {
        let h_ctrl = CreateWindowExW(
            0,
            wide("COMBOBOX").as_ptr(),
            wide("").as_ptr(),
            WS_CHILD | WS_TABSTOP | (CBS_DROPDOWNLIST as u32) | WS_VSCROLL,
            x,
            y,
            w,
            scale(180, dpi),
            hwnd,
            id as _,
            hinst,
            null(),
        );
        SendMessageW(h_ctrl, WM_SETFONT, font as WPARAM, 0);
        apply_combobox_theme(h_ctrl, dark);
        for it in items {
            SendMessageW(h_ctrl, CB_ADDSTRING, 0, wide(it).as_ptr() as LPARAM);
        }
        list.push(h_ctrl);
        h_ctrl
    };
    let make_chk = |id: usize, x: i32, y: i32, w: i32, title: &str, list: &mut Vec<HWND>| -> HWND {
        let h_ctrl = CreateWindowExW(
            0,
            wide("BUTTON").as_ptr(),
            wide(title).as_ptr(),
            WS_CHILD | WS_TABSTOP | (BS_AUTOCHECKBOX as u32),
            x,
            y,
            w,
            scale(22, dpi),
            hwnd,
            id as _,
            hinst,
            null(),
        );
        SendMessageW(h_ctrl, WM_SETFONT, font as WPARAM, 0);
        apply_control_theme(h_ctrl, dark);
        list.push(h_ctrl);
        h_ctrl
    };
    let make_edit = |id: usize, x: i32, y: i32, w: i32, h: i32, extra_style: u32, list: &mut Vec<HWND>| -> HWND {
        let h_ctrl = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            wide("EDIT").as_ptr(),
            wide("").as_ptr(),
            WS_CHILD | WS_TABSTOP | (ES_AUTOHSCROLL as u32) | extra_style,
            x,
            y,
            w,
            h,
            hwnd,
            id as _,
            hinst,
            null(),
        );
        SendMessageW(h_ctrl, WM_SETFONT, font as WPARAM, 0);
        apply_control_theme(h_ctrl, dark);
        list.push(h_ctrl);
        h_ctrl
    };
    let make_btn = |id: usize, x: i32, y: i32, w: i32, h: i32, title: &str, is_def: bool, list: &mut Vec<HWND>| -> HWND {
        let style = WS_CHILD
            | WS_TABSTOP
            | if is_def { BS_DEFPUSHBUTTON as u32 } else { BS_PUSHBUTTON as u32 };
        let h_ctrl = CreateWindowExW(
            0,
            wide("BUTTON").as_ptr(),
            wide(title).as_ptr(),
            style,
            x,
            y,
            w,
            h,
            hwnd,
            id as _,
            hinst,
            null(),
        );
        SendMessageW(h_ctrl, WM_SETFONT, font as WPARAM, 0);
        apply_control_theme(h_ctrl, dark);
        list.push(h_ctrl);
        h_ctrl
    };

    match page {
        0 => {
            let mut gy = top_y;
            make_lbl(px, gy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Language:", "界面语言："), &mut ctrls);
            st.hwnd_lang = make_combo(
                ID_GEN_LANG,
                ctrl_x,
                gy,
                combo_w,
                &[
                    tr(is_zh, "System Default (Auto)", "跟随 Windows 系统 (Auto)"),
                    "English (en-US)",
                    "简体中文 (zh-CN)",
                ],
                &mut ctrls,
            );
            gy += row_h;

            make_lbl(px, gy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Quick Select Mode:", "快选快捷键模式："), &mut ctrls);
            st.hwnd_quick_mode = make_combo(
                ID_GEN_QUICK_MODE,
                ctrl_x,
                gy,
                combo_w,
                &[
                    tr(is_zh, "Alt+0..9 (Top 10 items)", "Alt+0..9（前 10 项）"),
                    tr(is_zh, "Alt+0..9, A..Z (Top 36 items)", "Alt+0..9, A..Z（前 36 项）"),
                ],
                &mut ctrls,
            );
            gy += row_h + scale(4, dpi);
            let gen_step = scale(24, dpi);
            st.hwnd_auto_update = make_chk(
                ID_GEN_AUTO_UPDATE,
                px,
                gy,
                pw,
                tr(is_zh, "Automatically check for GitHub updates", "自动检查 GitHub 新版本更新"),
                &mut ctrls,
            );
            gy += gen_step;
            let iv_indent = scale(18, dpi);
            let iv_lbl_w = (lbl_w - iv_indent).max(scale(110, dpi));
            make_lbl(
                px + iv_indent,
                gy + scale(3, dpi),
                iv_lbl_w,
                scale(20, dpi),
                tr(is_zh, "Check interval:", "定时检查间隔："),
                &mut ctrls,
            );
            let now_btn_w = scale(96, dpi);
            let iv_combo_w = (combo_w - now_btn_w - scale(8, dpi)).max(scale(150, dpi)).min(combo_w);
            st.hwnd_update_interval = make_combo(
                ID_GEN_UPDATE_INTERVAL,
                ctrl_x,
                gy,
                iv_combo_w,
                &[
                    tr(is_zh, "Startup only", "仅启动时检查"),
                    tr(is_zh, "Every 1 hour", "每 1 小时"),
                    tr(is_zh, "Every 6 hours (Recommended)", "每 6 小时（推荐）"),
                    tr(is_zh, "Every 12 hours", "每 12 小时"),
                    tr(is_zh, "Every 24 hours (Daily)", "每 24 小时（每天）"),
                ],
                &mut ctrls,
            );
            st.hwnd_check_update_now = make_btn(
                ID_GEN_CHECK_UPDATE_NOW,
                ctrl_x + iv_combo_w + scale(8, dpi),
                gy - scale(1, dpi),
                now_btn_w,
                scale(24, dpi),
                tr(is_zh, "Check Now", "立即检查"),
                false,
                &mut ctrls,
            );
            gy += row_h;
            st.hwnd_startup = make_chk(ID_GEN_STARTUP, px, gy, pw, tr(is_zh, "Start Lighthing on system startup (minimized to tray)", "开机自启并在后台最小化到系统托盘"), &mut ctrls);
            gy += gen_step;
            st.hwnd_run_admin = make_chk(ID_GEN_RUN_ADMIN, px, gy, pw, tr(is_zh, "Run as administrator (elevated UAC + startup task)", "以管理员身份运行（自动请求提权并支持高权限自启）"), &mut ctrls);
            gy += gen_step;
            st.hwnd_folder_ctx = make_chk(ID_GEN_FOLDER_CTX, px, gy, pw, tr(is_zh, "Show \"Search with Lighthing...\" folder context menu item", "在文件夹右键菜单显示“用 Lighthing 搜索...”"), &mut ctrls);
            gy += gen_step;
            st.hwnd_file_assoc = make_chk(
                ID_GEN_FILE_ASSOC,
                px,
                gy,
                pw,
                tr(
                    is_zh,
                    "Register as \"Open With\" & Default App for videos / images (directory browse)",
                    "注册为视频/图片的“打开方式”与默认程序（打开即按目录快览）",
                ),
                &mut ctrls,
            );
            gy += gen_step;
            st.hwnd_media_ctx = make_chk(
                ID_GEN_MEDIA_CTX,
                px,
                gy,
                pw,
                tr(
                    is_zh,
                    "Show \"Preview in Lighthing\" right-click menu on videos & images",
                    "在视频/图片右键菜单直接显示“用 Lighthing 预览”",
                ),
                &mut ctrls,
            );
            gy += gen_step;
            st.hwnd_default_apps_btn = make_btn(
                ID_GEN_DEFAULT_APPS_BTN,
                px + scale(18, dpi),
                gy,
                scale(236, dpi),
                scale(24, dpi),
                tr(
                    is_zh,
                    "Open Windows Default Apps Settings...",
                    "打开 Windows 默认应用设置...",
                ),
                false,
                &mut ctrls,
            );
            gy += scale(28, dpi);
            st.hwnd_start_menu_lnk = make_chk(ID_GEN_START_MENU_LNK, px, gy, pw, tr(is_zh, "Start menu shortcut", "创建“开始”菜单快捷方式"), &mut ctrls);
            gy += gen_step;
            st.hwnd_desktop_lnk = make_chk(ID_GEN_DESKTOP_LNK, px, gy, pw, tr(is_zh, "Desktop shortcut", "创建桌面快捷方式"), &mut ctrls);
            gy += gen_step;
            st.hwnd_ime = make_chk(ID_GEN_IME, px, gy, pw, tr(is_zh, "Disable IME by default in search box", "聚焦搜索框时默认关闭中文输入法"), &mut ctrls);
            gy += gen_step;
            st.hwnd_pinyin = make_chk(ID_GEN_PINYIN, px, gy, pw, tr(is_zh, "Enable Chinese Pinyin mixed search (Alt+Z)", "启用中文拼音与中英混搜 (Alt+Z)"), &mut ctrls);
            gy += gen_step;
            st.hwnd_quick_col = make_chk(ID_GEN_QUICK_COL, px, gy, pw, tr(is_zh, "Show Quick Select key column in result list", "在结果列表中显示快速选择键列 (Key)"), &mut ctrls);
        }
        1 => {
            let mut uy = top_y;
            make_lbl(px, uy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Theme:", "外观主题："), &mut ctrls);
            st.hwnd_theme = make_combo(
                ID_UI_THEME,
                ctrl_x,
                uy,
                combo_w,
                &[
                    tr(is_zh, "Follow System", "跟随系统"),
                    tr(is_zh, "Dark", "深色主题"),
                    tr(is_zh, "Light", "浅色主题"),
                ],
                &mut ctrls,
            );
            uy += row_h;

            make_lbl(px, uy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Match Highlight Style:", "匹配高亮样式："), &mut ctrls);
            st.hwnd_hl = make_combo(
                ID_UI_HL,
                ctrl_x,
                uy,
                combo_w,
                &[
                    tr(is_zh, "Subtle Bold + Tint", "粗体微底"),
                    tr(is_zh, "Amber Highlight Block", "琥珀暖块"),
                ],
                &mut ctrls,
            );
            uy += row_h;

            make_lbl(px, uy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Status Bar Pill Style:", "状态栏高亮样式："), &mut ctrls);
            st.hwnd_sb = make_combo(
                ID_UI_SB,
                ctrl_x,
                uy,
                combo_w,
                &[
                    tr(is_zh, "Bottom Underline Accent", "底部指示条（默认）"),
                    tr(is_zh, "Tech Blue Pill", "科技蓝圆角徽章"),
                    tr(is_zh, "Amber Orange Pill", "橙焰主题徽章"),
                ],
                &mut ctrls,
            );
            uy += row_h;

            make_lbl(px, uy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Always on Top:", "窗口置顶："), &mut ctrls);
            st.hwnd_ontop = make_combo(
                ID_UI_ONTOP,
                ctrl_x,
                uy,
                combo_w,
                &[
                    tr(is_zh, "Never", "从不"),
                    tr(is_zh, "Always", "始终置顶"),
                    tr(is_zh, "While Searching", "搜索时置顶"),
                ],
                &mut ctrls,
            );
            uy += row_h;

            make_lbl(px, uy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Filter Bar Position:", "筛选下拉框位置："), &mut ctrls);
            st.hwnd_filter_pos = make_combo(
                ID_UI_FILTER_POS,
                ctrl_x,
                uy,
                combo_w,
                &[
                    tr(is_zh, "Hidden (Default)", "隐藏（默认）"),
                    tr(is_zh, "Left of Search Box", "搜索框左侧"),
                    tr(is_zh, "Right of Search Box", "搜索框右侧"),
                ],
                &mut ctrls,
            );
            uy += row_h;

            make_lbl(px, uy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Filter Active Indicator:", "筛选激活提示："), &mut ctrls);
            st.hwnd_filter_ind = make_combo(
                ID_UI_FILTER_IND,
                ctrl_x,
                uy,
                combo_w,
                &[
                    tr(is_zh, "Compact (Dropdown + Status Bar)", "紧凑模式：下拉框 + 状态栏"),
                    tr(is_zh, "Search-Box Chip Pill", "搜索框右侧内嵌胶囊"),
                ],
                &mut ctrls,
            );
            uy += row_h + scale(4, dpi);

            st.hwnd_menu_bar = make_chk(ID_UI_MENU_BAR, px, uy, pw, tr(is_zh, "Show Menu Bar", "显示顶部菜单栏"), &mut ctrls);
            uy += scale(24, dpi);
            st.hwnd_status_bar = make_chk(ID_UI_STATUS_BAR, px, uy, pw, tr(is_zh, "Show Status Bar", "显示底部状态栏"), &mut ctrls);
            uy += scale(24, dpi);
            st.hwnd_shortcut_osd = make_chk(
                ID_UI_SHORTCUT_OSD,
                px,
                uy,
                pw,
                tr(is_zh, "Show translucent shortcut OSD when holding Alt / Ctrl", "长按 Alt / Ctrl 时显示半透明快捷键提示浮层 (OSD)"),
                &mut ctrls,
            );
            uy += scale(28, dpi);

            make_lbl(px, uy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "OSD Background Opacity:", "OSD 背景不透明度："), &mut ctrls);
            let slider_w = scale(170, dpi);
            st.hwnd_osd_slider = CreateWindowExW(
                0,
                wide("msctls_trackbar32").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_TABSTOP | TBS_AUTOTICKS,
                ctrl_x,
                uy,
                slider_w,
                scale(24, dpi),
                hwnd,
                ID_UI_OSD_SLIDER as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_osd_slider, TBM_SETRANGEMIN, 0, 10);
            SendMessageW(st.hwnd_osd_slider, TBM_SETRANGEMAX, 1, 95);
            SendMessageW(st.hwnd_osd_slider, TBM_SETTICFREQ, 10, 0);
            apply_control_theme(st.hwnd_osd_slider, dark);
            ctrls.push(st.hwnd_osd_slider);

            let op_edit_x = ctrl_x + slider_w + scale(8, dpi);
            let op_edit_w = scale(42, dpi);
            st.hwnd_osd_opacity_edit = make_edit(
                ID_UI_OSD_OPACITY_EDIT,
                op_edit_x,
                uy,
                op_edit_w,
                scale(22, dpi),
                (ES_NUMBER | ES_CENTER) as u32,
                &mut ctrls,
            );
            make_lbl(
                op_edit_x + op_edit_w + scale(6, dpi),
                uy + scale(3, dpi),
                scale(150, dpi),
                scale(20, dpi),
                tr(is_zh, "% (10–95, default 33)", "%（10–95，默认 33）"),
                &mut ctrls,
            );
            uy += scale(28, dpi);
            st.hwnd_ui_run_bg = make_chk(ID_UI_RUN_BG, px, uy, pw, tr(is_zh, "Run in background when window is closed", "关闭窗口时保持后台运行"), &mut ctrls);
            uy += scale(23, dpi);
            st.hwnd_ui_tray_icon = make_chk(ID_UI_TRAY_ICON, px, uy, pw, tr(is_zh, "Show system tray icon", "在系统托盘显示图标"), &mut ctrls);
            uy += scale(23, dpi);
            st.hwnd_ui_single_tray = make_chk(ID_UI_SINGLE_TRAY, px, uy, pw, tr(is_zh, "Single-click tray icon to open", "单击托盘图标打开主窗口（取消则双击）"), &mut ctrls);
            uy += scale(23, dpi);
            st.hwnd_ui_new_win_tray = make_chk(ID_UI_NEW_WIN_TRAY, px, uy, pw, tr(is_zh, "Create a new window from the system tray", "从托盘打开时新建窗口"), &mut ctrls);
            uy += scale(28, dpi);
            make_lbl(
                px,
                uy + scale(3, dpi),
                lbl_w,
                scale(20, dpi),
                tr(is_zh, "Window Opacity:", "主窗口不透明度："),
                &mut ctrls,
            );
            let wop_edit_w = scale(42, dpi);
            let wop_pct_w = scale(18, dpi);
            let wop_slider_w = (combo_w - wop_edit_w - wop_pct_w - scale(8, dpi)).max(scale(80, dpi));
            st.hwnd_win_opacity_slider = CreateWindowExW(
                0,
                wide("msctls_trackbar32").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_TABSTOP | TBS_AUTOTICKS,
                ctrl_x,
                uy,
                wop_slider_w,
                scale(24, dpi),
                hwnd,
                ID_UI_WIN_OPACITY_SLIDER as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_win_opacity_slider, TBM_SETRANGEMIN, 0, 30);
            SendMessageW(st.hwnd_win_opacity_slider, TBM_SETRANGEMAX, 1, 100);
            SendMessageW(st.hwnd_win_opacity_slider, TBM_SETTICFREQ, 10, 0);
            apply_control_theme(st.hwnd_win_opacity_slider, dark);
            ctrls.push(st.hwnd_win_opacity_slider);
            st.hwnd_win_opacity_edit = make_edit(
                ID_UI_WIN_OPACITY_EDIT,
                ctrl_x + wop_slider_w + scale(4, dpi),
                uy + scale(1, dpi),
                wop_edit_w,
                scale(22, dpi),
                (ES_NUMBER | ES_CENTER) as u32,
                &mut ctrls,
            );
            make_lbl(
                ctrl_x + wop_slider_w + wop_edit_w + scale(6, dpi),
                uy + scale(3, dpi),
                wop_pct_w,
                scale(20, dpi),
                "%",
                &mut ctrls,
            );
        }
        2 => {
            let mut hmy = top_y;
            let tri_items = [
                tr(is_zh, "Use last value", "使用上次状态"),
                tr(is_zh, "Off", "关闭"),
                tr(is_zh, "On", "开启"),
            ];
            make_lbl(px, hmy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Match case:", "区分大小写："), &mut ctrls);
            st.hwnd_home_case = make_combo(ID_HOME_CASE, ctrl_x, hmy, combo_w, &tri_items, &mut ctrls);
            hmy += row_h;

            make_lbl(px, hmy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Match whole word:", "全字匹配："), &mut ctrls);
            st.hwnd_home_whole = make_combo(ID_HOME_WHOLE, ctrl_x, hmy, combo_w, &tri_items, &mut ctrls);
            hmy += row_h;

            make_lbl(px, hmy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Match path:", "匹配完整路径："), &mut ctrls);
            st.hwnd_home_path = make_combo(ID_HOME_PATH, ctrl_x, hmy, combo_w, &tri_items, &mut ctrls);
            hmy += row_h;

            make_lbl(px, hmy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Enable regex:", "启用正则表达式："), &mut ctrls);
            st.hwnd_home_regex = make_combo(ID_HOME_REGEX, ctrl_x, hmy, combo_w, &tri_items, &mut ctrls);
            hmy += row_h;

            make_lbl(px, hmy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Pinyin search:", "启用拼音首字母匹配："), &mut ctrls);
            st.hwnd_home_pinyin = make_combo(ID_HOME_PINYIN, ctrl_x, hmy, combo_w, &tri_items, &mut ctrls);
            hmy += row_h;

            make_lbl(px, hmy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Default filter:", "默认筛选类型："), &mut ctrls);
            st.hwnd_home_filter = make_combo(
                ID_HOME_FILTER,
                ctrl_x,
                hmy,
                combo_w,
                &[
                    tr(is_zh, "Use last value", "使用上次状态"),
                    tr(is_zh, "All", "全部"),
                    tr(is_zh, "Folder", "文件夹"),
                    tr(is_zh, "File", "文件"),
                    tr(is_zh, "Audio", "音频"),
                    tr(is_zh, "Compressed", "压缩包"),
                    tr(is_zh, "Document", "文档"),
                    tr(is_zh, "Executable", "可执行文件"),
                    tr(is_zh, "Image", "图片"),
                    tr(is_zh, "Video", "视频"),
                    tr(is_zh, "Code", "代码"),
                    tr(is_zh, "APP (Application)", "APP (应用)"),
                ],
                &mut ctrls,
            );
            hmy += row_h;

            make_lbl(px, hmy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Default sort:", "默认排序方式："), &mut ctrls);
            st.hwnd_home_sort = make_combo(
                ID_HOME_SORT,
                ctrl_x,
                hmy,
                combo_w,
                &[
                    tr(is_zh, "Use last value", "使用上次状态"),
                    tr(is_zh, "Name", "名称"),
                    tr(is_zh, "Path", "路径"),
                    tr(is_zh, "Size", "大小"),
                    tr(is_zh, "Date Modified", "修改日期"),
                ],
                &mut ctrls,
            );
            hmy += row_h;

            make_lbl(px, hmy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Default search:", "默认初始搜索词："), &mut ctrls);
            st.hwnd_home_search = make_edit(ID_HOME_SEARCH, ctrl_x, hmy, ctrl_w, scale(23, dpi), 0, &mut ctrls);
            hmy += row_h + scale(4, dpi);
            st.hwnd_home_boost_hist = make_chk(
                ID_HOME_BOOST_HIST,
                px,
                hmy,
                pw,
                tr(
                    is_zh,
                    "Prioritize Run History in default sort (by run count / recency)",
                    "默认排序优先置顶历史记录（按运行次数 / 最近打开）",
                ),
                &mut ctrls,
            );
        }
        3 => {
            let mut sy = top_y;
            st.hwnd_src_as_type = make_chk(ID_SRC_AS_TYPE, px, sy, pw, tr(is_zh, "Search as you type", "输入时实时搜索"), &mut ctrls);
            sy += scale(28, dpi);

            make_lbl(px, sy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Search delay (ms):", "搜索防抖延迟 (ms)："), &mut ctrls);
            let delay_w = scale(80, dpi);
            st.hwnd_src_delay = make_edit(ID_SRC_DELAY, ctrl_x, sy, delay_w, scale(23, dpi), ES_NUMBER as u32, &mut ctrls);
            make_lbl(
                ctrl_x + delay_w + scale(8, dpi),
                sy + scale(3, dpi),
                scale(200, dpi),
                scale(20, dpi),
                tr(is_zh, "(0 = auto, max 5000)", "（0 = 自动，最大 5000）"),
                &mut ctrls,
            );
            sy += row_h + scale(4, dpi);

            st.hwnd_src_sel_click = make_chk(ID_SRC_SEL_CLICK, px, sy, pw, tr(is_zh, "Select search text on mouse click", "鼠标单击搜索框时全选搜索文本"), &mut ctrls);
            sy += scale(24, dpi);
            st.hwnd_src_focus_act = make_chk(ID_SRC_FOCUS_ACT, px, sy, pw, tr(is_zh, "Focus search box on window activate", "激活窗口时自动聚焦搜索框"), &mut ctrls);
            sy += scale(24, dpi);
            st.hwnd_src_whole_wc = make_chk(ID_SRC_WHOLE_WC, px, sy, pw, tr(is_zh, "Match whole filename when using wildcards (* / ?)", "使用通配符 (* / ?) 时匹配完整文件名"), &mut ctrls);
            sy += scale(24, dpi);
            st.hwnd_src_lit_ops = make_chk(ID_SRC_LIT_OPS, px, sy, pw, tr(is_zh, "Allow literal AND / OR / NOT operators", "支持英文关键字 AND / OR / NOT 逻辑运算符"), &mut ctrls);
            sy += scale(24, dpi);
            st.hwnd_src_slashes = make_chk(ID_SRC_SLASHES, px, sy, pw, tr(is_zh, "Replace forward slashes (/) with backslashes (\\)", "自动将正斜杠 (/) 视作路径反斜杠 (\\)"), &mut ctrls);
            sy += scale(24, dpi);
            st.hwnd_src_date_kw = make_chk(
                ID_SRC_DATE_KW,
                px,
                sy,
                pw,
                tr(
                    is_zh,
                    "Enable natural date/time keyword filtering (today, yesterday, 10/25, ...)",
                    "启用自然语言日期关键词筛选（today / 昨天 / 上周 / 10/25 / 10月25 等）",
                ),
                &mut ctrls,
            );
            sy += scale(28, dpi);

            make_lbl(px, sy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Operator precedence:", "逻辑运算符优先级："), &mut ctrls);
            st.hwnd_src_op_prec = make_combo(
                ID_SRC_OP_PREC,
                ctrl_x,
                sy,
                combo_w,
                &[
                    tr(is_zh, "AND > OR (Default)", "AND > OR（默认）"),
                    tr(is_zh, "OR > AND", "OR > AND"),
                ],
                &mut ctrls,
            );
        }
        4 => {
            let mut ry = top_y;
            make_lbl(px, ry + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Enter Select Scroll:", "回车定位滚动位置："), &mut ctrls);
            st.hwnd_scroll = make_combo(
                ID_RES_SCROLL,
                ctrl_x,
                ry,
                combo_w,
                &[
                    tr(is_zh, "Top", "滚动到上方"),
                    tr(is_zh, "Center (Default)", "滚动到中部（默认）"),
                    tr(is_zh, "Bottom", "滚动到下方"),
                ],
                &mut ctrls,
            );
            ry += row_h;

            make_lbl(px, ry + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Future Modified Time:", "未来修改时间排序："), &mut ctrls);
            st.hwnd_future_mtime = make_combo(
                ID_RES_FUTURE_MTIME,
                ctrl_x,
                ry,
                combo_w,
                &[
                    tr(is_zh, "Push to End (Default)", "排到末尾（默认）"),
                    tr(is_zh, "Auto Exclude", "自动排除未来时间"),
                    tr(is_zh, "Sort Normally", "按时间戳正常排序"),
                ],
                &mut ctrls,
            );
            ry += row_h + scale(4, dpi);

            st.hwnd_close_exec = make_chk(ID_RES_CLOSE_EXEC, px, ry, pw, tr(is_zh, "Hide window after opening an item", "打开文件或目录后自动隐藏窗口"), &mut ctrls);
            ry += scale(23, dpi);
            st.hwnd_enter_top = make_chk(ID_RES_ENTER_TOP, px, ry, pw, tr(is_zh, "Enter jumps to highest Run Count match when unselected", "未选中结果时按回车定位并高亮运行次数最高项"), &mut ctrls);
            ry += scale(23, dpi);
            st.hwnd_quote_path = make_chk(ID_RES_QUOTE_PATH, px, ry, pw, tr(is_zh, "Wrap copied paths in double quotes", "复制路径时自动包裹双引号"), &mut ctrls);
            ry += scale(23, dpi);
            st.hwnd_folders_first = make_chk(ID_RES_FOLDERS_FIRST, px, ry, pw, tr(is_zh, "Always sort folders before files", "始终将文件夹排在文件前面"), &mut ctrls);
            ry += scale(23, dpi);
            st.hwnd_res_hide_empty = make_chk(ID_RES_HIDE_EMPTY, px, ry, pw, tr(is_zh, "Hide results when search is empty", "搜索框为空时隐藏结果列表"), &mut ctrls);
            ry += scale(23, dpi);
            st.hwnd_res_clear_sel = make_chk(ID_RES_CLEAR_SEL, px, ry, pw, tr(is_zh, "Clear selection on search", "重新搜索时清空选中项"), &mut ctrls);
            ry += scale(23, dpi);
            st.hwnd_res_dbl_path = make_chk(ID_RES_DBL_PATH, px, ry, pw, tr(is_zh, "Open path with double-click in Path column", "双击“路径”列时直接打开所在目录"), &mut ctrls);
            ry += scale(23, dpi);
            st.hwnd_res_ren_skip_ext = make_chk(ID_RES_REN_SKIP_EXT, px, ry, pw, tr(is_zh, "Select filename without extension on rename (F2)", "重命名 (F2) 时默认仅选中文件名（不含扩展名）"), &mut ctrls);
            ry += scale(23, dpi);
            st.hwnd_res_date_desc = make_chk(ID_RES_DATE_DESC, px, ry, pw, tr(is_zh, "Sort Date Modified descending first", "点击“修改日期”列时优先按降序排列"), &mut ctrls);
            ry += scale(23, dpi);
            st.hwnd_res_size_desc = make_chk(ID_RES_SIZE_DESC, px, ry, pw, tr(is_zh, "Sort Size descending first", "点击“大小”列时优先按降序排列"), &mut ctrls);
            ry += scale(23, dpi);
            st.hwnd_res_full_row = make_chk(ID_RES_FULL_ROW, px, ry, pw, tr(is_zh, "Full row select", "整行选中结果列表"), &mut ctrls);
            ry += scale(23, dpi);
            st.hwnd_res_alt_row = make_chk(ID_RES_ALT_ROW, px, ry, pw, tr(is_zh, "Alternate row color", "隔行斑马纹底色"), &mut ctrls);
            ry += scale(23, dpi);
            st.hwnd_res_single_click = make_chk(ID_RES_SINGLE_CLICK, px, ry, pw, tr(is_zh, "Single-click to open items", "单击打开结果列表项"), &mut ctrls);
        }
        5 => {
            let mut ay = top_y;
            st.hwnd_app_sort_run_count = make_chk(
                ID_APP_SORT_RUN_COUNT,
                px,
                ay,
                pw,
                tr(
                    is_zh,
                    "Sort APP results by Run Count first (most used on top)",
                    "APP 模式默认按运行次数 (Run Count) 优先排序（常用置顶）",
                ),
                &mut ctrls,
            );
            ay += scale(28, dpi);

            make_lbl(
                px,
                ay + scale(3, dpi),
                lbl_w,
                scale(20, dpi),
                tr(is_zh, "Portable app extensions:", "便携程序扩展名："),
                &mut ctrls,
            );
            st.hwnd_app_portable_exts = make_edit(
                ID_APP_PORTABLE_EXTS,
                ctrl_x,
                ay,
                ctrl_w,
                scale(23, dpi),
                0,
                &mut ctrls,
            );
            ay += scale(25, dpi);
            make_lbl(
                ctrl_x,
                ay,
                ctrl_w,
                scale(36, dpi),
                tr(
                    is_zh,
                    "(semicolon-separated, e.g. exe;bat;cmd;ps1;msi — empty = installed only)",
                    "（分号分隔，如 exe;bat;cmd;ps1;msi；留空则仅搜已安装应用）",
                ),
                &mut ctrls,
            );
            ay += scale(40, dpi);

            make_lbl(
                px,
                ay + scale(3, dpi),
                lbl_w,
                scale(20, dpi),
                tr(is_zh, "Extra APP exclude rules:", "额外 APP 排除规则："),
                &mut ctrls,
            );
            st.hwnd_app_excl_patterns = make_edit(
                ID_APP_EXCL_PATTERNS,
                ctrl_x,
                ay,
                ctrl_w,
                scale(23, dpi),
                0,
                &mut ctrls,
            );
            ay += scale(25, dpi);
            make_lbl(
                ctrl_x,
                ay,
                ctrl_w,
                scale(36, dpi),
                tr(
                    is_zh,
                    "(semicolon-separated filename or path wildcards, e.g. *setup*;*\\backup\\*)",
                    "（分号分隔文件名或路径通配符，如 *setup*;*\\backup\\*）",
                ),
                &mut ctrls,
            );
            ay += scale(40, dpi);

            make_lbl(
                px,
                ay + scale(3, dpi),
                lbl_w,
                scale(20, dpi),
                tr(is_zh, "Index supplement max results:", "索引补充最大结果数："),
                &mut ctrls,
            );
            let lim_w = scale(80, dpi);
            st.hwnd_app_supp_limit = make_edit(
                ID_APP_SUPP_LIMIT,
                ctrl_x,
                ay,
                lim_w,
                scale(23, dpi),
                ES_NUMBER as u32,
                &mut ctrls,
            );
            make_lbl(
                ctrl_x + lim_w + scale(8, dpi),
                ay + scale(3, dpi),
                (ctrl_w - lim_w - scale(8, dpi)).max(scale(140, dpi)),
                scale(20, dpi),
                tr(is_zh, "(32–2000, default 512)", "（32–2000，默认 512）"),
                &mut ctrls,
            );
            ay += row_h + scale(6, dpi);

            st.hwnd_app_inc_run_hist = make_chk(
                ID_APP_INC_RUN_HIST,
                px,
                ay,
                pw,
                tr(
                    is_zh,
                    "Include matching existing apps from Run History",
                    "自动并入运行历史中仍存在的匹配程序",
                ),
                &mut ctrls,
            );
            ay += scale(25, dpi);
            st.hwnd_app_excl_kbuild = make_chk(
                ID_APP_EXCL_KBUILD,
                px,
                ay,
                pw,
                tr(
                    is_zh,
                    "Exclude Linux / U-Boot Kbuild .cmd files (*.o.cmd, .*.cmd)",
                    "自动屏蔽 Linux / U-Boot 编译依赖 .cmd 文件 (*.o.cmd, .*.cmd)",
                ),
                &mut ctrls,
            );
            ay += scale(25, dpi);
            st.hwnd_app_show_script_ext = make_chk(
                ID_APP_SHOW_SCRIPT_EXT,
                px,
                ay,
                pw,
                tr(
                    is_zh,
                    "Show file extension in Name column for non-.exe scripts (.bat / .cmd / ...)",
                    "非 .exe 脚本在名称列保留扩展名（如 .bat / .cmd）",
                ),
                &mut ctrls,
            );
            ay += scale(25, dpi);
            st.hwnd_app_preserve_ver = make_chk(
                ID_APP_PRESERVE_VER,
                px,
                ay,
                pw,
                tr(
                    is_zh,
                    "Keep versioned filename over shorter PE/MUI name (e.g. demo_v2.1.4)",
                    "保留带版本号的文件名，不被简短 PE/MUI 名称覆盖",
                ),
                &mut ctrls,
            );
            ay += scale(34, dpi);

            make_btn(
                ID_APP_BTN_ALIASES,
                px,
                ay,
                scale(240, dpi),
                scale(28, dpi),
                tr(
                    is_zh,
                    "Edit App Aliases (app_aliases.ini)...",
                    "编辑应用别名规则 (app_aliases.ini)...",
                ),
                false,
                &mut ctrls,
            );
        }
        6 => {
            let mut fcy = top_y;
            make_lbl(px, fcy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Font family:", "界面字体："), &mut ctrls);
            st.hwnd_fc_font_family = make_combo(
                ID_FC_FONT_FAMILY,
                ctrl_x,
                fcy,
                combo_w,
                &[
                    tr(is_zh, "Segoe UI (Default)", "Segoe UI（默认）"),
                    "Microsoft YaHei UI",
                    "Consolas",
                    "Cascadia Mono",
                    "Cascadia Code",
                    "Sarasa Mono SC",
                    "Arial",
                    "Tahoma",
                    "SimSun",
                ],
                &mut ctrls,
            );
            fcy += row_h;

            make_lbl(px, fcy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Font size:", "字体大小："), &mut ctrls);
            st.hwnd_font_size = make_combo(
                ID_UI_FONT_SIZE,
                ctrl_x,
                fcy,
                combo_w,
                &[
                    "9 px",
                    tr(is_zh, "10 px (Extra Compact)", "10 px（超紧凑）"),
                    tr(is_zh, "11 px (Compact / Everything)", "11 px（紧凑 / Everything 默认）"),
                    tr(is_zh, "12 px (Standard)", "12 px（标准）"),
                    tr(is_zh, "13 px (Medium)", "13 px（适中）"),
                    tr(is_zh, "14 px (Large)", "14 px（大号）"),
                    "15 px",
                    "16 px",
                ],
                &mut ctrls,
            );
            fcy += row_h + scale(6, dpi);

            make_lbl(px, fcy, pw, scale(20, dpi), tr(is_zh, "Item colors:", "界面配色项："), &mut ctrls);
            fcy += scale(22, dpi);
            let fc_side_w = scale(150, dpi);
            let fc_lb_w = (pw - fc_side_w - scale(10, dpi)).max(scale(220, dpi));
            let fc_lb_h = scale(172, dpi);
            st.hwnd_fc_color_list = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("LISTBOX").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY as u32) | (LBS_NOINTEGRALHEIGHT as u32),
                px,
                fcy,
                fc_lb_w,
                fc_lb_h,
                hwnd,
                ID_FC_COLOR_LIST as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_fc_color_list, WM_SETFONT, font as WPARAM, 0);
            apply_control_theme(st.hwnd_fc_color_list, dark);
            for item in [
                tr(is_zh, "List Background", "结果列表背景"),
                tr(is_zh, "List Text", "结果列表文字"),
                tr(is_zh, "Selection Background", "选中行背景"),
                tr(is_zh, "Selection Text", "选中行文字"),
                tr(is_zh, "Highlight Background", "匹配高亮背景"),
                tr(is_zh, "Highlight Text", "匹配高亮文字"),
                tr(is_zh, "Search Box Background", "搜索框背景"),
                tr(is_zh, "Search Box Text", "搜索框文字"),
            ] {
                SendMessageW(st.hwnd_fc_color_list, LB_ADDSTRING, 0, wide(item).as_ptr() as LPARAM);
            }
            ctrls.push(st.hwnd_fc_color_list);

            let fc_rx = px + fc_lb_w + scale(10, dpi);
            st.hwnd_fc_swatch = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_BORDER_STYLE,
                fc_rx,
                fcy,
                fc_side_w,
                scale(42, dpi),
                hwnd,
                ID_FC_SWATCH as _,
                hinst,
                null(),
            );
            ctrls.push(st.hwnd_fc_swatch);
            st.hwnd_fc_hex = make_lbl(
                fc_rx,
                fcy + scale(48, dpi),
                fc_side_w,
                scale(20, dpi),
                "",
                &mut ctrls,
            );
            make_btn(ID_FC_CHOOSE, fc_rx, fcy + scale(74, dpi), fc_side_w, scale(26, dpi), tr(is_zh, "Choose Color...", "选择颜色..."), false, &mut ctrls);
            make_btn(ID_FC_RESET_ITEM, fc_rx, fcy + scale(106, dpi), fc_side_w, scale(26, dpi), tr(is_zh, "Reset Item", "恢复此项默认"), false, &mut ctrls);
            make_btn(ID_FC_RESET_ALL, fc_rx, fcy + scale(138, dpi), fc_side_w, scale(26, dpi), tr(is_zh, "Reset All Colors", "全部恢复默认"), false, &mut ctrls);
        }
        7 => {
            let mut py = top_y;
            let prv_lbl_w = scale(216, dpi);
            let prv_x = px + prv_lbl_w + scale(6, dpi);
            st.hwnd_prv_show = make_chk(ID_PRV_SHOW, px, py, pw, tr(is_zh, "Show Preview Panel (Alt+Shift+Q)", "显示预览面板 (Alt+Shift+Q)"), &mut ctrls);
            py += scale(28, dpi);

            make_lbl(px, py + scale(3, dpi), prv_lbl_w, scale(20, dpi), tr(is_zh, "Preview Panel Dock:", "预览面板停靠位置："), &mut ctrls);
            st.hwnd_prv_dock = make_combo(
                ID_PRV_DOCK,
                prv_x,
                py,
                scale(180, dpi),
                &[
                    tr(is_zh, "Left (Default)", "左侧（默认）"),
                    tr(is_zh, "Bottom", "底部"),
                    tr(is_zh, "Right", "右侧"),
                ],
                &mut ctrls,
            );
            py += scale(28, dpi);

            st.hwnd_prv_shell = make_chk(ID_PRV_SHELL, px, py, pw, tr(is_zh, "Use Windows Preview Handler for PDF / Office / SVG (out-of-process)", "使用 Windows 预览扩展渲染 PDF / Office / SVG"), &mut ctrls);
            py += scale(26, dpi);
            st.hwnd_prv_fit = make_chk(ID_PRV_FIT_PATH, px, py, pw, tr(is_zh, "Auto-fit Path column to fill window width", "路径列自动撑满窗口宽度（消除右侧留白）"), &mut ctrls);
            py += scale(26, dpi);
            st.hwnd_prv_wrap = make_chk(ID_PRV_WRAP, px, py, pw, tr(is_zh, "Auto word-wrap long text / code lines", "长代码 / 文本行自动换行"), &mut ctrls);
            py += scale(26, dpi);
            st.hwnd_prv_hover = make_chk(ID_PRV_HOVER, px, py, pw, tr(is_zh, "Show full-line tooltip on hover when truncated", "文本截断时悬停显示完整行气泡提示"), &mut ctrls);
            py += scale(30, dpi);

            make_lbl(px, py + scale(3, dpi), prv_lbl_w, scale(20, dpi), tr(is_zh, "Preview Panel width (px):", "侧栏预览宽度 (px)："), &mut ctrls);
            st.hwnd_prv_width = make_edit(ID_PRV_WIDTH, prv_x, py, scale(90, dpi), scale(23, dpi), ES_NUMBER as u32, &mut ctrls);
            py += scale(28, dpi);

            make_lbl(px, py + scale(3, dpi), prv_lbl_w, scale(20, dpi), tr(is_zh, "Preview Panel bottom height (px):", "底部停靠预览高度 (px)："), &mut ctrls);
            st.hwnd_prv_height = make_edit(ID_PRV_HEIGHT, prv_x, py, scale(90, dpi), scale(23, dpi), ES_NUMBER as u32, &mut ctrls);
            py += scale(28, dpi);

            make_lbl(px, py + scale(3, dpi), prv_lbl_w, scale(20, dpi), tr(is_zh, "Max Code / Text preview (KiB):", "文本/代码预览上限 (KiB)："), &mut ctrls);
            st.hwnd_prv_maxkb = make_edit(ID_PRV_MAXKB, prv_x, py, scale(90, dpi), scale(23, dpi), ES_NUMBER as u32, &mut ctrls);
            py += scale(34, dpi);

            make_lbl(
                px,
                py,
                pw,
                scale(56, dpi),
                tr(
                    is_zh,
                    "Memory policy: Code, text, images, and folders use Lighthing's fast built-in renderer (~1-2 MiB peak). Windows Shell handlers unload immediately on switch, hide, or close.",
                    "内存策略：文本、代码、图片与目录均使用内置轻量渲染器（峰值约 1-2 MiB）；系统 Shell 预览扩展在切换文件、隐藏面板或关闭时立即卸载释放。",
                ),
                &mut ctrls,
            );
        }
        8 => {
            let mut cy = top_y;
            make_lbl(px, cy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Context Menu Mode:", "列表右键响应模式："), &mut ctrls);
            st.hwnd_ctx_mode = make_combo(
                ID_CTX_MODE,
                ctrl_x,
                cy,
                combo_w,
                &[
                    tr(is_zh, "Full Explorer Menu (Recommended)", "完整资源管理器菜单（推荐）"),
                    tr(is_zh, "Fast Menu (<2 ms, Shift=Full)", "极速菜单（<2ms，Shift+右键开完整）"),
                ],
                &mut ctrls,
            );
            cy += row_h + scale(4, dpi);

            st.hwnd_ctx_warmup = make_chk(
                ID_CTX_WARMUP,
                px,
                cy,
                pw,
                tr(is_zh, "Background shell menu warmup on startup (zero wait on first right-click)", "启动后后台静默预热 Shell 右键扩展（首次右键不卡顿）"),
                &mut ctrls,
            );
            cy += scale(30, dpi);

            make_lbl(px, cy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Terminal Command:", "打开终端命令行模板："), &mut ctrls);
            st.hwnd_ctx_terminal = make_edit(ID_CTX_TERMINAL, ctrl_x, cy, ctrl_w, scale(23, dpi), 0, &mut ctrls);
            cy += scale(28, dpi);
            make_lbl(
                ctrl_x,
                cy,
                ctrl_w,
                scale(36, dpi),
                tr(is_zh, "Placeholder: {dir} resolves to item folder, e.g. wt -d \"{dir}\"", "占位符：{dir} 会替换为目标所在目录，例如 wt -d \"{dir}\""),
                &mut ctrls,
            );
            cy += scale(42, dpi);

            make_lbl(px, cy, pw, scale(20, dpi), tr(is_zh, "Context menu items:", "自定义右键菜单项显示控制："), &mut ctrls);
            cy += scale(22, dpi);
            let ctx_lb_h = scale(148, dpi);
            st.hwnd_ctx_item_list = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("LISTBOX").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY as u32) | (LBS_NOINTEGRALHEIGHT as u32),
                px,
                cy,
                pw,
                ctx_lb_h,
                hwnd,
                ID_CTX_ITEM_LIST as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_ctx_item_list, WM_SETFONT, font as WPARAM, 0);
            apply_control_theme(st.hwnd_ctx_item_list, dark);
            for item in [
                tr(is_zh, "Open Path", "打开所在目录"),
                tr(is_zh, "Open in Terminal", "在终端中打开"),
                tr(is_zh, "Copy Name", "复制文件名"),
                tr(is_zh, "Copy Full Path", "复制完整路径"),
                tr(is_zh, "Copy WSL Path", "复制 WSL 路径"),
                tr(is_zh, "Set Run Count...", "设置运行次数..."),
                tr(is_zh, "Delete via WSL", "通过 WSL 删除"),
            ] {
                SendMessageW(st.hwnd_ctx_item_list, LB_ADDSTRING, 0, wide(item).as_ptr() as LPARAM);
            }
            ctrls.push(st.hwnd_ctx_item_list);
            cy += ctx_lb_h + scale(10, dpi);

            make_lbl(px, cy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Item visibility:", "选中项显示方式："), &mut ctrls);
            st.hwnd_ctx_item_vis = make_combo(
                ID_CTX_ITEM_VIS,
                ctrl_x,
                cy,
                combo_w,
                &[
                    tr(is_zh, "Show this item", "显示此项"),
                    tr(is_zh, "Show only when holding Shift", "仅按住 Shift 时显示"),
                    tr(is_zh, "Do not show this item", "隐藏此项"),
                ],
                &mut ctrls,
            );
        }
        9 => {
            let mut ky = top_y;
            let hk_lbl_w = scale(152, dpi);
            let clr_w = scale(58, dpi);
            let hk_edit_x = px + hk_lbl_w + scale(6, dpi);
            let hk_edit_w = (pw - hk_lbl_w - clr_w - scale(14, dpi)).max(scale(150, dpi));
            let hk_clr_x = hk_edit_x + hk_edit_w + scale(6, dpi);
            let attach_hk_subclass = |h_ed: HWND| {
                register_hotkey_capture_edit(h_ed);
                let _ = SetWindowSubclass(
                    h_ed,
                    Some(opt_hk_edit_proc),
                    SUBCLASS_OPT_HK_EDIT,
                    hwnd as usize,
                );
            };

            make_lbl(px, ky + scale(3, dpi), hk_lbl_w, scale(20, dpi), tr(is_zh, "Toggle window Hotkey:", "呼出/隐藏全局热键："), &mut ctrls);
            st.hwnd_hk_toggle = make_edit(ID_KB_TOGGLE_EDIT, hk_edit_x, ky, hk_edit_w, scale(23, dpi), (ES_READONLY | ES_CENTER) as u32, &mut ctrls);
            attach_hk_subclass(st.hwnd_hk_toggle);
            make_btn(ID_KB_TOGGLE_CLR, hk_clr_x, ky, clr_w, scale(23, dpi), tr(is_zh, "Clear", "清除"), false, &mut ctrls);
            ky += scale(28, dpi);

            make_lbl(px, ky + scale(3, dpi), hk_lbl_w, scale(20, dpi), tr(is_zh, "Show window Hotkey:", "显示主窗口热键："), &mut ctrls);
            st.hwnd_hk_show = make_edit(ID_KB_SHOW_EDIT, hk_edit_x, ky, hk_edit_w, scale(23, dpi), (ES_READONLY | ES_CENTER) as u32, &mut ctrls);
            attach_hk_subclass(st.hwnd_hk_show);
            make_btn(ID_KB_SHOW_CLR, hk_clr_x, ky, clr_w, scale(23, dpi), tr(is_zh, "Clear", "清除"), false, &mut ctrls);
            ky += scale(28, dpi);

            make_lbl(px, ky + scale(3, dpi), hk_lbl_w, scale(20, dpi), tr(is_zh, "New window Hotkey:", "新建窗口热键："), &mut ctrls);
            st.hwnd_hk_new = make_edit(ID_KB_NEW_EDIT, hk_edit_x, ky, hk_edit_w, scale(23, dpi), (ES_READONLY | ES_CENTER) as u32, &mut ctrls);
            attach_hk_subclass(st.hwnd_hk_new);
            make_btn(ID_KB_NEW_CLR, hk_clr_x, ky, clr_w, scale(23, dpi), tr(is_zh, "Clear", "清除"), false, &mut ctrls);
            ky += scale(28, dpi);

            make_lbl(px, ky + scale(3, dpi), hk_lbl_w, scale(20, dpi), tr(is_zh, "Toggle APP launcher:", "呼出/隐藏应用启动热键："), &mut ctrls);
            st.hwnd_hk_app = make_edit(ID_KB_APP_EDIT, hk_edit_x, ky, hk_edit_w, scale(23, dpi), (ES_READONLY | ES_CENTER) as u32, &mut ctrls);
            attach_hk_subclass(st.hwnd_hk_app);
            make_btn(ID_KB_APP_CLR, hk_clr_x, ky, clr_w, scale(23, dpi), tr(is_zh, "Clear", "清除"), false, &mut ctrls);
            ky += scale(28, dpi);

            let mw = scale(58, dpi);
            st.hwnd_mod_ctrl = make_chk(ID_KB_MOD_CTRL, hk_edit_x, ky, mw, "Ctrl", &mut ctrls);
            st.hwnd_mod_alt = make_chk(ID_KB_MOD_ALT, hk_edit_x + mw, ky, mw - scale(6, dpi), "Alt", &mut ctrls);
            st.hwnd_mod_shift = make_chk(ID_KB_MOD_SHIFT, hk_edit_x + mw * 2 - scale(6, dpi), ky, mw, "Shift", &mut ctrls);
            st.hwnd_mod_win = make_chk(ID_KB_MOD_WIN, hk_edit_x + mw * 3 - scale(6, dpi), ky, mw - scale(4, dpi), "Win", &mut ctrls);
            make_btn(ID_KB_WIN_GRAVE, hk_edit_x + mw * 4 - scale(8, dpi), ky, scale(70, dpi), scale(22, dpi), "Win+`", false, &mut ctrls);
            ky += scale(28, dpi);

            make_lbl(px, ky + scale(3, dpi), hk_lbl_w, scale(20, dpi), tr(is_zh, "Show commands containing:", "过滤命令："), &mut ctrls);
            st.hwnd_kb_filter = make_edit(ID_KB_FILTER, hk_edit_x, ky, pw - hk_lbl_w - scale(6, dpi), scale(22, dpi), 0, &mut ctrls);
            ky += scale(28, dpi);

            let cmd_row_y = pad + body_h - scale(26, dpi);
            let lv_h = (cmd_row_y - ky - scale(8, dpi)).max(scale(120, dpi));
            st.hwnd_kb_list = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                WC_LISTVIEWW,
                wide("").as_ptr(),
                WS_CHILD | WS_TABSTOP | LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS,
                px,
                ky,
                pw,
                lv_h,
                hwnd,
                ID_KB_LIST as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_kb_list, WM_SETFONT, font as WPARAM, 0);
            SendMessageW(
                st.hwnd_kb_list,
                LVM_SETEXTENDEDLISTVIEWSTYLE,
                0,
                (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as LPARAM,
            );
            apply_listview_theme(st.hwnd_kb_list, dark, &pal);
            let mut c0: LVCOLUMNW = std::mem::zeroed();
            let mut t0 = wide(tr(is_zh, "Command", "命令"));
            c0.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_FMT;
            c0.fmt = LVCFMT_LEFT;
            c0.cx = (pw - scale(165, dpi)).max(scale(200, dpi));
            c0.pszText = t0.as_mut_ptr();
            SendMessageW(st.hwnd_kb_list, LVM_INSERTCOLUMNW, 0, &c0 as *const _ as LPARAM);

            let mut c1: LVCOLUMNW = std::mem::zeroed();
            let mut t1 = wide(tr(is_zh, "Shortcut", "快捷键"));
            c1.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_FMT;
            c1.fmt = LVCFMT_LEFT;
            c1.cx = scale(140, dpi);
            c1.pszText = t1.as_mut_ptr();
            SendMessageW(st.hwnd_kb_list, LVM_INSERTCOLUMNW, 1, &c1 as *const _ as LPARAM);
            ctrls.push(st.hwnd_kb_list);

            make_lbl(px, cmd_row_y + scale(3, dpi), scale(110, dpi), scale(20, dpi), tr(is_zh, "Shortcut key:", "绑定快捷键："), &mut ctrls);
            let cmd_ed_x = px + scale(114, dpi);
            let def_w = scale(64, dpi);
            let add_w = scale(64, dpi);
            let clr_cmd_w = scale(54, dpi);
            let cmd_ed_w = (pw - scale(114, dpi) - add_w - clr_cmd_w - def_w - scale(18, dpi)).max(scale(120, dpi));
            st.hwnd_kb_cmd_edit = make_edit(ID_KB_CMD_EDIT, cmd_ed_x, cmd_row_y, cmd_ed_w, scale(23, dpi), (ES_READONLY | ES_CENTER) as u32, &mut ctrls);
            attach_hk_subclass(st.hwnd_kb_cmd_edit);
            let ax1 = cmd_ed_x + cmd_ed_w + scale(6, dpi);
            make_btn(ID_KB_CMD_ADD, ax1, cmd_row_y, add_w, scale(23, dpi), tr(is_zh, "+ Add", "+ 追加"), false, &mut ctrls);
            make_btn(ID_KB_CMD_CLR, ax1 + add_w + scale(6, dpi), cmd_row_y, clr_cmd_w, scale(23, dpi), tr(is_zh, "Clear", "清除"), false, &mut ctrls);
            make_btn(ID_KB_CMD_DEF, ax1 + add_w + clr_cmd_w + scale(12, dpi), cmd_row_y, def_w, scale(23, dpi), tr(is_zh, "Default", "默认"), false, &mut ctrls);
        }
        10 => {
            let mut hy = top_y;
            st.hwnd_hist_enable_run = make_chk(
                ID_HIST_ENABLE_RUN,
                px,
                hy,
                pw,
                tr(is_zh, "Enable Run History & Run Count tracking", "启用运行历史记录与打开次数 (Run Count) 统计"),
                &mut ctrls,
            );
            hy += scale(26, dpi);
            st.hwnd_hist_enable_search = make_chk(
                ID_HIST_ENABLE_SEARCH,
                px,
                hy,
                pw,
                tr(is_zh, "Enable Search History", "启用搜索历史下拉记录"),
                &mut ctrls,
            );
            hy += scale(28, dpi);
            make_lbl(px, hy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Max search history items:", "最大搜索历史条数："), &mut ctrls);
            st.hwnd_hist_max_search = make_edit(ID_HIST_MAX_SEARCH, ctrl_x, hy, scale(80, dpi), scale(23, dpi), ES_NUMBER as u32, &mut ctrls);
            hy += scale(36, dpi);
            make_btn(
                ID_HIST_BTN_OPEN_RUN,
                px,
                hy,
                scale(190, dpi),
                scale(28, dpi),
                tr(is_zh, "Open Run History Manager...", "打开运行历史与热度管理..."),
                false,
                &mut ctrls,
            );
            make_btn(
                ID_HIST_BTN_CLEAR_SEARCH,
                px + scale(202, dpi),
                hy,
                scale(190, dpi),
                scale(28, dpi),
                tr(is_zh, "Clear Search History", "清空搜索历史下拉记录"),
                false,
                &mut ctrls,
            );
            hy += scale(38, dpi);
            make_lbl(
                px,
                hy,
                pw,
                scale(44, dpi),
                tr(
                    is_zh,
                    "Search History stores recent queries in search_history.txt (up to configured limit). Run History supports importing Everything Run History.csv via the manager.",
                    "搜索历史会将近期查询保存在 search_history.txt（最多保留设定条数）。运行历史管理器支持直接导入 Everything Run History.csv。",
                ),
                &mut ctrls,
            );
        }
        11 => {
            let mut iy = top_y;
            make_lbl(px, iy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Storage Mode:", "存储模式："), &mut ctrls);
            st.hwnd_idx_mode = make_combo(
                ID_IDX_MODE,
                ctrl_x,
                iy,
                combo_w,
                &[
                    tr(is_zh, "Hybrid (Low RAM, Disk-Backed)", "Hybrid 混合模式（低内存，磁盘映射）"),
                    tr(is_zh, "In-RAM (Full Memory Cache)", "In-RAM 全内存模式（全量常驻）"),
                ],
                &mut ctrls,
            );
            iy += row_h + scale(4, dpi);

            st.hwnd_idx_live = make_chk(ID_IDX_LIVE, px, iy, pw, tr(is_zh, "Enable live NTFS / USN auto-refresh", "启用实时 NTFS / USN 自动同步"), &mut ctrls);
            iy += scale(28, dpi);

            make_lbl(px, iy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Watched drives:", "监听驱动器："), &mut ctrls);
            st.hwnd_idx_drives = make_edit(ID_IDX_DRIVES, ctrl_x, iy, ctrl_w, scale(23, dpi), 0, &mut ctrls);
            iy += scale(24, dpi);
            make_lbl(
                ctrl_x,
                iy,
                ctrl_w,
                scale(20, dpi),
                tr(is_zh, "auto = all fixed local NTFS drives, or e.g. C,D,E", "auto = 全部固定本地 NTFS 分区，也可填如 C,D,E"),
                &mut ctrls,
            );
            iy += scale(26, dpi);

            let db_br_w = scale(84, dpi);
            let db_ed_w = (ctrl_w - db_br_w - scale(6, dpi)).max(scale(140, dpi));
            make_lbl(px, iy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Database location:", "索引数据库路径："), &mut ctrls);
            st.hwnd_idx_db_loc = make_edit(ID_IDX_DB_LOC, ctrl_x, iy, db_ed_w, scale(23, dpi), 0, &mut ctrls);
            make_btn(ID_IDX_DB_BROWSE, ctrl_x + db_ed_w + scale(6, dpi), iy, db_br_w, scale(23, dpi), tr(is_zh, "Browse...", "浏览..."), false, &mut ctrls);
            iy += scale(24, dpi);
            make_lbl(
                ctrl_x,
                iy,
                ctrl_w,
                scale(20, dpi),
                tr(is_zh, "(empty = default %LOCALAPPDATA%\\Lighthing\\index.lthg)", "（留空则使用默认 %LOCALAPPDATA%\\Lighthing\\index.lthg）"),
                &mut ctrls,
            );
            iy += scale(28, dpi);

            make_btn(
                ID_IDX_BTN_REBUILD_NTFS,
                px,
                iy,
                scale(230, dpi),
                scale(28, dpi),
                tr(is_zh, "Force Rebuild (Fast NTFS MFT)...", "强制重建索引（NTFS MFT 极速）..."),
                false,
                &mut ctrls,
            );
            iy += scale(34, dpi);
            make_btn(
                ID_IDX_BTN_REBUILD_SCAN,
                px,
                iy,
                scale(230, dpi),
                scale(28, dpi),
                tr(is_zh, "Force Rebuild (Full Scan + Sizes)...", "强制重建索引（全盘扫描含文件大小）..."),
                false,
                &mut ctrls,
            );
            iy += scale(34, dpi);
            make_btn(
                ID_IDX_BTN_COMPACT,
                px,
                iy,
                scale(230, dpi),
                scale(28, dpi),
                tr(is_zh, "Compact Live Changes Now", "立即合并增量变更到主索引"),
                false,
                &mut ctrls,
            );
        }
        12 => {
            if !st.ntfs_volumes_loaded {
                st.ntfs_volumes = list_local_volumes()
                    .into_iter()
                    .filter(|v| v.is_ntfs)
                    .map(|v| (v.drive, v.label, v.is_fixed, v.is_fixed))
                    .collect();
                st.ntfs_volumes_loaded = true;
            }
            let mut ny = top_y;
            st.hwnd_ntfs_auto = make_chk(
                ID_NTFS_AUTO,
                px,
                ny,
                pw,
                tr(is_zh, "Automatically include new fixed NTFS volumes", "自动包含所有本地固定 NTFS 卷"),
                &mut ctrls,
            );
            ny += scale(28, dpi);
            make_lbl(px, ny, pw, scale(20, dpi), tr(is_zh, "Local NTFS volumes:", "本地 NTFS 卷列表："), &mut ctrls);
            ny += scale(22, dpi);
            let ntfs_lb_h = scale(170, dpi);
            st.hwnd_ntfs_list = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("LISTBOX").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY as u32) | (LBS_NOINTEGRALHEIGHT as u32),
                px,
                ny,
                pw,
                ntfs_lb_h,
                hwnd,
                ID_NTFS_LIST as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_ntfs_list, WM_SETFONT, font as WPARAM, 0);
            apply_control_theme(st.hwnd_ntfs_list, dark);
            ctrls.push(st.hwnd_ntfs_list);
            ny += ntfs_lb_h + scale(10, dpi);

            st.hwnd_ntfs_include = make_chk(
                ID_NTFS_INCLUDE,
                px,
                ny,
                pw,
                tr(is_zh, "Include selected volume in database", "将选中的卷纳入索引范围"),
                &mut ctrls,
            );
            ny += scale(26, dpi);
            st.hwnd_ntfs_monitor = make_chk(
                ID_NTFS_MONITOR,
                px,
                ny,
                pw,
                tr(is_zh, "Monitor filesystem changes (USN / Watcher)", "实时监听文件系统变更 (USN / Watcher)"),
                &mut ctrls,
            );
            ny += scale(30, dpi);
            let admin_ok = is_ntfs_admin_available();
            make_lbl(
                px,
                ny,
                pw,
                scale(36, dpi),
                match (admin_ok, is_zh) {
                    (true, true) => "MFT 权限状态：已具备管理员直接读取 NTFS MFT 权限。",
                    (true, false) => "MFT access: Administrator privileges active for direct NTFS MFT reads.",
                    (false, true) => "MFT 权限状态：当前为标准用户，执行 NTFS 重建时将请求 UAC 提权。",
                    (false, false) => "MFT access: Running as standard user (NTFS MFT rebuild prompts for UAC elevation).",
                },
                &mut ctrls,
            );
        }
        13 => {
            let mut fy = top_y;
            make_lbl(px, fy, pw, scale(20, dpi), tr(is_zh, "Custom folders (non-NTFS, UNC, or extra monitored paths):", "自定义索引与监听目录（如网络路径、虚拟盘或额外目录）："), &mut ctrls);
            fy += scale(24, dpi);
            let fld_btn_w = scale(116, dpi);
            let fld_lb_w = (pw - fld_btn_w - scale(8, dpi)).max(scale(200, dpi));
            let fld_lb_h = scale(210, dpi);
            st.hwnd_fld_list = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("LISTBOX").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY as u32) | (LBS_NOINTEGRALHEIGHT as u32),
                px,
                fy,
                fld_lb_w,
                fld_lb_h,
                hwnd,
                ID_FLD_LIST as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_fld_list, WM_SETFONT, font as WPARAM, 0);
            apply_control_theme(st.hwnd_fld_list, dark);
            ctrls.push(st.hwnd_fld_list);

            let fl_bx = px + fld_lb_w + scale(8, dpi);
            make_btn(ID_FLD_ADD, fl_bx, fy, fld_btn_w, scale(26, dpi), tr(is_zh, "Add Folder...", "添加目录..."), false, &mut ctrls);
            make_btn(ID_FLD_REM, fl_bx, fy + scale(34, dpi), fld_btn_w, scale(26, dpi), tr(is_zh, "Remove", "移除选中"), false, &mut ctrls);
            make_btn(ID_FLD_RESCAN, fl_bx, fy + scale(68, dpi), fld_btn_w, scale(26, dpi), tr(is_zh, "Rescan Now", "立即重扫"), false, &mut ctrls);
            fy += fld_lb_h + scale(14, dpi);

            make_lbl(px, fy + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Automatic rescan:", "定时自动重扫："), &mut ctrls);
            st.hwnd_fld_interval = make_combo(
                ID_FLD_INTERVAL,
                ctrl_x,
                fy,
                combo_w,
                &[
                    tr(is_zh, "Never (Manual only)", "从不（仅手动重扫）"),
                    tr(is_zh, "Every 15 minutes", "每 15 分钟"),
                    tr(is_zh, "Every 1 hour", "每 1 小时"),
                    tr(is_zh, "Every 6 hours", "每 6 小时"),
                    tr(is_zh, "Daily (24 hours)", "每天一次"),
                ],
                &mut ctrls,
            );
        }
        14 => {
            let mut ey_efu = top_y;
            make_lbl(px, ey_efu, pw, scale(20, dpi), tr(is_zh, "Everything File Lists (.efu) included in index:", "挂载的 Everything 文件列表 (.efu)："), &mut ctrls);
            ey_efu += scale(24, dpi);
            let efu_btn_w = scale(116, dpi);
            let efu_lb_w = (pw - efu_btn_w - scale(8, dpi)).max(scale(200, dpi));
            let efu_lb_h = scale(210, dpi);
            st.hwnd_efu_list = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("LISTBOX").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY as u32) | (LBS_NOINTEGRALHEIGHT as u32),
                px,
                ey_efu,
                efu_lb_w,
                efu_lb_h,
                hwnd,
                ID_EFU_LIST as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_efu_list, WM_SETFONT, font as WPARAM, 0);
            apply_control_theme(st.hwnd_efu_list, dark);
            ctrls.push(st.hwnd_efu_list);

            let efu_bx = px + efu_lb_w + scale(8, dpi);
            make_btn(ID_EFU_ADD, efu_bx, ey_efu, efu_btn_w, scale(26, dpi), tr(is_zh, "Add EFU...", "添加 EFU..."), false, &mut ctrls);
            make_btn(ID_EFU_REM, efu_bx, ey_efu + scale(34, dpi), efu_btn_w, scale(26, dpi), tr(is_zh, "Remove", "移除选中"), false, &mut ctrls);
            make_btn(ID_EFU_EDIT, efu_bx, ey_efu + scale(68, dpi), efu_btn_w, scale(26, dpi), tr(is_zh, "Edit / New...", "新建 / 编辑..."), false, &mut ctrls);
            ey_efu += efu_lb_h + scale(14, dpi);
            make_lbl(
                px,
                ey_efu,
                pw,
                scale(48, dpi),
                tr(
                    is_zh,
                    "EFU lists let you search offline drives, NAS snapshots, or exported snapshots alongside your live NTFS index without modifying local filesystem WAL.",
                    "挂载 .efu 文件列表后，可离线检索 NAS 归档、移动硬盘快照或导出的文件清单，与本地实时索引无缝混合检索。",
                ),
                &mut ctrls,
            );
        }
        15 => {
            let mut ey = top_y;
            st.hwnd_excl_en = make_chk(ID_EXCL_EN, px, ey, pw, tr(is_zh, "Enable file/folder exclusions", "启用文件 / 目录排除列表"), &mut ctrls);
            ey += scale(24, dpi);
            st.hwnd_excl_hidden = make_chk(ID_EXCL_HIDDEN, px, ey, pw, tr(is_zh, "Exclude hidden and system files", "排除隐藏及系统属性文件"), &mut ctrls);
            ey += scale(28, dpi);

            make_lbl(px, ey, pw, scale(20, dpi), tr(is_zh, "Exclude folders:", "排除目录列表："), &mut ctrls);
            ey += scale(22, dpi);

            let side_btn_w = scale(110, dpi);
            let lb_w = (pw - side_btn_w - scale(8, dpi)).max(scale(200, dpi));
            let lb_h = scale(148, dpi);
            st.hwnd_excl_folders_list = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("LISTBOX").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY as u32) | (LBS_NOINTEGRALHEIGHT as u32),
                px,
                ey,
                lb_w,
                lb_h,
                hwnd,
                ID_EXCL_FOLDERS_LIST as _,
                hinst,
                null(),
            );
            SendMessageW(st.hwnd_excl_folders_list, WM_SETFONT, font as WPARAM, 0);
            apply_control_theme(st.hwnd_excl_folders_list, dark);
            ctrls.push(st.hwnd_excl_folders_list);

            let sb_x = px + lb_w + scale(8, dpi);
            make_btn(ID_EXCL_ADD_FOLDER, sb_x, ey, side_btn_w, scale(26, dpi), tr(is_zh, "Add Folder...", "添加目录..."), false, &mut ctrls);
            make_btn(ID_EXCL_REM_FOLDER, sb_x, ey + scale(32, dpi), side_btn_w, scale(26, dpi), tr(is_zh, "Remove", "移除选中"), false, &mut ctrls);
            make_btn(ID_EXCL_DEV_PRESETS, sb_x, ey + scale(64, dpi), side_btn_w, scale(26, dpi), tr(is_zh, "Dev Presets...", "开发预设..."), false, &mut ctrls);
            ey += lb_h + scale(8, dpi);

            let pat_btn_w = side_btn_w;
            let pat_ed_w = (lb_w - scale(140, dpi)).max(scale(140, dpi));
            make_lbl(px, ey + scale(3, dpi), scale(134, dpi), scale(20, dpi), tr(is_zh, "Add pattern / path:", "添加路径或通配："), &mut ctrls);
            st.hwnd_excl_pat_edit = make_edit(ID_EXCL_PAT_EDIT, px + scale(140, dpi), ey, pat_ed_w, scale(23, dpi), 0, &mut ctrls);
            make_btn(ID_EXCL_ADD_PAT, sb_x, ey, pat_btn_w, scale(24, dpi), tr(is_zh, "Add", "添加"), false, &mut ctrls);
            ey += scale(32, dpi);

            make_lbl(px, ey + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Include only files:", "仅包含文件 (glob)："), &mut ctrls);
            st.hwnd_excl_include_only = make_edit(ID_EXCL_INCLUDE_ONLY, ctrl_x, ey, ctrl_w, scale(23, dpi), 0, &mut ctrls);
            ey += scale(30, dpi);

            make_lbl(px, ey + scale(3, dpi), lbl_w, scale(20, dpi), tr(is_zh, "Exclude files:", "排除文件 (glob)："), &mut ctrls);
            st.hwnd_excl_files = make_edit(ID_EXCL_FILES, ctrl_x, ey, ctrl_w, scale(23, dpi), 0, &mut ctrls);
        }
        16 => {
            let mut ay = top_y;
            make_lbl(
                px,
                ay,
                pw,
                scale(20, dpi),
                tr(is_zh, "Live Sync Throttle & Protection ([SyncThrottle]):", "实时同步节流与防卡顿保护 ([SyncThrottle])："),
                &mut ctrls,
            );
            ay += scale(26, dpi);
            st.hwnd_adv_burst_en = make_chk(ID_ADV_BURST_EN, px, ay, pw, tr(is_zh, "Enable high-frequency mutation burst cooldown", "启用高频文件增删改名冷却保护"), &mut ctrls);
            ay += scale(25, dpi);
            st.hwnd_adv_track_size = make_chk(ID_ADV_TRACK_SIZE, px, ay, pw, tr(is_zh, "Track file size updates (debounced after write pause)", "跟踪文件大小变更（写入停顿防抖后更新）"), &mut ctrls);
            ay += scale(25, dpi);
            st.hwnd_adv_coalesce = make_chk(ID_ADV_COALESCE, px, ay, pw, tr(is_zh, "Enable FRN / path lifecycle coalescing", "启用 FRN / 同路径生命周期事件折叠去重"), &mut ctrls);
            ay += scale(32, dpi);

            let col2_gap = scale(18, dpi);
            let half_w = (pw - col2_gap) / 2;
            let adv_lbl_w = (half_w - scale(76, dpi)).max(scale(130, dpi));
            let adv_ed_w = scale(70, dpi);
            let c1_x = px;
            let c1_ex = c1_x + adv_lbl_w + scale(6, dpi);
            let c2_x = px + half_w + col2_gap;
            let c2_ex = c2_x + adv_lbl_w + scale(6, dpi);

            make_lbl(c1_x, ay + scale(3, dpi), adv_lbl_w, scale(20, dpi), tr(is_zh, "Burst threshold (ops/s):", "突发阈值 (ops/s)："), &mut ctrls);
            st.hwnd_adv_burst_ops = make_edit(ID_ADV_BURST_OPS, c1_ex, ay, adv_ed_w, scale(23, dpi), ES_NUMBER as u32, &mut ctrls);
            make_lbl(c2_x, ay + scale(3, dpi), adv_lbl_w, scale(20, dpi), tr(is_zh, "Burst settle (s):", "冷却稳定时长 (秒)："), &mut ctrls);
            st.hwnd_adv_burst_settle = make_edit(ID_ADV_BURST_SETTLE, c2_ex, ay, adv_ed_w, scale(23, dpi), ES_NUMBER as u32, &mut ctrls);
            ay += scale(30, dpi);

            make_lbl(c1_x, ay + scale(3, dpi), adv_lbl_w, scale(20, dpi), tr(is_zh, "Burst max wait (s):", "突发最长等待 (秒)："), &mut ctrls);
            st.hwnd_adv_burst_max = make_edit(ID_ADV_BURST_MAX, c1_ex, ay, adv_ed_w, scale(23, dpi), ES_NUMBER as u32, &mut ctrls);
            make_lbl(c2_x, ay + scale(3, dpi), adv_lbl_w, scale(20, dpi), tr(is_zh, "Modify debounce (ms):", "修改防抖间隔 (ms)："), &mut ctrls);
            st.hwnd_adv_mod_ms = make_edit(ID_ADV_MOD_MS, c2_ex, ay, adv_ed_w, scale(23, dpi), ES_NUMBER as u32, &mut ctrls);
            ay += scale(30, dpi);

            make_lbl(c1_x, ay + scale(3, dpi), adv_lbl_w, scale(20, dpi), tr(is_zh, "CPU throttle (%):", "CPU 节流阈值 (%)："), &mut ctrls);
            st.hwnd_adv_cpu_throttle = make_edit(ID_ADV_CPU_THROTTLE, c1_ex, ay, adv_ed_w, scale(23, dpi), ES_NUMBER as u32, &mut ctrls);
            make_lbl(c2_x, ay + scale(3, dpi), adv_lbl_w, scale(20, dpi), tr(is_zh, "CPU defer (%):", "CPU 避让暂停 (%)："), &mut ctrls);
            st.hwnd_adv_cpu_defer = make_edit(ID_ADV_CPU_DEFER, c2_ex, ay, adv_ed_w, scale(23, dpi), ES_NUMBER as u32, &mut ctrls);
            ay += scale(30, dpi);

            make_lbl(c1_x, ay + scale(3, dpi), adv_lbl_w, scale(20, dpi), tr(is_zh, "Idle auto-compact (s):", "空闲自动合并 (秒)："), &mut ctrls);
            st.hwnd_adv_idle_compact = make_edit(ID_ADV_IDLE_COMPACT, c1_ex, ay, adv_ed_w, scale(23, dpi), ES_NUMBER as u32, &mut ctrls);
            ay += scale(38, dpi);

            make_btn(
                ID_ADV_BTN_OPEN_INI,
                px,
                ay,
                scale(210, dpi),
                scale(28, dpi),
                tr(is_zh, "Open lighthing.ini in Editor...", "用编辑器打开 lighthing.ini..."),
                false,
                &mut ctrls,
            );
        }
        _ => {}
    }

    st.page_ctrls[page] = ctrls;
    st.page_created[page] = true;
    sync_page_controls_from_cfg(st, page);
}

unsafe extern "system" fn options_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if msg == WM_CREATE {
            let cs = &*(lparam as *const CREATESTRUCTW);
            let slot = cs.lpCreateParams as *mut Option<Rc<OptionsWindow>>;
            let Some(win) = (!slot.is_null()).then(|| (*slot).take()).flatten() else {
                return -1;
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(Rc::clone(&win)) as isize);

            let dpi = crate::theme::window_dpi(hwnd);
            let hinst = GetModuleHandleW(null());
            let mut rc: RECT_ALIAS = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let cw = rc.right - rc.left;
            let ch = rc.bottom - rc.top;
            let pad = scale(12, dpi);
            let nav_w = scale(164, dpi);
            let footer_h = scale(42, dpi);
            let body_h = (ch - pad * 2 - footer_h).max(scale(260, dpi));

            let (dark, font, font_bold, is_zh, tab_titles, init_tab) = {
                let mut st = win.state.borrow_mut();
                st.hwnd = hwnd;
                st.font = create_ui_font(dpi);
                st.font_bold = create_ui_font_bold(dpi);
                st.sync_chrome();
                (
                    st.dark,
                    st.font,
                    st.font_bold,
                    st.is_zh,
                    st.tab_titles.clone(),
                    st.active_tab,
                )
            };
            apply_window_dark_mode(hwnd, dark);

            let hwnd_cat = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("LISTBOX").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | (LBS_NOTIFY as u32) | (LBS_NOINTEGRALHEIGHT as u32),
                pad,
                pad,
                nav_w,
                body_h,
                hwnd,
                ID_CAT_LIST as _,
                hinst,
                null(),
            );
            SendMessageW(hwnd_cat, WM_SETFONT, font as WPARAM, 1);
            apply_control_theme(hwnd_cat, dark);
            for title in &tab_titles {
                SendMessageW(hwnd_cat, LB_ADDSTRING, 0, wide(title).as_ptr() as LPARAM);
            }

            let px = pad * 2 + nav_w;
            let pw = (cw - px - pad).max(scale(320, dpi));
            let top_y = pad + scale(30, dpi);

            let hwnd_page_title = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide(tab_titles[init_tab].trim()).as_ptr(),
                WS_CHILD | WS_VISIBLE,
                px,
                pad,
                pw,
                scale(22, dpi),
                hwnd,
                null_mut(),
                hinst,
                null(),
            );
            SendMessageW(hwnd_page_title, WM_SETFONT, font_bold as WPARAM, 1);

            let make_footer_btn = |id: usize, x: i32, y: i32, w: i32, h: i32, title: &str, is_def: bool| -> HWND {
                let style = WS_CHILD
                    | WS_VISIBLE
                    | WS_TABSTOP
                    | if is_def { BS_DEFPUSHBUTTON as u32 } else { BS_PUSHBUTTON as u32 };
                let h_ctrl = CreateWindowExW(
                    0,
                    wide("BUTTON").as_ptr(),
                    wide(title).as_ptr(),
                    style,
                    x,
                    y,
                    w,
                    h,
                    hwnd,
                    id as _,
                    hinst,
                    null(),
                );
                SendMessageW(h_ctrl, WM_SETFONT, font as WPARAM, 0);
                apply_control_theme(h_ctrl, dark);
                h_ctrl
            };

            let by = ch - pad - scale(28, dpi);
            let bw = scale(80, dpi);
            let bh = scale(28, dpi);
            let ibw = scale(84, dpi);
            make_footer_btn(ID_BTN_IMPORT, pad, by, ibw, bh, tr(is_zh, "Import...", "导入..."), false);
            make_footer_btn(ID_BTN_EXPORT, pad + ibw + scale(6, dpi), by, ibw, bh, tr(is_zh, "Export...", "导出..."), false);
            make_footer_btn(ID_BTN_DEFAULTS, pad + (ibw + scale(6, dpi)) * 2, by, scale(96, dpi), bh, tr(is_zh, "Defaults", "恢复默认"), false);
            let hwnd_apply = make_footer_btn(ID_BTN_APPLY, cw - pad - bw, by, bw, bh, tr(is_zh, "Apply", "应用"), false);
            EnableWindow(hwnd_apply, 0);
            make_footer_btn(ID_BTN_CANCEL, cw - pad - bw * 2 - scale(8, dpi), by, bw, bh, tr(is_zh, "Cancel", "取消"), false);
            make_footer_btn(ID_BTN_OK, cw - pad - bw * 3 - scale(16, dpi), by, bw, bh, tr(is_zh, "OK", "确定"), true);

            if let Ok(mut st) = win.state.try_borrow_mut() {
                st.hwnd_cat = hwnd_cat;
                st.hwnd_page_title = hwnd_page_title;
                st.hwnd_apply = hwnd_apply;
                st.layout_dpi = dpi;
                st.layout_px = px;
                st.layout_pw = pw;
                st.layout_top_y = top_y;
                st.layout_body_h = body_h;
                st.layout_pad = pad;
            }

            show_tab(&win, init_tab);
            let focus_hwnd = win.state.try_borrow().ok().map(|st| {
                if init_tab == OptionsTab::Keyboard as usize {
                    st.hwnd_hk_toggle
                } else {
                    st.hwnd_cat
                }
            });
            if let Some(hf) = focus_hwnd {
                if !hf.is_null() {
                    SetFocus(hf);
                }
            }
            return 0;
        }

        let Some(win) = clone_window_rc::<OptionsWindow>(hwnd) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };

        match msg {
            WM_ERASEBKGND => {
                let c = win.chrome.get();
                if c.brush_bg.is_null() {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                let mut rc: RECT_ALIAS = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                FillRect(wparam as HDC, &rc, c.brush_bg);
                1
            }
            WM_CTLCOLORDLG => {
                let c = win.chrome.get();
                if c.brush_bg.is_null() {
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                } else {
                    c.brush_bg as LRESULT
                }
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
                let c = win.chrome.get();
                if msg == WM_CTLCOLORSTATIC
                    && (lparam as HWND) == c.hwnd_fc_swatch
                    && !c.brush_swatch.is_null()
                {
                    return c.brush_swatch as LRESULT;
                }
                if c.brush_bg.is_null() {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                let hdc = wparam as HDC;
                SetTextColor(hdc, c.pal.edit_fg);
                SetBkColor(hdc, c.pal.win_bg);
                c.brush_bg as LRESULT
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                let c = win.chrome.get();
                if c.brush_edit.is_null() {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                let hdc = wparam as HDC;
                SetTextColor(hdc, c.pal.edit_fg);
                SetBkColor(hdc, c.pal.edit_bg);
                c.brush_edit as LRESULT
            }
            WM_HSCROLL => {
                if win.syncing_ui.get() {
                    return 0;
                }
                if let Ok(mut st) = win.state.try_borrow_mut() {
                    if (lparam as HWND) == st.hwnd_osd_slider {
                        let pos = (SendMessageW(st.hwnd_osd_slider, TBM_GETPOS, 0, 0) as i32)
                            .clamp(10, 95);
                        {
                            let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
                            SetWindowTextW(st.hwnd_osd_opacity_edit, wide(&pos.to_string()).as_ptr());
                        }
                        mark_dirty(&mut st);
                    } else if (lparam as HWND) == st.hwnd_win_opacity_slider {
                        let pos = (SendMessageW(st.hwnd_win_opacity_slider, TBM_GETPOS, 0, 0) as i32)
                            .clamp(30, 100);
                        {
                            let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
                            SetWindowTextW(st.hwnd_win_opacity_edit, wide(&pos.to_string()).as_ptr());
                        }
                        mark_dirty(&mut st);
                    }
                }
                0
            }
            WM_NOTIFY => {
                if win.syncing_ui.get() {
                    return 0;
                }
                let hdr = &*(lparam as *const NMHDR);
                if hdr.idFrom == ID_KB_LIST && hdr.code == LVN_ITEMCHANGED {
                    let nmlv = &*(lparam as *const NMLISTVIEW);
                    if (nmlv.uNewState & LVIS_SELECTED) != 0 {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            st.kb_append_next = false;
                            st.selected_cmd_idx = Some(nmlv.lParam as usize);
                            sync_keyboard_controls(&mut st);
                        }
                    }
                }
                0
            }
            WM_COMMAND => {
                let id = wparam & 0xFFFF;
                let code = ((wparam >> 16) & 0xFFFF) as u32;
                match id {
                    ID_CAT_LIST if code == LBN_SELCHANGE => {
                        let sel = win
                            .state
                            .try_borrow()
                            .ok()
                            .map(|st| SendMessageW(st.hwnd_cat, LB_GETCURSEL, 0, 0))
                            .unwrap_or(-1);
                        if sel >= 0 {
                            show_tab(&win, sel as usize);
                        }
                    }
                    ID_UI_SHORTCUT_OSD => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            sync_osd_opacity_enabled(&st);
                            mark_dirty(&mut st);
                        }
                    }
                    ID_GEN_AUTO_UPDATE => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            sync_update_interval_enabled(&st);
                            mark_dirty(&mut st);
                        }
                    }
                    ID_GEN_CHECK_UPDATE_NOW => {
                        if let Ok(st) = win.state.try_borrow() {
                            PostMessageW(st.owner, WM_OPTIONS_ACTION, OPT_ACT_CHECK_UPDATE, 0);
                        }
                    }
                    ID_GEN_DEFAULT_APPS_BTN => {
                        if let Ok(st) = win.state.try_borrow() {
                            PostMessageW(st.owner, WM_OPTIONS_ACTION, OPT_ACT_OPEN_DEFAULT_APPS, 0);
                        }
                    }
                    ID_CTX_ITEM_LIST => {
                        if code == LBN_SELCHANGE {
                            if let Ok(mut st) = win.state.try_borrow_mut() {
                                let sel = SendMessageW(st.hwnd_ctx_item_list, LB_GETCURSEL, 0, 0);
                                if sel >= 0 {
                                    st.selected_ctx_item = sel as usize;
                                    sync_ctx_item_vis_combo(&mut st);
                                }
                            }
                        }
                    }
                    ID_CTX_ITEM_VIS if code == CBN_SELCHANGE => {
                        if !win.syncing_ui.get() {
                            if let Ok(mut st) = win.state.try_borrow_mut() {
                                let idx = SendMessageW(st.hwnd_ctx_item_vis, CB_GETCURSEL, 0, 0);
                                let sel_item = st.selected_ctx_item;
                                if let Some(slot) = ctx_item_vis_mut(&mut st.cfg, sel_item) {
                                    *slot = idx_to_vis(idx);
                                    mark_dirty(&mut st);
                                }
                            }
                        }
                    }
                    ID_FC_COLOR_LIST => {
                        if code == LBN_SELCHANGE {
                            if let Ok(mut st) = win.state.try_borrow_mut() {
                                let sel = SendMessageW(st.hwnd_fc_color_list, LB_GETCURSEL, 0, 0);
                                if sel >= 0 {
                                    st.selected_color_item = sel as usize;
                                    sync_color_swatch(&mut st);
                                }
                            }
                        }
                    }
                    ID_FC_CHOOSE => {
                        let prep = win.state.try_borrow().ok().map(|st| {
                            let base_pal = ThemePalette::for_mode(st.dark, st.cfg.highlight_style);
                            let idx = st.selected_color_item.min(7);
                            let init_cr = color_slot_get(&st.cfg, idx)
                                .unwrap_or_else(|| color_slot_default(&base_pal, idx));
                            (idx, init_cr, st.custom_colors)
                        });
                        if let Some((idx, init_cr, mut cc_buf)) = prep {
                            if let Some(picked) = open_color_picker(hwnd, init_cr, &mut cc_buf) {
                                if IsWindow(hwnd) == 0 {
                                    return 0;
                                }
                                if let Ok(mut st) = win.state.try_borrow_mut() {
                                    st.custom_colors = cc_buf;
                                    if let Some(slot) = color_slot_mut(&mut st.cfg, idx) {
                                        *slot = Some(picked);
                                        sync_color_swatch(&mut st);
                                        mark_dirty(&mut st);
                                    }
                                }
                            }
                        }
                    }
                    ID_FC_RESET_ITEM => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            let idx = st.selected_color_item.min(7);
                            if let Some(slot) = color_slot_mut(&mut st.cfg, idx) {
                                *slot = None;
                                sync_color_swatch(&mut st);
                                mark_dirty(&mut st);
                            }
                        }
                    }
                    ID_FC_RESET_ALL => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            st.cfg.color_list_bg = None;
                            st.cfg.color_list_fg = None;
                            st.cfg.color_sel_bg = None;
                            st.cfg.color_sel_fg = None;
                            st.cfg.color_hl_bg = None;
                            st.cfg.color_hl_fg = None;
                            st.cfg.color_edit_bg = None;
                            st.cfg.color_edit_fg = None;
                            sync_color_swatch(&mut st);
                            mark_dirty(&mut st);
                        }
                    }
                    ID_IDX_DB_BROWSE => {
                        let is_zh = win.state.try_borrow().ok().map(|st| st.is_zh);
                        if let Some(is_zh) = is_zh {
                            if let Some(folder) = pick_folder_with_prompt(
                                hwnd,
                                tr(is_zh, "Select folder for Lighthing database:", "选择 Lighthing 索引数据库保存目录："),
                            ) {
                                if IsWindow(hwnd) == 0 {
                                    return 0;
                                }
                                let db_file = PathBuf::from(&folder).join("index.lthg").to_string_lossy().into_owned();
                                if let Ok(mut st) = win.state.try_borrow_mut() {
                                    let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
                                    SetWindowTextW(st.hwnd_idx_db_loc, wide(&db_file).as_ptr());
                                    drop(_sync_guard);
                                    mark_dirty(&mut st);
                                }
                            }
                        }
                    }
                    ID_IDX_LIVE => {
                        if !win.syncing_ui.get() {
                            if let Ok(mut st) = win.state.try_borrow_mut() {
                                let chk = SendMessageW(st.hwnd_idx_live, BM_GETCHECK, 0, 0)
                                    == BST_CHECKED as isize;
                                st.cfg.auto_refresh = chk;
                                {
                                    let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
                                    if !st.hwnd_ntfs_monitor.is_null() {
                                        SendMessageW(
                                            st.hwnd_ntfs_monitor,
                                            BM_SETCHECK,
                                            if chk { BST_CHECKED } else { BST_UNCHECKED },
                                            0,
                                        );
                                    }
                                }
                                mark_dirty(&mut st);
                            }
                        }
                    }
                    ID_NTFS_LIST => {
                        if code == LBN_SELCHANGE {
                            if let Ok(mut st) = win.state.try_borrow_mut() {
                                let sel = SendMessageW(st.hwnd_ntfs_list, LB_GETCURSEL, 0, 0);
                                if sel >= 0 {
                                    st.selected_ntfs_idx = sel as usize;
                                    let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
                                    let inc = st.ntfs_volumes.get(st.selected_ntfs_idx).is_some_and(|v| v.3);
                                    SendMessageW(
                                        st.hwnd_ntfs_include,
                                        BM_SETCHECK,
                                        if inc { BST_CHECKED } else { BST_UNCHECKED },
                                        0,
                                    );
                                }
                            }
                        }
                    }
                    ID_NTFS_AUTO | ID_NTFS_INCLUDE => {
                        if !win.syncing_ui.get() {
                            if let Ok(mut st) = win.state.try_borrow_mut() {
                                apply_ntfs_selection_to_cfg(&mut st);
                            }
                        }
                    }
                    ID_NTFS_MONITOR => {
                        if !win.syncing_ui.get() {
                            if let Ok(mut st) = win.state.try_borrow_mut() {
                                let chk = SendMessageW(st.hwnd_ntfs_monitor, BM_GETCHECK, 0, 0)
                                    == BST_CHECKED as isize;
                                st.cfg.auto_refresh = chk;
                                {
                                    let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
                                    if !st.hwnd_idx_live.is_null() {
                                        SendMessageW(
                                            st.hwnd_idx_live,
                                            BM_SETCHECK,
                                            if chk { BST_CHECKED } else { BST_UNCHECKED },
                                            0,
                                        );
                                    }
                                }
                                mark_dirty(&mut st);
                            }
                        }
                    }
                    ID_FLD_LIST | ID_EFU_LIST | ID_EXCL_FOLDERS_LIST => {}
                    ID_FLD_ADD => {
                        let is_zh = win.state.try_borrow().ok().map(|st| st.is_zh);
                        if let Some(is_zh) = is_zh {
                            if let Some(folder) = pick_folder_with_prompt(
                                hwnd,
                                tr(is_zh, "Select folder to index and monitor:", "选择要纳入索引与监控的目录："),
                            ) {
                                if IsWindow(hwnd) == 0 {
                                    return 0;
                                }
                                if let Ok(mut st) = win.state.try_borrow_mut() {
                                    let existing = read_excl_folders_listbox(st.hwnd_fld_list);
                                    if !existing.iter().any(|x| x.eq_ignore_ascii_case(&folder)) {
                                        let idx = SendMessageW(st.hwnd_fld_list, LB_ADDSTRING, 0, wide(&folder).as_ptr() as LPARAM);
                                        if idx >= 0 {
                                            SendMessageW(st.hwnd_fld_list, LB_SETCURSEL, idx as usize, 0);
                                        }
                                        mark_dirty(&mut st);
                                    }
                                }
                            }
                        }
                    }
                    ID_FLD_REM => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            let sel = SendMessageW(st.hwnd_fld_list, LB_GETCURSEL, 0, 0);
                            if sel >= 0 {
                                SendMessageW(st.hwnd_fld_list, LB_DELETESTRING, sel as usize, 0);
                                mark_dirty(&mut st);
                            }
                        }
                    }
                    ID_FLD_RESCAN => {
                        let owner = if let Ok(mut st) = win.state.try_borrow_mut() {
                            if st.dirty {
                                submit_options(&mut st, false);
                            }
                            Some(st.owner)
                        } else {
                            None
                        };
                        if let Some(owner) = owner {
                            PostMessageW(owner, WM_OPTIONS_ACTION, OPT_ACT_RESCAN_FOLDERS, 0);
                        }
                    }
                    ID_EFU_ADD => {
                        let is_zh = win.state.try_borrow().ok().map(|st| st.is_zh);
                        if let Some(is_zh) = is_zh {
                            if let Some(efu) = pick_efu_file(hwnd, is_zh) {
                                if IsWindow(hwnd) == 0 {
                                    return 0;
                                }
                                if let Ok(mut st) = win.state.try_borrow_mut() {
                                    let existing = read_excl_folders_listbox(st.hwnd_efu_list);
                                    if !existing.iter().any(|x| x.eq_ignore_ascii_case(&efu)) {
                                        let idx = SendMessageW(st.hwnd_efu_list, LB_ADDSTRING, 0, wide(&efu).as_ptr() as LPARAM);
                                        if idx >= 0 {
                                            SendMessageW(st.hwnd_efu_list, LB_SETCURSEL, idx as usize, 0);
                                        }
                                        mark_dirty(&mut st);
                                    }
                                }
                            }
                        }
                    }
                    ID_EFU_REM => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            let sel = SendMessageW(st.hwnd_efu_list, LB_GETCURSEL, 0, 0);
                            if sel >= 0 {
                                SendMessageW(st.hwnd_efu_list, LB_DELETESTRING, sel as usize, 0);
                                mark_dirty(&mut st);
                            }
                        }
                    }
                    ID_EFU_EDIT => {
                        if let Ok(st) = win.state.try_borrow() {
                            let sel = SendMessageW(st.hwnd_efu_list, LB_GETCURSEL, 0, 0);
                            let lp = if sel >= 0 {
                                let len = SendMessageW(st.hwnd_efu_list, LB_GETTEXTLEN, sel as usize, 0);
                                if len > 0 {
                                    let mut buf = vec![0u16; len as usize + 1];
                                    SendMessageW(
                                        st.hwnd_efu_list,
                                        LB_GETTEXT,
                                        sel as usize,
                                        buf.as_mut_ptr() as LPARAM,
                                    );
                                    let s = String::from_utf16_lossy(&buf[..len as usize]);
                                    Box::into_raw(Box::new(s)) as LPARAM
                                } else {
                                    0
                                }
                            } else {
                                0
                            };
                            PostMessageW(st.owner, WM_OPTIONS_ACTION, OPT_ACT_OPEN_EFU_EDITOR, lp);
                        }
                    }
                    ID_UI_WIN_OPACITY_EDIT if code == EN_CHANGE => {
                        if !win.syncing_ui.get() {
                            if let Ok(mut st) = win.state.try_borrow_mut() {
                                if let Ok(v) = edit_text(st.hwnd_win_opacity_edit).trim().parse::<i32>() {
                                    let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
                                    SendMessageW(st.hwnd_win_opacity_slider, TBM_SETPOS, 1, v.clamp(30, 100) as isize);
                                }
                                mark_dirty(&mut st);
                            }
                        }
                    }
                    ID_UI_OSD_OPACITY_EDIT if code == EN_CHANGE => {
                        if !win.syncing_ui.get() {
                            if let Ok(mut st) = win.state.try_borrow_mut() {
                                if let Ok(v) = edit_text(st.hwnd_osd_opacity_edit).trim().parse::<i32>() {
                                    let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
                                    SendMessageW(st.hwnd_osd_slider, TBM_SETPOS, 1, v.clamp(10, 95) as isize);
                                }
                                mark_dirty(&mut st);
                            }
                        }
                    }
                    ID_HIST_BTN_OPEN_RUN => {
                        if let Ok(st) = win.state.try_borrow() {
                            PostMessageW(st.owner, WM_OPTIONS_ACTION, OPT_ACT_OPEN_RUN_HIST, 0);
                        }
                    }
                    ID_HIST_BTN_CLEAR_SEARCH => {
                        let info = win.state.try_borrow().ok().map(|st| {
                            (
                                tr(st.is_zh, "Clear all saved search history entries?", "确定要清空全部已保存的搜索历史记录吗？").to_string(),
                                tr(st.is_zh, "Search History — Lighthing", "搜索历史 — Lighthing").to_string(),
                                st.owner,
                            )
                        });
                        if let Some((msg_txt, title_txt, owner)) = info {
                            if MessageBoxW(hwnd, wide(&msg_txt).as_ptr(), wide(&title_txt).as_ptr(), MB_YESNO | MB_ICONQUESTION) == IDYES {
                                PostMessageW(owner, WM_OPTIONS_ACTION, OPT_ACT_CLEAR_SEARCH_HIST, 0);
                            }
                        }
                    }
                    ID_IDX_BTN_REBUILD_NTFS => {
                        if let Ok(st) = win.state.try_borrow() {
                            PostMessageW(st.owner, WM_OPTIONS_ACTION, OPT_ACT_REBUILD_NTFS, 0);
                        }
                    }
                    ID_IDX_BTN_REBUILD_SCAN => {
                        if let Ok(st) = win.state.try_borrow() {
                            PostMessageW(st.owner, WM_OPTIONS_ACTION, OPT_ACT_REBUILD_SCAN, 0);
                        }
                    }
                    ID_IDX_BTN_COMPACT => {
                        if let Ok(st) = win.state.try_borrow() {
                            PostMessageW(st.owner, WM_OPTIONS_ACTION, OPT_ACT_COMPACT, 0);
                        }
                    }
                    ID_ADV_BTN_OPEN_INI => {
                        if let Ok(st) = win.state.try_borrow() {
                            PostMessageW(st.owner, WM_OPTIONS_ACTION, OPT_ACT_OPEN_INI, 0);
                        }
                    }
                    ID_APP_BTN_ALIASES => {
                        if let Ok(st) = win.state.try_borrow() {
                            PostMessageW(st.owner, WM_OPTIONS_ACTION, OPT_ACT_OPEN_APP_ALIASES, 0);
                        }
                    }
                    ID_EXCL_ADD_FOLDER => {
                        let is_zh = win.state.try_borrow().ok().map(|st| st.is_zh);
                        if let Some(is_zh) = is_zh {
                            if let Some(folder) = pick_exclude_folder(hwnd, is_zh) {
                                if IsWindow(hwnd) == 0 {
                                    return 0;
                                }
                                if let Ok(mut st) = win.state.try_borrow_mut() {
                                    let existing = read_excl_folders_listbox(st.hwnd_excl_folders_list);
                                    if !existing.iter().any(|x| x.eq_ignore_ascii_case(&folder)) {
                                        let idx = SendMessageW(st.hwnd_excl_folders_list, LB_ADDSTRING, 0, wide(&folder).as_ptr() as LPARAM);
                                        if idx >= 0 {
                                            SendMessageW(st.hwnd_excl_folders_list, LB_SETCURSEL, idx as usize, 0);
                                        }
                                        mark_dirty(&mut st);
                                    }
                                }
                            }
                        }
                    }
                    ID_EXCL_REM_FOLDER => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            let sel = SendMessageW(st.hwnd_excl_folders_list, LB_GETCURSEL, 0, 0);
                            if sel >= 0 {
                                SendMessageW(st.hwnd_excl_folders_list, LB_DELETESTRING, sel as usize, 0);
                                mark_dirty(&mut st);
                            }
                        }
                    }
                    ID_EXCL_DEV_PRESETS => {
                        let is_zh = win.state.try_borrow().ok().map(|st| st.is_zh).unwrap_or(false);
                        let presets: [(&str, &str, &str); 12] = [
                            ("node_modules", "node_modules (Node.js)", "node_modules (Node.js 依赖)"),
                            ("target\\incremental", "target\\incremental (Rust)", "target\\incremental (Rust 增量缓存)"),
                            ("target\\debug\\deps", "target\\debug\\deps (Rust)", "target\\debug\\deps (Rust 调试依赖)"),
                            ("target\\release\\deps", "target\\release\\deps (Rust)", "target\\release\\deps (Rust 发布依赖)"),
                            ("__pycache__", "__pycache__ (Python)", "__pycache__ (Python 字节码)"),
                            (".pytest_cache", ".pytest_cache (Python)", ".pytest_cache (Python 测试缓存)"),
                            (".venv", ".venv (Python)", ".venv (Python 虚拟环境)"),
                            (".next", ".next (Next.js)", ".next (Next.js 构建缓存)"),
                            (".turbo", ".turbo (Turborepo)", ".turbo (Turborepo 缓存)"),
                            (".gradle", ".gradle (Gradle)", ".gradle (Gradle 缓存)"),
                            ("AppData\\Local\\Temp", "AppData\\Local\\Temp (Windows Temp)", "AppData\\Local\\Temp (系统临时目录)"),
                            ("AppData\\Local\\CrashDumps", "AppData\\Local\\CrashDumps (Dumps)", "AppData\\Local\\CrashDumps (崩溃转储)"),
                        ];
                        let hmenu = CreatePopupMenu();
                        if !hmenu.is_null() {
                            for (i, (_, en, zh)) in presets.iter().enumerate() {
                                let lbl = tr(is_zh, en, zh);
                                AppendMenuW(hmenu, MF_STRING, 1001 + i, wide(lbl).as_ptr());
                            }
                            AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
                            let all_lbl = tr(is_zh, "Add All Common Dev Presets", "一键添加全部常见开发/缓存预设");
                            AppendMenuW(hmenu, MF_STRING, 1999, wide(all_lbl).as_ptr());
                            let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                            if lparam != 0 {
                                GetWindowRect(lparam as HWND, &mut rc);
                            } else {
                                let mut pt = POINT { x: 0, y: 0 };
                                windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
                                rc.left = pt.x;
                                rc.bottom = pt.y;
                            }
                            let cmd = TrackPopupMenu(
                                hmenu,
                                TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
                                rc.left,
                                rc.bottom,
                                0,
                                hwnd,
                                null(),
                            );
                            DestroyMenu(hmenu);
                            if cmd > 0 {
                                if let Ok(mut st) = win.state.try_borrow_mut() {
                                    let mut existing = read_excl_folders_listbox(st.hwnd_excl_folders_list);
                                    let add_pat = |pat: &str, existing: &mut Vec<String>, lb: HWND| -> bool {
                                        if existing.iter().any(|x| x.eq_ignore_ascii_case(pat)) {
                                            return false;
                                        }
                                        let idx = SendMessageW(lb, LB_ADDSTRING, 0, wide(pat).as_ptr() as LPARAM);
                                        if idx >= 0 {
                                            SendMessageW(lb, LB_SETCURSEL, idx as usize, 0);
                                        }
                                        existing.push(pat.to_string());
                                        true
                                    };
                                    let mut added = false;
                                    if cmd == 1999 {
                                        for (pat, _, _) in &presets {
                                            added |= add_pat(pat, &mut existing, st.hwnd_excl_folders_list);
                                        }
                                    } else if let Some((pat, _, _)) = presets.get((cmd - 1001) as usize) {
                                        added |= add_pat(pat, &mut existing, st.hwnd_excl_folders_list);
                                    }
                                    if added {
                                        mark_dirty(&mut st);
                                    }
                                }
                            }
                        }
                    }
                    ID_EXCL_ADD_PAT => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            let pat = edit_text(st.hwnd_excl_pat_edit).trim().to_string();
                            if !pat.is_empty() {
                                let existing = read_excl_folders_listbox(st.hwnd_excl_folders_list);
                                if !existing.iter().any(|x| x.eq_ignore_ascii_case(&pat)) {
                                    let idx = SendMessageW(st.hwnd_excl_folders_list, LB_ADDSTRING, 0, wide(&pat).as_ptr() as LPARAM);
                                    if idx >= 0 {
                                        SendMessageW(st.hwnd_excl_folders_list, LB_SETCURSEL, idx as usize, 0);
                                    }
                                    mark_dirty(&mut st);
                                }
                                let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
                                SetWindowTextW(st.hwnd_excl_pat_edit, wide("").as_ptr());
                            }
                        }
                    }
                    ID_KB_TOGGLE_EDIT | ID_KB_SHOW_EDIT | ID_KB_NEW_EDIT | ID_KB_APP_EDIT if code == EN_SETFOCUS => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            st.active_global_slot = match id {
                                ID_KB_SHOW_EDIT => 1,
                                ID_KB_NEW_EDIT => 2,
                                ID_KB_APP_EDIT => 3,
                                _ => 0,
                            };
                            sync_keyboard_controls(&mut st);
                        }
                    }
                    ID_KB_TOGGLE_CLR => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            st.active_global_slot = 0;
                            st.cfg.global_hotkey = String::from("none");
                            mark_dirty(&mut st);
                            sync_keyboard_controls(&mut st);
                        }
                    }
                    ID_KB_SHOW_CLR => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            st.active_global_slot = 1;
                            st.cfg.global_hotkey_show = String::from("none");
                            mark_dirty(&mut st);
                            sync_keyboard_controls(&mut st);
                        }
                    }
                    ID_KB_NEW_CLR => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            st.active_global_slot = 2;
                            st.cfg.global_hotkey_new = String::from("none");
                            mark_dirty(&mut st);
                            sync_keyboard_controls(&mut st);
                        }
                    }
                    ID_KB_APP_CLR => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            st.active_global_slot = 3;
                            st.cfg.global_hotkey_app = String::from("none");
                            mark_dirty(&mut st);
                            sync_keyboard_controls(&mut st);
                        }
                    }
                    ID_KB_MOD_CTRL | ID_KB_MOD_ALT | ID_KB_MOD_SHIFT | ID_KB_MOD_WIN => {
                        if !win.syncing_ui.get() {
                            if let Ok(mut st) = win.state.try_borrow_mut() {
                                let slot = st.active_global_slot;
                                let c = SendMessageW(st.hwnd_mod_ctrl, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                                let a = SendMessageW(st.hwnd_mod_alt, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                                let s = SendMessageW(st.hwnd_mod_shift, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                                let w = SendMessageW(st.hwnd_mod_win, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                                let vk = KeyChord::parse(global_slot_ref(&st.cfg, slot)).map_or(0xC0, |k| k.vk);
                                let ch = KeyChord { ctrl: c, alt: a, shift: s, win: w, vk };
                                global_slot_set(&mut st.cfg, slot, ch.format());
                                mark_dirty(&mut st);
                                sync_keyboard_controls(&mut st);
                            }
                        }
                    }
                    ID_KB_WIN_GRAVE => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            let slot = st.active_global_slot;
                            global_slot_set(&mut st.cfg, slot, String::from("Win+`"));
                            mark_dirty(&mut st);
                            sync_keyboard_controls(&mut st);
                        }
                    }
                    ID_KB_FILTER if code == EN_CHANGE => {
                        if !win.syncing_ui.get() {
                            if let Ok(mut st) = win.state.try_borrow_mut() {
                                populate_command_list(&mut st);
                            }
                        }
                    }
                    ID_KB_CMD_ADD => {
                        let focus_hwnd = win.state.try_borrow_mut().ok().and_then(|mut st| {
                            if st.selected_cmd_idx.is_some() {
                                st.kb_append_next = true;
                                {
                                    let _sync_guard = SyncingUiGuard::enter(&st.syncing_ui);
                                    SetWindowTextW(
                                        st.hwnd_kb_cmd_edit,
                                        wide(tr(st.is_zh, "<Press shortcut to add...>", "<请按下要追加的快捷键...>")).as_ptr(),
                                    );
                                }
                                Some(st.hwnd_kb_cmd_edit)
                            } else {
                                None
                            }
                        });
                        if let Some(h) = focus_hwnd {
                            SetFocus(h);
                        }
                    }
                    ID_KB_CMD_CLR => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            st.kb_append_next = false;
                            let sel = SendMessageW(st.hwnd_kb_list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as LPARAM);
                            if sel >= 0 {
                                if let Some(cmd_idx) = st.selected_cmd_idx {
                                    if let Some(desc) = COMMANDS.get(cmd_idx) {
                                        (desc.set)(&mut st.cfg.shortcuts, String::from("none"));
                                        mark_dirty(&mut st);
                                        sync_keyboard_controls(&mut st);
                                        populate_command_list(&mut st);
                                    }
                                }
                            }
                        }
                    }
                    ID_KB_CMD_DEF => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            st.kb_append_next = false;
                            if let Some(cmd_idx) = st.selected_cmd_idx {
                                if let Some(desc) = COMMANDS.get(cmd_idx) {
                                    let def_sc = ShortcutConfig::default();
                                    let def_val = (desc.get)(&def_sc).to_string();
                                    (desc.set)(&mut st.cfg.shortcuts, def_val);
                                    mark_dirty(&mut st);
                                    sync_keyboard_controls(&mut st);
                                    populate_command_list(&mut st);
                                }
                            }
                        }
                    }
                    ID_BTN_IMPORT => {
                        let is_zh = win.state.try_borrow().ok().map(|st| st.is_zh);
                        if let Some(is_zh) = is_zh {
                            if let Some(p) = pick_settings_import_file(hwnd) {
                                if IsWindow(hwnd) == 0 {
                                    return 0;
                                }
                                match fs::read_to_string(&p) {
                                    Ok(text) => {
                                        let msg = win.state.try_borrow_mut().ok().map(|mut st| {
                                            let msg = if AppConfig::looks_like_everything_ini(&text) {
                                                let n = st.cfg.import_everything_ini(&text);
                                                if st.is_zh {
                                                    format!(
                                                        "已从 Everything.ini 导入 {n} 项兼容配置：\n{}\n\n请点击“应用”或“确定”保存。",
                                                        p.display()
                                                    )
                                                } else {
                                                    format!(
                                                        "Imported {n} compatible settings from Everything.ini:\n{}\n\nClick Apply or OK to keep.",
                                                        p.display()
                                                    )
                                                }
                                            } else {
                                                st.cfg = AppConfig::load_from(&p);
                                                if st.is_zh {
                                                    format!(
                                                        "已导入 Lighthing 配置：\n{}\n\n请点击“应用”或“确定”保存。",
                                                        p.display()
                                                    )
                                                } else {
                                                    format!(
                                                        "Imported Lighthing settings from:\n{}\n\nClick Apply or OK to keep.",
                                                        p.display()
                                                    )
                                                }
                                            };
                                            sync_all_controls_from_cfg(&mut st);
                                            mark_dirty(&mut st);
                                            msg
                                        });
                                        if let Some(msg) = msg {
                                            MessageBoxW(
                                                hwnd,
                                                wide(&msg).as_ptr(),
                                                wide(tr(is_zh, "Import Settings — Lighthing", "导入配置 — Lighthing")).as_ptr(),
                                                MB_OK | MB_ICONINFORMATION,
                                            );
                                        }
                                    }
                                    Err(e) => {
                                        let msg = format!("Failed to read {}:\n{e}", p.display());
                                        MessageBoxW(
                                            hwnd,
                                            wide(&msg).as_ptr(),
                                            wide(tr(is_zh, "Import Settings — Lighthing", "导入配置 — Lighthing")).as_ptr(),
                                            MB_OK | MB_ICONERROR,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    ID_BTN_EXPORT => {
                        let prep = win.state.try_borrow_mut().ok().map(|mut st| {
                            let is_zh = st.is_zh;
                            read_controls_into_cfg(&mut st);
                            (is_zh, st.cfg.clone())
                        });
                        if let Some((is_zh, cfg_clone)) = prep {
                            if let Some(p) = pick_settings_export_file(hwnd) {
                                if IsWindow(hwnd) == 0 {
                                    return 0;
                                }
                                match cfg_clone.save_to(&p) {
                                    Ok(()) => {
                                        let msg = if is_zh {
                                            format!("已导出 Lighthing 配置到：\n{}", p.display())
                                        } else {
                                            format!("Exported Lighthing settings to:\n{}", p.display())
                                        };
                                        MessageBoxW(
                                            hwnd,
                                            wide(&msg).as_ptr(),
                                            wide(tr(is_zh, "Export Settings — Lighthing", "导出配置 — Lighthing")).as_ptr(),
                                            MB_OK | MB_ICONINFORMATION,
                                        );
                                    }
                                    Err(e) => {
                                        let msg = format!("Failed to export {}:\n{e}", p.display());
                                        MessageBoxW(
                                            hwnd,
                                            wide(&msg).as_ptr(),
                                            wide(tr(is_zh, "Export Settings — Lighthing", "导出配置 — Lighthing")).as_ptr(),
                                            MB_OK | MB_ICONERROR,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    ID_BTN_DEFAULTS => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            st.cfg = AppConfig::default();
                            st.run_at_startup = false;
                            st.folder_context_menu = false;
                            st.file_assoc_registered = false;
                            st.media_context_menu = false;
                            st.start_menu_shortcut = false;
                            st.desktop_shortcut = false;
                            mark_dirty(&mut st);
                            sync_all_controls_from_cfg(&mut st);
                        }
                    }
                    ID_BTN_APPLY => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            submit_options(&mut st, false);
                        }
                    }
                    ID_BTN_OK => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            submit_options(&mut st, true);
                        }
                        DestroyWindow(hwnd);
                    }
                    ID_BTN_CANCEL => {
                        DestroyWindow(hwnd);
                    }
                    _ => {
                        if !win.syncing_ui.get() && (code == CBN_SELCHANGE || code == EN_CHANGE || code == 0) {
                            if let Ok(mut st) = win.state.try_borrow_mut() {
                                mark_dirty(&mut st);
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
                drop(win);
                if let Some(taken) = take_window_rc::<OptionsWindow>(hwnd) {
                    let cleanup_info = taken.state.try_borrow().ok().map(|st| {
                        (
                            st.closed_via_ok,
                            st.owner,
                            [
                                st.hwnd_hk_toggle,
                                st.hwnd_hk_show,
                                st.hwnd_hk_new,
                                st.hwnd_hk_app,
                                st.hwnd_kb_cmd_edit,
                            ],
                        )
                    });
                    if let Some((closed_via_ok, owner, hk_edits)) = cleanup_info {
                        if !closed_via_ok {
                            PostMessageW(owner, WM_OPTIONS_APPLIED, 0, 0);
                        }
                        for h_ed in hk_edits {
                            if !h_ed.is_null() {
                                unregister_hotkey_capture_edit(h_ed);
                            }
                        }
                    }
                    drop(taken);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }))
    .unwrap_or(0)
}

use windows_sys::Win32::Foundation::RECT as RECT_ALIAS;

unsafe fn pick_settings_import_file(owner: HWND) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let filter: Vec<u16> = "Settings (*.ini;*.json)\0*.ini;*.json\0Everything Config (Everything.ini)\0Everything.ini\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "Import Settings — Lighthing\0".encode_utf16().collect();
    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if GetOpenFileNameW(&mut ofn) != 0 {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
    } else {
        None
    }
}

unsafe fn pick_settings_export_file(owner: HWND) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let def_name: Vec<u16> = "lighthing-settings.ini".encode_utf16().collect();
    buf[..def_name.len()].copy_from_slice(&def_name);
    let filter: Vec<u16> = "Lighthing Settings (*.ini)\0*.ini\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "Export Settings — Lighthing\0".encode_utf16().collect();
    let def_ext: Vec<u16> = "ini\0".encode_utf16().collect();
    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.lpstrDefExt = def_ext.as_ptr();
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if GetSaveFileNameW(&mut ofn) != 0 {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
    } else {
        None
    }
}

pub fn open_options_window(
    parent: HWND,
    cfg: &AppConfig,
    initial_tab: OptionsTab,
    dark: bool,
    i18n: &I18n,
) {
    if let Some(existing) = find_existing_dialog("options") {
        unsafe {
            if let Some(win) = clone_window_rc::<OptionsWindow>(existing) {
                show_tab(&win, initial_tab as usize);
            }
            ShowWindow(existing, SW_SHOW);
            SetForegroundWindow(existing);
        }
        return;
    }

    let hinst = unsafe { GetModuleHandleW(null()) };
    let cls_name = wide(CLS_OPTIONS);
    REG_OPTIONS_CLS.call_once(|| unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(options_wnd_proc),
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

    let pal = ThemePalette::for_mode(dark, cfg.highlight_style);
    let dpi = crate::theme::window_dpi(parent);
    let win_w = scale(780, dpi);
    let win_h = scale(610, dpi);
    let is_zh = i18n.lang_code().starts_with("zh");

    let tab_titles: [String; NUM_PAGES] = [
        i18n.t("opt.tab.general").to_string(),
        i18n.t("opt.tab.ui").to_string(),
        i18n.t("opt.tab.home").to_string(),
        i18n.t("opt.tab.search").to_string(),
        i18n.t("opt.tab.results").to_string(),
        i18n.t("opt.tab.app_launcher").to_string(),
        i18n.t("opt.tab.fonts_colors").to_string(),
        i18n.t("opt.tab.preview").to_string(),
        i18n.t("opt.tab.context_menu").to_string(),
        i18n.t("opt.tab.keyboard").to_string(),
        i18n.t("opt.tab.history").to_string(),
        i18n.t("opt.tab.indexes").to_string(),
        i18n.t("opt.tab.ntfs").to_string(),
        i18n.t("opt.tab.folders").to_string(),
        i18n.t("opt.tab.file_lists").to_string(),
        i18n.t("opt.tab.exclude").to_string(),
        i18n.t("opt.tab.advanced").to_string(),
    ];

    let run_at_startup = is_run_at_startup();
    let folder_context_menu = is_folder_context_menu_enabled();
    let file_assoc_registered = crate::file_assoc::is_file_assoc_registered();
    let media_context_menu = crate::file_assoc::is_media_context_menu_enabled();
    let start_menu_shortcut = is_start_menu_shortcut_installed();
    let desktop_shortcut = is_desktop_shortcut_installed();

    let chrome = Rc::new(Cell::new(OptionsChrome::empty()));
    let syncing_ui = Rc::new(Cell::new(false));
    let mut init_win = Some(Rc::new(OptionsWindow {
        chrome: Rc::clone(&chrome),
        syncing_ui: Rc::clone(&syncing_ui),
        state: RefCell::new(OptionsState {
            owner: parent,
            hwnd: null_mut(),
            dark,
            is_zh,
            pal,
            chrome,
            syncing_ui,
            font: null_mut(),
            font_bold: null_mut(),
            brush_bg: unsafe { CreateSolidBrush(pal.win_bg) },
            brush_edit: unsafe { CreateSolidBrush(pal.edit_bg) },
            cfg: cfg.clone(),
            run_at_startup,
            orig_run_at_startup: run_at_startup,
            folder_context_menu,
            orig_folder_context_menu: folder_context_menu,
            file_assoc_registered,
            orig_file_assoc_registered: file_assoc_registered,
            media_context_menu,
            orig_media_context_menu: media_context_menu,
            start_menu_shortcut,
            orig_start_menu_shortcut: start_menu_shortcut,
            desktop_shortcut,
            orig_desktop_shortcut: desktop_shortcut,
            active_tab: initial_tab as usize,
            active_global_slot: 0,
            selected_cmd_idx: Some(0),
            selected_ctx_item: 0,
            selected_color_item: 0,
            selected_ntfs_idx: 0,
            kb_append_next: false,
            ntfs_volumes: Vec::new(),
            ntfs_volumes_loaded: false,
            custom_colors: [0x00FF_FFFF; 16],
            brush_swatch: null_mut(),
            dirty: false,
            closed_via_ok: false,
            tab_titles,
            hwnd_cat: null_mut(),
            hwnd_page_title: null_mut(),
            hwnd_apply: null_mut(),
            page_ctrls: Default::default(),
            page_created: [false; NUM_PAGES],
            prev_shown_tab: None,
            layout_dpi: 96,
            layout_px: 0,
            layout_pw: 0,
            layout_top_y: 0,
            layout_body_h: 0,
            layout_pad: 0,
            hwnd_lang: null_mut(),
            hwnd_quick_mode: null_mut(),
            hwnd_startup: null_mut(),
            hwnd_ime: null_mut(),
            hwnd_pinyin: null_mut(),
            hwnd_quick_col: null_mut(),
            hwnd_auto_update: null_mut(),
            hwnd_update_interval: null_mut(),
            hwnd_check_update_now: null_mut(),
            hwnd_run_admin: null_mut(),
            hwnd_folder_ctx: null_mut(),
            hwnd_file_assoc: null_mut(),
            hwnd_media_ctx: null_mut(),
            hwnd_default_apps_btn: null_mut(),
            hwnd_start_menu_lnk: null_mut(),
            hwnd_desktop_lnk: null_mut(),
            hwnd_theme: null_mut(),
            hwnd_hl: null_mut(),
            hwnd_sb: null_mut(),
            hwnd_ontop: null_mut(),
            hwnd_filter_pos: null_mut(),
            hwnd_filter_ind: null_mut(),
            hwnd_menu_bar: null_mut(),
            hwnd_status_bar: null_mut(),
            hwnd_shortcut_osd: null_mut(),
            hwnd_osd_slider: null_mut(),
            hwnd_osd_opacity_edit: null_mut(),
            hwnd_ui_run_bg: null_mut(),
            hwnd_ui_tray_icon: null_mut(),
            hwnd_ui_single_tray: null_mut(),
            hwnd_ui_new_win_tray: null_mut(),
            hwnd_win_opacity_slider: null_mut(),
            hwnd_win_opacity_edit: null_mut(),
            hwnd_home_case: null_mut(),
            hwnd_home_whole: null_mut(),
            hwnd_home_path: null_mut(),
            hwnd_home_regex: null_mut(),
            hwnd_home_pinyin: null_mut(),
            hwnd_home_filter: null_mut(),
            hwnd_home_sort: null_mut(),
            hwnd_home_search: null_mut(),
            hwnd_home_boost_hist: null_mut(),
            hwnd_src_as_type: null_mut(),
            hwnd_src_delay: null_mut(),
            hwnd_src_sel_click: null_mut(),
            hwnd_src_focus_act: null_mut(),
            hwnd_src_whole_wc: null_mut(),
            hwnd_src_lit_ops: null_mut(),
            hwnd_src_slashes: null_mut(),
            hwnd_src_date_kw: null_mut(),
            hwnd_src_op_prec: null_mut(),
            hwnd_scroll: null_mut(),
            hwnd_future_mtime: null_mut(),
            hwnd_close_exec: null_mut(),
            hwnd_enter_top: null_mut(),
            hwnd_quote_path: null_mut(),
            hwnd_folders_first: null_mut(),
            hwnd_res_hide_empty: null_mut(),
            hwnd_res_clear_sel: null_mut(),
            hwnd_res_dbl_path: null_mut(),
            hwnd_res_ren_skip_ext: null_mut(),
            hwnd_res_date_desc: null_mut(),
            hwnd_res_size_desc: null_mut(),
            hwnd_res_full_row: null_mut(),
            hwnd_res_alt_row: null_mut(),
            hwnd_res_single_click: null_mut(),
            hwnd_app_sort_run_count: null_mut(),
            hwnd_app_portable_exts: null_mut(),
            hwnd_app_excl_patterns: null_mut(),
            hwnd_app_supp_limit: null_mut(),
            hwnd_app_inc_run_hist: null_mut(),
            hwnd_app_excl_kbuild: null_mut(),
            hwnd_app_show_script_ext: null_mut(),
            hwnd_app_preserve_ver: null_mut(),
            hwnd_fc_font_family: null_mut(),
            hwnd_font_size: null_mut(),
            hwnd_fc_color_list: null_mut(),
            hwnd_fc_swatch: null_mut(),
            hwnd_fc_hex: null_mut(),
            hwnd_prv_show: null_mut(),
            hwnd_prv_dock: null_mut(),
            hwnd_prv_shell: null_mut(),
            hwnd_prv_fit: null_mut(),
            hwnd_prv_wrap: null_mut(),
            hwnd_prv_hover: null_mut(),
            hwnd_prv_width: null_mut(),
            hwnd_prv_height: null_mut(),
            hwnd_prv_maxkb: null_mut(),
            hwnd_ctx_mode: null_mut(),
            hwnd_ctx_warmup: null_mut(),
            hwnd_ctx_terminal: null_mut(),
            hwnd_ctx_item_list: null_mut(),
            hwnd_ctx_item_vis: null_mut(),
            hwnd_hk_toggle: null_mut(),
            hwnd_hk_show: null_mut(),
            hwnd_hk_new: null_mut(),
            hwnd_hk_app: null_mut(),
            hwnd_mod_ctrl: null_mut(),
            hwnd_mod_alt: null_mut(),
            hwnd_mod_shift: null_mut(),
            hwnd_mod_win: null_mut(),
            hwnd_kb_filter: null_mut(),
            hwnd_kb_list: null_mut(),
            hwnd_kb_cmd_edit: null_mut(),
            hwnd_hist_enable_run: null_mut(),
            hwnd_hist_enable_search: null_mut(),
            hwnd_hist_max_search: null_mut(),
            hwnd_idx_mode: null_mut(),
            hwnd_idx_live: null_mut(),
            hwnd_idx_drives: null_mut(),
            hwnd_idx_db_loc: null_mut(),
            hwnd_ntfs_auto: null_mut(),
            hwnd_ntfs_list: null_mut(),
            hwnd_ntfs_include: null_mut(),
            hwnd_ntfs_monitor: null_mut(),
            hwnd_fld_list: null_mut(),
            hwnd_fld_interval: null_mut(),
            hwnd_efu_list: null_mut(),
            hwnd_excl_en: null_mut(),
            hwnd_excl_hidden: null_mut(),
            hwnd_excl_folders_list: null_mut(),
            hwnd_excl_pat_edit: null_mut(),
            hwnd_excl_include_only: null_mut(),
            hwnd_excl_files: null_mut(),
            hwnd_adv_burst_en: null_mut(),
            hwnd_adv_track_size: null_mut(),
            hwnd_adv_coalesce: null_mut(),
            hwnd_adv_burst_ops: null_mut(),
            hwnd_adv_burst_settle: null_mut(),
            hwnd_adv_burst_max: null_mut(),
            hwnd_adv_mod_ms: null_mut(),
            hwnd_adv_cpu_throttle: null_mut(),
            hwnd_adv_cpu_defer: null_mut(),
            hwnd_adv_idle_compact: null_mut(),
        }),
    }));

    unsafe {
        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            wide(i18n.t("opt.title")).as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
            0,
            0,
            win_w,
            win_h,
            parent,
            null_mut(),
            hinst,
            (&mut init_win as *mut Option<Rc<OptionsWindow>>) as *const _,
        );
        if hwnd.is_null() {
            drop(init_win);
            return;
        }
        register_modeless_hwnd("options", hwnd);
        center_on_parent(hwnd, parent, win_w, win_h);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
}
