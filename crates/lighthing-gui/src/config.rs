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
    pub sync_throttle: SyncThrottleConfig,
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
            sync_throttle: SyncThrottleConfig::default(),
        }
    }
}

impl AppConfig {
    pub fn config_dir() -> PathBuf {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            return PathBuf::from(local).join("Lighthing");
        }
        PathBuf::from(".")
    }

    pub fn config_path() -> PathBuf {
        Self::config_dir().join("config.json")
    }

    pub fn load() -> Self {
        Self::load_from(&Self::config_path())
    }

    pub fn save(&self) {
        let _ = self.save_to(&Self::config_path());
    }

    pub fn load_from(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let payload = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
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
    fn config_roundtrip_and_fallback() {
        let dir = std::env::temp_dir().join("lighthing_cfg_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        let cfg = AppConfig {
            theme: ThemeMode::Dark,
            highlight_style: HighlightStyle::AmberBlock,
            quick_select_alt_mode: 36,
            terminal_cmd: "cmd.exe /K cd /d \"{dir}\"".into(),
            ..Default::default()
        };
        cfg.save_to(&path).unwrap();
        let loaded = AppConfig::load_from(&path);
        assert_eq!(loaded, cfg);

        fs::write(&path, "{ invalid json !!!").unwrap();
        let fallback = AppConfig::load_from(&path);
        assert_eq!(fallback, AppConfig::default());

        let _ = fs::remove_dir_all(&dir);
    }
}
