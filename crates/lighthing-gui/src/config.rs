use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use lighthing_core::StorageMode;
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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SyncThrottleConfig {
    pub enable_burst_cooldown: bool,
    pub burst_ops_per_sec_threshold: u32,
    pub burst_settle_secs: u32,
    pub burst_max_wait_secs: u32,
    pub enable_disk_busy_defer: bool,
    pub disk_busy_pct_threshold: u8,
    pub disk_queue_threshold: u32,
    pub disk_settle_secs: u32,
    pub enable_frn_coalescing: bool,
    pub cpu_throttle_pct: u8,
    pub cpu_defer_pct: u8,
    pub idle_compact_secs: u32,
}

impl Default for SyncThrottleConfig {
    fn default() -> Self {
        Self {
            enable_burst_cooldown: true,
            burst_ops_per_sec_threshold: 500,
            burst_settle_secs: 4,
            burst_max_wait_secs: 30,
            enable_disk_busy_defer: true,
            disk_busy_pct_threshold: 70,
            disk_queue_threshold: 4,
            disk_settle_secs: 5,
            enable_frn_coalescing: true,
            cpu_throttle_pct: 40,
            cpu_defer_pct: 75,
            idle_compact_secs: 30,
        }
    }
}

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
    pub ime_default_off: bool,
    pub close_window_on_execute: bool,
    pub double_quote_copy_path: bool,
    pub run_count_enter_top: bool,
    pub enable_run_history: bool,
    pub quick_select_alt_mode: u8,
    pub terminal_cmd: String,
    pub storage_mode: StorageMode,
    pub always_on_top: OnTopMode,
    pub shortcuts: ShortcutConfig,
    pub sync_throttle: SyncThrottleConfig,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyChord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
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
        }
        let upper = tok.to_ascii_uppercase();
        if let Some(rest) = upper.strip_prefix('F') {
            if let Ok(n) = rest.parse::<u16>() {
                if (1..=12).contains(&n) {
                    return Some(0x70 + (n - 1));
                }
            }
        }
        match upper.as_str() {
            "ENTER" | "RETURN" => Some(0x0D),
            "SPACE" => Some(0x20),
            "ESC" | "ESCAPE" => Some(0x1B),
            "TAB" => Some(0x09),
            "DEL" | "DELETE" => Some(0x2E),
            _ => None,
        }
    }

    pub fn matches(&self, ctrl: bool, alt: bool, shift: bool, vk: u16) -> bool {
        self.ctrl == ctrl && self.alt == alt && self.shift == shift && self.vk == vk
    }
}

pub fn chord_matches(spec: &str, ctrl: bool, alt: bool, shift: bool, vk: u16) -> bool {
    KeyChord::parse(spec).is_some_and(|c| c.matches(ctrl, alt, shift, vk))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ShortcutConfig {
    pub toggle_folder_only: String,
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
}

impl Default for ShortcutConfig {
    fn default() -> Self {
        Self {
            toggle_folder_only: String::from("Alt+F"),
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
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            highlight_style: HighlightStyle::BoldSubtle,
            show_menu_bar: true,
            show_filter_bar: true,
            show_status_bar: true,
            show_quick_select_col: true,
            pinyin_search: true,
            ime_default_off: true,
            close_window_on_execute: false,
            double_quote_copy_path: false,
            run_count_enter_top: true,
            enable_run_history: true,
            quick_select_alt_mode: 10,
            terminal_cmd: String::from("wt -d \"{dir}\""),
            storage_mode: StorageMode::SsdMmap,
            always_on_top: OnTopMode::Never,
            shortcuts: ShortcutConfig::default(),
            sync_throttle: SyncThrottleConfig::default(),
        }
    }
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
            return Self::load_from(&ini);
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
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        let trimmed = text.trim_start_matches('\u{feff}').trim_start();
        if trimmed.starts_with('{') {
            return serde_json::from_str(trimmed).unwrap_or_default();
        }
        Self::from_ini(&text)
    }

    pub fn from_ini(text: &str) -> Self {
        let mut cfg = Self::default();
        let mut section = String::from("general");
        let text = text.trim_start_matches('\u{feff}');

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
                "general" => cfg.apply_general_kv(&key, val),
                "shortcuts" => cfg.apply_shortcut_kv(&key, val),
                "syncthrottle" | "sync_throttle" => cfg.apply_throttle_kv(&key, val),
                _ => {}
            }
        }
        cfg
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
            "show_status_bar" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.show_status_bar = b;
                }
            }
            "show_quick_select_col" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.show_quick_select_col = b;
                }
            }
            "pinyin_search" => {
                if let Some(b) = parse_ini_bool(val) {
                    self.pinyin_search = b;
                }
            }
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
                "ssd-mmap" | "ssd_mmap" | "mmap" => self.storage_mode = StorageMode::SsdMmap,
                "in-memory" | "in_memory" | "memory" => self.storage_mode = StorageMode::InMemory,
                "ssd-direct-cold" | "ssd_direct_cold" | "direct" => {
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
            _ => {}
        }
    }

    fn apply_shortcut_kv(&mut self, key: &str, val: &str) {
        let s = &mut self.shortcuts;
        let dst = match key {
            "toggle_folder_only" => &mut s.toggle_folder_only,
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
            "enable_disk_busy_defer" => {
                if let Some(b) = parse_ini_bool(val) {
                    t.enable_disk_busy_defer = b;
                }
            }
            "disk_busy_pct_threshold" => {
                if let Ok(n) = val.parse::<u8>() {
                    t.disk_busy_pct_threshold = n;
                }
            }
            "disk_queue_threshold" => {
                if let Ok(n) = val.parse::<u32>() {
                    t.disk_queue_threshold = n;
                }
            }
            "disk_settle_secs" => {
                if let Ok(n) = val.parse::<u32>() {
                    t.disk_settle_secs = n;
                }
            }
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
            StorageMode::SsdMmap => "ssd-mmap",
            StorageMode::InMemory => "in-memory",
            StorageMode::SsdDirectCold => "ssd-direct-cold",
        };
        let ontop = match self.always_on_top {
            OnTopMode::Never => "never",
            OnTopMode::Always => "always",
            OnTopMode::WhileSearching => "while-searching",
        };
        let sc = &self.shortcuts;
        let st = &self.sync_throttle;

        format!(
            "\
; Lighthing configuration file (INI format)
; Edit while closed or reload on next launch. Set a shortcut to 'none' to disable.

[General]
; system | dark | light
theme = {theme}
; bold-subtle | amber-block
highlight_style = {hl}
show_menu_bar = {}
show_filter_bar = {}
show_status_bar = {}
show_quick_select_col = {}
pinyin_search = {}
ime_default_off = {}
close_window_on_execute = {}
double_quote_copy_path = {}
run_count_enter_top = {}
enable_run_history = {}
; 10 = Alt+0..9, 36 = Alt+0..9 + A..Z
quick_select_alt_mode = {}
terminal_cmd = {}
; ssd-mmap | in-memory
storage_mode = {storage}
; never | always | while-searching
always_on_top = {ontop}

[Shortcuts]
toggle_folder_only = {}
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

[SyncThrottle]
enable_burst_cooldown = {}
burst_ops_per_sec_threshold = {}
burst_settle_secs = {}
burst_max_wait_secs = {}
enable_disk_busy_defer = {}
disk_busy_pct_threshold = {}
disk_queue_threshold = {}
disk_settle_secs = {}
enable_frn_coalescing = {}
cpu_throttle_pct = {}
cpu_defer_pct = {}
idle_compact_secs = {}
",
            self.show_menu_bar,
            self.show_filter_bar,
            self.show_status_bar,
            self.show_quick_select_col,
            self.pinyin_search,
            self.ime_default_off,
            self.close_window_on_execute,
            self.double_quote_copy_path,
            self.run_count_enter_top,
            self.enable_run_history,
            self.quick_select_alt_mode,
            self.terminal_cmd,
            sc.toggle_folder_only,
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
            st.enable_burst_cooldown,
            st.burst_ops_per_sec_threshold,
            st.burst_settle_secs,
            st.burst_max_wait_secs,
            st.enable_disk_busy_defer,
            st.disk_busy_pct_threshold,
            st.disk_queue_threshold,
            st.disk_settle_secs,
            st.enable_frn_coalescing,
            st.cpu_throttle_pct,
            st.cpu_defer_pct,
            st.idle_compact_secs,
        )
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("ini.tmp");
        let payload = self.to_ini();
        fs::write(&tmp, payload)?;
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        fs::rename(&tmp, path)
    }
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
            quick_select_alt_mode: 36,
            terminal_cmd: "cmd.exe /K cd /d \"{dir}\"".into(),
            ..Default::default()
        };
        assert_eq!(cfg.shortcuts.toggle_regex, "Alt+R");
        cfg.shortcuts.toggle_regex = "Ctrl+Alt+R".into();
        cfg.save_to(&path).unwrap();
        let loaded = AppConfig::load_from(&path);
        assert_eq!(loaded, cfg);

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
    }
}
