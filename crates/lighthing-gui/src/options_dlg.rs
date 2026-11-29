use std::fs;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Once;

use lighthing_core::StorageMode;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, SetBkColor, SetTextColor, HBRUSH, HDC, HFONT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
    OPENFILENAMEW,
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
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect,
    GetWindowLongPtrW, LoadCursorW, MessageBoxW, PostMessageW, RegisterClassExW, SendMessageW,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowTextW, ShowWindow, BM_GETCHECK, BM_SETCHECK,
    BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL,
    CBN_SELCHANGE, CBS_DROPDOWNLIST, CREATESTRUCTW, DLGC_WANTALLKEYS, EN_CHANGE, EN_SETFOCUS,
    ES_AUTOHSCROLL, ES_CENTER, ES_NUMBER, ES_READONLY, GWLP_USERDATA, GWLP_WNDPROC, IDC_ARROW,
    LB_ADDSTRING, LB_GETCURSEL, LB_SETCURSEL, LBN_SELCHANGE, LBS_NOINTEGRALHEIGHT, LBS_NOTIFY,
    MB_ICONERROR, MB_ICONINFORMATION, MB_OK, SW_HIDE, SW_SHOW, WM_APP, WM_CHAR, WM_CLOSE,
    WM_COMMAND, WM_CREATE, WM_CTLCOLORBTN, WM_CTLCOLORDLG, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX,
    WM_CTLCOLORSTATIC, WM_ERASEBKGND, WM_GETDLGCODE, WM_KEYDOWN, WM_NCDESTROY, WM_NOTIFY,
    WM_SETFONT, WM_SYSCHAR, WM_SYSKEYDOWN, WNDCLASSEXW, WNDPROC, WS_CAPTION, WS_CHILD,
    WS_CLIPCHILDREN, WS_EX_CLIENTEDGE, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    WS_VSCROLL,
};

use crate::config::{
    is_run_at_startup, AppConfig, EnterScrollAlign, HighlightStyle, KeyChord, PreviewDock,
    ShortcutConfig, SidePos, StatusBarStyle, ThemeMode,
};
use crate::dialogs::{
    center_on_parent, edit_text, find_existing_dialog, register_hotkey_capture_edit,
    register_modeless_hwnd, unregister_hotkey_capture_edit, unregister_modeless_hwnd,
};
use crate::i18n::I18n;
use crate::theme::{
    apply_combobox_theme, apply_control_theme, apply_listview_theme, apply_window_dark_mode,
    create_ui_font, create_ui_font_bold, load_app_icon, scale, wide, ThemePalette,
};

const BST_UNCHECKED: WPARAM = 0;
const BST_CHECKED: WPARAM = 1;

pub const WM_OPTIONS_APPLIED: u32 = WM_APP + 18;

pub struct OptionsResult {
    pub cfg: AppConfig,
    pub run_at_startup: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum OptionsTab {
    General = 0,
    Keyboard = 1,
    Preview = 2,
    Indexes = 3,
}

const CLS_OPTIONS: &str = "LighthingOptionsDlg";
static REG_OPTIONS_CLS: Once = Once::new();
static ORIG_OPT_HK_PROC: AtomicIsize = AtomicIsize::new(0);

const ID_CAT_LIST: usize = 1001;
const ID_BTN_DEFAULTS: usize = 1002;
const ID_BTN_OK: usize = 1003;
const ID_BTN_CANCEL: usize = 1004;
const ID_BTN_APPLY: usize = 1005;
const ID_BTN_IMPORT: usize = 1006;
const ID_BTN_EXPORT: usize = 1007;

// General tab
const ID_GEN_LANG: usize = 1101;
const ID_GEN_THEME: usize = 1102;
const ID_GEN_HL: usize = 1103;
const ID_GEN_SB: usize = 1104;
const ID_GEN_SCROLL: usize = 1105;
const ID_GEN_FONT_SIZE: usize = 1112;
const ID_GEN_STARTUP: usize = 1106;
const ID_GEN_IME: usize = 1107;
const ID_GEN_CLOSE_EXEC: usize = 1108;
const ID_GEN_ENTER_TOP: usize = 1109;
const ID_GEN_QUOTE_PATH: usize = 1110;
const ID_GEN_FOLDERS_FIRST: usize = 1111;
const ID_GEN_FILTER_POS: usize = 1113;
const ID_GEN_SHORTCUT_OSD: usize = 1114;

// Keyboard tab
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

// Preview tab
const ID_PRV_SHOW: usize = 1301;
const ID_PRV_SHELL: usize = 1302;
const ID_PRV_FIT_PATH: usize = 1303;
const ID_PRV_WIDTH: usize = 1304;
const ID_PRV_MAXKB: usize = 1305;
const ID_PRV_DOCK: usize = 1306;
const ID_PRV_HEIGHT: usize = 1307;
const ID_PRV_WRAP: usize = 1308;
const ID_PRV_HOVER: usize = 1309;

// Indexes & Exclude tab
const ID_IDX_MODE: usize = 1401;
const ID_IDX_LIVE: usize = 1402;
const ID_IDX_DRIVES: usize = 1403;
const ID_IDX_EXCL_EN: usize = 1404;
const ID_IDX_EXCL_HIDDEN: usize = 1405;
const ID_IDX_EXCL_FILES: usize = 1406;
const ID_IDX_EXCL_FOLDERS: usize = 1407;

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

struct OptionsState {
    owner: HWND,
    hwnd: HWND,
    dark: bool,
    pal: ThemePalette,
    font: HFONT,
    font_bold: HFONT,
    brush_bg: HBRUSH,
    brush_edit: HBRUSH,
    cfg: AppConfig,
    run_at_startup: bool,
    active_tab: usize,
    active_global_slot: usize, // 0 = toggle, 1 = show, 2 = new
    selected_cmd_idx: Option<usize>,
    dirty: bool,
    syncing_ui: bool,
    closed_via_ok: bool,

    tab_titles: [String; 4],

    hwnd_cat: HWND,
    hwnd_page_title: HWND,
    hwnd_apply: HWND,

    page_ctrls: [Vec<HWND>; 4],

    // General
    hwnd_lang: HWND,
    hwnd_theme: HWND,
    hwnd_hl: HWND,
    hwnd_sb: HWND,
    hwnd_scroll: HWND,
    hwnd_filter_pos: HWND,
    hwnd_font_size: HWND,
    hwnd_startup: HWND,
    hwnd_ime: HWND,
    hwnd_close_exec: HWND,
    hwnd_enter_top: HWND,
    hwnd_quote_path: HWND,
    hwnd_folders_first: HWND,
    hwnd_shortcut_osd: HWND,

    // Keyboard
    hwnd_hk_toggle: HWND,
    hwnd_hk_show: HWND,
    hwnd_hk_new: HWND,
    hwnd_mod_ctrl: HWND,
    hwnd_mod_alt: HWND,
    hwnd_mod_shift: HWND,
    hwnd_mod_win: HWND,
    hwnd_kb_filter: HWND,
    hwnd_kb_list: HWND,
    hwnd_kb_cmd_edit: HWND,

    // Preview
    hwnd_prv_show: HWND,
    hwnd_prv_dock: HWND,
    hwnd_prv_shell: HWND,
    hwnd_prv_fit: HWND,
    hwnd_prv_wrap: HWND,
    hwnd_prv_hover: HWND,
    hwnd_prv_width: HWND,
    hwnd_prv_height: HWND,
    hwnd_prv_maxkb: HWND,

    // Indexes
    hwnd_idx_mode: HWND,
    hwnd_idx_live: HWND,
    hwnd_idx_drives: HWND,
    hwnd_idx_excl_en: HWND,
    hwnd_idx_excl_hidden: HWND,
    hwnd_idx_excl_files: HWND,
    hwnd_idx_excl_folders: HWND,
}

fn global_slot_ref(cfg: &AppConfig, slot: usize) -> &str {
    match slot {
        1 => &cfg.global_hotkey_show,
        2 => &cfg.global_hotkey_new,
        _ => &cfg.global_hotkey,
    }
}

fn global_slot_set(cfg: &mut AppConfig, slot: usize, val: String) {
    match slot {
        1 => cfg.global_hotkey_show = val,
        2 => cfg.global_hotkey_new = val,
        _ => cfg.global_hotkey = val,
    }
}

fn fmt_hotkey_display(spec: &str) -> String {
    match KeyChord::parse(spec) {
        Some(ch) => ch.format(),
        None => String::new(),
    }
}

unsafe fn sync_keyboard_controls(st: &mut OptionsState) {
    st.syncing_ui = true;
    SetWindowTextW(st.hwnd_hk_toggle, wide(&fmt_hotkey_display(&st.cfg.global_hotkey)).as_ptr());
    SetWindowTextW(st.hwnd_hk_show, wide(&fmt_hotkey_display(&st.cfg.global_hotkey_show)).as_ptr());
    SetWindowTextW(st.hwnd_hk_new, wide(&fmt_hotkey_display(&st.cfg.global_hotkey_new)).as_ptr());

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
    st.syncing_ui = false;
}

unsafe fn populate_command_list(st: &mut OptionsState) {
    let filter = edit_text(st.hwnd_kb_filter).trim().to_ascii_lowercase();
    SendMessageW(st.hwnd_kb_list, LVM_DELETEALLITEMS, 0, 0);

    let mut first_row: Option<i32> = None;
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
                first_row = Some(inserted);
            }
            if st.selected_cmd_idx == Some(cmd_idx) {
                matched_sel_row = Some(inserted);
            }
        }
        row += 1;
    }

    if let Some(target_row) = matched_sel_row.or(first_row) {
        let mut st_lvi: LVITEMW = std::mem::zeroed();
        st_lvi.mask = LVIF_STATE;
        st_lvi.stateMask = LVIS_SELECTED | LVIS_FOCUSED;
        st_lvi.state = LVIS_SELECTED | LVIS_FOCUSED;
        SendMessageW(st.hwnd_kb_list, LVM_SETITEMSTATE, target_row as usize, &st_lvi as *const _ as LPARAM);
    }
}

unsafe fn sync_all_controls_from_cfg(st: &mut OptionsState) {
    st.syncing_ui = true;
    // General
    let lang_idx = if st.cfg.language.eq_ignore_ascii_case("en-US") {
        1
    } else if st.cfg.language.eq_ignore_ascii_case("zh-CN") {
        2
    } else {
        0
    };
    SendMessageW(st.hwnd_lang, CB_SETCURSEL, lang_idx, 0);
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
    let sc_idx = match st.cfg.enter_scroll_align {
        EnterScrollAlign::Top => 0,
        EnterScrollAlign::Center => 1,
        EnterScrollAlign::Bottom => 2,
    };
    SendMessageW(st.hwnd_scroll, CB_SETCURSEL, sc_idx, 0);
    let fpos_idx = if !st.cfg.show_filter_bar {
        0
    } else if st.cfg.filter_position == SidePos::Left {
        1
    } else {
        2
    };
    SendMessageW(st.hwnd_filter_pos, CB_SETCURSEL, fpos_idx, 0);
    let fs_idx = (st.cfg.ui_font_size - 10).clamp(0, 4) as usize;
    SendMessageW(st.hwnd_font_size, CB_SETCURSEL, fs_idx, 0);

    let set_chk = |h: HWND, b: bool| {
        SendMessageW(h, BM_SETCHECK, if b { BST_CHECKED } else { BST_UNCHECKED }, 0);
    };
    set_chk(st.hwnd_startup, st.run_at_startup);
    set_chk(st.hwnd_ime, st.cfg.ime_default_off);
    set_chk(st.hwnd_close_exec, st.cfg.close_window_on_execute);
    set_chk(st.hwnd_enter_top, st.cfg.run_count_enter_top);
    set_chk(st.hwnd_quote_path, st.cfg.double_quote_copy_path);
    set_chk(st.hwnd_folders_first, st.cfg.folders_first);
    set_chk(st.hwnd_shortcut_osd, st.cfg.show_shortcut_osd);

    // Preview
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

    // Indexes
    let mode_idx = if st.cfg.storage_mode == StorageMode::InMemory { 1 } else { 0 };
    SendMessageW(st.hwnd_idx_mode, CB_SETCURSEL, mode_idx, 0);
    set_chk(st.hwnd_idx_live, st.cfg.auto_refresh);
    SetWindowTextW(st.hwnd_idx_drives, wide(&st.cfg.watched_drives).as_ptr());
    set_chk(st.hwnd_idx_excl_en, st.cfg.exclude.enable_exclude);
    set_chk(st.hwnd_idx_excl_hidden, st.cfg.exclude.exclude_hidden_and_system);
    SetWindowTextW(st.hwnd_idx_excl_files, wide(&st.cfg.exclude.exclude_files).as_ptr());
    SetWindowTextW(
        st.hwnd_idx_excl_folders,
        wide(&st.cfg.exclude.exclude_folders.join("|")).as_ptr(),
    );

    st.syncing_ui = false;
    sync_keyboard_controls(st);
    populate_command_list(st);
}

unsafe fn read_controls_into_cfg(st: &mut OptionsState) {
    let l_idx = SendMessageW(st.hwnd_lang, CB_GETCURSEL, 0, 0);
    st.cfg.language = match l_idx {
        1 => String::from("en-US"),
        2 => String::from("zh-CN"),
        _ => String::from("auto"),
    };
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
    st.cfg.enter_scroll_align = match SendMessageW(st.hwnd_scroll, CB_GETCURSEL, 0, 0) {
        0 => EnterScrollAlign::Top,
        2 => EnterScrollAlign::Bottom,
        _ => EnterScrollAlign::Center,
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
    let fs_sel = SendMessageW(st.hwnd_font_size, CB_GETCURSEL, 0, 0);
    if (0..=4).contains(&fs_sel) {
        st.cfg.ui_font_size = 10 + fs_sel as i32;
    }

    let get_chk = |h: HWND| SendMessageW(h, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
    st.run_at_startup = get_chk(st.hwnd_startup);
    st.cfg.ime_default_off = get_chk(st.hwnd_ime);
    st.cfg.close_window_on_execute = get_chk(st.hwnd_close_exec);
    st.cfg.run_count_enter_top = get_chk(st.hwnd_enter_top);
    st.cfg.double_quote_copy_path = get_chk(st.hwnd_quote_path);
    st.cfg.folders_first = get_chk(st.hwnd_folders_first);
    st.cfg.show_shortcut_osd = get_chk(st.hwnd_shortcut_osd);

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
    st.cfg.exclude.enable_exclude = get_chk(st.hwnd_idx_excl_en);
    st.cfg.exclude.exclude_hidden_and_system = get_chk(st.hwnd_idx_excl_hidden);
    st.cfg.exclude.exclude_files = edit_text(st.hwnd_idx_excl_files).trim().to_string();
    st.cfg.exclude.exclude_folders = edit_text(st.hwnd_idx_excl_folders)
        .split(['|', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
}

unsafe fn show_tab(st: &mut OptionsState, tab: usize) {
    let tab = tab.min(3);
    st.active_tab = tab;
    SendMessageW(st.hwnd_cat, LB_SETCURSEL, tab, 0);
    SetWindowTextW(st.hwnd_page_title, wide(&st.tab_titles[tab]).as_ptr());
    for (idx, ctrls) in st.page_ctrls.iter().enumerate() {
        let cmd = if idx == tab { SW_SHOW } else { SW_HIDE };
        for &h in ctrls {
            ShowWindow(h, cmd);
        }
    }
}

unsafe fn mark_dirty(st: &mut OptionsState) {
    if !st.syncing_ui && !st.dirty {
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
) -> LRESULT {
    match msg {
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
            let win = GetKeyState(VK_LWIN as i32) < 0 || GetKeyState(VK_RWIN as i32) < 0;
            let dlg_hwnd = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as HWND;
            if !dlg_hwnd.is_null() {
                let st_ptr = GetWindowLongPtrW(dlg_hwnd, GWLP_USERDATA) as *mut OptionsState;
                if !st_ptr.is_null() {
                    let st = &mut *st_ptr;
                    if vk == VK_ESCAPE && !ctrl && !alt && !shift && !win {
                        DestroyWindow(dlg_hwnd);
                        return 0;
                    }
                    let cid = windows_sys::Win32::UI::WindowsAndMessaging::GetDlgCtrlID(hwnd) as usize;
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
                                (desc.set)(&mut st.cfg.shortcuts, fmt);
                                mark_dirty(st);
                                sync_keyboard_controls(st);
                                populate_command_list(st);
                            }
                        }
                    } else {
                        let slot = match cid {
                            ID_KB_SHOW_EDIT => 1,
                            ID_KB_NEW_EDIT => 2,
                            _ => 0,
                        };
                        st.active_global_slot = slot;
                        // Preserve Win modifier if user toggled the Win checkbox ahead of pressing the key
                        let keep_win = win
                            || SendMessageW(st.hwnd_mod_win, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                        let ch = KeyChord {
                            ctrl,
                            alt,
                            shift,
                            win: keep_win,
                            vk,
                        };
                        global_slot_set(&mut st.cfg, slot, ch.format());
                        mark_dirty(st);
                        sync_keyboard_controls(st);
                    }
                }
            }
            return 0;
        }
        _ => {}
    }
    let orig = ORIG_OPT_HK_PROC.load(Ordering::Acquire);
    if orig != 0 {
        let f = std::mem::transmute::<isize, WNDPROC>(orig);
        CallWindowProcW(f, hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

unsafe fn submit_options(st: &mut OptionsState, close_after: bool) {
    read_controls_into_cfg(st);
    st.closed_via_ok = close_after;
    st.dirty = false;
    if !st.hwnd_apply.is_null() {
        EnableWindow(st.hwnd_apply, 0);
    }
    let res = Box::new(OptionsResult {
        cfg: st.cfg.clone(),
        run_at_startup: st.run_at_startup,
    });
    let wp = if close_after { 2 } else { 1 };
    PostMessageW(st.owner, WM_OPTIONS_APPLIED, wp, Box::into_raw(res) as LPARAM);
}

unsafe extern "system" fn options_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        let st_ptr = cs.lpCreateParams as *mut OptionsState;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);
        let st = &mut *st_ptr;
        st.hwnd = hwnd;

        let dpi = crate::theme::window_dpi(hwnd);
        let hinst = GetModuleHandleW(null());
        apply_window_dark_mode(hwnd, st.dark);
        st.font = create_ui_font(dpi);
        st.font_bold = create_ui_font_bold(dpi);

        let mut rc: RECT_ALIAS = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        let cw = rc.right - rc.left;
        let ch = rc.bottom - rc.top;
        let pad = scale(12, dpi);
        let nav_w = scale(146, dpi);
        let footer_h = scale(42, dpi);
        let body_h = (ch - pad * 2 - footer_h).max(scale(260, dpi));

        st.hwnd_cat = CreateWindowExW(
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
        SendMessageW(st.hwnd_cat, WM_SETFONT, st.font as WPARAM, 1);
        apply_control_theme(st.hwnd_cat, st.dark);
        for title in &st.tab_titles {
            SendMessageW(st.hwnd_cat, LB_ADDSTRING, 0, wide(title).as_ptr() as LPARAM);
        }

        let px = pad * 2 + nav_w;
        let pw = (cw - px - pad).max(scale(320, dpi));
        st.hwnd_page_title = CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide(&st.tab_titles[st.active_tab]).as_ptr(),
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
        SendMessageW(st.hwnd_page_title, WM_SETFONT, st.font_bold as WPARAM, 1);

        let make_lbl = |x: i32, y: i32, w: i32, h: i32, text: &str, page: usize, list: &mut [Vec<HWND>; 4]| -> HWND {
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
            SendMessageW(h_ctrl, WM_SETFONT, st.font as WPARAM, 1);
            list[page].push(h_ctrl);
            h_ctrl
        };
        let make_combo = |id: usize, x: i32, y: i32, w: i32, items: &[&str], page: usize, list: &mut [Vec<HWND>; 4]| -> HWND {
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
            SendMessageW(h_ctrl, WM_SETFONT, st.font as WPARAM, 1);
            apply_combobox_theme(h_ctrl, st.dark);
            for it in items {
                SendMessageW(h_ctrl, CB_ADDSTRING, 0, wide(it).as_ptr() as LPARAM);
            }
            list[page].push(h_ctrl);
            h_ctrl
        };
        let make_chk = |id: usize, x: i32, y: i32, w: i32, title: &str, page: usize, list: &mut [Vec<HWND>; 4]| -> HWND {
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
            SendMessageW(h_ctrl, WM_SETFONT, st.font as WPARAM, 1);
            apply_control_theme(h_ctrl, st.dark);
            list[page].push(h_ctrl);
            h_ctrl
        };
        let make_edit = |id: usize, x: i32, y: i32, w: i32, h: i32, extra_style: u32, page: usize, list: &mut [Vec<HWND>; 4]| -> HWND {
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
            SendMessageW(h_ctrl, WM_SETFONT, st.font as WPARAM, 1);
            apply_control_theme(h_ctrl, st.dark);
            list[page].push(h_ctrl);
            h_ctrl
        };
        let make_btn = |id: usize, x: i32, y: i32, w: i32, h: i32, title: &str, page: Option<usize>, is_def: bool, list: &mut [Vec<HWND>; 4]| -> HWND {
            let style = WS_CHILD
                | WS_TABSTOP
                | if page.is_none() { WS_VISIBLE } else { 0 }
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
            SendMessageW(h_ctrl, WM_SETFONT, st.font as WPARAM, 1);
            apply_control_theme(h_ctrl, st.dark);
            if let Some(p) = page {
                list[p].push(h_ctrl);
            }
            h_ctrl
        };

        let mut ctrls: [Vec<HWND>; 4] = Default::default();
        let top_y = pad + scale(30, dpi);
        let lbl_w = scale(180, dpi);
        let ctrl_x = px + lbl_w + scale(8, dpi);
        let ctrl_w = (pw - lbl_w - scale(8, dpi)).max(scale(180, dpi));

        // --- Page 0: General ---
        let mut gy = top_y;
        let row_h = scale(28, dpi);
        make_lbl(px, gy + scale(3, dpi), lbl_w, scale(20, dpi), "Language:", 0, &mut ctrls);
        st.hwnd_lang = make_combo(ID_GEN_LANG, ctrl_x, gy, scale(220, dpi), &["System Default (Auto)", "English (en-US)", "简体中文 (zh-CN)"], 0, &mut ctrls);
        gy += row_h;

        make_lbl(px, gy + scale(3, dpi), lbl_w, scale(20, dpi), "Theme:", 0, &mut ctrls);
        st.hwnd_theme = make_combo(ID_GEN_THEME, ctrl_x, gy, scale(220, dpi), &["Follow System", "Dark", "Light"], 0, &mut ctrls);
        gy += row_h;

        make_lbl(px, gy + scale(3, dpi), lbl_w, scale(20, dpi), "UI Font Size:", 0, &mut ctrls);
        st.hwnd_font_size = make_combo(ID_GEN_FONT_SIZE, ctrl_x, gy, scale(220, dpi), &["10 px (Extra Compact)", "11 px (Compact / Everything)", "12 px (Standard)", "13 px (Medium)", "14 px (Large)"], 0, &mut ctrls);
        gy += row_h;

        make_lbl(px, gy + scale(3, dpi), lbl_w, scale(20, dpi), "Match Highlight Style:", 0, &mut ctrls);
        st.hwnd_hl = make_combo(ID_GEN_HL, ctrl_x, gy, scale(220, dpi), &["Subtle Bold + Tint", "Amber Highlight Block"], 0, &mut ctrls);
        gy += row_h;

        make_lbl(px, gy + scale(3, dpi), lbl_w, scale(20, dpi), "Status Bar Pill Style:", 0, &mut ctrls);
        st.hwnd_sb = make_combo(ID_GEN_SB, ctrl_x, gy, scale(220, dpi), &["Bottom Underline Accent", "Blue Pill", "Amber Orange Pill"], 0, &mut ctrls);
        gy += row_h;

        make_lbl(px, gy + scale(3, dpi), lbl_w, scale(20, dpi), "Enter Select Scroll:", 0, &mut ctrls);
        st.hwnd_scroll = make_combo(ID_GEN_SCROLL, ctrl_x, gy, scale(220, dpi), &["Top", "Center (Default)", "Bottom"], 0, &mut ctrls);
        gy += row_h;

        make_lbl(px, gy + scale(3, dpi), lbl_w, scale(20, dpi), "Filter Bar Position:", 0, &mut ctrls);
        st.hwnd_filter_pos = make_combo(ID_GEN_FILTER_POS, ctrl_x, gy, scale(220, dpi), &["Hidden (Default)", "Left", "Right"], 0, &mut ctrls);
        gy += row_h + scale(4, dpi);

        st.hwnd_startup = make_chk(ID_GEN_STARTUP, px, gy, pw, "Start Lighthing on Windows startup (minimized to tray)", 0, &mut ctrls);
        gy += scale(24, dpi);
        st.hwnd_ime = make_chk(ID_GEN_IME, px, gy, pw, "Disable IME by default in search box", 0, &mut ctrls);
        gy += scale(24, dpi);
        st.hwnd_close_exec = make_chk(ID_GEN_CLOSE_EXEC, px, gy, pw, "Hide window after opening an item", 0, &mut ctrls);
        gy += scale(24, dpi);
        st.hwnd_enter_top = make_chk(ID_GEN_ENTER_TOP, px, gy, pw, "Enter jumps to highest Run Count match when unselected", 0, &mut ctrls);
        gy += scale(24, dpi);
        st.hwnd_quote_path = make_chk(ID_GEN_QUOTE_PATH, px, gy, pw, "Wrap copied paths in double quotes", 0, &mut ctrls);
        gy += scale(24, dpi);
        st.hwnd_folders_first = make_chk(ID_GEN_FOLDERS_FIRST, px, gy, pw, "Always sort folders before files", 0, &mut ctrls);
        gy += scale(24, dpi);
        st.hwnd_shortcut_osd = make_chk(ID_GEN_SHORTCUT_OSD, px, gy, pw, "Show translucent shortcut OSD when holding Alt / Ctrl", 0, &mut ctrls);

        // --- Page 1: Keyboard (Everything-style) ---
        let mut ky = top_y;
        let hk_lbl_w = scale(152, dpi);
        let clr_w = scale(54, dpi);
        let hk_edit_x = px + hk_lbl_w + scale(6, dpi);
        let hk_edit_w = (pw - hk_lbl_w - clr_w - scale(14, dpi)).max(scale(150, dpi));
        let hk_clr_x = hk_edit_x + hk_edit_w + scale(6, dpi);
        let attach_hk_subclass = |h_ed: HWND| {
            SetWindowLongPtrW(h_ed, GWLP_USERDATA, hwnd as isize);
            register_hotkey_capture_edit(h_ed);
            let orig = SetWindowLongPtrW(h_ed, GWLP_WNDPROC, opt_hk_edit_proc as *const () as isize);
            if orig != 0 {
                let _ = ORIG_OPT_HK_PROC.compare_exchange(0, orig, Ordering::Release, Ordering::Relaxed);
            }
        };

        make_lbl(px, ky + scale(3, dpi), hk_lbl_w, scale(20, dpi), "Toggle window Hotkey:", 1, &mut ctrls);
        st.hwnd_hk_toggle = make_edit(ID_KB_TOGGLE_EDIT, hk_edit_x, ky, hk_edit_w, scale(23, dpi), (ES_READONLY | ES_CENTER) as u32, 1, &mut ctrls);
        attach_hk_subclass(st.hwnd_hk_toggle);
        make_btn(ID_KB_TOGGLE_CLR, hk_clr_x, ky, clr_w, scale(23, dpi), "Clear", Some(1), false, &mut ctrls);
        ky += scale(28, dpi);

        make_lbl(px, ky + scale(3, dpi), hk_lbl_w, scale(20, dpi), "Show window Hotkey:", 1, &mut ctrls);
        st.hwnd_hk_show = make_edit(ID_KB_SHOW_EDIT, hk_edit_x, ky, hk_edit_w, scale(23, dpi), (ES_READONLY | ES_CENTER) as u32, 1, &mut ctrls);
        attach_hk_subclass(st.hwnd_hk_show);
        make_btn(ID_KB_SHOW_CLR, hk_clr_x, ky, clr_w, scale(23, dpi), "Clear", Some(1), false, &mut ctrls);
        ky += scale(28, dpi);

        make_lbl(px, ky + scale(3, dpi), hk_lbl_w, scale(20, dpi), "New window Hotkey:", 1, &mut ctrls);
        st.hwnd_hk_new = make_edit(ID_KB_NEW_EDIT, hk_edit_x, ky, hk_edit_w, scale(23, dpi), (ES_READONLY | ES_CENTER) as u32, 1, &mut ctrls);
        attach_hk_subclass(st.hwnd_hk_new);
        make_btn(ID_KB_NEW_CLR, hk_clr_x, ky, clr_w, scale(23, dpi), "Clear", Some(1), false, &mut ctrls);
        ky += scale(28, dpi);

        let mw = scale(58, dpi);
        st.hwnd_mod_ctrl = make_chk(ID_KB_MOD_CTRL, hk_edit_x, ky, mw, "Ctrl", 1, &mut ctrls);
        st.hwnd_mod_alt = make_chk(ID_KB_MOD_ALT, hk_edit_x + mw, ky, mw - scale(6, dpi), "Alt", 1, &mut ctrls);
        st.hwnd_mod_shift = make_chk(ID_KB_MOD_SHIFT, hk_edit_x + mw * 2 - scale(6, dpi), ky, mw, "Shift", 1, &mut ctrls);
        st.hwnd_mod_win = make_chk(ID_KB_MOD_WIN, hk_edit_x + mw * 3 - scale(6, dpi), ky, mw - scale(4, dpi), "Win", 1, &mut ctrls);
        make_btn(ID_KB_WIN_GRAVE, hk_edit_x + mw * 4 - scale(8, dpi), ky, scale(70, dpi), scale(22, dpi), "Win+`", Some(1), false, &mut ctrls);
        ky += scale(28, dpi);

        make_lbl(px, ky + scale(3, dpi), hk_lbl_w, scale(20, dpi), "Show commands containing:", 1, &mut ctrls);
        st.hwnd_kb_filter = make_edit(ID_KB_FILTER, hk_edit_x, ky, pw - hk_lbl_w - scale(6, dpi), scale(22, dpi), 0, 1, &mut ctrls);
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
        SendMessageW(st.hwnd_kb_list, WM_SETFONT, st.font as WPARAM, 1);
        SendMessageW(
            st.hwnd_kb_list,
            LVM_SETEXTENDEDLISTVIEWSTYLE,
            0,
            (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as LPARAM,
        );
        apply_listview_theme(st.hwnd_kb_list, st.dark, &st.pal);
        let mut c0: LVCOLUMNW = std::mem::zeroed();
        let mut t0 = wide("Command");
        c0.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_FMT;
        c0.fmt = LVCFMT_LEFT;
        c0.cx = (pw - scale(165, dpi)).max(scale(200, dpi));
        c0.pszText = t0.as_mut_ptr();
        SendMessageW(st.hwnd_kb_list, LVM_INSERTCOLUMNW, 0, &c0 as *const _ as LPARAM);

        let mut c1: LVCOLUMNW = std::mem::zeroed();
        let mut t1 = wide("Shortcut");
        c1.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_FMT;
        c1.fmt = LVCFMT_LEFT;
        c1.cx = scale(140, dpi);
        c1.pszText = t1.as_mut_ptr();
        SendMessageW(st.hwnd_kb_list, LVM_INSERTCOLUMNW, 1, &c1 as *const _ as LPARAM);
        ctrls[1].push(st.hwnd_kb_list);

        make_lbl(px, cmd_row_y + scale(3, dpi), scale(110, dpi), scale(20, dpi), "Shortcut key:", 1, &mut ctrls);
        let cmd_ed_x = px + scale(114, dpi);
        let def_w = scale(64, dpi);
        let cmd_ed_w = (pw - scale(114, dpi) - clr_w - def_w - scale(12, dpi)).max(scale(140, dpi));
        st.hwnd_kb_cmd_edit = make_edit(ID_KB_CMD_EDIT, cmd_ed_x, cmd_row_y, cmd_ed_w, scale(23, dpi), (ES_READONLY | ES_CENTER) as u32, 1, &mut ctrls);
        attach_hk_subclass(st.hwnd_kb_cmd_edit);
        make_btn(ID_KB_CMD_CLR, cmd_ed_x + cmd_ed_w + scale(6, dpi), cmd_row_y, clr_w, scale(23, dpi), "Clear", Some(1), false, &mut ctrls);
        make_btn(ID_KB_CMD_DEF, cmd_ed_x + cmd_ed_w + clr_w + scale(12, dpi), cmd_row_y, def_w, scale(23, dpi), "Default", Some(1), false, &mut ctrls);

        // --- Page 2: Preview ---
        let mut py = top_y;
        st.hwnd_prv_show = make_chk(ID_PRV_SHOW, px, py, pw, "Show Preview Panel (Alt+Shift+Q)", 2, &mut ctrls);
        py += scale(28, dpi);

        make_lbl(px, py + scale(3, dpi), scale(210, dpi), scale(20, dpi), "Preview Panel Dock:", 2, &mut ctrls);
        st.hwnd_prv_dock = make_combo(ID_PRV_DOCK, px + scale(216, dpi), py, scale(180, dpi), &["Left (Default)", "Bottom", "Right"], 2, &mut ctrls);
        py += scale(28, dpi);

        st.hwnd_prv_shell = make_chk(ID_PRV_SHELL, px, py, pw, "Use Windows Preview Handler for PDF / Office / SVG (out-of-process)", 2, &mut ctrls);
        py += scale(26, dpi);
        st.hwnd_prv_fit = make_chk(ID_PRV_FIT_PATH, px, py, pw, "Auto-fit Path column to fill window width (no right black margin)", 2, &mut ctrls);
        py += scale(26, dpi);
        st.hwnd_prv_wrap = make_chk(ID_PRV_WRAP, px, py, pw, "Auto word-wrap long text / code lines", 2, &mut ctrls);
        py += scale(26, dpi);
        st.hwnd_prv_hover = make_chk(ID_PRV_HOVER, px, py, pw, "Show full-line tooltip on hover when truncated", 2, &mut ctrls);
        py += scale(30, dpi);

        make_lbl(px, py + scale(3, dpi), scale(210, dpi), scale(20, dpi), "Preview Panel width (px):", 2, &mut ctrls);
        st.hwnd_prv_width = make_edit(ID_PRV_WIDTH, px + scale(216, dpi), py, scale(90, dpi), scale(23, dpi), ES_NUMBER as u32, 2, &mut ctrls);
        py += scale(28, dpi);

        make_lbl(px, py + scale(3, dpi), scale(210, dpi), scale(20, dpi), "Preview Panel bottom height (px):", 2, &mut ctrls);
        st.hwnd_prv_height = make_edit(ID_PRV_HEIGHT, px + scale(216, dpi), py, scale(90, dpi), scale(23, dpi), ES_NUMBER as u32, 2, &mut ctrls);
        py += scale(28, dpi);

        make_lbl(px, py + scale(3, dpi), scale(210, dpi), scale(20, dpi), "Max Code / Text preview (KiB):", 2, &mut ctrls);
        st.hwnd_prv_maxkb = make_edit(ID_PRV_MAXKB, px + scale(216, dpi), py, scale(90, dpi), scale(23, dpi), ES_NUMBER as u32, 2, &mut ctrls);
        py += scale(34, dpi);

        make_lbl(
            px,
            py,
            pw,
            scale(56, dpi),
            "Memory policy: Code, text, images, and folders use Lighthing's fast built-in renderer (~1-2 MiB peak). Windows Shell handlers unload immediately on switch, hide, or close.",
            2,
            &mut ctrls,
        );

        // --- Page 3: Indexes & Exclude ---
        let mut iy = top_y;
        make_lbl(px, iy + scale(3, dpi), lbl_w, scale(20, dpi), "Storage Mode:", 3, &mut ctrls);
        st.hwnd_idx_mode = make_combo(ID_IDX_MODE, ctrl_x, iy, scale(220, dpi), &["Hybrid (Low RAM, Disk-Backed)", "In-RAM (Full Memory Cache)"], 3, &mut ctrls);
        iy += row_h + scale(2, dpi);

        st.hwnd_idx_live = make_chk(ID_IDX_LIVE, px, iy, pw, "Enable live NTFS / USN auto-refresh", 3, &mut ctrls);
        iy += scale(28, dpi);

        make_lbl(px, iy + scale(3, dpi), lbl_w, scale(20, dpi), "Watched drives:", 3, &mut ctrls);
        st.hwnd_idx_drives = make_edit(ID_IDX_DRIVES, ctrl_x, iy, ctrl_w, scale(23, dpi), 0, 3, &mut ctrls);
        iy += scale(32, dpi);

        st.hwnd_idx_excl_en = make_chk(ID_IDX_EXCL_EN, px, iy, pw, "Enable file/folder exclusions", 3, &mut ctrls);
        iy += scale(26, dpi);
        st.hwnd_idx_excl_hidden = make_chk(ID_IDX_EXCL_HIDDEN, px, iy, pw, "Exclude hidden and system files", 3, &mut ctrls);
        iy += scale(30, dpi);

        make_lbl(px, iy + scale(3, dpi), lbl_w, scale(20, dpi), "Exclude files:", 3, &mut ctrls);
        st.hwnd_idx_excl_files = make_edit(ID_IDX_EXCL_FILES, ctrl_x, iy, ctrl_w, scale(23, dpi), 0, 3, &mut ctrls);
        iy += scale(32, dpi);

        make_lbl(px, iy + scale(3, dpi), lbl_w, scale(20, dpi), "Exclude folders (|):", 3, &mut ctrls);
        st.hwnd_idx_excl_folders = make_edit(ID_IDX_EXCL_FOLDERS, ctrl_x, iy, ctrl_w, scale(23, dpi), 0, 3, &mut ctrls);

        st.page_ctrls = ctrls;

        // --- Bottom Bar ---
        let by = ch - pad - scale(28, dpi);
        let bw = scale(80, dpi);
        let bh = scale(28, dpi);
        let ibw = scale(84, dpi);
        make_btn(ID_BTN_IMPORT, pad, by, ibw, bh, "Import...", None, false, &mut st.page_ctrls);
        make_btn(ID_BTN_EXPORT, pad + ibw + scale(6, dpi), by, ibw, bh, "Export...", None, false, &mut st.page_ctrls);
        make_btn(ID_BTN_DEFAULTS, pad + (ibw + scale(6, dpi)) * 2, by, scale(96, dpi), bh, "Defaults", None, false, &mut st.page_ctrls);
        st.hwnd_apply = make_btn(ID_BTN_APPLY, cw - pad - bw, by, bw, bh, "Apply", None, false, &mut st.page_ctrls);
        EnableWindow(st.hwnd_apply, 0);
        make_btn(ID_BTN_CANCEL, cw - pad - bw * 2 - scale(8, dpi), by, bw, bh, "Cancel", None, false, &mut st.page_ctrls);
        make_btn(ID_BTN_OK, cw - pad - bw * 3 - scale(16, dpi), by, bw, bh, "OK", None, true, &mut st.page_ctrls);

        sync_all_controls_from_cfg(st);
        let init_tab = st.active_tab;
        show_tab(st, init_tab);
        if init_tab == 1 {
            SetFocus(st.hwnd_hk_toggle);
        } else {
            SetFocus(st.hwnd_cat);
        }
        return 0;
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OptionsState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_ERASEBKGND => {
            let mut rc: RECT_ALIAS = std::mem::zeroed();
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
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let hdc = wparam as HDC;
            SetTextColor(hdc, st.pal.edit_fg);
            SetBkColor(hdc, st.pal.edit_bg);
            st.brush_edit as LRESULT
        }
        WM_NOTIFY => {
            let hdr = &*(lparam as *const NMHDR);
            if hdr.idFrom == ID_KB_LIST && hdr.code == LVN_ITEMCHANGED {
                let nmlv = &*(lparam as *const NMLISTVIEW);
                if (nmlv.uNewState & LVIS_SELECTED) != 0 {
                    st.selected_cmd_idx = Some(nmlv.lParam as usize);
                    sync_keyboard_controls(st);
                }
            }
            0
        }
        WM_COMMAND => {
            let id = wparam & 0xFFFF;
            let code = ((wparam >> 16) & 0xFFFF) as u32;
            match id {
                ID_CAT_LIST if code == LBN_SELCHANGE => {
                    let sel = SendMessageW(st.hwnd_cat, LB_GETCURSEL, 0, 0);
                    if sel >= 0 {
                        show_tab(st, sel as usize);
                    }
                }
                ID_KB_TOGGLE_EDIT | ID_KB_SHOW_EDIT | ID_KB_NEW_EDIT if code == EN_SETFOCUS => {
                    st.active_global_slot = match id {
                        ID_KB_SHOW_EDIT => 1,
                        ID_KB_NEW_EDIT => 2,
                        _ => 0,
                    };
                    sync_keyboard_controls(st);
                }
                ID_KB_TOGGLE_CLR => {
                    st.active_global_slot = 0;
                    st.cfg.global_hotkey = String::from("none");
                    mark_dirty(st);
                    sync_keyboard_controls(st);
                }
                ID_KB_SHOW_CLR => {
                    st.active_global_slot = 1;
                    st.cfg.global_hotkey_show = String::from("none");
                    mark_dirty(st);
                    sync_keyboard_controls(st);
                }
                ID_KB_NEW_CLR => {
                    st.active_global_slot = 2;
                    st.cfg.global_hotkey_new = String::from("none");
                    mark_dirty(st);
                    sync_keyboard_controls(st);
                }
                ID_KB_MOD_CTRL | ID_KB_MOD_ALT | ID_KB_MOD_SHIFT | ID_KB_MOD_WIN => {
                    let slot = st.active_global_slot;
                    let c = SendMessageW(st.hwnd_mod_ctrl, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                    let a = SendMessageW(st.hwnd_mod_alt, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                    let s = SendMessageW(st.hwnd_mod_shift, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                    let w = SendMessageW(st.hwnd_mod_win, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                    let vk = KeyChord::parse(global_slot_ref(&st.cfg, slot)).map_or(0xC0, |k| k.vk);
                    let ch = KeyChord { ctrl: c, alt: a, shift: s, win: w, vk };
                    global_slot_set(&mut st.cfg, slot, ch.format());
                    mark_dirty(st);
                    sync_keyboard_controls(st);
                }
                ID_KB_WIN_GRAVE => {
                    let slot = st.active_global_slot;
                    global_slot_set(&mut st.cfg, slot, String::from("Win+`"));
                    mark_dirty(st);
                    sync_keyboard_controls(st);
                }
                ID_KB_FILTER if code == EN_CHANGE => {
                    populate_command_list(st);
                }
                ID_KB_CMD_CLR => {
                    let sel = SendMessageW(st.hwnd_kb_list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as LPARAM);
                    if sel >= 0 {
                        if let Some(cmd_idx) = st.selected_cmd_idx {
                            if let Some(desc) = COMMANDS.get(cmd_idx) {
                                (desc.set)(&mut st.cfg.shortcuts, String::from("none"));
                                mark_dirty(st);
                                sync_keyboard_controls(st);
                                populate_command_list(st);
                            }
                        }
                    }
                }
                ID_KB_CMD_DEF => {
                    if let Some(cmd_idx) = st.selected_cmd_idx {
                        if let Some(desc) = COMMANDS.get(cmd_idx) {
                            let def_sc = ShortcutConfig::default();
                            let def_val = (desc.get)(&def_sc).to_string();
                            (desc.set)(&mut st.cfg.shortcuts, def_val);
                            mark_dirty(st);
                            sync_keyboard_controls(st);
                            populate_command_list(st);
                        }
                    }
                }
                ID_BTN_IMPORT => {
                    if let Some(p) = pick_settings_import_file(hwnd) {
                        match fs::read_to_string(&p) {
                            Ok(text) => {
                                let msg = if AppConfig::looks_like_everything_ini(&text) {
                                    let n = st.cfg.import_everything_ini(&text);
                                    format!(
                                        "Imported {n} compatible settings from Everything.ini:\n{}\n\nClick Apply or OK to keep.",
                                        p.display()
                                    )
                                } else {
                                    st.cfg = AppConfig::load_from(&p);
                                    format!(
                                        "Imported Lighthing settings from:\n{}\n\nClick Apply or OK to keep.",
                                        p.display()
                                    )
                                };
                                st.syncing_ui = true;
                                sync_all_controls_from_cfg(st);
                                st.syncing_ui = false;
                                mark_dirty(st);
                                MessageBoxW(
                                    hwnd,
                                    wide(&msg).as_ptr(),
                                    wide("Import Settings — Lighthing").as_ptr(),
                                    MB_OK | MB_ICONINFORMATION,
                                );
                            }
                            Err(e) => {
                                let msg = format!("Failed to read {}:\n{e}", p.display());
                                MessageBoxW(
                                    hwnd,
                                    wide(&msg).as_ptr(),
                                    wide("Import Settings — Lighthing").as_ptr(),
                                    MB_OK | MB_ICONERROR,
                                );
                            }
                        }
                    }
                }
                ID_BTN_EXPORT => {
                    read_controls_into_cfg(st);
                    if let Some(p) = pick_settings_export_file(hwnd) {
                        match st.cfg.save_to(&p) {
                            Ok(()) => {
                                let msg = format!("Exported Lighthing settings to:\n{}", p.display());
                                MessageBoxW(
                                    hwnd,
                                    wide(&msg).as_ptr(),
                                    wide("Export Settings — Lighthing").as_ptr(),
                                    MB_OK | MB_ICONINFORMATION,
                                );
                            }
                            Err(e) => {
                                let msg = format!("Failed to export {}:\n{e}", p.display());
                                MessageBoxW(
                                    hwnd,
                                    wide(&msg).as_ptr(),
                                    wide("Export Settings — Lighthing").as_ptr(),
                                    MB_OK | MB_ICONERROR,
                                );
                            }
                        }
                    }
                }
                ID_BTN_DEFAULTS => {
                    st.cfg = AppConfig::default();
                    st.run_at_startup = false;
                    mark_dirty(st);
                    sync_all_controls_from_cfg(st);
                }
                ID_BTN_APPLY => {
                    submit_options(st, false);
                }
                ID_BTN_OK => {
                    submit_options(st, true);
                    DestroyWindow(hwnd);
                }
                ID_BTN_CANCEL => {
                    DestroyWindow(hwnd);
                }
                _ => {
                    if code == CBN_SELCHANGE || code == EN_CHANGE || code == 0 {
                        mark_dirty(st);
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
            if !st.closed_via_ok {
                PostMessageW(st.owner, WM_OPTIONS_APPLIED, 0, 0);
            }
            for h_ed in [
                st.hwnd_hk_toggle,
                st.hwnd_hk_show,
                st.hwnd_hk_new,
                st.hwnd_kb_cmd_edit,
            ] {
                if !h_ed.is_null() {
                    unregister_hotkey_capture_edit(h_ed);
                }
            }
            if !st.font.is_null() {
                DeleteObject(st.font as _);
            }
            if !st.font_bold.is_null() {
                DeleteObject(st.font_bold as _);
            }
            if !st.brush_bg.is_null() {
                DeleteObject(st.brush_bg as _);
            }
            if !st.brush_edit.is_null() {
                DeleteObject(st.brush_edit as _);
            }
            let _ = Box::from_raw(ptr);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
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
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST;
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
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST;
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
            let st_ptr = GetWindowLongPtrW(existing, GWLP_USERDATA) as *mut OptionsState;
            if !st_ptr.is_null() {
                show_tab(&mut *st_ptr, initial_tab as usize);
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
    let win_w = scale(720, dpi);
    let win_h = scale(560, dpi);

    let tab_titles = [
        i18n.t("opt.tab.general").to_string(),
        i18n.t("opt.tab.keyboard").to_string(),
        i18n.t("opt.tab.preview").to_string(),
        i18n.t("opt.tab.indexes").to_string(),
    ];

    let state = Box::new(OptionsState {
        owner: parent,
        hwnd: null_mut(),
        dark,
        pal,
        font: null_mut(),
        font_bold: null_mut(),
        brush_bg: unsafe { CreateSolidBrush(pal.win_bg) },
        brush_edit: unsafe { CreateSolidBrush(pal.edit_bg) },
        cfg: cfg.clone(),
        run_at_startup: is_run_at_startup(),
        active_tab: initial_tab as usize,
        active_global_slot: 0,
        selected_cmd_idx: Some(0),
        dirty: false,
        syncing_ui: false,
        closed_via_ok: false,
        tab_titles,
        hwnd_cat: null_mut(),
        hwnd_page_title: null_mut(),
        hwnd_apply: null_mut(),
        page_ctrls: Default::default(),
        hwnd_lang: null_mut(),
        hwnd_theme: null_mut(),
        hwnd_hl: null_mut(),
        hwnd_sb: null_mut(),
        hwnd_scroll: null_mut(),
        hwnd_filter_pos: null_mut(),
        hwnd_font_size: null_mut(),
        hwnd_startup: null_mut(),
        hwnd_ime: null_mut(),
        hwnd_close_exec: null_mut(),
        hwnd_enter_top: null_mut(),
        hwnd_quote_path: null_mut(),
        hwnd_folders_first: null_mut(),
        hwnd_shortcut_osd: null_mut(),
        hwnd_hk_toggle: null_mut(),
        hwnd_hk_show: null_mut(),
        hwnd_hk_new: null_mut(),
        hwnd_mod_ctrl: null_mut(),
        hwnd_mod_alt: null_mut(),
        hwnd_mod_shift: null_mut(),
        hwnd_mod_win: null_mut(),
        hwnd_kb_filter: null_mut(),
        hwnd_kb_list: null_mut(),
        hwnd_kb_cmd_edit: null_mut(),
        hwnd_prv_show: null_mut(),
        hwnd_prv_dock: null_mut(),
        hwnd_prv_shell: null_mut(),
        hwnd_prv_fit: null_mut(),
        hwnd_prv_wrap: null_mut(),
        hwnd_prv_hover: null_mut(),
        hwnd_prv_width: null_mut(),
        hwnd_prv_height: null_mut(),
        hwnd_prv_maxkb: null_mut(),
        hwnd_idx_mode: null_mut(),
        hwnd_idx_live: null_mut(),
        hwnd_idx_drives: null_mut(),
        hwnd_idx_excl_en: null_mut(),
        hwnd_idx_excl_hidden: null_mut(),
        hwnd_idx_excl_files: null_mut(),
        hwnd_idx_excl_folders: null_mut(),
    });
    let st_ptr = Box::into_raw(state);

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
            st_ptr as *const _,
        );
        if hwnd.is_null() {
            let boxed = Box::from_raw(st_ptr);
            if !boxed.brush_bg.is_null() {
                DeleteObject(boxed.brush_bg as _);
            }
            if !boxed.brush_edit.is_null() {
                DeleteObject(boxed.brush_edit as _);
            }
            return;
        }
        register_modeless_hwnd("options", hwnd);
        center_on_parent(hwnd, parent, win_w, win_h);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
}
