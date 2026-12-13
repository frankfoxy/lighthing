use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use lighthing_core::{ExcludeConfig, FutureMtimeMode, SortKey, StorageMode, WholeMatchMode};
use lighthing_ntfs::SyncThrottlePolicy;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    System,
    Dark,
    Light,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HighlightStyle {
    #[default]
    BoldSubtle,
    AmberBlock,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OnTopMode {
    #[default]
    Never,
    Always,
    WhileSearching,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StatusBarStyle {
    #[default]
    Underline,
    Blue,
    Orange,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FilterIndicatorStyle {
    #[default]
    Compact,
    Chip,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContextMenuMode {
    #[default]
    Full,
    Fast,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EnterScrollAlign {
    Top,
    #[default]
    Center,
    Bottom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SidePos {
    #[default]
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    #[default]
    Details,
    Thumbnails,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PreviewDock {
    #[default]
    Left,
    Bottom,
    Right,
}

impl PreviewDock {
    pub fn next(self) -> Self {
        match self {
            Self::Left => Self::Bottom,
            Self::Bottom => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HomeTriState {
    #[default]
    UseLast,
    Off,
    On,
}

impl HomeTriState {
    pub fn as_ini_str(self) -> &'static str {
        match self {
            Self::UseLast => "last",
            Self::Off => "off",
            Self::On => "on",
        }
    }

    pub fn parse_ini(val: &str) -> Self {
        match val.trim().to_ascii_lowercase().as_str() {
            "off" | "0" | "false" | "no" => Self::Off,
            "on" | "1" | "true" | "yes" => Self::On,
            _ => Self::UseLast,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CtxItemVis {
    #[default]
    Show,
    ShiftOnly,
    Hide,
}

impl CtxItemVis {
    pub fn as_ini_str(self) -> &'static str {
        match self {
            Self::Show => "show",
            Self::ShiftOnly => "shift",
            Self::Hide => "hide",
        }
    }

    pub fn parse_ini(val: &str) -> Self {
        match val.trim().to_ascii_lowercase().as_str() {
            "shift" | "shiftonly" | "shift-only" => Self::ShiftOnly,
            "hide" | "hidden" | "0" | "false" | "no" => Self::Hide,
            _ => Self::Show,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SyncThrottleConfig {
    pub enable_burst_cooldown: bool,
    pub burst_ops_per_sec_threshold: u32,
    pub burst_settle_secs: u32,
    pub burst_max_wait_secs: u32,
    pub track_size_updates: bool,
    pub modify_debounce_ms: u32,
    pub enable_frn_coalescing: bool,
    pub cpu_throttle_pct: u8,
    pub cpu_defer_pct: u8,
    pub idle_compact_secs: u32,
}

impl Default for SyncThrottleConfig {
    fn default() -> Self {
        Self {
            enable_burst_cooldown: true,
            burst_ops_per_sec_threshold: 200,
            burst_settle_secs: 4,
            burst_max_wait_secs: 30,
            track_size_updates: true,
            modify_debounce_ms: 2000,
            enable_frn_coalescing: true,
            cpu_throttle_pct: 40,
            cpu_defer_pct: 75,
            idle_compact_secs: 30,
        }
    }
}

impl SyncThrottleConfig {
    pub fn to_policy(&self) -> SyncThrottlePolicy {
        SyncThrottlePolicy {
            enable_burst_cooldown: self.enable_burst_cooldown,
            burst_ops_per_sec_threshold: self.burst_ops_per_sec_threshold,
            burst_settle_secs: self.burst_settle_secs,
            burst_max_wait_secs: self.burst_max_wait_secs,
            track_size_updates: self.track_size_updates,
            modify_debounce_ms: self.modify_debounce_ms,
            enable_frn_coalescing: self.enable_frn_coalescing,
            cpu_throttle_pct: self.cpu_throttle_pct,
            cpu_defer_pct: self.cpu_defer_pct,
            idle_compact_secs: self.idle_compact_secs,
        }
    }
}

const CURRENT_EXCLUDE_DEFAULTS_V: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AppConfig {
    pub theme: ThemeMode,
    pub highlight_style: HighlightStyle,
    pub show_menu_bar: bool,
    pub show_filter_bar: bool,
    pub show_status_bar: bool,
    pub show_quick_select_col: bool,
    pub pinyin_search: bool,
    pub match_case: bool,
    #[serde(alias = "whole_word")]
    pub whole_mode: WholeMatchMode,
    pub match_path: bool,
    pub regex: bool,
    pub filter_index: usize,
    pub last_active_filter: usize,
    pub last_sort: SortKey,
    pub last_sort_ascending: bool,
    pub folders_first: bool,
    pub future_mtime_sort: FutureMtimeMode,
    pub ime_default_off: bool,
    pub close_window_on_execute: bool,
    pub double_quote_copy_path: bool,
    pub run_count_enter_top: bool,
    pub enter_scroll_align: EnterScrollAlign,
    pub enable_run_history: bool,
    pub quick_select_alt_mode: u8,
    pub terminal_cmd: String,
    pub storage_mode: StorageMode,
    pub always_on_top: OnTopMode,
    pub language: String,
    pub status_bar_style: StatusBarStyle,
    pub filter_indicator: FilterIndicatorStyle,
    pub filter_position: SidePos,
    pub context_menu_mode: ContextMenuMode,
    pub shell_menu_warmup: bool,
    pub global_hotkey: String,
    pub global_hotkey_show: String,
    pub global_hotkey_new: String,
    pub global_hotkey_app: String,
    pub show_preview_panel: bool,
    pub show_shortcut_osd: bool,
    pub shortcut_osd_opacity: u8,
    pub preview_side: PreviewDock,
    pub preview_panel_width: i32,
    pub preview_panel_height: i32,
    pub preview_shell_handler: bool,
    pub preview_max_text_kb: usize,
    pub preview_auto_fit_path: bool,
    pub preview_word_wrap: bool,
    pub preview_hover_full_line: bool,
    pub ui_font_size: i32,
    pub window_x: Option<i32>,
    pub window_y: Option<i32>,
    pub window_width: i32,
    pub window_height: i32,
    pub window_maximized: bool,
    pub auto_refresh: bool,
    pub auto_check_updates: bool,
    pub update_check_interval_hours: u32,
    pub run_as_administrator: bool,
    pub watched_drives: String,
    pub custom_folders: Vec<String>,
    pub recent_indexes: Vec<String>,
    pub shortcuts: ShortcutConfig,
    pub sync_throttle: SyncThrottleConfig,
    pub exclude: ExcludeConfig,
    pub exclude_defaults_v: u32,
    // Stage 2: UI / Tray
    pub run_in_background: bool,
    pub show_tray_icon: bool,
    pub single_click_tray: bool,
    pub new_window_from_tray: bool,
    // Stage 2: Home startup policy
    pub home_match_case: HomeTriState,
    pub home_whole_word: HomeTriState,
    pub home_match_path: HomeTriState,
    pub home_regex: HomeTriState,
    pub home_pinyin: HomeTriState,
    pub home_filter: i32,
    pub home_sort: i32,
    pub home_search: String,
    pub sort_boost_run_history: bool,
    // Stage 2: Search
    pub search_as_you_type: bool,
    pub search_delay_ms: u32,
    pub select_search_on_click: bool,
    pub focus_search_on_activate: bool,
    pub match_whole_filename_wildcards: bool,
    pub allow_literal_operators: bool,
    pub replace_forward_slashes: bool,
    pub natural_date_keywords: bool,
    pub operator_or_precedence: bool,
    // Stage 2: Results
    pub hide_results_when_empty: bool,
    pub clear_selection_on_search: bool,
    pub open_path_dblclk_path_col: bool,
    pub rename_skip_ext: bool,
    pub sort_date_desc_first: bool,
    pub sort_size_desc_first: bool,
    pub full_row_select: bool,
    // Stage 2: History
    pub enable_search_history: bool,
    pub max_search_history: usize,
    // Stage 2: Context Menu item visibility
    pub ctx_vis_open_path: CtxItemVis,
    pub ctx_vis_terminal: CtxItemVis,
    pub ctx_vis_copy_name: CtxItemVis,
    pub ctx_vis_copy_path: CtxItemVis,
    pub ctx_vis_copy_wsl: CtxItemVis,
    pub ctx_vis_delete_wsl: CtxItemVis,
    pub ctx_vis_set_run_count: CtxItemVis,
    // Stage 3: Fonts & Colors, DB Location, Folders Rescan, File Lists (EFU)
    pub ui_font_family: String,
    pub color_list_bg: Option<u32>,
    pub color_list_fg: Option<u32>,
    pub color_sel_bg: Option<u32>,
    pub color_sel_fg: Option<u32>,
    pub color_hl_bg: Option<u32>,
    pub color_hl_fg: Option<u32>,
    pub color_edit_bg: Option<u32>,
    pub color_edit_fg: Option<u32>,
    pub database_location: String,
    pub folder_rescan_interval_mins: u32,
    pub file_lists: Vec<String>,
    // v0.5.3: Thumbnails, Extra Columns, Visual Polish
    pub view_mode: ViewMode,
    pub thumb_size: i32,
    pub alternate_row_color: bool,
    pub window_opacity: u8,
    pub single_click_open: bool,
    pub col_visible: [bool; 10],
    pub col_widths: [i32; 10],
    pub col_order: [i32; 10],
    // v0.5.3: APP Launcher customization
    pub app_sort_by_run_count: bool,
    pub app_portable_exts: String,
    pub app_exclude_kbuild_cmd: bool,
    pub app_exclude_patterns: String,
    pub app_show_script_ext: bool,
    pub app_preserve_version_name: bool,
    pub app_supplement_limit: usize,
    pub app_include_run_history: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyChord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vk: u16,
}

impl KeyChord {
    pub fn parse(spec: &str) -> Option<Self> {
        let trimmed = spec.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("none")
            || trimmed.eq_ignore_ascii_case("disabled")
        {
            return None;
        }
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut win = false;
        let mut vk: Option<u16> = None;

        for raw_tok in trimmed.split('+') {
            let tok = raw_tok.trim();
            if tok.is_empty() {
                return None;
            }
            if tok.eq_ignore_ascii_case("ctrl") || tok.eq_ignore_ascii_case("control") {
                ctrl = true;
            } else if tok.eq_ignore_ascii_case("alt") || tok.eq_ignore_ascii_case("menu") {
                alt = true;
            } else if tok.eq_ignore_ascii_case("shift") {
                shift = true;
            } else if tok.eq_ignore_ascii_case("win")
                || tok.eq_ignore_ascii_case("lwin")
                || tok.eq_ignore_ascii_case("rwin")
                || tok.eq_ignore_ascii_case("super")
                || tok.eq_ignore_ascii_case("meta")
            {
                win = true;
            } else {
                if vk.is_some() {
                    return None;
                }
                vk = Self::parse_key_token(tok);
                vk?;
            }
        }

        Some(Self {
            ctrl,
            alt,
            shift,
            win,
            vk: vk?,
        })
    }

    fn parse_key_token(tok: &str) -> Option<u16> {
        let bytes = tok.as_bytes();
        if bytes.len() == 1 {
            let b = bytes[0];
            if b.is_ascii_alphabetic() {
                return Some(b.to_ascii_uppercase() as u16);
            }
            if b.is_ascii_digit() {
                return Some(b as u16);
            }
            match b {
                b'`' | b'~' => return Some(0xC0),
                b'-' | b'_' => return Some(0xBD),
                b'=' => return Some(0xBB),
                b'[' | b'{' => return Some(0xDB),
                b']' | b'}' => return Some(0xDD),
                b'\\' | b'|' => return Some(0xDC),
                b';' | b':' => return Some(0xBA),
                b'\'' | b'"' => return Some(0xDE),
                b',' | b'<' => return Some(0xBC),
                b'.' | b'>' => return Some(0xBE),
                b'/' | b'?' => return Some(0xBF),
                _ => {}
            }
        }
        let upper = tok.to_ascii_uppercase();
        if let Some(rest) = upper.strip_prefix('F') {
            if let Ok(n) = rest.parse::<u16>() {
                if (1..=24).contains(&n) {
                    return Some(0x70 + (n - 1));
                }
            }
        }
        if let Some(hex) = upper.strip_prefix("VK_").or_else(|| upper.strip_prefix("0X")) {
            if let Ok(code) = u16::from_str_radix(hex, 16) {
                if (1..=254).contains(&code) {
                    return Some(code);
                }
            }
        }
        match upper.as_str() {
            "ENTER" | "RETURN" => Some(0x0D),
            "SPACE" | "SPACEBAR" => Some(0x20),
            "ESC" | "ESCAPE" => Some(0x1B),
            "TAB" => Some(0x09),
            "BACKSPACE" | "BACK" => Some(0x08),
            "INS" | "INSERT" => Some(0x2D),
            "DEL" | "DELETE" => Some(0x2E),
            "HOME" => Some(0x24),
            "END" => Some(0x23),
            "PGUP" | "PAGEUP" => Some(0x21),
            "PGDN" | "PAGEDOWN" => Some(0x22),
            "LEFT" => Some(0x25),
            "UP" => Some(0x26),
            "RIGHT" => Some(0x27),
            "DOWN" => Some(0x28),
            "PAUSE" => Some(0x13),
            "CAPSLOCK" | "CAPS" => Some(0x14),
            "PRINTSCREEN" | "PRTSC" | "SNAPSHOT" => Some(0x2C),
            "TILDE" | "GRAVE" | "OEM_3" => Some(0xC0),
            "MINUS" | "OEM_MINUS" => Some(0xBD),
            "EQUALS" | "PLUS" | "OEM_PLUS" => Some(0xBB),
            "OEM_4" => Some(0xDB),
            "OEM_6" => Some(0xDD),
            "OEM_5" => Some(0xDC),
            "OEM_1" => Some(0xBA),
            "OEM_7" => Some(0xDE),
            "OEM_COMMA" => Some(0xBC),
            "OEM_PERIOD" => Some(0xBE),
            "OEM_2" => Some(0xBF),
            _ => None,
        }
    }

    pub fn vk_name(vk: u16) -> String {
        if (0x41..=0x5A).contains(&vk) || (0x30..=0x39).contains(&vk) {
            return char::from(vk as u8).to_string();
        }
        if (0x70..=0x87).contains(&vk) {
            return format!("F{}", vk - 0x70 + 1);
        }
        match vk {
            0x20 => String::from("Space"),
            0x0D => String::from("Enter"),
            0x1B => String::from("Esc"),
            0x09 => String::from("Tab"),
            0x08 => String::from("Backspace"),
            0x2D => String::from("Insert"),
            0x2E => String::from("Delete"),
            0x24 => String::from("Home"),
            0x23 => String::from("End"),
            0x21 => String::from("PageUp"),
            0x22 => String::from("PageDown"),
            0x25 => String::from("Left"),
            0x26 => String::from("Up"),
            0x27 => String::from("Right"),
            0x28 => String::from("Down"),
            0x13 => String::from("Pause"),
            0x14 => String::from("CapsLock"),
            0x2C => String::from("PrintScreen"),
            0xC0 => String::from("`"),
            0xBD => String::from("-"),
            0xBB => String::from("="),
            0xDB => String::from("["),
            0xDD => String::from("]"),
            0xDC => String::from("\\"),
            0xBA => String::from(";"),
            0xDE => String::from("'"),
            0xBC => String::from(","),
            0xBE => String::from("."),
            0xBF => String::from("/"),
            _ => format!("VK_{vk:02X}"),
        }
    }

    pub fn format(self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(5);
        if self.ctrl {
            parts.push(String::from("Ctrl"));
        }
        if self.alt {
            parts.push(String::from("Alt"));
        }
        if self.shift {
            parts.push(String::from("Shift"));
        }
        if self.win {
            parts.push(String::from("Win"));
        }
        parts.push(Self::vk_name(self.vk));
        parts.join("+")
    }

    pub fn matches(&self, ctrl: bool, alt: bool, shift: bool, vk: u16) -> bool {
        self.ctrl == ctrl && self.alt == alt && self.shift == shift && !self.win && self.vk == vk
    }

    #[allow(dead_code)]
    pub fn matches_full(&self, ctrl: bool, alt: bool, shift: bool, win: bool, vk: u16) -> bool {
        self.ctrl == ctrl
            && self.alt == alt
            && self.shift == shift
            && self.win == win
            && self.vk == vk
    }
}

pub fn parse_chord_list(spec: &str) -> Vec<KeyChord> {
    let mut out = Vec::new();
    for tok in spec.split([',', ';']) {
        let trimmed = tok.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(ch) = KeyChord::parse(trimmed) {
            if !out.contains(&ch) {
                out.push(ch);
            }
        }
    }
    out
}

pub fn chord_matches(spec: &str, ctrl: bool, alt: bool, shift: bool, vk: u16) -> bool {
    parse_chord_list(spec)
        .iter()
        .any(|c| c.matches(ctrl, alt, shift, vk))
}

pub fn primary_chord_display(spec: &str) -> String {
    parse_chord_list(spec)
        .into_iter()
        .next()
        .map(KeyChord::format)
        .unwrap_or_default()
}

pub fn append_chord_spec(existing: &str, new_chord: &str) -> String {
    let mut list = parse_chord_list(existing);
    if let Some(ch) = KeyChord::parse(new_chord) {
        if !list.contains(&ch) {
            list.push(ch);
        }
    }
    if list.is_empty() {
        String::from("none")
    } else {
        list.into_iter()
            .map(KeyChord::format)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

pub fn colorref_to_hex(cr: u32) -> String {
    format!(
        "#{:02X}{:02X}{:02X}",
        cr & 0xFF,
        (cr >> 8) & 0xFF,
        (cr >> 16) & 0xFF
    )
}

pub fn parse_hex_colorref(s: &str) -> Option<u32> {
    let hex = s.trim().strip_prefix('#').unwrap_or_else(|| s.trim());
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u32::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u32::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u32::from_str_radix(&hex[4..6], 16).ok()?;
    Some(r | (g << 8) | (b << 16))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ShortcutConfig {
    pub toggle_folder_only: String,
    pub toggle_media_filter: String,
    pub toggle_work_filter: String,
    pub toggle_app_filter: String,
    pub toggle_match_path: String,
    pub toggle_whole_word: String,
    pub toggle_match_case: String,
    pub toggle_regex: String,
    pub toggle_pinyin: String,
    pub focus_search: String,
    pub focus_filter: String,
    pub run_history: String,
    pub index_info: String,
    pub open_index: String,
    pub open_path: String,
    pub open_terminal: String,
    pub properties: String,
    pub copy_file: String,
    pub copy_path: String,
    pub copy_name: String,
    pub copy_wsl_path: String,
    pub sort_name: String,
    pub sort_path: String,
    pub sort_size: String,
    pub sort_modified: String,
    pub refresh: String,
    pub toggle_preview: String,
    pub flip_preview_side: String,
    pub open_options: String,
    pub new_window: String,
    pub export_results: String,
    pub close_window: String,
    pub exit_app: String,
    pub reset_search: String,
    pub toggle_folders_first: String,
    pub cycle_always_on_top: String,
    pub toggle_storage_mode: String,
    pub invert_sort_order: String,
    pub open_filter_dropdown: String,
    pub delete_by_wsl: String,
    pub toggle_pause_sync: String,
    pub toggle_menu_bar: String,
}

impl Default for ShortcutConfig {
    fn default() -> Self {
        Self {
            toggle_folder_only: String::from("Alt+F"),
            toggle_media_filter: String::from("Alt+V"),
            toggle_work_filter: String::from("Alt+D"),
            toggle_app_filter: String::from("Alt+A"),
            toggle_match_path: String::from("Alt+Q"),
            toggle_whole_word: String::from("Alt+W"),
            toggle_match_case: String::from("Alt+C"),
            toggle_regex: String::from("Alt+R"),
            toggle_pinyin: String::from("Alt+Z"),
            focus_search: String::from("Ctrl+F"),
            focus_filter: String::from("Ctrl+E"),
            run_history: String::from("Ctrl+G"),
            index_info: String::from("Ctrl+Shift+D"),
            open_index: String::from("Ctrl+O"),
            open_path: String::from("Ctrl+Enter"),
            open_terminal: String::from("Ctrl+Shift+T"),
            properties: String::from("Alt+Enter"),
            copy_file: String::from("Ctrl+C"),
            copy_path: String::from("Ctrl+Shift+C"),
            copy_name: String::from("Ctrl+Alt+C"),
            copy_wsl_path: String::from("Alt+Shift+C"),
            sort_name: String::from("Ctrl+1"),
            sort_path: String::from("Ctrl+2"),
            sort_size: String::from("Ctrl+3"),
            sort_modified: String::from("Ctrl+4"),
            refresh: String::from("F5"),
            toggle_preview: String::from("Alt+Shift+Q"),
            flip_preview_side: String::from("Alt+Shift+E"),
            open_options: String::from("Ctrl+P"),
            new_window: String::from("Ctrl+N"),
            export_results: String::from("Ctrl+S"),
            close_window: String::from("none"),
            exit_app: String::from("none"),
            reset_search: String::from("Alt+Shift+A"),
            toggle_folders_first: String::from("Alt+G"),
            cycle_always_on_top: String::from("Alt+X"),
            toggle_storage_mode: String::from("Alt+B"),
            invert_sort_order: String::from("Alt+Shift+S"),
            open_filter_dropdown: String::from("Alt+Shift+F"),
            delete_by_wsl: String::from("Alt+Shift+D"),
            toggle_pause_sync: String::from("Alt+Shift+R"),
            toggle_menu_bar: String::from("Alt+Shift+V"),
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            highlight_style: HighlightStyle::BoldSubtle,
            show_menu_bar: true,
            show_filter_bar: false,
            show_status_bar: true,
            show_quick_select_col: true,
            show_shortcut_osd: true,
            shortcut_osd_opacity: 33,
            pinyin_search: true,
            match_case: false,
            whole_mode: WholeMatchMode::Off,
            match_path: false,
            regex: false,
            filter_index: 0,
            last_active_filter: 1,
            last_sort: SortKey::Name,
            last_sort_ascending: true,
            folders_first: false,
            future_mtime_sort: FutureMtimeMode::PushToEnd,
            ime_default_off: true,
            close_window_on_execute: false,
            double_quote_copy_path: false,
            run_count_enter_top: true,
            enter_scroll_align: EnterScrollAlign::Center,
            enable_run_history: true,
            quick_select_alt_mode: 10,
            terminal_cmd: String::from("wt -d \"{dir}\""),
            storage_mode: StorageMode::SsdMmap,
            always_on_top: OnTopMode::Never,
            language: String::from("auto"),
            status_bar_style: StatusBarStyle::Underline,
            filter_indicator: FilterIndicatorStyle::Compact,
            filter_position: SidePos::Left,
            context_menu_mode: ContextMenuMode::Full,
            shell_menu_warmup: true,
            global_hotkey: String::from("Alt+Shift+Space"),
            global_hotkey_show: String::from("none"),
            global_hotkey_new: String::from("none"),
            global_hotkey_app: String::from("Alt+Space"),
            show_preview_panel: false,
            preview_side: PreviewDock::Left,
            preview_panel_width: 380,
            preview_panel_height: 260,
            preview_shell_handler: true,
            preview_max_text_kb: 128,
            preview_auto_fit_path: true,
            preview_word_wrap: false,
            preview_hover_full_line: true,
            ui_font_size: 11,
            window_x: None,
            window_y: None,
            window_width: 1050,
            window_height: 640,
            window_maximized: false,
            auto_refresh: true,
            auto_check_updates: true,
            update_check_interval_hours: 6,
            run_as_administrator: false,
            watched_drives: String::from("auto"),
            custom_folders: Vec::new(),
            recent_indexes: Vec::new(),
            shortcuts: ShortcutConfig::default(),
            sync_throttle: SyncThrottleConfig::default(),
            exclude: ExcludeConfig::default(),
            exclude_defaults_v: CURRENT_EXCLUDE_DEFAULTS_V,
            run_in_background: true,
            show_tray_icon: true,
            single_click_tray: true,
            new_window_from_tray: false,
            home_match_case: HomeTriState::UseLast,
            home_whole_word: HomeTriState::UseLast,
            home_match_path: HomeTriState::UseLast,
            home_regex: HomeTriState::UseLast,
            home_pinyin: HomeTriState::UseLast,
            home_filter: -1,
            home_sort: -1,
            home_search: String::new(),
            sort_boost_run_history: true,
            search_as_you_type: true,
            search_delay_ms: 0,
            select_search_on_click: false,
            focus_search_on_activate: false,
            match_whole_filename_wildcards: true,
            allow_literal_operators: false,
            replace_forward_slashes: true,
            natural_date_keywords: true,
            operator_or_precedence: false,
            hide_results_when_empty: false,
            clear_selection_on_search: true,
            open_path_dblclk_path_col: true,
            rename_skip_ext: true,
            sort_date_desc_first: true,
            sort_size_desc_first: true,
            full_row_select: true,
            enable_search_history: true,
            max_search_history: 50,
            ctx_vis_open_path: CtxItemVis::Show,
            ctx_vis_terminal: CtxItemVis::Show,
            ctx_vis_copy_name: CtxItemVis::Show,
            ctx_vis_copy_path: CtxItemVis::Show,
            ctx_vis_copy_wsl: CtxItemVis::Show,
            ctx_vis_delete_wsl: CtxItemVis::Show,
            ctx_vis_set_run_count: CtxItemVis::Show,
            ui_font_family: String::new(),
            color_list_bg: None,
            color_list_fg: None,
            color_sel_bg: None,
            color_sel_fg: None,
            color_hl_bg: None,
            color_hl_fg: None,
            color_edit_bg: None,
            color_edit_fg: None,
            database_location: String::new(),
            folder_rescan_interval_mins: 0,
            file_lists: Vec::new(),
            view_mode: ViewMode::Details,
            thumb_size: 144,
            alternate_row_color: false,
            window_opacity: 100,
            single_click_open: false,
            col_visible: [true, true, true, true, true, false, false, false, false, false],
            col_widths: [265, 28, 82, 126, 520, 68, 126, 72, 120, 68],
            col_order: [1, 0, 2, 3, 4, 5, 6, 7, 8, 9],
            app_sort_by_run_count: true,
            app_portable_exts: String::from("exe;bat;cmd"),
            app_exclude_kbuild_cmd: true,
            app_exclude_patterns: String::new(),
            app_show_script_ext: true,
            app_preserve_version_name: true,
            app_supplement_limit: 512,
            app_include_run_history: true,
        }
    }
}

/// Parses `;`/`,`/whitespace-separated portable APP extensions such as `*.EXE; .bat, cmd`
/// into deduplicated lowercase alphanumeric tokens preserving order.
pub fn parse_app_portable_exts(spec: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in spec.split([';', ',', ' ', '\t', '\r', '\n']) {
        let trimmed = raw.trim().trim_start_matches('*').trim_start_matches('.').trim();
        if trimmed.is_empty() || trimmed.len() > 16 || !trimmed.bytes().all(|b| b.is_ascii_alphanumeric()) {
            continue;
        }
        let low = trimmed.to_ascii_lowercase();
        if !out.contains(&low) {
            out.push(low);
        }
    }
    out
}

/// Parses `;`/`,`/`\n`-separated exclude patterns for APP Launcher into deduplicated
/// lowercase tokens preserving order.
pub fn parse_app_exclude_patterns(spec: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in spec.split([';', ',', '\r', '\n']) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let low = trimmed.to_lowercase();
        if !out.contains(&low) {
            out.push(low);
        }
    }
    out
}

pub const DEFAULT_COL_VISIBLE: [bool; 10] = [
    true, true, true, true, true, false, false, false, false, false,
];
pub const DEFAULT_COL_WIDTHS: [i32; 10] = [265, 28, 82, 126, 520, 68, 126, 72, 120, 68];
pub const DEFAULT_COL_ORDER: [i32; 10] = [1, 0, 2, 3, 4, 5, 6, 7, 8, 9];

pub fn is_valid_col_order(order: &[i32; 10]) -> bool {
    let mut seen = [false; 10];
    for &v in order {
        if !(0..10).contains(&v) || seen[v as usize] {
            return false;
        }
        seen[v as usize] = true;
    }
    true
}

fn parse_ini_bool(val: &str) -> Option<bool> {
    match val.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

impl AppConfig {
    pub fn config_dir() -> PathBuf {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            return PathBuf::from(local).join("Lighthing");
        }
        PathBuf::from(".")
    }

    pub fn ini_path() -> PathBuf {
        Self::config_dir().join("lighthing.ini")
    }

    pub fn legacy_json_path() -> PathBuf {
        Self::config_dir().join("config.json")
    }

    #[allow(dead_code)]
    pub fn config_path() -> PathBuf {
        Self::ini_path()
    }

    pub fn load() -> Self {
        let ini = Self::ini_path();
        if ini.exists() {
            let (cfg, migrated) = Self::load_from_with_migrated(&ini);
            if migrated {
                let _ = cfg.save_to(&ini);
            }
            return cfg;
        }
        let legacy = Self::legacy_json_path();
        if legacy.exists() {
            let cfg = Self::load_from(&legacy);
            let _ = cfg.save_to(&ini);
            return cfg;
        }
        let cfg = Self::default();
        let _ = cfg.save_to(&ini);
        cfg
    }

    pub fn save(&self) {
        let _ = self.save_to(&Self::ini_path());
    }

    pub fn load_from(path: &Path) -> Self {
        Self::load_from_with_migrated(path).0
    }

    fn load_from_with_migrated(path: &Path) -> (Self, bool) {
        let Ok(text) = fs::read_to_string(path) else {
            return (Self::default(), false);
        };
        let trimmed = text.trim_start_matches('\u{feff}').trim_start();
        if trimmed.starts_with('{') {
            return (serde_json::from_str(trimmed).unwrap_or_default(), false);
        }
        Self::from_ini_with_migrated(&text)
    }

    #[allow(dead_code)]
    pub fn from_ini(text: &str) -> Self {
        Self::from_ini_with_migrated(text).0
    }

    fn from_ini_with_migrated(text: &str) -> (Self, bool) {
        let mut cfg = Self::default();
        let mut section = String::from("general");
        let text = text.trim_start_matches('\u{feff}');
        let mut saw_exclude_folders = false;
        let mut saw_exclude_defaults_v = false;
        let mut saw_toggle_app_filter = false;

        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') && line.len() >= 2 {
                section = line[1..line.len() - 1].trim().to_ascii_lowercase();
                continue;
            }
            let Some((raw_k, raw_v)) = line.split_once('=') else {
                continue;
            };
            let key = raw_k.trim().to_ascii_lowercase();
            let val = raw_v.trim();
            match section.as_str() {
                "general" | "ui" | "home" | "search" | "results" | "contextmenu" | "history"
                | "colors" | "indexes" | "applauncher" | "app_launcher" => {
                    cfg.apply_general_kv(&key, val);
                }
                "columns" => {
                    cfg.apply_columns_kv(&key, val);
                }
                "shortcuts" => {
                    if key == "toggle_app_filter" {
                        saw_toggle_app_filter = true;
                    }
                    cfg.apply_shortcut_kv(&key, val);
                }
                "syncthrottle" | "sync_throttle" => cfg.apply_throttle_kv(&key, val),
                "exclude" => {
                    cfg.apply_exclude_kv(
                        &key,
                        val,
                        &mut saw_exclude_folders,
                        &mut saw_exclude_defaults_v,
                    );
                }
                _ => {}
            }
        }
        let mut migrated = false;
        if !saw_toggle_app_filter && cfg.shortcuts.toggle_work_filter.eq_ignore_ascii_case("Alt+A") {
            cfg.shortcuts.toggle_work_filter = String::from("Alt+D");
            migrated = true;
        }
        if saw_exclude_folders && !saw_exclude_defaults_v {
            for &def_dir in lighthing_core::DEFAULT_EXCLUDE_FOLDERS {
                if !cfg
                    .exclude
                    .exclude_folders
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(def_dir))
                {
                    cfg.exclude.exclude_folders.push(def_dir.to_string());
                }
            }
            cfg.exclude_defaults_v = CURRENT_EXCLUDE_DEFAULTS_V;
            migrated = true;
        }
        cfg.col_visible[0] = true;
        cfg.col_visible[1] = cfg.show_quick_select_col;
        if !is_valid_col_order(&cfg.col_order) {
            cfg.col_order = DEFAULT_COL_ORDER;
        }
        (cfg, migrated)
    }

    fn apply_columns_kv(&mut self, key: &str, val: &str) {
        match key {
            "visible" => {
                let parts: Vec<&str> = val.split(',').map(str::trim).collect();
                if parts.len() == 10 {
                    for (i, p) in parts.iter().enumerate() {
                        if let Some(b) = parse_ini_bool(p) {
                            self.col_visible[i] = b;
                        }
                    }
                    self.col_visible[0] = true;
                    self.show_quick_select_col = self.col_visible[1];
                }
            }
            "widths" => {
                let parts: Vec<&str> = val.split(',').map(str::trim).collect();
                if parts.len() == 10 {
                    for (i, p) in parts.iter().enumerate() {
                        if let Ok(w) = p.parse::<i32>() {
                            self.col_widths[i] = w.clamp(20, 2000);
                        }
                    }
                }
            }
            "order" => {
                let parts: Vec<&str> = val.split(',').map(str::trim).collect();
                if parts.len() == 10 {
                    let mut parsed = DEFAULT_COL_ORDER;
                    let mut ok = true;
                    for (i, p) in parts.iter().enumerate() {
                        if let Ok(v) = p.parse::<i32>() {
                            parsed[i] = v;
                        } else {
                            ok = false;
                            break;
                        }
                    }
                    if ok && is_valid_col_order(&parsed) {
                        self.col_order = parsed;
                    }
                }
            }
            _ => {}
        }
    }

    fn apply_general_kv(&mut self, key: &str, val: &str) {
        match key {
            "theme" => match val.to_ascii_lowercase().as_str() {
                "system" => self.theme = ThemeMode::System,
                "dark" => self.theme = ThemeMode::Dark,
                "light" => self.theme = ThemeMode::Light,
                _ => {}
            },
            "highlight_style" => match val.to_ascii_lowercase().as_str() {
                "bold-subtle" | "bold_subtle" => self.highlight_style = HighlightStyle::BoldSubtle,
                "amber-block" | "amber_block" => self.highlight_style = HighlightStyle::AmberBlock,
                _ => {}
            },
            "show_menu_bar" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.show_menu_bar = b;
                }
            }
            "show_filter_bar" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.show_filter_bar = b;
                }
            }
            "show_shortcut_osd" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.show_shortcut_osd = b;
                }
            }
            "shortcut_osd_opacity" => {
                if let Ok(v) = val.trim().parse::<u8>() {
                    self.shortcut_osd_opacity = v.clamp(10, 95);
                }
            }
            "show_status_bar" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.show_status_bar = b;
                }
            }
            "show_quick_select_col" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.show_quick_select_col = b;
                    self.col_visible[1] = b;
                }
            }
            "view_mode" => match val.trim().to_ascii_lowercase().as_str() {
                "thumbnails" | "thumb" | "grid" => self.view_mode = ViewMode::Thumbnails,
                _ => self.view_mode = ViewMode::Details,
            },
            "thumb_size" => {
                if let Ok(n) = val.trim().parse::<i32>() {
                    self.thumb_size = n.clamp(72, 280);
                }
            }
            "alternate_row_color" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.alternate_row_color = b;
                }
            }
            "window_opacity" => {
                if let Ok(n) = val.trim().parse::<u8>() {
                    self.window_opacity = n.clamp(30, 100);
                }
            }
            "single_click_open" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.single_click_open = b;
                }
            }
            "app_sort_by_run_count" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.app_sort_by_run_count = b;
                }
            }
            "app_portable_exts" => {
                self.app_portable_exts = val.trim().to_string();
            }
            "app_exclude_kbuild_cmd" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.app_exclude_kbuild_cmd = b;
                }
            }
            "app_exclude_patterns" => {
                self.app_exclude_patterns = val.trim().to_string();
            }
            "app_show_script_ext" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.app_show_script_ext = b;
                }
            }
            "app_preserve_version_name" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.app_preserve_version_name = b;
                }
            }
            "app_supplement_limit" => {
                if let Ok(n) = val.trim().parse::<usize>() {
                    self.app_supplement_limit = n.clamp(32, 2000);
                }
            }
            "app_include_run_history" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.app_include_run_history = b;
                }
            }
            "pinyin_search" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.pinyin_search = b;
                }
            }
            "match_case" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.match_case = b;
                }
            }
            "whole_word" | "whole_mode" => match val.trim().to_ascii_lowercase().as_str() {
                "full" | "whole2" | "fullname" | "full-name" | "exact" | "2" => {
                    self.whole_mode = WholeMatchMode::FullName;
                }
                "word" | "whole" | "1" | "true" | "yes" | "on" => {
                    self.whole_mode = WholeMatchMode::Word;
                }
                "off" | "normal" | "0" | "false" | "no" => {
                    self.whole_mode = WholeMatchMode::Off;
                }
                _ => {}
            },
            "match_path" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.match_path = b;
                }
            }
            "regex" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.regex = b;
                }
            }
            "filter_index" => {
                if let Ok(n) = val.parse::<usize>() {
                    self.filter_index = n.min(10);
                }
            }
            "last_active_filter" => {
                if let Ok(n) = val.parse::<usize>() {
                    self.last_active_filter = n.clamp(1, 10);
                }
            }
            "last_sort" => match val.trim().to_ascii_lowercase().as_str() {
                "path" => self.last_sort = SortKey::Path,
                "size" => self.last_sort = SortKey::Size,
                "modified" | "dm" | "date" => self.last_sort = SortKey::Modified,
                _ => self.last_sort = SortKey::Name,
            },
            "last_sort_ascending" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.last_sort_ascending = b;
                }
            }
            "folders_first" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.folders_first = b;
                }
            }
            "future_mtime_sort" => match val.trim().to_ascii_lowercase().as_str() {
                "push-to-end" | "push_to_end" | "end" => {
                    self.future_mtime_sort = FutureMtimeMode::PushToEnd;
                }
                "exclude" | "hide" => {
                    self.future_mtime_sort = FutureMtimeMode::Exclude;
                }
                "normal" => {
                    self.future_mtime_sort = FutureMtimeMode::Normal;
                }
                _ => {}
            },
            "ime_default_off" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.ime_default_off = b;
                }
            }
            "close_window_on_execute" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.close_window_on_execute = b;
                }
            }
            "double_quote_copy_path" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.double_quote_copy_path = b;
                }
            }
            "run_count_enter_top" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.run_count_enter_top = b;
                }
            }
            "enter_scroll_align" => match val.trim().to_ascii_lowercase().as_str() {
                "top" | "up" => self.enter_scroll_align = EnterScrollAlign::Top,
                "center" | "middle" | "mid" => {
                    self.enter_scroll_align = EnterScrollAlign::Center;
                }
                "bottom" | "down" => self.enter_scroll_align = EnterScrollAlign::Bottom,
                _ => {}
            },
            "enable_run_history" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.enable_run_history = b;
                }
            }
            "quick_select_alt_mode" => {
                if let Ok(n) = val.parse::<u8>() {
                    self.quick_select_alt_mode = n;
                }
            }
            "terminal_cmd" => {
                if !val.is_empty() {
                    self.terminal_cmd = val.to_string();
                }
            }
            "storage_mode" => match val.to_ascii_lowercase().as_str() {
                "hybrid" | "ssd-mmap" | "ssd_mmap" | "mmap" => {
                    self.storage_mode = StorageMode::SsdMmap;
                }
                "in-ram" | "in_ram" | "in-memory" | "in_memory" | "memory" => {
                    self.storage_mode = StorageMode::InMemory;
                }
                "direct-disk" | "direct_disk" | "ssd-direct-cold" | "ssd_direct_cold"
                | "direct" => {
                    self.storage_mode = StorageMode::SsdDirectCold;
                }
                _ => {}
            },
            "always_on_top" => match val.to_ascii_lowercase().as_str() {
                "never" => self.always_on_top = OnTopMode::Never,
                "always" => self.always_on_top = OnTopMode::Always,
                "while-searching" | "while_searching" => {
                    self.always_on_top = OnTopMode::WhileSearching;
                }
                _ => {}
            },
            "language" => {
                if !val.is_empty() {
                    self.language = val.to_string();
                }
            }
            "status_bar_style" => match val.to_ascii_lowercase().as_str() {
                "underline" | "line" | "bottom" => {
                    self.status_bar_style = StatusBarStyle::Underline;
                }
                "blue" => self.status_bar_style = StatusBarStyle::Blue,
                "orange" => self.status_bar_style = StatusBarStyle::Orange,
                _ => {}
            },
            "filter_indicator" => match val.to_ascii_lowercase().as_str() {
                "compact" | "c" => self.filter_indicator = FilterIndicatorStyle::Compact,
                "chip" | "a" => self.filter_indicator = FilterIndicatorStyle::Chip,
                _ => {}
            },
            "filter_position" => match val.to_ascii_lowercase().as_str() {
                "left" => self.filter_position = SidePos::Left,
                "right" => self.filter_position = SidePos::Right,
                _ => {}
            },
            "context_menu_mode" => match val.to_ascii_lowercase().as_str() {
                "full" => self.context_menu_mode = ContextMenuMode::Full,
                "fast" => self.context_menu_mode = ContextMenuMode::Fast,
                _ => {}
            },
            "shell_menu_warmup" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.shell_menu_warmup = b;
                }
            }
            "global_hotkey" => {
                self.global_hotkey = val.trim().to_string();
            }
            "global_hotkey_show" => {
                self.global_hotkey_show = val.trim().to_string();
            }
            "global_hotkey_new" => {
                self.global_hotkey_new = val.trim().to_string();
            }
            "global_hotkey_app" => {
                self.global_hotkey_app = val.trim().to_string();
            }
            "show_preview_panel" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.show_preview_panel = b;
                }
            }
            "preview_side" => match val.to_ascii_lowercase().as_str() {
                "left" => self.preview_side = PreviewDock::Left,
                "bottom" | "down" => self.preview_side = PreviewDock::Bottom,
                "right" => self.preview_side = PreviewDock::Right,
                _ => {}
            },
            "preview_panel_width" => {
                if let Ok(n) = val.parse::<i32>() {
                    self.preview_panel_width = n.clamp(200, 1200);
                }
            }
            "preview_panel_height" => {
                if let Ok(n) = val.parse::<i32>() {
                    self.preview_panel_height = n.clamp(140, 900);
                }
            }
            "preview_shell_handler" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.preview_shell_handler = b;
                }
            }
            "preview_max_text_kb" => {
                if let Ok(n) = val.parse::<usize>() {
                    self.preview_max_text_kb = n.clamp(16, 1024);
                }
            }
            "preview_auto_fit_path" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.preview_auto_fit_path = b;
                }
            }
            "preview_word_wrap" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.preview_word_wrap = b;
                }
            }
            "preview_hover_full_line" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.preview_hover_full_line = b;
                }
            }
            "font_size" => {
                if let Ok(n) = val.parse::<i32>() {
                    self.ui_font_size = n.clamp(9, 16);
                }
            }
            "window_x" => {
                if let Ok(n) = val.parse::<i32>() {
                    self.window_x = Some(n);
                }
            }
            "window_y" => {
                if let Ok(n) = val.parse::<i32>() {
                    self.window_y = Some(n);
                }
            }
            "window_width" => {
                if let Ok(n) = val.parse::<i32>() {
                    self.window_width = n.clamp(640, 3840);
                }
            }
            "window_height" => {
                if let Ok(n) = val.parse::<i32>() {
                    self.window_height = n.clamp(400, 2160);
                }
            }
            "window_maximized" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.window_maximized = b;
                }
            }
            "auto_refresh" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.auto_refresh = b;
                }
            }
            "auto_check_updates" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.auto_check_updates = b;
                }
            }
            "update_check_interval_hours" => {
                if let Ok(v) = val.parse::<u32>() {
                    self.update_check_interval_hours = v.min(168);
                }
            }
            "run_as_administrator" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.run_as_administrator = b;
                }
            }
            "watched_drives" => {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    self.watched_drives = trimmed.to_string();
                }
            }
            "custom_folders" => {
                self.custom_folders = val
                    .split(['|', ';'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            "recent_indexes" => {
                self.recent_indexes = val
                    .split('|')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .take(8)
                    .map(str::to_string)
                    .collect();
            }
            "run_in_background" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.run_in_background = b;
                }
            }
            "show_tray_icon" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.show_tray_icon = b;
                }
            }
            "single_click_tray" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.single_click_tray = b;
                }
            }
            "new_window_from_tray" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.new_window_from_tray = b;
                }
            }
            "home_match_case" => self.home_match_case = HomeTriState::parse_ini(val),
            "home_whole_word" => self.home_whole_word = HomeTriState::parse_ini(val),
            "home_match_path" => self.home_match_path = HomeTriState::parse_ini(val),
            "home_regex" => self.home_regex = HomeTriState::parse_ini(val),
            "home_pinyin" => self.home_pinyin = HomeTriState::parse_ini(val),
            "home_filter" => {
                if let Ok(v) = val.trim().parse::<i32>() {
                    self.home_filter = v.clamp(-1, 10);
                }
            }
            "home_sort" => {
                if let Ok(v) = val.trim().parse::<i32>() {
                    self.home_sort = v.clamp(-1, 3);
                }
            }
            "home_search" => {
                self.home_search = val.to_string();
            }
            "sort_boost_run_history" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.sort_boost_run_history = b;
                }
            }
            "search_as_you_type" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.search_as_you_type = b;
                }
            }
            "search_delay_ms" => {
                if let Ok(v) = val.trim().parse::<u32>() {
                    self.search_delay_ms = v.min(5000);
                }
            }
            "select_search_on_click" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.select_search_on_click = b;
                }
            }
            "focus_search_on_activate" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.focus_search_on_activate = b;
                }
            }
            "match_whole_filename_wildcards" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.match_whole_filename_wildcards = b;
                }
            }
            "allow_literal_operators" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.allow_literal_operators = b;
                }
            }
            "replace_forward_slashes" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.replace_forward_slashes = b;
                }
            }
            "natural_date_keywords" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.natural_date_keywords = b;
                }
            }
            "operator_or_precedence" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.operator_or_precedence = b;
                }
            }
            "hide_results_when_empty" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.hide_results_when_empty = b;
                }
            }
            "clear_selection_on_search" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.clear_selection_on_search = b;
                }
            }
            "open_path_dblclk_path_col" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.open_path_dblclk_path_col = b;
                }
            }
            "rename_skip_ext" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.rename_skip_ext = b;
                }
            }
            "sort_date_desc_first" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.sort_date_desc_first = b;
                }
            }
            "sort_size_desc_first" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.sort_size_desc_first = b;
                }
            }
            "full_row_select" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.full_row_select = b;
                }
            }
            "enable_search_history" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.enable_search_history = b;
                }
            }
            "max_search_history" => {
                if let Ok(v) = val.trim().parse::<usize>() {
                    self.max_search_history = v.clamp(5, 500);
                }
            }
            "ctx_vis_open_path" => self.ctx_vis_open_path = CtxItemVis::parse_ini(val),
            "ctx_vis_terminal" => self.ctx_vis_terminal = CtxItemVis::parse_ini(val),
            "ctx_vis_copy_name" => self.ctx_vis_copy_name = CtxItemVis::parse_ini(val),
            "ctx_vis_copy_path" => self.ctx_vis_copy_path = CtxItemVis::parse_ini(val),
            "ctx_vis_copy_wsl" => self.ctx_vis_copy_wsl = CtxItemVis::parse_ini(val),
            "ctx_vis_delete_wsl" => self.ctx_vis_delete_wsl = CtxItemVis::parse_ini(val),
            "ctx_vis_set_run_count" => self.ctx_vis_set_run_count = CtxItemVis::parse_ini(val),
            "font_family" => {
                self.ui_font_family = val.trim().to_string();
            }
            "color_list_bg" => self.color_list_bg = parse_hex_colorref(val),
            "color_list_fg" => self.color_list_fg = parse_hex_colorref(val),
            "color_sel_bg" => self.color_sel_bg = parse_hex_colorref(val),
            "color_sel_fg" => self.color_sel_fg = parse_hex_colorref(val),
            "color_hl_bg" => self.color_hl_bg = parse_hex_colorref(val),
            "color_hl_fg" => self.color_hl_fg = parse_hex_colorref(val),
            "color_edit_bg" => self.color_edit_bg = parse_hex_colorref(val),
            "color_edit_fg" => self.color_edit_fg = parse_hex_colorref(val),
            "database_location" => {
                self.database_location = val.trim().to_string();
            }
            "folder_rescan_interval_mins" => {
                if let Ok(v) = val.trim().parse::<u32>() {
                    self.folder_rescan_interval_mins = v.min(1440);
                }
            }
            "file_lists" => {
                self.file_lists = val
                    .split(['|', ';'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            _ => {}
        }
    }

    pub fn push_recent_index(&mut self, path: &Path) {
        let s = path.to_string_lossy().into_owned();
        if s.is_empty() {
            return;
        }
        self.recent_indexes.retain(|x| !x.eq_ignore_ascii_case(&s));
        self.recent_indexes.insert(0, s);
        self.recent_indexes.truncate(8);
    }

    fn apply_shortcut_kv(&mut self, key: &str, val: &str) {
        if key == "global_hotkey" {
            self.global_hotkey = val.trim().to_string();
            return;
        }
        if key == "global_hotkey_show" {
            self.global_hotkey_show = val.trim().to_string();
            return;
        }
        if key == "global_hotkey_new" {
            self.global_hotkey_new = val.trim().to_string();
            return;
        }
        if key == "global_hotkey_app" {
            self.global_hotkey_app = val.trim().to_string();
            return;
        }
        let s = &mut self.shortcuts;
        let dst = match key {
            "toggle_folder_only" => &mut s.toggle_folder_only,
            "toggle_media_filter" => &mut s.toggle_media_filter,
            "toggle_work_filter" => &mut s.toggle_work_filter,
            "toggle_app_filter" => &mut s.toggle_app_filter,
            "toggle_match_path" => &mut s.toggle_match_path,
            "toggle_whole_word" => &mut s.toggle_whole_word,
            "toggle_match_case" => &mut s.toggle_match_case,
            "toggle_regex" => &mut s.toggle_regex,
            "toggle_pinyin" => &mut s.toggle_pinyin,
            "focus_search" => &mut s.focus_search,
            "focus_filter" => &mut s.focus_filter,
            "run_history" => &mut s.run_history,
            "index_info" => &mut s.index_info,
            "open_index" => &mut s.open_index,
            "open_path" => &mut s.open_path,
            "open_terminal" => &mut s.open_terminal,
            "properties" => &mut s.properties,
            "copy_file" => &mut s.copy_file,
            "copy_path" => &mut s.copy_path,
            "copy_name" => &mut s.copy_name,
            "copy_wsl_path" => &mut s.copy_wsl_path,
            "sort_name" => &mut s.sort_name,
            "sort_path" => &mut s.sort_path,
            "sort_size" => &mut s.sort_size,
            "sort_modified" => &mut s.sort_modified,
            "refresh" => &mut s.refresh,
            "toggle_preview" => &mut s.toggle_preview,
            "flip_preview_side" => &mut s.flip_preview_side,
            "open_options" => &mut s.open_options,
            "new_window" => &mut s.new_window,
            "export_results" => &mut s.export_results,
            "close_window" => &mut s.close_window,
            "exit_app" => &mut s.exit_app,
            "reset_search" => &mut s.reset_search,
            "toggle_folders_first" => &mut s.toggle_folders_first,
            "cycle_always_on_top" => &mut s.cycle_always_on_top,
            "toggle_storage_mode" => &mut s.toggle_storage_mode,
            "invert_sort_order" => &mut s.invert_sort_order,
            "open_filter_dropdown" => &mut s.open_filter_dropdown,
            "delete_by_wsl" => &mut s.delete_by_wsl,
            "toggle_pause_sync" => &mut s.toggle_pause_sync,
            "toggle_menu_bar" => &mut s.toggle_menu_bar,
            _ => return,
        };
        *dst = val.to_string();
    }

    fn apply_throttle_kv(&mut self, key: &str, val: &str) {
        let t = &mut self.sync_throttle;
        match key {
            "enable_burst_cooldown" => {
                if let Some(b) = parse_ini_bool(val) {
                    t.enable_burst_cooldown = b;
                }
            }
            "burst_ops_per_sec_threshold" => {
                if let Ok(n) = val.parse::<u32>() {
                    t.burst_ops_per_sec_threshold = n;
                }
            }
            "burst_settle_secs" => {
                if let Ok(n) = val.parse::<u32>() {
                    t.burst_settle_secs = n;
                }
            }
            "burst_max_wait_secs" => {
                if let Ok(n) = val.parse::<u32>() {
                    t.burst_max_wait_secs = n;
                }
            }
            "track_size_updates" => {
                if let Some(b) = parse_ini_bool(val) {
                    t.track_size_updates = b;
                }
            }
            "modify_debounce_ms" => {
                if let Ok(n) = val.parse::<u32>() {
                    t.modify_debounce_ms = n;
                }
            }
            "enable_disk_busy_defer"
            | "disk_busy_pct_threshold"
            | "disk_queue_threshold"
            | "disk_settle_secs" => {}
            "enable_frn_coalescing" => {
                if let Some(b) = parse_ini_bool(val) {
                    t.enable_frn_coalescing = b;
                }
            }
            "cpu_throttle_pct" => {
                if let Ok(n) = val.parse::<u8>() {
                    t.cpu_throttle_pct = n;
                }
            }
            "cpu_defer_pct" => {
                if let Ok(n) = val.parse::<u8>() {
                    t.cpu_defer_pct = n;
                }
            }
            "idle_compact_secs" => {
                if let Ok(n) = val.parse::<u32>() {
                    t.idle_compact_secs = n;
                }
            }
            _ => {}
        }
    }

    fn apply_exclude_kv(
        &mut self,
        key: &str,
        val: &str,
        saw_exclude_folders: &mut bool,
        saw_exclude_defaults_v: &mut bool,
    ) {
        let e = &mut self.exclude;
        match key {
            "enable_exclude" => {
                if let Some(b) = parse_ini_bool(val) {
                    e.enable_exclude = b;
                }
            }
            "exclude_hidden_and_system" => {
                if let Some(b) = parse_ini_bool(val) {
                    e.exclude_hidden_and_system = b;
                }
            }
            "exclude_files" => e.exclude_files = val.trim().to_string(),
            "exclude_folders" => {
                *saw_exclude_folders = true;
                e.exclude_folders = val
                    .split(['|', ';'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            "include_only_files" => e.include_only_files = val.trim().to_string(),
            "exclude_defaults_v" => {
                if let Ok(v) = val.trim().parse::<u32>() {
                    *saw_exclude_defaults_v = true;
                    self.exclude_defaults_v = v;
                }
            }
            _ => {}
        }
    }

    pub fn to_ini(&self) -> String {
        let theme = match self.theme {
            ThemeMode::System => "system",
            ThemeMode::Dark => "dark",
            ThemeMode::Light => "light",
        };
        let hl = match self.highlight_style {
            HighlightStyle::BoldSubtle => "bold-subtle",
            HighlightStyle::AmberBlock => "amber-block",
        };
        let storage = match self.storage_mode {
            StorageMode::SsdMmap => "hybrid",
            StorageMode::InMemory => "in-ram",
            StorageMode::SsdDirectCold => "direct-disk",
        };
        let ontop = match self.always_on_top {
            OnTopMode::Never => "never",
            OnTopMode::Always => "always",
            OnTopMode::WhileSearching => "while-searching",
        };
        let sb_style = match self.status_bar_style {
            StatusBarStyle::Underline => "underline",
            StatusBarStyle::Blue => "blue",
            StatusBarStyle::Orange => "orange",
        };
        let filter_ind = match self.filter_indicator {
            FilterIndicatorStyle::Compact => "compact",
            FilterIndicatorStyle::Chip => "chip",
        };
        let filter_pos = match self.filter_position {
            SidePos::Left => "left",
            SidePos::Right => "right",
        };
        let preview_side = match self.preview_side {
            PreviewDock::Left => "left",
            PreviewDock::Bottom => "bottom",
            PreviewDock::Right => "right",
        };
        let whole_str = match self.whole_mode {
            WholeMatchMode::Off => "off",
            WholeMatchMode::Word => "word",
            WholeMatchMode::FullName => "full",
        };
        let ctx_mode = match self.context_menu_mode {
            ContextMenuMode::Full => "full",
            ContextMenuMode::Fast => "fast",
        };
        let future_mtime = match self.future_mtime_sort {
            FutureMtimeMode::PushToEnd => "push-to-end",
            FutureMtimeMode::Exclude => "exclude",
            FutureMtimeMode::Normal => "normal",
        };
        let enter_scroll = match self.enter_scroll_align {
            EnterScrollAlign::Top => "top",
            EnterScrollAlign::Center => "center",
            EnterScrollAlign::Bottom => "bottom",
        };
        let custom_folders_joined = self.custom_folders.join("|");
        let recent_joined = self.recent_indexes.join("|");
        let exclude_folders_joined = self.exclude.exclude_folders.join("|");
        let sc = &self.shortcuts;
        let st = &self.sync_throttle;
        let ex = &self.exclude;
        let run_in_bg = self.run_in_background;
        let show_tray = self.show_tray_icon;
        let single_tray = self.single_click_tray;
        let new_win_tray = self.new_window_from_tray;
        let h_mc = self.home_match_case.as_ini_str();
        let h_ww = self.home_whole_word.as_ini_str();
        let h_mp = self.home_match_path.as_ini_str();
        let h_re = self.home_regex.as_ini_str();
        let h_py = self.home_pinyin.as_ini_str();
        let h_flt = self.home_filter.clamp(-1, 10);
        let h_srt = self.home_sort.clamp(-1, 3);
        let h_q = &self.home_search;
        let h_boost_hist = self.sort_boost_run_history;
        let last_sort_str = match self.last_sort {
            SortKey::Name => "name",
            SortKey::Path => "path",
            SortKey::Size => "size",
            SortKey::Modified => "modified",
        };
        let last_sort_asc = self.last_sort_ascending;
        let s_as_type = self.search_as_you_type;
        let s_delay = self.search_delay_ms.min(5000);
        let s_sel_click = self.select_search_on_click;
        let s_focus_act = self.focus_search_on_activate;
        let s_whole_wc = self.match_whole_filename_wildcards;
        let s_lit_ops = self.allow_literal_operators;
        let s_slashes = self.replace_forward_slashes;
        let s_date_kw = self.natural_date_keywords;
        let s_or_prec = self.operator_or_precedence;
        let r_hide_empty = self.hide_results_when_empty;
        let r_clear_sel = self.clear_selection_on_search;
        let r_dbl_path = self.open_path_dblclk_path_col;
        let r_ren_skip = self.rename_skip_ext;
        let r_date_desc = self.sort_date_desc_first;
        let r_size_desc = self.sort_size_desc_first;
        let r_full_row = self.full_row_select;
        let hi_search_en = self.enable_search_history;
        let hi_search_max = self.max_search_history.clamp(5, 500);
        let cv_open = self.ctx_vis_open_path.as_ini_str();
        let cv_term = self.ctx_vis_terminal.as_ini_str();
        let cv_name = self.ctx_vis_copy_name.as_ini_str();
        let cv_path = self.ctx_vis_copy_path.as_ini_str();
        let cv_wsl = self.ctx_vis_copy_wsl.as_ini_str();
        let cv_del_wsl = self.ctx_vis_delete_wsl.as_ini_str();
        let cv_rc = self.ctx_vis_set_run_count.as_ini_str();
        let font_fam = self.ui_font_family.trim();
        let fmt_opt_col = |c: Option<u32>| c.map(colorref_to_hex).unwrap_or_default();
        let c_lbg = fmt_opt_col(self.color_list_bg);
        let c_lfg = fmt_opt_col(self.color_list_fg);
        let c_sbg = fmt_opt_col(self.color_sel_bg);
        let c_sfg = fmt_opt_col(self.color_sel_fg);
        let c_hbg = fmt_opt_col(self.color_hl_bg);
        let c_hfg = fmt_opt_col(self.color_hl_fg);
        let c_ebg = fmt_opt_col(self.color_edit_bg);
        let c_efg = fmt_opt_col(self.color_edit_fg);
        let db_loc = self.database_location.trim();
        let rescan_mins = self.folder_rescan_interval_mins.min(1440);
        let file_lists_joined = self.file_lists.join("|");
        let auto_check_updates = self.auto_check_updates;
        let update_check_interval_hours = self.update_check_interval_hours.min(168);
        let run_as_administrator = self.run_as_administrator;
        let win_x = self.window_x.map(|v| v.to_string()).unwrap_or_default();
        let win_y = self.window_y.map(|v| v.to_string()).unwrap_or_default();
        let win_max = self.window_maximized;
        let view_mode_str = match self.view_mode {
            ViewMode::Details => "details",
            ViewMode::Thumbnails => "thumbnails",
        };
        let thumb_sz = self.thumb_size.clamp(72, 280);
        let alt_row = self.alternate_row_color;
        let win_opacity = self.window_opacity.clamp(30, 100);
        let single_open = self.single_click_open;
        let app_sort_rc = self.app_sort_by_run_count;
        let app_exts = self.app_portable_exts.trim();
        let app_excl_kbuild = self.app_exclude_kbuild_cmd;
        let app_excl_pat = self.app_exclude_patterns.trim();
        let app_script_ext = self.app_show_script_ext;
        let app_preserve_ver = self.app_preserve_version_name;
        let app_supp_limit = self.app_supplement_limit.clamp(32, 2000);
        let app_inc_rh = self.app_include_run_history;
        let mut vis_norm = self.col_visible;
        vis_norm[0] = true;
        vis_norm[1] = self.show_quick_select_col;
        let col_vis_str = vis_norm
            .iter()
            .map(|&b| if b { "true" } else { "false" })
            .collect::<Vec<_>>()
            .join(",");
        let col_w_str = self
            .col_widths
            .iter()
            .map(|w| (*w).clamp(20, 2000).to_string())
            .collect::<Vec<_>>()
            .join(",");
        let ord = if is_valid_col_order(&self.col_order) {
            self.col_order
        } else {
            DEFAULT_COL_ORDER
        };
        let col_ord_str = ord
            .iter()
            .map(|o| o.to_string())
            .collect::<Vec<_>>()
            .join(",");

        format!(
            "\
; Lighthing configuration file (INI format)
; Edit while closed or reload on next launch. Set a shortcut to 'none' to disable.

[General]
; auto | en-US | zh-CN
language = {}
; system | dark | light
theme = {theme}
; bold-subtle | amber-block
highlight_style = {hl}
; underline | blue | orange
status_bar_style = {sb_style}
; compact | chip
filter_indicator = {filter_ind}
; left | right
filter_position = {filter_pos}
show_menu_bar = {}
show_filter_bar = {}
show_shortcut_osd = {}
; 10..95 (default 33)
shortcut_osd_opacity = {}
show_status_bar = {}
show_quick_select_col = {}
pinyin_search = {}
match_case = {}
; off | word | full
whole_word = {whole_str}
match_path = {}
regex = {}
filter_index = {}
last_active_filter = {}
last_sort = {last_sort_str}
last_sort_ascending = {last_sort_asc}
folders_first = {}
; push-to-end | exclude | normal
future_mtime_sort = {future_mtime}
ime_default_off = {}
close_window_on_execute = {}
double_quote_copy_path = {}
run_count_enter_top = {}
; top | center | bottom
enter_scroll_align = {enter_scroll}
enable_run_history = {}
; 10 = Alt+0..9, 36 = Alt+0..9 + A..Z
quick_select_alt_mode = {}
terminal_cmd = {}
; hybrid | in-ram | direct-disk
storage_mode = {storage}
; never | always | while-searching
always_on_top = {ontop}
; full | fast
context_menu_mode = {ctx_mode}
shell_menu_warmup = {}
show_preview_panel = {}
; left | bottom | right
preview_side = {preview_side}
preview_panel_width = {}
preview_panel_height = {}
preview_shell_handler = {}
preview_max_text_kb = {}
preview_auto_fit_path = {}
preview_word_wrap = {}
preview_hover_full_line = {}
font_size = {}
window_x = {win_x}
window_y = {win_y}
window_width = {}
window_height = {}
window_maximized = {win_max}
auto_refresh = {}
auto_check_updates = {auto_check_updates}
update_check_interval_hours = {update_check_interval_hours}
run_as_administrator = {run_as_administrator}
; auto (all fixed local NTFS/non-removable drives) or comma-separated letters e.g. C,D,E
watched_drives = {}
custom_folders = {custom_folders_joined}
recent_indexes = {recent_joined}

[Shortcuts]
global_hotkey = {}
global_hotkey_show = {}
global_hotkey_new = {}
global_hotkey_app = {}
toggle_folder_only = {}
toggle_media_filter = {}
toggle_work_filter = {}
toggle_app_filter = {}
toggle_match_path = {}
toggle_whole_word = {}
toggle_match_case = {}
toggle_regex = {}
toggle_pinyin = {}
focus_search = {}
focus_filter = {}
run_history = {}
index_info = {}
open_index = {}
open_path = {}
open_terminal = {}
properties = {}
copy_file = {}
copy_path = {}
copy_name = {}
copy_wsl_path = {}
sort_name = {}
sort_path = {}
sort_size = {}
sort_modified = {}
refresh = {}
toggle_preview = {}
flip_preview_side = {}
open_options = {}
new_window = {}
export_results = {}
close_window = {}
exit_app = {}
reset_search = {}
toggle_folders_first = {}
cycle_always_on_top = {}
toggle_storage_mode = {}
invert_sort_order = {}
open_filter_dropdown = {}
delete_by_wsl = {}
toggle_pause_sync = {}
toggle_menu_bar = {}

[SyncThrottle]
enable_burst_cooldown = {}
burst_ops_per_sec_threshold = {}
burst_settle_secs = {}
burst_max_wait_secs = {}
track_size_updates = {}
modify_debounce_ms = {}
enable_frn_coalescing = {}
cpu_throttle_pct = {}
cpu_defer_pct = {}
idle_compact_secs = {}

[Exclude]
enable_exclude = {}
exclude_hidden_and_system = {}
exclude_files = {}
exclude_folders = {exclude_folders_joined}
include_only_files = {}
exclude_defaults_v = {}

[Home]
home_match_case = {h_mc}
home_whole_word = {h_ww}
home_match_path = {h_mp}
home_regex = {h_re}
home_pinyin = {h_py}
home_filter = {h_flt}
home_sort = {h_srt}
home_search = {h_q}
sort_boost_run_history = {h_boost_hist}

[Search]
search_as_you_type = {s_as_type}
search_delay_ms = {s_delay}
select_search_on_click = {s_sel_click}
focus_search_on_activate = {s_focus_act}
match_whole_filename_wildcards = {s_whole_wc}
allow_literal_operators = {s_lit_ops}
replace_forward_slashes = {s_slashes}
natural_date_keywords = {s_date_kw}
operator_or_precedence = {s_or_prec}

[Results]
hide_results_when_empty = {r_hide_empty}
clear_selection_on_search = {r_clear_sel}
open_path_dblclk_path_col = {r_dbl_path}
rename_skip_ext = {r_ren_skip}
sort_date_desc_first = {r_date_desc}
sort_size_desc_first = {r_size_desc}
full_row_select = {r_full_row}
alternate_row_color = {alt_row}
single_click_open = {single_open}

[AppLauncher]
app_sort_by_run_count = {app_sort_rc}
app_portable_exts = {app_exts}
app_exclude_kbuild_cmd = {app_excl_kbuild}
app_exclude_patterns = {app_excl_pat}
app_show_script_ext = {app_script_ext}
app_preserve_version_name = {app_preserve_ver}
app_supplement_limit = {app_supp_limit}
app_include_run_history = {app_inc_rh}

[UI]
run_in_background = {run_in_bg}
show_tray_icon = {show_tray}
single_click_tray = {single_tray}
new_window_from_tray = {new_win_tray}
font_family = {font_fam}
view_mode = {view_mode_str}
thumb_size = {thumb_sz}
window_opacity = {win_opacity}

[Columns]
visible = {col_vis_str}
widths = {col_w_str}
order = {col_ord_str}

[Colors]
color_list_bg = {c_lbg}
color_list_fg = {c_lfg}
color_sel_bg = {c_sbg}
color_sel_fg = {c_sfg}
color_hl_bg = {c_hbg}
color_hl_fg = {c_hfg}
color_edit_bg = {c_ebg}
color_edit_fg = {c_efg}

[Indexes]
database_location = {db_loc}
folder_rescan_interval_mins = {rescan_mins}
file_lists = {file_lists_joined}

[History]
enable_search_history = {hi_search_en}
max_search_history = {hi_search_max}

[ContextMenu]
ctx_vis_open_path = {cv_open}
ctx_vis_terminal = {cv_term}
ctx_vis_copy_name = {cv_name}
ctx_vis_copy_path = {cv_path}
ctx_vis_copy_wsl = {cv_wsl}
ctx_vis_delete_wsl = {cv_del_wsl}
ctx_vis_set_run_count = {cv_rc}
",
            self.language,
            self.show_menu_bar,
            self.show_filter_bar,
            self.show_shortcut_osd,
            self.shortcut_osd_opacity.clamp(10, 95),
            self.show_status_bar,
            self.show_quick_select_col,
            self.pinyin_search,
            self.match_case,
            self.match_path,
            self.regex,
            self.filter_index,
            self.last_active_filter,
            self.folders_first,
            self.ime_default_off,
            self.close_window_on_execute,
            self.double_quote_copy_path,
            self.run_count_enter_top,
            self.enable_run_history,
            self.quick_select_alt_mode,
            self.terminal_cmd,
            self.shell_menu_warmup,
            self.show_preview_panel,
            self.preview_panel_width.clamp(200, 1200),
            self.preview_panel_height.clamp(140, 900),
            self.preview_shell_handler,
            self.preview_max_text_kb.clamp(16, 1024),
            self.preview_auto_fit_path,
            self.preview_word_wrap,
            self.preview_hover_full_line,
            self.ui_font_size.clamp(9, 16),
            self.window_width.clamp(640, 3840),
            self.window_height.clamp(400, 2160),
            self.auto_refresh,
            self.watched_drives,
            self.global_hotkey,
            self.global_hotkey_show,
            self.global_hotkey_new,
            self.global_hotkey_app,
            sc.toggle_folder_only,
            sc.toggle_media_filter,
            sc.toggle_work_filter,
            sc.toggle_app_filter,
            sc.toggle_match_path,
            sc.toggle_whole_word,
            sc.toggle_match_case,
            sc.toggle_regex,
            sc.toggle_pinyin,
            sc.focus_search,
            sc.focus_filter,
            sc.run_history,
            sc.index_info,
            sc.open_index,
            sc.open_path,
            sc.open_terminal,
            sc.properties,
            sc.copy_file,
            sc.copy_path,
            sc.copy_name,
            sc.copy_wsl_path,
            sc.sort_name,
            sc.sort_path,
            sc.sort_size,
            sc.sort_modified,
            sc.refresh,
            sc.toggle_preview,
            sc.flip_preview_side,
            sc.open_options,
            sc.new_window,
            sc.export_results,
            sc.close_window,
            sc.exit_app,
            sc.reset_search,
            sc.toggle_folders_first,
            sc.cycle_always_on_top,
            sc.toggle_storage_mode,
            sc.invert_sort_order,
            sc.open_filter_dropdown,
            sc.delete_by_wsl,
            sc.toggle_pause_sync,
            sc.toggle_menu_bar,
            st.enable_burst_cooldown,
            st.burst_ops_per_sec_threshold,
            st.burst_settle_secs,
            st.burst_max_wait_secs,
            st.track_size_updates,
            st.modify_debounce_ms,
            st.enable_frn_coalescing,
            st.cpu_throttle_pct,
            st.cpu_defer_pct,
            st.idle_compact_secs,
            ex.enable_exclude,
            ex.exclude_hidden_and_system,
            ex.exclude_files,
            ex.include_only_files,
            self.exclude_defaults_v,
        )
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        };

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("ini.tmp");
        let payload = self.to_ini();
        fs::write(&tmp, payload)?;
        let mut tmp_w: Vec<u16> = tmp.as_os_str().encode_wide().collect();
        tmp_w.push(0);
        let mut path_w: Vec<u16> = path.as_os_str().encode_wide().collect();
        path_w.push(0);
        let ok = unsafe {
            MoveFileExW(
                tmp_w.as_ptr(),
                path_w.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            ) != 0
        };
        if !ok {
            let err = io::Error::last_os_error();
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        Ok(())
    }

    pub fn decode_everything_hotkey(code: u32) -> Option<String> {
        let vk = (code & 0xFF) as u16;
        if vk == 0 {
            return None;
        }
        let mods = (code >> 8) & 0xFF;
        Some(
            KeyChord {
                ctrl: (mods & 0x01) != 0,
                alt: (mods & 0x02) != 0,
                shift: (mods & 0x04) != 0,
                win: (mods & 0x08) != 0,
                vk,
            }
            .format(),
        )
    }

    pub fn looks_like_everything_ini(text: &str) -> bool {
        let clean = text.trim_start_matches('\u{FEFF}');
        clean.lines().any(|raw| {
            let t = raw.trim();
            t.eq_ignore_ascii_case("[Everything]")
                || t.starts_with("toggle_window_key=")
                || t.starts_with("show_window_key=")
                || t.starts_with("exclude_hidden_files_and_folders=")
        })
    }

    pub fn import_everything_ini(&mut self, text: &str) -> usize {
        let mut applied = 0usize;
        for raw_line in text.trim_start_matches('\u{FEFF}').lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('[') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "toggle_window_key" => {
                    if let Ok(code) = val.parse::<u32>() {
                        self.global_hotkey = Self::decode_everything_hotkey(code)
                            .unwrap_or_else(|| String::from("none"));
                        applied += 1;
                    }
                }
                "show_window_key" => {
                    if let Ok(code) = val.parse::<u32>() {
                        self.global_hotkey_show = Self::decode_everything_hotkey(code)
                            .unwrap_or_else(|| String::from("none"));
                        applied += 1;
                    }
                }
                "new_window_key" => {
                    if let Ok(code) = val.parse::<u32>() {
                        self.global_hotkey_new = Self::decode_everything_hotkey(code)
                            .unwrap_or_else(|| String::from("none"));
                        applied += 1;
                    }
                }
                "match_case" => {
                    if let Some(b) = parse_ini_bool(val) {
                        self.match_case = b;
                        applied += 1;
                    }
                }
                "match_path" => {
                    if let Some(b) = parse_ini_bool(val) {
                        self.match_path = b;
                        applied += 1;
                    }
                }
                "match_whole_word" => {
                    if let Some(b) = parse_ini_bool(val) {
                        self.whole_mode = if b {
                            WholeMatchMode::Word
                        } else {
                            WholeMatchMode::Off
                        };
                        applied += 1;
                    }
                }
                "match_regex" => {
                    if let Some(b) = parse_ini_bool(val) {
                        self.regex = b;
                        applied += 1;
                    }
                }
                "hide_on_close" => {
                    if let Some(b) = parse_ini_bool(val) {
                        self.close_window_on_execute = b;
                        applied += 1;
                    }
                }
                "exclude_list_enabled" => {
                    if let Some(b) = parse_ini_bool(val) {
                        self.exclude.enable_exclude = b;
                        applied += 1;
                    }
                }
                "exclude_hidden_files_and_folders" => {
                    if let Some(b) = parse_ini_bool(val) {
                        self.exclude.exclude_hidden_and_system = b;
                        applied += 1;
                    }
                }
                "exclude_files" => {
                    if !val.is_empty() {
                        self.exclude.exclude_files = val.to_string();
                        applied += 1;
                    }
                }
                "exclude_folders" => {
                    let folders: Vec<String> = val
                        .split([';', '|'])
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                    if !folders.is_empty() {
                        self.exclude.exclude_folders = folders;
                        applied += 1;
                    }
                }
                "window_x" => {
                    if let Ok(n) = val.parse::<i32>() {
                        self.window_x = Some(n);
                        applied += 1;
                    }
                }
                "window_y" => {
                    if let Ok(n) = val.parse::<i32>() {
                        self.window_y = Some(n);
                        applied += 1;
                    }
                }
                "window_wide" => {
                    if let Ok(n) = val.parse::<i32>() {
                        self.window_width = n.clamp(640, 3840);
                        applied += 1;
                    }
                }
                "window_high" => {
                    if let Ok(n) = val.parse::<i32>() {
                        self.window_height = n.clamp(400, 2160);
                        applied += 1;
                    }
                }
                "maximized" => {
                    if let Some(b) = parse_ini_bool(val) {
                        self.window_maximized = b;
                        applied += 1;
                    }
                }
                _ => {}
            }
        }
        applied
    }
}

const STARTUP_RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const STARTUP_VALUE_NAME: &str = "Lighthing";
const STARTUP_TASK_NAME: &str = "LighthingStartup";
const FOLDER_CTX_SUBKEYS: [&str; 2] = [
    r"Software\Classes\Directory\shell\Lighthing",
    r"Software\Classes\Directory\Background\shell\Lighthing",
];
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn to_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn is_process_elevated() -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 || token.is_null() {
            return false;
        }
        let mut elev: TOKEN_ELEVATION = std::mem::zeroed();
        let mut ret_len: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elev as *mut _ as *mut _,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        );
        CloseHandle(token);
        ok != 0 && elev.TokenIsElevated != 0
    }
}

fn quote_win_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut slashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            slashes += 1;
        } else if ch == '"' {
            out.push_str(&"\\".repeat(slashes * 2 + 1));
            out.push('"');
            slashes = 0;
        } else {
            out.push_str(&"\\".repeat(slashes));
            out.push(ch);
            slashes = 0;
        }
    }
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}

pub fn relaunch_as_administrator(extra_args: &[String]) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SHELLEXECUTEINFOW};

    let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    let params = extra_args
        .iter()
        .map(|a| quote_win_arg(a))
        .collect::<Vec<_>>()
        .join(" ");
    let verb_w = to_wide_z("runas");
    let file_w = to_wide_z(&exe.to_string_lossy());
    let params_w = to_wide_z(&params);
    let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.lpVerb = verb_w.as_ptr();
    sei.lpFile = file_w.as_ptr();
    sei.lpParameters = if params.is_empty() {
        std::ptr::null()
    } else {
        params_w.as_ptr()
    };
    sei.nShow = 1; // SW_SHOWNORMAL
    let ok = unsafe { ShellExecuteExW(&mut sei) != 0 };
    if ok {
        Ok(())
    } else {
        Err(format!("{}", io::Error::last_os_error()))
    }
}

fn is_hkcu_run_registered() -> bool {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ,
    };
    unsafe {
        let sub = to_wide_z(STARTUP_RUN_SUBKEY);
        let name = to_wide_z(STARTUP_VALUE_NAME);
        let mut hkey = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return false;
        }
        let mut cb: u32 = 0;
        let rc = RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut cb,
        );
        RegCloseKey(hkey);
        rc == 0 && cb > 0
    }
}

fn set_hkcu_run_entry(enabled: bool) -> Result<(), u32> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY_CURRENT_USER, KEY_WRITE,
        REG_SZ,
    };
    unsafe {
        let sub = to_wide_z(STARTUP_RUN_SUBKEY);
        let name = to_wide_z(STARTUP_VALUE_NAME);
        let mut hkey = std::ptr::null_mut();
        let rc = RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_WRITE, &mut hkey);
        if rc != 0 {
            return Err(rc);
        }
        let res = if enabled {
            let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("lighthing-gui.exe"));
            let cmd = format!("\"{}\" --minimized", exe.display());
            let wide = to_wide_z(&cmd);
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            RegSetValueExW(
                hkey,
                name.as_ptr(),
                0,
                REG_SZ,
                bytes.as_ptr(),
                bytes.len() as u32,
            )
        } else {
            let del = RegDeleteValueW(hkey, name.as_ptr());
            if del == 2 { 0 } else { del }
        };
        RegCloseKey(hkey);
        if res == 0 { Ok(()) } else { Err(res) }
    }
}

fn is_startup_task_registered() -> bool {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, HKEY_LOCAL_MACHINE, KEY_READ,
    };
    const ERROR_FILE_NOT_FOUND: u32 = 2;

    let sub = to_wide_z(&format!(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Schedule\TaskCache\Tree\{STARTUP_TASK_NAME}"
    ));
    let mut hkey = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub.as_ptr(), 0, KEY_READ, &mut hkey) } as u32;
    if rc == 0 {
        unsafe {
            RegCloseKey(hkey);
        }
        return true;
    }
    if rc == ERROR_FILE_NOT_FOUND {
        return false;
    }

    let schtasks_path = system32_exe("schtasks.exe");
    std::process::Command::new(&schtasks_path)
        .args(["/Query", "/TN", STARTUP_TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .is_ok_and(|o| o.status.success())
}

fn system32_exe(exe: &str) -> String {
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = vec![0u16; 260];
    loop {
        let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
        if len == 0 {
            return exe.to_string();
        }
        if (len as usize) < buf.len() {
            let dir = String::from_utf16_lossy(&buf[..len as usize]);
            return Path::new(&dir).join(exe).to_string_lossy().into_owned();
        }
        buf.resize(len as usize + 1, 0);
    }
}

fn run_schtasks_elevated_if_needed(params: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SHELLEXECUTEINFOW};
    const WAIT_OBJECT_0: u32 = 0;

    let schtasks_path = system32_exe("schtasks.exe");
    if is_process_elevated() {
        let out = std::process::Command::new(&schtasks_path)
            .raw_arg(params)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed to invoke schtasks.exe: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if msg.is_empty() {
            format!("schtasks exited with {:?}", out.status.code())
        } else {
            msg
        });
    }

    let verb_w = to_wide_z("runas");
    let file_w = to_wide_z(&schtasks_path);
    let params_w = to_wide_z(params);
    let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = 0x0000_0040; // SEE_MASK_NOCLOSEPROCESS
    sei.lpVerb = verb_w.as_ptr();
    sei.lpFile = file_w.as_ptr();
    sei.lpParameters = params_w.as_ptr();
    sei.nShow = 0; // SW_HIDE

    let ok = unsafe { ShellExecuteExW(&mut sei) != 0 };
    if !ok || sei.hProcess.is_null() {
        return Err(format!("UAC cancelled or failed: {}", io::Error::last_os_error()));
    }
    let mut code = 1u32;
    let wait_res = unsafe {
        let w = WaitForSingleObject(sei.hProcess, 15_000);
        if w == WAIT_OBJECT_0 {
            let _ = GetExitCodeProcess(sei.hProcess, &mut code);
        }
        CloseHandle(sei.hProcess);
        w
    };
    if wait_res != WAIT_OBJECT_0 {
        return Err(format!("schtasks timed out or wait failed (status {wait_res})"));
    }
    if code == 0 {
        Ok(())
    } else {
        Err(format!("schtasks exited with code {code}"))
    }
}

pub fn is_run_at_startup() -> bool {
    is_hkcu_run_registered() || is_startup_task_registered()
}

fn xml_escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn xml_unescape_text(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn current_user_id_for_task() -> Option<String> {
    let user = std::env::var("USERNAME").ok().map(|s| s.trim().to_string())?;
    if user.is_empty() {
        return None;
    }
    if let Ok(domain) = std::env::var("USERDOMAIN") {
        let dom = domain.trim();
        if !dom.is_empty() {
            return Some(format!("{dom}\\{user}"));
        }
    }
    Some(user)
}

pub fn build_startup_task_xml(exe: &Path, user_id: Option<&str>) -> String {
    let exe_escaped = xml_escape_text(&exe.display().to_string());
    let user_line = user_id
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(|u| format!("      <UserId>{}</UserId>\r\n", xml_escape_text(u)))
        .unwrap_or_default();

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
  <RegistrationInfo>\r\n\
    <Description>Start Lighthing elevated at user logon</Description>\r\n\
    <URI>\\{STARTUP_TASK_NAME}</URI>\r\n\
  </RegistrationInfo>\r\n\
  <Triggers>\r\n\
    <LogonTrigger>\r\n\
      <Enabled>true</Enabled>\r\n\
    </LogonTrigger>\r\n\
  </Triggers>\r\n\
  <Principals>\r\n\
    <Principal id=\"Author\">\r\n\
{user_line}\
      <LogonType>InteractiveToken</LogonType>\r\n\
      <RunLevel>HighestAvailable</RunLevel>\r\n\
    </Principal>\r\n\
  </Principals>\r\n\
  <Settings>\r\n\
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n\
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
    <AllowHardTerminate>true</AllowHardTerminate>\r\n\
    <StartWhenAvailable>true</StartWhenAvailable>\r\n\
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\r\n\
    <IdleSettings>\r\n\
      <StopOnIdleEnd>false</StopOnIdleEnd>\r\n\
      <RestartOnIdle>false</RestartOnIdle>\r\n\
    </IdleSettings>\r\n\
    <AllowStartOnDemand>true</AllowStartOnDemand>\r\n\
    <Enabled>true</Enabled>\r\n\
    <Hidden>false</Hidden>\r\n\
    <RunOnlyIfIdle>false</RunOnlyIfIdle>\r\n\
    <WakeToRun>false</WakeToRun>\r\n\
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\r\n\
    <Priority>5</Priority>\r\n\
  </Settings>\r\n\
  <Actions Context=\"Author\">\r\n\
    <Exec>\r\n\
      <Command>&quot;{exe_escaped}&quot;</Command>\r\n\
      <Arguments>--minimized</Arguments>\r\n\
    </Exec>\r\n\
  </Actions>\r\n\
</Task>\r\n"
    )
}

pub fn encode_utf16le_bom(s: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + s.len() * 2);
    bytes.push(0xFF);
    bytes.push(0xFE);
    for unit in s.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

fn decode_schtasks_xml_output(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) && bytes.len() >= 4 {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    let odd_zeros = bytes
        .iter()
        .skip(1)
        .step_by(2)
        .filter(|&&b| b == 0)
        .count();
    if bytes.len() >= 8 && bytes.len().is_multiple_of(2) && odd_zeros > bytes.len() / 4 {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn startup_task_xml_needs_repair(xml: &str) -> bool {
    let compact: String = xml
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    !compact.contains("<executiontimelimit>pt0s</executiontimelimit>")
        || compact.contains("<disallowstartifonbatteries>true</disallowstartifonbatteries>")
        || compact.contains("<stopifgoingonbatteries>true</stopifgoingonbatteries>")
        || compact.contains("<stoponidleend>true</stoponidleend>")
}

fn extract_xml_tag_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = start + xml[start..].find(&close)?;
    let decoded = xml_unescape_text(xml[start..end].trim());
    let cleaned = if tag.eq_ignore_ascii_case("Command") {
        decoded.trim().trim_matches('"').trim().to_string()
    } else {
        decoded.trim().to_string()
    };
    (!cleaned.is_empty()).then_some(cleaned)
}

fn register_startup_task_xml(exe: &Path, user_id: Option<&str>) -> Result<(), String> {
    let xml = build_startup_task_xml(exe, user_id);
    let xml_bytes = encode_utf16le_bom(&xml);
    let xml_path = std::env::temp_dir().join(format!(
        "lighthing_startup_task_{}.xml",
        std::process::id()
    ));
    fs::write(&xml_path, xml_bytes)
        .map_err(|e| format!("Failed to write startup task XML: {e}"))?;

    let create_args = format!(
        "/Create /TN \"{STARTUP_TASK_NAME}\" /XML \"{}\" /F",
        xml_path.display()
    );
    let res = run_schtasks_elevated_if_needed(&create_args);
    let _ = fs::remove_file(&xml_path);
    res
}

pub fn spawn_repair_startup_task_if_needed() {
    if !is_process_elevated() || !is_startup_task_registered() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("repair-startup-task".into())
        .spawn(|| {
            use std::os::windows::process::CommandExt;
            let schtasks_path = system32_exe("schtasks.exe");
            let Ok(out) = std::process::Command::new(&schtasks_path)
                .args(["/Query", "/TN", STARTUP_TASK_NAME, "/XML"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
            else {
                return;
            };
            if !out.status.success() {
                return;
            }
            let xml = decode_schtasks_xml_output(&out.stdout);
            if !startup_task_xml_needs_repair(&xml) {
                return;
            }
            let existing_cmd = extract_xml_tag_text(&xml, "Command")
                .map(PathBuf::from)
                .filter(|p| p.is_file());
            let exe_path = existing_cmd.unwrap_or_else(|| {
                std::env::current_exe().unwrap_or_else(|_| PathBuf::from("lighthing-gui.exe"))
            });
            let user_id =
                extract_xml_tag_text(&xml, "UserId").or_else(current_user_id_for_task);
            let _ = register_startup_task_xml(&exe_path, user_id.as_deref());
        });
}

pub fn set_run_at_startup(enabled: bool, run_as_admin: bool) -> Result<(), String> {
    if !enabled {
        let reg_res = set_hkcu_run_entry(false);
        if is_startup_task_registered() {
            run_schtasks_elevated_if_needed(&format!("/Delete /TN \"{STARTUP_TASK_NAME}\" /F"))?;
        }
        return reg_res.map_err(|e| format!("Registry delete failed (Win32 error {e})"));
    }

    if run_as_admin {
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("lighthing-gui.exe"));
        let user_id = current_user_id_for_task();
        match register_startup_task_xml(&exe, user_id.as_deref()) {
            Ok(()) => {
                let _ = set_hkcu_run_entry(false);
                Ok(())
            }
            Err(err) => {
                // Keep standard user logon entry working instead of leaving startup disabled.
                let _ = set_hkcu_run_entry(true);
                Err(format!(
                    "Created standard HKCU startup entry instead of elevated scheduled task: {err}"
                ))
            }
        }
    } else {
        set_hkcu_run_entry(true).map_err(|e| format!("Registry write failed (Win32 error {e})"))?;
        if is_startup_task_registered() {
            let _ = run_schtasks_elevated_if_needed(&format!("/Delete /TN \"{STARTUP_TASK_NAME}\" /F"));
        }
        Ok(())
    }
}

pub fn is_folder_context_menu_enabled() -> bool {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, HKEY_CURRENT_USER, KEY_READ,
    };
    let check_path = format!("{}\\command", FOLDER_CTX_SUBKEYS[0]);
    let sub = to_wide_z(&check_path);
    let mut hkey = std::ptr::null_mut();
    let ok = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut hkey) == 0 };
    if ok {
        unsafe {
            RegCloseKey(hkey);
        }
    }
    ok
}

pub fn set_folder_context_menu(enabled: bool, is_zh: bool) -> Result<(), u32> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY_CURRENT_USER, KEY_WRITE,
        REG_SZ,
    };

    unsafe {
        if !enabled {
            for base in FOLDER_CTX_SUBKEYS {
                let sub = to_wide_z(base);
                let rc = RegDeleteTreeW(HKEY_CURRENT_USER, sub.as_ptr());
                if rc != 0 && rc != 2 {
                    return Err(rc);
                }
            }
            return Ok(());
        }

        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("lighthing-gui.exe"));
        let exe_str = exe.display().to_string();
        let label = if is_zh {
            "用 Lighthing 搜索..."
        } else {
            "Search with Lighthing..."
        };
        let icon_val = format!("{exe_str},0");
        let cmd_val = format!("\"{exe_str}\" --new-window --search-folder \"%V\"");

        let write_str = |hkey: windows_sys::Win32::System::Registry::HKEY, name: Option<&str>, val: &str| -> u32 {
            let wide_v = to_wide_z(val);
            let bytes = std::slice::from_raw_parts(wide_v.as_ptr() as *const u8, wide_v.len() * 2);
            let name_w = name.map(to_wide_z);
            let name_ptr = name_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
            RegSetValueExW(hkey, name_ptr, 0, REG_SZ, bytes.as_ptr(), bytes.len() as u32)
        };

        for base in FOLDER_CTX_SUBKEYS {
            let sub = to_wide_z(base);
            let mut hkey = std::ptr::null_mut();
            let rc = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                sub.as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_WRITE,
                std::ptr::null(),
                &mut hkey,
                std::ptr::null_mut(),
            );
            if rc != 0 {
                return Err(rc);
            }
            let r1 = write_str(hkey, None, label);
            let r2 = write_str(hkey, Some("Icon"), &icon_val);
            RegCloseKey(hkey);
            if r1 != 0 {
                return Err(r1);
            }
            if r2 != 0 {
                return Err(r2);
            }

            let cmd_sub = to_wide_z(&format!("{base}\\command"));
            let mut hcmd = std::ptr::null_mut();
            let rc2 = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                cmd_sub.as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_WRITE,
                std::ptr::null(),
                &mut hcmd,
                std::ptr::null_mut(),
            );
            if rc2 != 0 {
                return Err(rc2);
            }
            let r3 = write_str(hcmd, None, &cmd_val);
            RegCloseKey(hcmd);
            if r3 != 0 {
                return Err(r3);
            }
        }
        Ok(())
    }
}

fn start_menu_shortcut_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .map(|p| p.join(r"Microsoft\Windows\Start Menu\Programs\Lighthing.lnk"))
}

fn desktop_shortcut_path() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .map(|p| p.join(r"Desktop\Lighthing.lnk"))
}

pub fn is_start_menu_shortcut_installed() -> bool {
    start_menu_shortcut_path().is_some_and(|p| p.is_file())
}

pub fn is_desktop_shortcut_installed() -> bool {
    desktop_shortcut_path().is_some_and(|p| p.is_file())
}

fn set_windows_shortcut(lnk_path: Option<PathBuf>, enabled: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;

    let Some(path) = lnk_path else {
        return Err("Cannot resolve shortcut folder".to_string());
    };
    if !enabled {
        if path.is_file() {
            fs::remove_file(&path).map_err(|e| format!("Failed to remove {}: {e}", path.display()))?;
        }
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    let exe_dir = exe.parent().unwrap_or_else(|| Path::new("."));
    let esc = |p: &Path| p.display().to_string().replace('\'', "''");
    let script = format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{}');$s.TargetPath='{}';$s.WorkingDirectory='{}';$s.IconLocation='{},0';$s.Save()",
        esc(&path),
        esc(&exe),
        esc(exe_dir),
        esc(&exe)
    );
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to create shortcut: {e}"))?;
    if out.status.success() && path.is_file() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() {
            format!("Shortcut creation failed (code {:?})", out.status.code())
        } else {
            err
        })
    }
}

pub fn set_start_menu_shortcut(enabled: bool) -> Result<(), String> {
    set_windows_shortcut(start_menu_shortcut_path(), enabled)
}

pub fn set_desktop_shortcut(enabled: bool) -> Result<(), String> {
    set_windows_shortcut(desktop_shortcut_path(), enabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_ini_roundtrip_and_fallback() {
        let dir = std::env::temp_dir().join("lighthing_cfg_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lighthing.ini");

        let mut cfg = AppConfig {
            theme: ThemeMode::Dark,
            highlight_style: HighlightStyle::AmberBlock,
            status_bar_style: StatusBarStyle::Blue,
            filter_indicator: FilterIndicatorStyle::Chip,
            filter_position: SidePos::Right,
            context_menu_mode: ContextMenuMode::Fast,
            shell_menu_warmup: false,
            global_hotkey: "Ctrl+Alt+Space".into(),
            global_hotkey_show: "Ctrl+Shift+Space".into(),
            global_hotkey_new: "Win+`".into(),
            show_preview_panel: true,
            shortcut_osd_opacity: 45,
            preview_side: PreviewDock::Bottom,
            preview_panel_width: 440,
            preview_panel_height: 300,
            preview_shell_handler: false,
            preview_max_text_kb: 256,
            preview_auto_fit_path: false,
            preview_word_wrap: true,
            preview_hover_full_line: false,
            ui_font_size: 12,
            window_x: Some(-1200),
            window_y: Some(180),
            window_width: 1120,
            window_height: 700,
            window_maximized: true,
            auto_refresh: false,
            auto_check_updates: false,
            update_check_interval_hours: 12,
            run_as_administrator: true,
            watched_drives: "C,D".into(),
            custom_folders: vec![r"E:\Work".into(), r"F:\Media".into()],
            language: "zh-CN".into(),
            match_case: true,
            whole_mode: WholeMatchMode::FullName,
            match_path: true,
            regex: true,
            filter_index: 4,
            last_active_filter: 4,
            last_sort: SortKey::Modified,
            last_sort_ascending: false,
            folders_first: true,
            sort_boost_run_history: false,
            enter_scroll_align: EnterScrollAlign::Bottom,
            future_mtime_sort: FutureMtimeMode::Exclude,
            storage_mode: StorageMode::InMemory,
            quick_select_alt_mode: 36,
            terminal_cmd: "cmd.exe /K cd /d \"{dir}\"".into(),
            sync_throttle: SyncThrottleConfig {
                burst_ops_per_sec_threshold: 350,
                modify_debounce_ms: 1500,
                track_size_updates: false,
                ..Default::default()
            },
            exclude: ExcludeConfig {
                enable_exclude: true,
                exclude_hidden_and_system: true,
                exclude_files: "*.lnk;*.tmp".into(),
                exclude_folders: vec![r"C:\Windows\Temp".into(), "node_modules".into()],
                include_only_files: String::new(),
            },
            run_in_background: false,
            single_click_tray: false,
            home_match_case: HomeTriState::Off,
            home_filter: 2,
            home_search: "ext:rs".into(),
            search_delay_ms: 250,
            natural_date_keywords: false,
            operator_or_precedence: true,
            hide_results_when_empty: true,
            open_path_dblclk_path_col: false,
            max_search_history: 120,
            ctx_vis_delete_wsl: CtxItemVis::ShiftOnly,
            ui_font_family: "Consolas".into(),
            color_list_bg: parse_hex_colorref("#123456"),
            color_list_fg: parse_hex_colorref("#ABCDEF"),
            color_sel_bg: parse_hex_colorref("#224466"),
            color_sel_fg: Some(0x00112233),
            color_hl_bg: parse_hex_colorref("#FEDCB0"),
            color_hl_fg: None,
            color_edit_bg: parse_hex_colorref("#010203"),
            color_edit_fg: parse_hex_colorref("#FAFAFA"),
            database_location: r"D:\Indexes\custom.lthg".into(),
            folder_rescan_interval_mins: 60,
            file_lists: vec![r"D:\Archive\nas.efu".into(), r"E:\Cold\backup.efu".into()],
            ..Default::default()
        };
        cfg.push_recent_index(Path::new(r"C:\test\a.lthg"));
        cfg.push_recent_index(Path::new(r"D:\test\b.lthg"));
        assert_eq!(cfg.shortcuts.toggle_regex, "Alt+R");
        assert_eq!(cfg.shortcuts.toggle_media_filter, "Alt+V");
        assert_eq!(cfg.shortcuts.toggle_work_filter, "Alt+D");
        assert_eq!(cfg.shortcuts.toggle_app_filter, "Alt+A");
        assert_eq!(cfg.global_hotkey_app, "Alt+Space");
        assert_eq!(cfg.shortcuts.reset_search, "Alt+Shift+A");
        cfg.shortcuts.toggle_regex = "Ctrl+Alt+R".into();
        cfg.shortcuts.export_results = "Ctrl+Shift+E".into();
        cfg.save_to(&path).unwrap();
        let loaded = AppConfig::load_from(&path);
        assert_eq!(loaded, cfg);
        assert_eq!(loaded.update_check_interval_hours, 12);
        assert_eq!(AppConfig::default().update_check_interval_hours, 6);

        // Legacy storage_mode spelling still parses cleanly
        let legacy_ini = "[General]\nstorage_mode = ssd-mmap\nenter_scroll_align = top\n[SyncThrottle]\ndisk_busy_pct_threshold = 70\n";
        let legacy_parsed = AppConfig::from_ini(legacy_ini);
        assert_eq!(legacy_parsed.storage_mode, StorageMode::SsdMmap);
        assert_eq!(legacy_parsed.enter_scroll_align, EnterScrollAlign::Top);

        // Legacy JSON still parses seamlessly when loaded explicitly
        let json_path = dir.join("config.json");
        fs::write(&json_path, serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(AppConfig::load_from(&json_path), cfg);

        fs::write(&path, "not valid ini without key equals value").unwrap();
        let fallback = AppConfig::load_from(&path);
        assert_eq!(fallback, AppConfig::default());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn key_chord_parsing_and_matching() {
        assert!(chord_matches("Alt+R", false, true, false, b'R' as u16));
        assert!(!chord_matches("Alt+R", true, false, false, b'R' as u16));
        assert!(chord_matches("Ctrl+Shift+D", true, false, true, b'D' as u16));
        assert!(chord_matches("Ctrl+Alt+C", true, true, false, b'C' as u16));
        assert!(chord_matches("F5", false, false, false, 0x74));
        assert!(chord_matches("Ctrl+Enter", true, false, false, 0x0D));
        assert!(!chord_matches("none", false, true, false, b'R' as u16));

        let win_chord = KeyChord::parse("Ctrl+Win+F12").unwrap();
        assert!(win_chord.matches_full(true, false, false, true, 0x7B));
        assert_eq!(win_chord.format(), "Ctrl+Win+F12");
        assert_eq!(KeyChord::parse("Alt+`").unwrap().format(), "Alt+`");
        let win_grave = KeyChord::parse("Win+`").unwrap();
        assert!(win_grave.matches_full(false, false, false, true, 0xC0));
        assert_eq!(win_grave.format(), "Win+`");

        // Multi-shortcut list, dedup append, and primary display
        assert!(chord_matches("Ctrl+L, Alt+D", true, false, false, b'L' as u16));
        assert!(chord_matches("Ctrl+L, Alt+D", false, true, false, b'D' as u16));
        assert!(!chord_matches("Ctrl+L, Alt+D", false, false, true, b'L' as u16));
        assert_eq!(primary_chord_display("Ctrl+L, Alt+D"), "Ctrl+L");
        assert_eq!(primary_chord_display("none"), "");
        assert_eq!(append_chord_spec("Ctrl+L", "Alt+D"), "Ctrl+L, Alt+D");
        assert_eq!(append_chord_spec("Ctrl+L, Alt+D", "alt+d"), "Ctrl+L, Alt+D");
        assert_eq!(append_chord_spec("none", "Ctrl+K"), "Ctrl+K");

        // COLORREF <-> #RRGGBB non-palindromic roundtrip (checks R/B channel order)
        let cr = parse_hex_colorref("#123456").unwrap();
        assert_eq!(cr, 0x0056_3412);
        assert_eq!(colorref_to_hex(cr), "#123456");
    }

    #[test]
    fn everything_ini_import_and_hotkey_decoding() {
        assert_eq!(AppConfig::decode_everything_hotkey(2240).as_deref(), Some("Win+`"));
        assert_eq!(AppConfig::decode_everything_hotkey(1350).as_deref(), Some("Ctrl+Shift+F"));
        assert_eq!(AppConfig::decode_everything_hotkey(2118).as_deref(), Some("Win+F"));
        assert_eq!(AppConfig::decode_everything_hotkey(0), None);

        let sample = "[Everything]\ntoggle_window_key=2240\nshow_window_key=1350\nnew_window_key=0\nmatch_case=1\nexclude_hidden_files_and_folders=1\nexclude_files=*.tmp;*.bak\nexclude_folders=C:\\Temp;D:\\Cache\nwindow_wide=1040\nwindow_high=630\n";
        assert!(AppConfig::looks_like_everything_ini(sample));
        let mut cfg = AppConfig::default();
        let count = cfg.import_everything_ini(sample);
        assert!(count >= 8);
        assert_eq!(cfg.global_hotkey, "Win+`");
        assert_eq!(cfg.global_hotkey_show, "Ctrl+Shift+F");
        assert_eq!(cfg.global_hotkey_new, "none");
        assert!(cfg.match_case);
        assert!(cfg.exclude.exclude_hidden_and_system);
        assert_eq!(cfg.exclude.exclude_files, "*.tmp;*.bak");
        assert_eq!(cfg.exclude.exclude_folders, vec![r"C:\Temp", r"D:\Cache"]);
        assert_eq!(cfg.window_width, 1040);
        assert_eq!(cfg.window_height, 630);
    }

    #[test]
    fn exclude_defaults_v1_migration_preserves_user_choices() {
        // 1. Legacy pre-v1 INI with empty exclude_folders gets seeded with the 5 .git subdirs
        let legacy_empty = "[Exclude]\nexclude_folders = \n";
        let (cfg1, mig1) = AppConfig::from_ini_with_migrated(legacy_empty);
        assert!(mig1);
        assert_eq!(cfg1.exclude_defaults_v, 1);
        for d in lighthing_core::DEFAULT_EXCLUDE_FOLDERS {
            assert!(cfg1.exclude.exclude_folders.iter().any(|x| x == d));
        }

        // 2. Legacy pre-v1 INI with user folders keeps user entry and appends missing defaults once
        let legacy_custom = "[Exclude]\nexclude_folders = D:\\Cache|.git\\LOGS\n";
        let (cfg2, mig2) = AppConfig::from_ini_with_migrated(legacy_custom);
        assert!(mig2);
        assert_eq!(cfg2.exclude_defaults_v, 1);
        assert_eq!(cfg2.exclude.exclude_folders[0], r"D:\Cache");
        assert_eq!(cfg2.exclude.exclude_folders[1], r".git\LOGS");
        assert_eq!(cfg2.exclude.exclude_folders.len(), 6);

        // 3. v1 INI where user intentionally cleared exclude_folders stays empty
        let v1_cleared = "[Exclude]\nexclude_folders = \nexclude_defaults_v = 1\n";
        let (cfg3, mig3) = AppConfig::from_ini_with_migrated(v1_cleared);
        assert!(!mig3);
        assert_eq!(cfg3.exclude_defaults_v, 1);
        assert!(cfg3.exclude.exclude_folders.is_empty());
    }

    #[test]
    fn app_launcher_shortcut_upgrade_migrates_alt_a_work_filter_to_alt_d() {
        let old_ini = "[Shortcuts]\ntoggle_work_filter = Alt+A\n";
        let (cfg, migrated) = AppConfig::from_ini_with_migrated(old_ini);
        assert!(migrated);
        assert_eq!(cfg.shortcuts.toggle_work_filter, "Alt+D");
        assert_eq!(cfg.shortcuts.toggle_app_filter, "Alt+A");
        assert_eq!(cfg.global_hotkey_app, "Alt+Space");

        // Explicit custom INI keeps user choice when toggle_app_filter is present
        let custom_ini = "[Shortcuts]\nglobal_hotkey_app = Ctrl+Alt+A\ntoggle_app_filter = Alt+A\ntoggle_work_filter = Alt+Shift+W\n";
        let (cfg2, mig2) = AppConfig::from_ini_with_migrated(custom_ini);
        assert!(!mig2);
        assert_eq!(cfg2.global_hotkey_app, "Ctrl+Alt+A");
        assert_eq!(cfg2.shortcuts.toggle_work_filter, "Alt+Shift+W");
    }

    #[test]
    fn columns_and_view_settings_roundtrip_and_invalid_order_fallback() {
        let cfg = AppConfig {
            view_mode: ViewMode::Thumbnails,
            thumb_size: 192,
            alternate_row_color: true,
            window_opacity: 85,
            single_click_open: true,
            col_visible: [true, true, true, true, true, true, false, true, false, false],
            col_widths: [300, 32, 95, 140, 480, 75, 130, 66, 120, 70],
            col_order: [1, 0, 5, 2, 3, 7, 4, 6, 8, 9],
            ..AppConfig::default()
        };

        let ini = cfg.to_ini();
        let loaded = AppConfig::from_ini(&ini);
        assert_eq!(loaded.view_mode, ViewMode::Thumbnails);
        assert_eq!(loaded.thumb_size, 192);
        assert!(loaded.alternate_row_color);
        assert_eq!(loaded.window_opacity, 85);
        assert!(loaded.single_click_open);
        assert_eq!(loaded.col_visible, cfg.col_visible);
        assert_eq!(loaded.col_widths, cfg.col_widths);
        assert_eq!(loaded.col_order, cfg.col_order);

        let bad_order_ini = "[Columns]\norder = 0,0,1,2,3,4,5,6,7,8\n";
        let fallback = AppConfig::from_ini(bad_order_ini);
        assert_eq!(fallback.col_order, DEFAULT_COL_ORDER);
    }

    #[test]
    fn app_launcher_config_roundtrip_and_parsers() {
        let def = AppConfig::default();
        assert!(def.app_sort_by_run_count);
        assert_eq!(def.app_portable_exts, "exe;bat;cmd");
        assert!(def.app_exclude_kbuild_cmd);
        assert_eq!(def.app_exclude_patterns, "");
        assert!(def.app_show_script_ext);
        assert!(def.app_preserve_version_name);
        assert_eq!(def.app_supplement_limit, 512);
        assert!(def.app_include_run_history);

        let cfg = AppConfig {
            app_sort_by_run_count: false,
            app_portable_exts: "*.EXE; .bat, cmd ps1;exe".into(),
            app_exclude_kbuild_cmd: false,
            app_exclude_patterns: "*setup*;*\\backup\\*;".into(),
            app_show_script_ext: false,
            app_preserve_version_name: false,
            app_supplement_limit: 99999,
            app_include_run_history: false,
            ..AppConfig::default()
        };
        let ini = cfg.to_ini();
        let loaded = AppConfig::from_ini(&ini);
        assert!(!loaded.app_sort_by_run_count);
        assert_eq!(loaded.app_portable_exts, "*.EXE; .bat, cmd ps1;exe");
        assert!(!loaded.app_exclude_kbuild_cmd);
        assert_eq!(loaded.app_exclude_patterns, "*setup*;*\\backup\\*;");
        assert!(!loaded.app_show_script_ext);
        assert!(!loaded.app_preserve_version_name);
        assert_eq!(loaded.app_supplement_limit, 2000);
        assert!(!loaded.app_include_run_history);

        assert_eq!(
            parse_app_portable_exts("*.EXE; .bat, cmd ps1;exe"),
            vec!["exe", "bat", "cmd", "ps1"]
        );
        assert!(parse_app_portable_exts("  ; . * ").is_empty());
        assert_eq!(
            parse_app_exclude_patterns(" *Setup* ; D:/backup/ ; *setup* "),
            vec!["*setup*", "d:/backup/"]
        );
    }

    #[test]
    fn startup_task_xml_disables_timeout_and_battery_stops() {
        let exe = Path::new(r"D:\Apps\R&D Tools\lighthing-gui.exe");
        let xml = build_startup_task_xml(exe, Some(r"DOMAIN\user&1"));
        assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(xml.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
        assert!(xml.contains("<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>"));
        assert!(xml.contains("<StopOnIdleEnd>false</StopOnIdleEnd>"));
        assert!(xml.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(xml.contains("<Priority>5</Priority>"));
        assert!(xml.contains("<Command>&quot;D:\\Apps\\R&amp;D Tools\\lighthing-gui.exe&quot;</Command>"));
        assert!(xml.contains("<UserId>DOMAIN\\user&amp;1</UserId>"));
        assert!(!startup_task_xml_needs_repair(&xml));

        let bytes = encode_utf16le_bom(&xml);
        assert!(bytes.starts_with(&[0xFF, 0xFE]));
        assert_eq!(decode_schtasks_xml_output(&bytes), xml);
    }

    #[test]
    fn startup_task_xml_needs_repair_flags_legacy_72h_and_battery_xml() {
        let legacy_xml = r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Principals>
    <Principal id="Author">
      <UserId>S-1-5-21-100-200-300-1004</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <DisallowStartIfOnBatteries>true</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>true</StopIfGoingOnBatteries>
    <IdleSettings>
      <StopOnIdleEnd>true</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>"D:\project\git\lighthing\target\release\lighthing-gui.exe"</Command>
      <Arguments>--minimized</Arguments>
    </Exec>
  </Actions>
</Task>"#;
        assert!(startup_task_xml_needs_repair(legacy_xml));
        assert_eq!(
            extract_xml_tag_text(legacy_xml, "Command").as_deref(),
            Some(r"D:\project\git\lighthing\target\release\lighthing-gui.exe")
        );
        assert_eq!(
            extract_xml_tag_text(legacy_xml, "UserId").as_deref(),
            Some("S-1-5-21-100-200-300-1004")
        );
    }
}
