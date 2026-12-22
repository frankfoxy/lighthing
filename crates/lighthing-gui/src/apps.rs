use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::UNIX_EPOCH;

use hashbrown::{HashMap, HashSet};
use lighthing_core::pinyin::{
    find_pinyin_byte_spans, hanzi_readings, has_hanzi, letter_mask_of_name, matches_pinyin,
    query_ascii_letter_mask,
};
use windows_sys::core::{GUID, HRESULT, PCWSTR, PWSTR};
use windows_sys::Win32::Foundation::{SysAllocString, SysStringLen};
use windows_sys::Win32::System::Com::{
    CLSIDFromProgID, CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, DISPATCH_METHOD, DISPATCH_PROPERTYGET, DISPPARAMS,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, HKEY,
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_EXPAND_SZ, REG_SZ,
};
use windows_sys::Win32::System::Variant::{
    VariantClear, VARIANT, VT_BOOL, VT_BSTR, VT_DISPATCH, VT_I4,
};
use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
use windows_sys::Win32::UI::Shell::{ILFree, SHParseDisplayName};

use crate::config::{parse_app_exclude_patterns, parse_app_portable_exts, AppConfig};
use crate::history::RunHistory;
use crate::theme::wide;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppLauncherOpts {
    pub sort_by_run_count: bool,
    pub portable_exts: Vec<String>,
    pub exclude_kbuild_cmd: bool,
    pub exclude_patterns: Vec<String>,
    pub show_script_ext: bool,
    pub preserve_version_name: bool,
    pub supplement_limit: usize,
    pub include_run_history: bool,
}

impl Default for AppLauncherOpts {
    fn default() -> Self {
        Self {
            sort_by_run_count: true,
            portable_exts: vec!["exe".into(), "bat".into(), "cmd".into()],
            exclude_kbuild_cmd: true,
            exclude_patterns: Vec::new(),
            show_script_ext: true,
            preserve_version_name: true,
            supplement_limit: 512,
            include_run_history: true,
        }
    }
}

impl AppLauncherOpts {
    pub fn from_config(cfg: &AppConfig) -> Self {
        Self {
            sort_by_run_count: cfg.app_sort_by_run_count,
            portable_exts: parse_app_portable_exts(&cfg.app_portable_exts),
            exclude_kbuild_cmd: cfg.app_exclude_kbuild_cmd,
            exclude_patterns: parse_app_exclude_patterns(&cfg.app_exclude_patterns),
            show_script_ext: cfg.app_show_script_ext,
            preserve_version_name: cfg.app_preserve_version_name,
            supplement_limit: cfg.app_supplement_limit.clamp(32, 2000),
            include_run_history: cfg.app_include_run_history,
        }
    }

    #[inline]
    pub fn supports_ext(&self, ext_lower: &str) -> bool {
        self.portable_exts.iter().any(|e| e == ext_lower)
    }
}

const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_C000_000000000046);
const IID_ISHELL_LINK_W: GUID = GUID::from_u128(0x000214F9_0000_0000_C000_000000000046);
const IID_IPERSIST_FILE: GUID = GUID::from_u128(0x0000010B_0000_0000_C000_000000000046);
const IID_ISHELL_FOLDER: GUID = GUID::from_u128(0x000214E6_0000_0000_C000_000000000046);
const IID_IDISPATCH: GUID = GUID::from_u128(0x00020400_0000_0000_C000_000000000046);
const IID_NULL: GUID = GUID::from_u128(0);

const SHCONTF_FOLDERS: u32 = 0x0020;
const SHCONTF_NONFOLDERS: u32 = 0x0040;
const SHGDN_NORMAL: u32 = 0x0000;
const SHGDN_FORPARSING: u32 = 0x8000;
const STGM_READ: u32 = 0;

#[link(name = "shell32")]
extern "system" {
    fn SHGetDesktopFolder(ppshf: *mut *mut c_void) -> HRESULT;
}

#[link(name = "shlwapi")]
extern "system" {
    fn StrRetToBufW(
        pstr: *mut StrRet,
        pidl: *const ITEMIDLIST,
        psz_buf: PWSTR,
        cch_buf: u32,
    ) -> HRESULT;
    fn SHLoadIndirectString(
        psz_source: PCWSTR,
        psz_out_buf: PWSTR,
        cch_out_buf: u32,
        ppv_reserved: *mut *mut c_void,
    ) -> HRESULT;
}

#[link(name = "version")]
extern "system" {
    fn GetFileVersionInfoSizeW(lptstr_filename: PCWSTR, lpdw_handle: *mut u32) -> u32;
    fn GetFileVersionInfoW(
        lptstr_filename: PCWSTR,
        dw_handle: u32,
        dw_len: u32,
        lp_data: *mut c_void,
    ) -> i32;
    fn VerQueryValueW(
        p_block: *const c_void,
        lp_sub_block: PCWSTR,
        lplp_buffer: *mut *const c_void,
        pu_len: *mut u32,
    ) -> i32;
}

#[repr(C)]
struct IUnknownVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct IShellLinkWVtbl {
    base: IUnknownVtbl,
    get_path: unsafe extern "system" fn(
        *mut c_void,
        PWSTR,
        i32,
        *mut c_void,
        u32,
    ) -> HRESULT,
    get_id_list: *const c_void,
    set_id_list: *const c_void,
    get_description: unsafe extern "system" fn(*mut c_void, PWSTR, i32) -> HRESULT,
    set_description: *const c_void,
    get_working_directory: *const c_void,
    set_working_directory: *const c_void,
    get_arguments: unsafe extern "system" fn(*mut c_void, PWSTR, i32) -> HRESULT,
}

#[repr(C)]
struct IDispatchVtbl {
    base: IUnknownVtbl,
    get_type_info_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
    get_type_info: unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> HRESULT,
    get_ids_of_names: unsafe extern "system" fn(
        *mut c_void,
        *const GUID,
        *const PCWSTR,
        u32,
        u32,
        *mut i32,
    ) -> HRESULT,
    invoke: unsafe extern "system" fn(
        *mut c_void,
        i32,
        *const GUID,
        u32,
        u16,
        *mut DISPPARAMS,
        *mut VARIANT,
        *mut c_void,
        *mut u32,
    ) -> HRESULT,
}

#[repr(C)]
struct IPersistFileVtbl {
    base: IUnknownVtbl,
    get_class_id: *const c_void,
    is_dirty: *const c_void,
    load: unsafe extern "system" fn(*mut c_void, PCWSTR, u32) -> HRESULT,
}

#[repr(C)]
struct IShellFolderVtbl {
    base: IUnknownVtbl,
    parse_display_name: *const c_void,
    enum_objects: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        u32,
        *mut *mut c_void,
    ) -> HRESULT,
    bind_to_object: unsafe extern "system" fn(
        *mut c_void,
        *const ITEMIDLIST,
        *mut c_void,
        *const GUID,
        *mut *mut c_void,
    ) -> HRESULT,
    bind_to_storage: *const c_void,
    compare_ids: *const c_void,
    create_view_object: *const c_void,
    get_attributes_of: *const c_void,
    get_ui_object_of: *const c_void,
    get_display_name_of: unsafe extern "system" fn(
        *mut c_void,
        *const ITEMIDLIST,
        u32,
        *mut StrRet,
    ) -> HRESULT,
    set_name_of: *const c_void,
}

#[repr(C)]
struct IEnumIDListVtbl {
    base: IUnknownVtbl,
    next: unsafe extern "system" fn(
        *mut c_void,
        u32,
        *mut *mut ITEMIDLIST,
        *mut u32,
    ) -> HRESULT,
}

#[repr(C)]
union StrRetUnion {
    p_ole_str: PWSTR,
    u_offset: u32,
    c_str: [u8; 260],
}

#[repr(C)]
struct StrRet {
    u_type: u32,
    data: StrRetUnion,
}

unsafe fn com_release(obj: *mut c_void) {
    if !obj.is_null() {
        let vtbl = *(obj as *const *const IUnknownVtbl);
        ((*vtbl).release)(obj);
    }
}

struct ComAptGuard {
    should_uninit: bool,
}

impl ComAptGuard {
    fn enter() -> Self {
        let hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
        Self {
            should_uninit: hr >= 0,
        }
    }
}

impl Drop for ComAptGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppLaunchTarget {
    FilePath {
        launch_path: String,
        resolved_exe: Option<String>,
    },
    UwpAumid {
        aumid: String,
    },
}

#[derive(Clone, Debug)]
pub struct AppEntry {
    pub display_name: String,
    pub display_path: String,
    pub canonical_key: String,
    pub target: AppLaunchTarget,
    pub size: Option<u64>,
    pub mtime_sec: i64,
    pub search_terms: Vec<String>,
    pub acronyms: Vec<String>,
    pub has_hanzi: bool,
    pub letter_mask: u32,
    pub priority: u8,
    pub query_only: bool,
}

impl AppEntry {
    pub fn launch_full_path(&self) -> String {
        match &self.target {
            AppLaunchTarget::FilePath { launch_path, .. } => launch_path.clone(),
            AppLaunchTarget::UwpAumid { aumid } => format!("shell:AppsFolder\\{aumid}"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct AppHit {
    pub entry: AppEntry,
    pub score: i32,
    pub strong_match: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AppCatalog {
    pub entries: Vec<AppEntry>,
    pub loaded: bool,
    pub alias_rules: Vec<AppAliasRule>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppAliasRule {
    pub triggers: Vec<String>,
    pub aliases: Vec<String>,
}

pub fn app_aliases_path() -> PathBuf {
    AppConfig::config_dir().join("app_aliases.ini")
}

pub fn ensure_default_app_aliases_file() -> PathBuf {
    let p = app_aliases_path();
    if !p.exists() {
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&p, DEFAULT_APP_ALIASES_INI);
    }
    p
}

pub fn parse_app_aliases_ini(text: &str) -> Vec<AppAliasRule> {
    let mut rules = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty()
            || line.starts_with(';')
            || line.starts_with('#')
            || (line.starts_with('[') && line.ends_with(']'))
        {
            continue;
        }
        let Some((lhs, rhs)) = line.split_once('=') else {
            continue;
        };
        let triggers: Vec<String> = lhs
            .split([',', ';', '|'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let aliases: Vec<String> = rhs
            .split([',', ';', '|'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        if !triggers.is_empty() && !aliases.is_empty() {
            rules.push(AppAliasRule { triggers, aliases });
        }
    }
    rules
}

pub fn load_app_aliases_from(path: &Path) -> Vec<AppAliasRule> {
    if path.exists() {
        let Ok(text) = fs::read_to_string(path) else {
            return Vec::new();
        };
        return parse_app_aliases_ini(&text);
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, DEFAULT_APP_ALIASES_INI);
    parse_app_aliases_ini(DEFAULT_APP_ALIASES_INI)
}

pub fn load_app_aliases() -> Vec<AppAliasRule> {
    load_app_aliases_from(&app_aliases_path())
}

impl AppCatalog {
    #[cfg(test)]
    pub fn from_entries(entries: Vec<AppEntry>) -> Self {
        let defaults = parse_app_aliases_ini(DEFAULT_APP_ALIASES_INI);
        Self::from_entries_with_aliases(entries, &defaults)
    }

    #[cfg(test)]
    pub fn from_entries_with_aliases(
        mut entries: Vec<AppEntry>,
        alias_rules: &[AppAliasRule],
    ) -> Self {
        for e in &mut entries {
            finalize_app_entry(e, alias_rules);
        }
        Self {
            entries,
            loaded: true,
            alias_rules: alias_rules.to_vec(),
        }
    }

    #[cfg(test)]
    pub fn scan_installed_with_aliases(alias_rules: &[AppAliasRule]) -> Self {
        Self::scan_installed_with_aliases_staged_opts(
            alias_rules,
            &AppLauncherOpts::default(),
            |_| {},
        )
    }

    #[cfg(test)]
    pub fn scan_installed_with_aliases_staged_opts<F: FnOnce(AppCatalog)>(
        alias_rules: &[AppAliasRule],
        opts: &AppLauncherOpts,
        on_phase1: F,
    ) -> Self {
        Self::scan_installed_with_aliases_staged_ex(alias_rules, opts, true, on_phase1)
    }

    pub fn scan_installed_with_aliases_staged_ex<F: FnOnce(AppCatalog)>(
        alias_rules: &[AppAliasRule],
        opts: &AppLauncherOpts,
        include_windows_search: bool,
        on_phase1: F,
    ) -> Self {
        let _com = ComAptGuard::enter();
        let mut by_key: HashMap<String, AppEntry> = HashMap::with_capacity(768);
        let mut aumid_packages: HashSet<String> = HashSet::new();
        let mut install_dir_meta: HashMap<String, Vec<String>> = HashMap::with_capacity(256);

        collect_uwp_apps(&mut by_key, &mut aumid_packages);
        collect_start_menu_apps(&mut by_key);
        collect_taskbar_pinned_apps(&mut by_key);
        collect_desktop_apps(&mut by_key, opts);
        collect_app_paths_registry(&mut by_key);
        collect_uninstall_registry(&mut by_key, &mut install_dir_meta);
        collect_builtin_windows_tools(&mut by_key, &aumid_packages);
        collect_mui_cache_apps(&mut by_key, opts);
        collect_pca_store_apps(&mut by_key, opts);
        enrich_entries_from_install_dirs(&mut by_key, &install_dir_meta);

        if !opts.exclude_patterns.is_empty() {
            by_key.retain(|_, e| {
                let fp = e.launch_full_path().to_lowercase();
                let fn_low = Path::new(&fp)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| e.display_name.to_lowercase());
                !matches_app_exclude_patterns(&fp, &fn_low, &opts.exclude_patterns)
            });
        }

        if !include_windows_search {
            let mut entries: Vec<AppEntry> = by_key.into_values().collect();
            for e in &mut entries {
                finalize_app_entry(e, alias_rules);
            }
            entries.sort_by(|a, b| {
                a.display_name
                    .to_lowercase()
                    .cmp(&b.display_name.to_lowercase())
            });
            return Self {
                entries,
                loaded: true,
                alias_rules: alias_rules.to_vec(),
            };
        }

        let mut phase1_entries: Vec<AppEntry> = by_key.values().cloned().collect();
        for e in &mut phase1_entries {
            finalize_app_entry(e, alias_rules);
        }
        phase1_entries.sort_by(|a, b| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
        });
        on_phase1(Self {
            entries: phase1_entries,
            loaded: true,
            alias_rules: alias_rules.to_vec(),
        });

        collect_windows_search_exes(&mut by_key, opts);

        if !opts.exclude_patterns.is_empty() {
            by_key.retain(|_, e| {
                let fp = e.launch_full_path().to_lowercase();
                let fn_low = Path::new(&fp)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| e.display_name.to_lowercase());
                !matches_app_exclude_patterns(&fp, &fn_low, &opts.exclude_patterns)
            });
        }

        let mut entries: Vec<AppEntry> = by_key.into_values().collect();
        for e in &mut entries {
            finalize_app_entry(e, alias_rules);
        }
        entries.sort_by(|a, b| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
        });
        Self {
            entries,
            loaded: true,
            alias_rules: alias_rules.to_vec(),
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub fn search(&self, raw_query: &str, run_history: Option<&RunHistory>) -> Vec<AppHit> {
        self.search_with_opts(raw_query, run_history, true)
    }

    pub fn search_with_opts(
        &self,
        raw_query: &str,
        run_history: Option<&RunHistory>,
        sort_by_run_count: bool,
    ) -> Vec<AppHit> {
        let trimmed = raw_query.trim();
        let tokens: Vec<String> = trimmed
            .split_whitespace()
            .map(|t| t.to_lowercase())
            .filter(|t| !t.is_empty())
            .collect();

        let mut hits: Vec<(AppHit, u32, u64, String)> = Vec::with_capacity(self.entries.len());

        for entry in &self.entries {
            if tokens.is_empty() && entry.query_only {
                continue;
            }
            let (rc_launch, ts_launch) = run_history
                .map(|rh| rh.stats_of(&entry.launch_full_path()))
                .unwrap_or((0, 0));
            let (rc_canon, ts_canon) = run_history
                .map(|rh| rh.stats_of(&entry.canonical_key))
                .unwrap_or((0, 0));
            let run_count = rc_launch.max(rc_canon);
            let last_run = ts_launch.max(ts_canon);

            if tokens.is_empty() {
                hits.push((
                    AppHit {
                        entry: entry.clone(),
                        score: (entry.priority as i32) * 10,
                        strong_match: true,
                    },
                    run_count,
                    last_run,
                    entry.display_name.to_lowercase(),
                ));
                continue;
            }

            let Some((final_score, strong_match, rc, lr)) =
                score_entry_for_tokens_with_stats(entry, &tokens, run_count, last_run)
            else {
                continue;
            };
            hits.push((
                AppHit {
                    entry: entry.clone(),
                    score: final_score,
                    strong_match,
                },
                rc,
                lr,
                entry.display_name.to_lowercase(),
            ));
        }

        if tokens.is_empty() {
            hits.sort_by(|a, b| {
                b.1.cmp(&a.1)
                    .then_with(|| b.2.cmp(&a.2))
                    .then_with(|| b.0.entry.priority.cmp(&a.0.entry.priority))
                    .then_with(|| a.3.cmp(&b.3))
            });
        } else if sort_by_run_count {
            hits.sort_by(|a, b| {
                b.0.strong_match
                    .cmp(&a.0.strong_match)
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| b.2.cmp(&a.2))
                    .then_with(|| b.0.score.cmp(&a.0.score))
                    .then_with(|| a.3.cmp(&b.3))
            });
        } else {
            hits.sort_by(|a, b| {
                b.0.strong_match
                    .cmp(&a.0.strong_match)
                    .then_with(|| b.0.score.cmp(&a.0.score))
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| b.2.cmp(&a.2))
                    .then_with(|| a.3.cmp(&b.3))
            });
        }

        hits.into_iter().map(|(h, _, _, _)| h).collect()
    }
}

pub fn score_entry_for_tokens(
    entry: &AppEntry,
    tokens: &[String],
    run_history: Option<&RunHistory>,
) -> Option<(i32, bool, u32, u64)> {
    let (rc_launch, ts_launch) = run_history
        .map(|rh| rh.stats_of(&entry.launch_full_path()))
        .unwrap_or((0, 0));
    let (rc_canon, ts_canon) = run_history
        .map(|rh| rh.stats_of(&entry.canonical_key))
        .unwrap_or((0, 0));
    let run_count = rc_launch.max(rc_canon);
    let last_run = ts_launch.max(ts_canon);
    score_entry_for_tokens_with_stats(entry, tokens, run_count, last_run)
}

#[cfg(test)]
pub fn merge_supplement_hits(
    base_hits: Vec<AppHit>,
    supplement_entries: &[AppEntry],
    raw_query: &str,
    run_history: Option<&RunHistory>,
) -> Vec<AppHit> {
    merge_supplement_hits_with_opts(base_hits, supplement_entries, raw_query, run_history, true)
}

/// Merges index-supplemented portable `.exe`/`.bat`/`.cmd` entries into `base_hits`,
/// deduplicating by `canonical_key` and re-ranking using either Run Count first or match score first.
pub fn merge_supplement_hits_with_opts(
    base_hits: Vec<AppHit>,
    supplement_entries: &[AppEntry],
    raw_query: &str,
    run_history: Option<&RunHistory>,
    sort_by_run_count: bool,
) -> Vec<AppHit> {
    let tokens: Vec<String> = raw_query
        .split_whitespace()
        .map(|t| t.to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() || supplement_entries.is_empty() {
        return base_hits;
    }

    let mut existing_keys: HashSet<String> =
        base_hits.iter().map(|h| h.entry.canonical_key.clone()).collect();
    let mut added: Vec<(AppHit, u32, u64, String)> = Vec::new();
    for entry in supplement_entries {
        if !existing_keys.insert(entry.canonical_key.clone()) {
            continue;
        }
        if let Some((score, strong_match, rc, lr)) =
            score_entry_for_tokens(entry, &tokens, run_history)
        {
            let name_low = entry.display_name.to_lowercase();
            added.push((
                AppHit {
                    entry: entry.clone(),
                    score,
                    strong_match,
                },
                rc,
                lr,
                name_low,
            ));
        }
    }
    if added.is_empty() {
        return base_hits;
    }

    let mut ranked: Vec<(AppHit, u32, u64, String)> =
        Vec::with_capacity(base_hits.len() + added.len());
    for h in base_hits {
        let (rc_l, ts_l) = run_history
            .map(|rh| rh.stats_of(&h.entry.launch_full_path()))
            .unwrap_or((0, 0));
        let (rc_c, ts_c) = run_history
            .map(|rh| rh.stats_of(&h.entry.canonical_key))
            .unwrap_or((0, 0));
        let name_low = h.entry.display_name.to_lowercase();
        ranked.push((h, rc_l.max(rc_c), ts_l.max(ts_c), name_low));
    }
    ranked.extend(added);
    if sort_by_run_count {
        ranked.sort_by(|a, b| {
            b.0.strong_match
                .cmp(&a.0.strong_match)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| b.0.score.cmp(&a.0.score))
                .then_with(|| a.3.cmp(&b.3))
        });
    } else {
        ranked.sort_by(|a, b| {
            b.0.strong_match
                .cmp(&a.0.strong_match)
                .then_with(|| b.0.score.cmp(&a.0.score))
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.3.cmp(&b.3))
        });
    }
    ranked.into_iter().map(|(h, _, _, _)| h).collect()
}

fn score_entry_for_tokens_with_stats(
    entry: &AppEntry,
    tokens: &[String],
    run_count: u32,
    last_run: u64,
) -> Option<(i32, bool, u32, u64)> {
    let mut total_score = 0i32;
    let mut strong_match = true;
    for tok in tokens {
        let s = score_entry_token(entry, tok);
        if s <= 0 {
            return None;
        }
        if s < 550 {
            strong_match = false;
        }
        total_score += s;
    }
    let hist_boost = (run_count as i32 * 45).min(320);
    let tier_bonus = if !entry.query_only { 40 } else { 0 };
    let installer_penalty = if entry.query_only && is_installer_like_name(&entry.display_name) {
        -120
    } else {
        0
    };
    let final_score =
        total_score + hist_boost + (entry.priority as i32) * 5 + tier_bonus + installer_penalty;
    Some((final_score, strong_match, run_count, last_run))
}

/// Computes merged UTF-8 byte spans inside `display_name` to visually highlight
/// matching characters for `raw_query` (direct substring, Pinyin spans, or fuzzy subsequence).
pub fn app_highlight_spans(display_name: &str, raw_query: &str) -> Vec<(usize, usize)> {
    let trimmed = raw_query.trim();
    if display_name.is_empty() || trimmed.is_empty() {
        return Vec::new();
    }
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for tok in trimmed.split_whitespace() {
        if tok.is_empty() {
            continue;
        }
        let tok_lower = tok.to_lowercase();
        let before = spans.len();

        // 1. Direct case-insensitive substring match
        if display_name.is_ascii() && tok_lower.is_ascii() {
            let name_lower = display_name.to_ascii_lowercase();
            let mut pos = 0usize;
            while let Some(rel) = name_lower[pos..].find(&tok_lower) {
                let s = pos + rel;
                let e = s + tok_lower.len();
                spans.push((s, e));
                pos = e.max(pos + 1);
            }
        } else {
            collect_unicode_ci_spans(display_name, &tok_lower, &mut spans);
        }

        // 2. Pinyin spans on Hanzi names
        if !display_name.is_ascii() {
            find_pinyin_byte_spans(display_name, &tok_lower, &mut spans);
        }

        // 3. Fuzzy / acronym character spans fallback if neither direct nor pinyin hit
        if spans.len() == before {
            collect_fuzzy_subseq_spans(display_name, &tok_lower, &mut spans);
        }
    }

    if spans.is_empty() {
        return spans;
    }
    spans.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
    for (s, e) in spans {
        if s >= e {
            continue;
        }
        if let Some(last) = merged.last_mut() {
            if s <= last.1 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        merged.push((s, e));
    }
    merged
}

fn collect_unicode_ci_spans(hay: &str, needle_lower: &str, out: &mut Vec<(usize, usize)>) {
    let h_chars: Vec<(usize, char)> = hay
        .char_indices()
        .map(|(idx, ch)| (idx, ch.to_lowercase().next().unwrap_or(ch)))
        .collect();
    let n_chars: Vec<char> = needle_lower.chars().collect();
    if n_chars.is_empty() || h_chars.len() < n_chars.len() {
        return;
    }
    let mut i = 0usize;
    while i + n_chars.len() <= h_chars.len() {
        if (0..n_chars.len()).all(|j| h_chars[i + j].1 == n_chars[j]) {
            let start = h_chars[i].0;
            let end = if i + n_chars.len() < h_chars.len() {
                h_chars[i + n_chars.len()].0
            } else {
                hay.len()
            };
            out.push((start, end));
            i += n_chars.len();
        } else {
            i += 1;
        }
    }
}

fn collect_fuzzy_subseq_spans(hay: &str, needle_lower: &str, out: &mut Vec<(usize, usize)>) {
    let n_chars: Vec<char> = needle_lower.chars().collect();
    if n_chars.len() < 2 {
        return;
    }
    let h_chars: Vec<(usize, usize, char)> = hay
        .char_indices()
        .map(|(s, ch)| (s, s + ch.len_utf8(), ch.to_lowercase().next().unwrap_or(ch)))
        .collect();
    let mut matched = Vec::with_capacity(n_chars.len());
    let mut hi = 0usize;
    for &nc in &n_chars {
        let mut found = None;
        while hi < h_chars.len() {
            if h_chars[hi].2 == nc {
                found = Some((h_chars[hi].0, h_chars[hi].1));
                hi += 1;
                break;
            }
            hi += 1;
        }
        if let Some(span) = found {
            matched.push(span);
        } else {
            return;
        }
    }
    out.extend(matched);
}

fn build_acronyms(terms: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for term in terms {
        let mut initials = String::new();
        let mut prev_sep = true;
        let mut prev_lower = false;
        for ch in term.chars() {
            if !ch.is_alphanumeric() {
                prev_sep = true;
                prev_lower = false;
                continue;
            }
            let is_upper = ch.is_uppercase();
            if prev_sep || (is_upper && prev_lower) {
                if ch.is_ascii() {
                    initials.push(ch.to_ascii_lowercase());
                } else {
                    let (reads, len) = hanzi_readings(ch);
                    if len > 0 {
                        if let Some(first) = reads[0].chars().next() {
                            initials.push(first);
                        }
                    }
                }
            }
            prev_sep = false;
            prev_lower = ch.is_lowercase();
        }
        if initials.len() >= 2 && !out.contains(&initials) {
            out.push(initials);
        }
    }
    out
}

fn finalize_app_entry(entry: &mut AppEntry, alias_rules: &[AppAliasRule]) {
    attach_bilingual_aliases(entry, alias_rules);
    let mut clean_terms: Vec<String> = Vec::with_capacity(entry.search_terms.len() + 2);
    let mut raw_for_acronyms = Vec::new();
    let mut push_term = |t: &str, preserve_case: bool| {
        let tr = t.trim();
        if tr.is_empty() {
            return;
        }
        if preserve_case {
            raw_for_acronyms.push(tr.to_string());
        }
        let low = tr.to_lowercase();
        if !clean_terms.iter().any(|x| x == &low) {
            clean_terms.push(low);
        }
    };
    push_term(&entry.display_name.clone(), true);
    let existing = std::mem::take(&mut entry.search_terms);
    for t in existing {
        push_term(&t, true);
    }
    entry.search_terms = clean_terms;
    entry.acronyms = build_acronyms(&raw_for_acronyms);
    entry.has_hanzi = has_hanzi(&entry.display_name)
        || entry.search_terms.iter().any(|t| has_hanzi(t));

    let mut mask = letter_mask_of_name(&entry.display_name);
    for t in &entry.search_terms {
        mask |= letter_mask_of_name(t);
    }
    entry.letter_mask = mask;
}

fn merge_or_insert_entry(by_key: &mut HashMap<String, AppEntry>, mut entry: AppEntry) {
    if entry.display_name.trim().is_empty() || entry.canonical_key.trim().is_empty() {
        return;
    }
    let key = entry.canonical_key.clone();
    if let Some(existing) = by_key.get_mut(&key) {
        existing.query_only = existing.query_only && entry.query_only;
        if entry.priority > existing.priority {
            let old_name = std::mem::replace(&mut existing.display_name, entry.display_name);
            existing.search_terms.push(old_name);
            existing.target = entry.target;
            existing.display_path = entry.display_path;
            existing.priority = entry.priority;
        } else {
            existing.search_terms.push(entry.display_name);
        }
        if existing.size.is_none() {
            existing.size = entry.size;
        }
        if existing.mtime_sec <= 0 {
            existing.mtime_sec = entry.mtime_sec;
        }
        for term in entry.search_terms {
            if !term.trim().is_empty()
                && !existing
                    .search_terms
                    .iter()
                    .any(|x| x.eq_ignore_ascii_case(&term))
            {
                existing.search_terms.push(term);
            }
        }
    } else {
        entry.search_terms.retain(|t| !t.trim().is_empty());
        by_key.insert(key, entry);
    }
}

fn score_entry_token(entry: &AppEntry, tok_lower: &str) -> i32 {
    if tok_lower.is_empty() {
        return 1;
    }
    let q_mask = query_ascii_letter_mask(tok_lower);
    let mask_ok = !tok_lower.is_ascii() || (entry.letter_mask & q_mask) == q_mask;

    let name_lower = entry.display_name.to_lowercase();
    let mut best = 0i32;

    if name_lower == tok_lower {
        return 1000;
    }
    if name_lower.starts_with(tok_lower) {
        best = best.max(880);
    }
    for ac in &entry.acronyms {
        if ac == tok_lower {
            best = best.max(820);
        } else if ac.starts_with(tok_lower) {
            best = best.max(770);
        }
    }
    if tok_lower.is_ascii()
        && has_hanzi(&entry.display_name)
        && mask_ok
        && matches_pinyin(&entry.display_name, tok_lower)
    {
        let mut spans = Vec::new();
        find_pinyin_byte_spans(&entry.display_name, tok_lower, &mut spans);
        let bonus = if spans.first().is_some_and(|(s, _)| *s == 0) {
            45
        } else {
            0
        };
        best = best.max(740 + bonus);
    }

    for (idx, term) in entry.search_terms.iter().enumerate() {
        if term == tok_lower {
            best = best.max(if idx == 0 { 960 } else { 710 });
        } else if term.starts_with(tok_lower) {
            best = best.max(if idx == 0 { 860 } else { 670 });
        } else if term.contains(tok_lower) {
            best = best.max(if idx == 0 { 630 } else { 580 });
        } else if tok_lower.is_ascii() && mask_ok && has_hanzi(term) && matches_pinyin(term, tok_lower)
        {
            best = best.max(555);
        }
    }

    if best >= 550 {
        return best;
    }

    // Non-exact fuzzy subsequence match (ordered character scan with density guard).
    // Require >= 3 characters so short 2-char tokens like "v2" do not falsely match
    // unrelated strings such as "v1.1.82" or "CoolViewPro2" across gaps (2-char acronyms
    // and Pinyin initials are already matched above).
    let tok_chars: Vec<char> = tok_lower.chars().collect();
    if tok_chars.len() >= 3 && (mask_ok || !tok_lower.is_ascii()) {
        if let Some(fscore) = fuzzy_subsequence_score(&name_lower, &tok_chars) {
            best = best.max(460 + fscore);
        }
        for term in &entry.search_terms {
            if let Some(fscore) = fuzzy_subsequence_score(term, &tok_chars) {
                best = best.max(410 + fscore);
            }
        }
    }

    if best >= 410 {
        return best;
    }

    // Bounded typo tolerance (Damerau-Levenshtein distance)
    let max_dist = match tok_chars.len() {
        0..=3 => 0,
        4..=6 => 1,
        _ => 2,
    };
    if max_dist > 0 && tok_lower.is_ascii() {
        let mut candidates: Vec<&str> = Vec::new();
        for w in name_lower.split(|c: char| !c.is_alphanumeric()) {
            if w.len() >= 3 {
                candidates.push(w);
            }
        }
        for term in &entry.search_terms {
            if term.is_ascii() {
                if term.len() >= 3 {
                    candidates.push(term.as_str());
                }
                for w in term.split(|c: char| !c.is_alphanumeric()) {
                    if w.len() >= 3 {
                        candidates.push(w);
                    }
                }
            }
        }
        for cand in candidates {
            let clen = cand.chars().count();
            if clen.abs_diff(tok_chars.len()) > max_dist {
                continue;
            }
            let cand_chars: Vec<char> = cand.chars().collect();
            let d = damerau_levenshtein(&tok_chars, &cand_chars);
            if d <= max_dist {
                best = best.max(330 - (d as i32) * 55);
            }
        }
    }

    best
}

fn fuzzy_subsequence_score(hay: &str, needle: &[char]) -> Option<i32> {
    if hay.is_empty() || needle.len() < 2 {
        return None;
    }
    let h_chars: Vec<char> = hay.chars().collect();
    if h_chars.len() < needle.len() {
        return None;
    }
    let mut hi = 0usize;
    let mut first_idx = 0usize;
    let mut prev_idx = 0usize;
    let mut gap_penalty = 0i32;
    let mut boundary_bonus = 0i32;

    for (ni, &nc) in needle.iter().enumerate() {
        let mut found = None;
        while hi < h_chars.len() {
            if h_chars[hi] == nc {
                found = Some(hi);
                hi += 1;
                break;
            }
            hi += 1;
        }
        let pos = found?;
        if ni == 0 {
            first_idx = pos;
        } else {
            let gap = pos - prev_idx - 1;
            gap_penalty += (gap as i32) * 4;
        }
        if pos == 0 || !h_chars[pos - 1].is_alphanumeric() {
            boundary_bonus += 14;
        }
        prev_idx = pos;
    }

    let span = prev_idx - first_idx + 1;
    // Prevent spurious matches stretched across very long strings
    if span > (needle.len() * 4).max(16) {
        return None;
    }
    let score = (40 + boundary_bonus - gap_penalty - (first_idx as i32 * 2)).clamp(1, 90);
    Some(score)
}

fn damerau_levenshtein(a: &[char], b: &[char]) -> usize {
    let m = a.len();
    let n = b.len();
    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }
    let cols = n + 1;
    let mut d = vec![0usize; (m + 1) * cols];
    for i in 0..=m {
        d[i * cols] = i;
    }
    for (j, slot) in d.iter_mut().take(n + 1).enumerate() {
        *slot = j;
    }
    for i in 1..=m {
        for j in 1..=n {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut val = (d[(i - 1) * cols + j] + 1)
                .min(d[i * cols + (j - 1)] + 1)
                .min(d[(i - 1) * cols + (j - 1)] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                val = val.min(d[(i - 2) * cols + (j - 2)] + 1);
            }
            d[i * cols + j] = val;
        }
    }
    d[m * cols + n]
}

fn is_noise_app_name(name: &str, stem: &str) -> bool {
    let n = name.to_lowercase();
    let s = stem.to_lowercase();
    const BAD_PATTERNS: &[&str] = &[
        "uninstall",
        "uninst",
        "unins0",
        "卸载",
        "readme",
        "release notes",
        "license",
        "documentation",
        "manual",
        "website",
        "visit ",
        "help center",
        "帮助文档",
        "使用说明",
        "更新日志",
        "版本说明",
        "修复工具",
        "modify setup",
        "repair ",
    ];
    BAD_PATTERNS.iter().any(|p| n.contains(p) || s.contains(p))
}

pub fn is_noisy_portable_exe_path(path_lower: &str) -> bool {
    const NOISY_SEGMENTS: &[&str] = &[
        "\\windows\\system32\\",
        "\\windows\\syswow64\\",
        "\\windows\\winsxs\\",
        "\\windows\\servicing\\",
        "\\windows\\systemapps\\",
        "\\windows\\immersivecontrolpanel\\",
        "\\windows\\installer\\",
        "\\windows\\microsoft.net\\",
        "\\appdata\\local\\temp\\",
        "\\local settings\\temp\\",
        "\\inetcache\\",
        "\\$recycle.bin\\",
        "\\node_modules\\",
        "\\.vscode\\extensions\\",
        "\\target\\debug\\build\\",
        "\\target\\debug\\deps\\",
        "\\target\\debug\\incremental\\",
        "\\target\\release\\build\\",
        "\\target\\release\\deps\\",
        "\\programdata\\package cache\\",
        "\\common files\\microsoft shared\\clicktorun\\",
        "\\microsoft\\windows\\wer\\",
        "\\mobaxterm\\slash\\",
        "\\usr\\bin\\",
        "\\cygwin\\",
        "\\msys64\\usr\\bin\\",
        "\\mingw32\\bin\\",
        "\\mingw64\\bin\\",
        "\\.git\\",
        "\\cache\\",
        "\\__pycache__\\",
    ];
    NOISY_SEGMENTS.iter().any(|seg| path_lower.contains(seg))
}

/// Filters Linux / U-Boot Kbuild dependency files such as `.capture_v20.o.cmd` so `.cmd`
/// script support in APP mode never pollutes search results with compiler dependency files.
pub fn is_kbuild_cmd_artifact(file_name: &str) -> bool {
    let low = file_name.trim().to_ascii_lowercase();
    if !low.ends_with(".cmd") {
        return false;
    }
    low.starts_with('.')
        || [".o.cmd", ".a.cmd", ".ko.cmd", ".mod.cmd", ".so.cmd", ".dtb.cmd"]
            .iter()
            .any(|sfx| low.ends_with(sfx))
}

/// Preserves versioned/variant filenames when PE metadata or MuiCache only carries a shorter
/// generic product string (e.g. `x12_gui_demo_v2.1.4` vs `x12_gui_demo`).
fn choose_portable_display_name(stem: &str, friendly: Option<&str>) -> String {
    let Some(raw) = friendly.map(str::trim).filter(|s| !s.is_empty()) else {
        return stem.to_string();
    };
    let cleaned = if raw.len() > 4
        && raw.as_bytes()[raw.len() - 4..].eq_ignore_ascii_case(b".exe")
    {
        raw[..raw.len() - 4].trim()
    } else {
        raw
    };
    if cleaned.is_empty() {
        return stem.to_string();
    }
    if stem.len() > cleaned.len()
        && stem
            .to_ascii_lowercase()
            .starts_with(&cleaned.to_ascii_lowercase())
    {
        return stem.to_string();
    }
    cleaned.to_string()
}

fn simple_wildcard_match_chars(pat: &[char], hay: &[char]) -> bool {
    let n = hay.len();
    let mut dp = vec![false; n + 1];
    dp[0] = true;
    for &p in pat {
        if p == '*' {
            for j in 1..=n {
                dp[j] = dp[j] || dp[j - 1];
            }
        } else {
            let mut prev = false;
            for j in 0..=n {
                let cur = dp[j];
                dp[j] = if j == 0 {
                    false
                } else {
                    prev && (p == '?' || p == hay[j - 1])
                };
                prev = cur;
            }
        }
    }
    dp[n]
}

/// Checks user-configured APP exclude patterns (`*setup*`, `*\backup\*`, or plain substring)
/// against normalized lowercase path / filename.
pub fn matches_app_exclude_patterns(
    full_path_lower: &str,
    file_name_lower: &str,
    patterns: &[String],
) -> bool {
    for raw in patterns {
        let pat = raw.trim().replace('/', "\\");
        if pat.is_empty() {
            continue;
        }
        let hay = if pat.contains('\\') {
            full_path_lower
        } else {
            file_name_lower
        };
        if pat.contains('*') || pat.contains('?') {
            let pat_chars: Vec<char> = pat.chars().collect();
            let hay_chars: Vec<char> = hay.chars().collect();
            if simple_wildcard_match_chars(&pat_chars, &hay_chars) {
                return true;
            }
        } else if hay.contains(&pat) {
            return true;
        }
    }
    false
}

fn is_supplemental_noise_exe_name(stem_lower: &str) -> bool {
    if is_noise_app_name(stem_lower, stem_lower) {
        return true;
    }
    const BAD_EXE: &[&str] = &[
        "setup",
        "installer",
        "updater",
        "crashpad",
        "helper",
        "vcredist",
        "build-script",
        "msiexec",
        "dopusrt",
        "gst-launch",
        "clang-check",
        "conhost",
        "dllhost",
        "rundll32",
        "svchost",
        "ngen",
        "install-filter",
        "remove_",
    ];
    BAD_EXE.iter().any(|p| stem_lower.contains(p))
}

fn is_installer_like_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    const PATS: &[&str] = &["setup", "installer", "install", "vcredist", "updater"];
    PATS.iter().any(|p| low.contains(p))
}

fn is_generic_parent_dir(name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    matches!(
        low.as_str(),
        "" | "bin"
            | "x64"
            | "x86"
            | "win64"
            | "win32"
            | "apps"
            | "app"
            | "software"
            | "downloads"
            | "documents"
            | "desktop"
            | "tools"
            | "program files"
            | "program files (x86)"
            | "release"
            | "debug"
            | "nt64"
            | "p"
            | "application"
    )
}

fn is_wrapper_exe_stem(stem: &str) -> bool {
    let low = stem.trim().to_ascii_lowercase();
    matches!(
        low.as_str(),
        "powershell"
            | "pwsh"
            | "cmd"
            | "wscript"
            | "cscript"
            | "chrome_proxy"
            | "msedge_proxy"
            | "javaw"
            | "java"
            | "python"
            | "pythonw"
    )
}

fn is_uninstall_system_component(display_name: &str) -> bool {
    let n = display_name.to_lowercase();
    const SKIP: &[&str] = &[
        "microsoft visual c++",
        "redistributable",
        "runtime",
        "windows sdk",
        "driver package",
        "update for ",
        "security update",
        "hotfix",
        "language pack",
        "dotnet",
        ".net sdk",
        ".net runtime",
        "webview2",
        "edge update",
        "google update",
    ];
    SKIP.iter().any(|p| n.contains(p))
}

fn is_launchable_ext(ext_lower: &str) -> bool {
    matches!(
        ext_lower,
        "exe" | "com" | "msc" | "bat" | "cmd" | "appref-ms"
    )
}

fn is_non_app_target_ext(ext_lower: &str) -> bool {
    matches!(
        ext_lower,
        "pdf" | "html" | "htm" | "txt" | "chm" | "url" | "hlp" | "doc" | "docx" | "md" | "rtf"
    )
}

fn normalize_path_key(p: &str) -> String {
    p.trim()
        .trim_matches('"')
        .replace('/', "\\")
        .to_ascii_lowercase()
}

fn parent_dir_string(p: &Path) -> String {
    p.parent()
        .map(|par| par.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn path_stem(p: &Path) -> String {
    p.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn file_size_and_mtime(p: &Path) -> (Option<u64>, i64) {
    let Ok(meta) = fs::metadata(p) else {
        return (None, 0);
    };
    let size = if meta.is_file() {
        Some(meta.len())
    } else {
        None
    };
    let mtime_sec = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    (size, mtime_sec)
}

fn expand_env_vars(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(rel) = chars[i + 1..].iter().position(|&c| c == '%') {
                if rel > 0 {
                    let var_name: String = chars[i + 1..i + 1 + rel].iter().collect();
                    if let Ok(val) = std::env::var(&var_name) {
                        out.push_str(&val);
                        i += rel + 2;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn clean_exe_command_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let expanded = expand_env_vars(trimmed);
    let candidate = if let Some(rest) = expanded.strip_prefix('"') {
        rest.split('"').next().unwrap_or("").trim()
    } else if let Some(idx) = expanded.rfind(',') {
        let after = expanded[idx + 1..].trim();
        if after
            .trim_start_matches('-')
            .chars()
            .all(|c| c.is_ascii_digit())
            && !after.is_empty()
        {
            expanded[..idx].trim()
        } else {
            expanded.trim()
        }
    } else {
        expanded.trim()
    };
    let lower = candidate.to_ascii_lowercase();
    let final_str = if let Some(pos) = lower.find(".exe ") {
        &candidate[..pos + 4]
    } else {
        candidate
    };
    let p = PathBuf::from(final_str.trim().trim_matches('"'));
    let ext = p
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if is_launchable_ext(&ext) && p.is_file() {
        Some(p)
    } else {
        None
    }
}

fn from_wide_nul(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

fn is_generic_pe_string(s: &str) -> bool {
    let low = s.trim().to_ascii_lowercase();
    low.is_empty()
        || low == "microsoft® windows® operating system"
        || low == "microsoft windows operating system"
        || low == "microsoft corporation"
        || low == "operating system"
        || low.starts_with("todo:")
        || low.starts_with("todo：")
        || low.contains("<文件说明>")
        || low.contains("<file description>")
        || low.contains("<产品名>")
        || low.contains("<product name>")
}

fn read_single_pe_version_strings(
    file_path: &Path,
    include_company: bool,
) -> (Option<String>, Vec<String>) {
    let wpath = wide(&file_path.to_string_lossy());
    let mut handle = 0u32;
    let sz = unsafe { GetFileVersionInfoSizeW(wpath.as_ptr(), &mut handle) };
    if sz == 0 || sz > 2 * 1024 * 1024 {
        return (None, Vec::new());
    }
    let mut data = vec![0u8; sz as usize];
    if unsafe { GetFileVersionInfoW(wpath.as_ptr(), handle, sz, data.as_mut_ptr() as *mut c_void) }
        == 0
    {
        return (None, Vec::new());
    }

    let mut lang_codes: Vec<String> = Vec::new();
    let mut tr_ptr: *const c_void = null();
    let mut tr_len = 0u32;
    let sub_tr = wide("\\VarFileInfo\\Translation");
    if unsafe {
        VerQueryValueW(
            data.as_ptr() as *const c_void,
            sub_tr.as_ptr(),
            &mut tr_ptr,
            &mut tr_len,
        )
    } != 0
        && !tr_ptr.is_null()
        && tr_len >= 4
    {
        let words = unsafe { std::slice::from_raw_parts(tr_ptr as *const u16, (tr_len as usize) / 2) };
        for pair in words.chunks_exact(2) {
            let code = format!("{:04x}{:04x}", pair[0], pair[1]);
            if !lang_codes.iter().any(|c| c.eq_ignore_ascii_case(&code)) {
                lang_codes.push(code);
            }
        }
    }
    for fallback in ["080404b0", "040904b0", "040904e4", "000004b0"] {
        if !lang_codes.iter().any(|c| c.eq_ignore_ascii_case(fallback)) {
            lang_codes.push(fallback.to_string());
        }
    }

    let mut fields: Vec<&'static str> = vec![
        "FileDescription",
        "ProductName",
        "InternalName",
        "OriginalFilename",
    ];
    if include_company {
        fields.push("CompanyName");
    }

    let mut primary_label: Option<String> = None;
    let mut out = Vec::new();
    for field in fields {
        for lc in &lang_codes {
            let query = wide(&format!("\\StringFileInfo\\{lc}\\{field}"));
            let mut val_ptr: *const c_void = null();
            let mut val_len = 0u32;
            if unsafe {
                VerQueryValueW(
                    data.as_ptr() as *const c_void,
                    query.as_ptr(),
                    &mut val_ptr,
                    &mut val_len,
                )
            } != 0
                && !val_ptr.is_null()
                && val_len > 1
            {
                let slice =
                    unsafe { std::slice::from_raw_parts(val_ptr as *const u16, val_len as usize) };
                let raw_val = from_wide_nul(slice).trim().to_string();
                let s = if field == "OriginalFilename" {
                    let st = path_stem(Path::new(&raw_val));
                    if st.is_empty() { raw_val } else { st }
                } else {
                    raw_val
                };
                if is_generic_pe_string(&s) {
                    continue;
                }
                if primary_label.is_none()
                    && (field == "FileDescription" || field == "ProductName")
                {
                    primary_label = Some(s.clone());
                }
                if !out.iter().any(|x: &String| x.eq_ignore_ascii_case(&s)) {
                    out.push(s);
                }
            }
        }
    }
    (primary_label, out)
}

fn read_exe_and_mui_metadata(exe_path: &Path) -> (Option<String>, Vec<String>) {
    let (own_label, mut terms) = read_single_pe_version_strings(exe_path, true);
    let mut localized_label: Option<String> = None;

    if let (Some(parent), Some(fname)) = (exe_path.parent(), exe_path.file_name()) {
        let mui_name = format!("{}.mui", fname.to_string_lossy());
        for locale_dir in ["zh-CN", "en-US"] {
            let mui_path = parent.join(locale_dir).join(&mui_name);
            if mui_path.is_file() {
                let (mui_lbl, mui_terms) = read_single_pe_version_strings(&mui_path, false);
                if localized_label.is_none() {
                    localized_label = mui_lbl;
                }
                for t in mui_terms {
                    if !terms.iter().any(|x| x.eq_ignore_ascii_case(&t)) {
                        terms.push(t);
                    }
                }
            }
        }
    }

    (localized_label.or(own_label), terms)
}

fn resolve_indirect_or_literal(v: &str) -> String {
    if v.starts_with('@') {
        let mut out_buf = [0u16; 260];
        let wsrc = wide(v);
        let hr = unsafe {
            SHLoadIndirectString(
                wsrc.as_ptr(),
                out_buf.as_mut_ptr(),
                out_buf.len() as u32,
                null_mut(),
            )
        };
        if hr >= 0 {
            from_wide_nul(&out_buf).trim().to_string()
        } else {
            String::new()
        }
    } else {
        v.trim().to_string()
    }
}

fn load_desktop_ini_localized_names(dir: &Path) -> (Option<String>, HashMap<String, String>) {
    let mut map = HashMap::new();
    let mut dir_localized = None;
    let ini = dir.join("desktop.ini");
    let Ok(bytes) = fs::read(&ini) else {
        return (None, map);
    };
    let text = if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let words: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&words)
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };

    #[derive(PartialEq, Eq)]
    enum IniSec {
        None,
        ShellClass,
        LocalizedFiles,
    }
    let mut sec = IniSec::None;
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if line.eq_ignore_ascii_case("[LocalizedFileNames]") {
                sec = IniSec::LocalizedFiles;
            } else if line.eq_ignore_ascii_case("[.ShellClassInfo]") {
                sec = IniSec::ShellClass;
            } else {
                sec = IniSec::None;
            }
            continue;
        }
        let Some((raw_k, raw_v)) = line.split_once('=') else {
            continue;
        };
        let key = raw_k.trim();
        let val = raw_v.trim();
        if key.is_empty() || val.is_empty() {
            continue;
        }
        match sec {
            IniSec::ShellClass if key.eq_ignore_ascii_case("LocalizedResourceName") => {
                let res = resolve_indirect_or_literal(val);
                if !res.is_empty() {
                    dir_localized = Some(res);
                }
            }
            IniSec::LocalizedFiles => {
                let resolved = resolve_indirect_or_literal(val);
                if !resolved.is_empty() {
                    map.insert(key.to_ascii_lowercase(), resolved);
                }
            }
            _ => {}
        }
    }
    (dir_localized, map)
}

fn resolve_lnk_target(lnk_path: &Path) -> Option<(Option<PathBuf>, String, String)> {
    let mut sl: *mut c_void = null_mut();
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_SHELL_LINK,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ISHELL_LINK_W,
            &mut sl,
        )
    };
    if hr < 0 || sl.is_null() {
        return None;
    }

    let result = unsafe {
        let sl_vtbl = *(sl as *const *const IShellLinkWVtbl);
        let mut pf: *mut c_void = null_mut();
        let hr_qi = ((*sl_vtbl).base.query_interface)(sl, &IID_IPERSIST_FILE, &mut pf);
        if hr_qi < 0 || pf.is_null() {
            com_release(sl);
            return None;
        }
        let pf_vtbl = *(pf as *const *const IPersistFileVtbl);
        let wpath = wide(&lnk_path.to_string_lossy());
        let hr_load = ((*pf_vtbl).load)(pf, wpath.as_ptr(), STGM_READ);
        com_release(pf);
        if hr_load < 0 {
            com_release(sl);
            return None;
        }

        let mut path_buf = [0u16; 520];
        let _ = ((*sl_vtbl).get_path)(sl, path_buf.as_mut_ptr(), path_buf.len() as i32, null_mut(), 0);
        let raw_target = from_wide_nul(&path_buf).trim().to_string();

        let mut desc_buf = [0u16; 520];
        let _ = ((*sl_vtbl).get_description)(sl, desc_buf.as_mut_ptr(), desc_buf.len() as i32);
        let desc = from_wide_nul(&desc_buf).trim().to_string();

        let mut args_buf = [0u16; 520];
        let _ = ((*sl_vtbl).get_arguments)(sl, args_buf.as_mut_ptr(), args_buf.len() as i32);
        let args = from_wide_nul(&args_buf).trim().to_string();

        com_release(sl);
        let target_pb = if raw_target.is_empty() {
            None
        } else {
            Some(PathBuf::from(expand_env_vars(&raw_target)))
        };
        (target_pb, desc, args)
    };
    Some(result)
}

fn is_generic_shortcut_dir(name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    matches!(
        low.as_str(),
        "" | "programs"
            | "start menu"
            | "accessories"
            | "accessibility"
            | "system tools"
            | "administrative tools"
            | "windows administrative tools"
            | "maintenance"
            | "startup"
            | "desktop"
            | "桌面"
            | "程序"
            | "所有程序"
            | "附件"
            | "windows 附件"
            | "系统工具"
            | "windows 系统"
            | "管理工具"
            | "windows 管理工具"
            | "维护"
            | "启动"
            | "轻松使用"
    )
}

fn collect_shortcuts_from_roots(
    by_key: &mut HashMap<String, AppEntry>,
    roots: Vec<PathBuf>,
    max_depth: usize,
    priority: u8,
    include_dir_terms: bool,
) {
    let mut stack: Vec<(PathBuf, usize)> = roots.into_iter().map(|p| (p, 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        let (dir_loc, loc_map) = load_desktop_ini_localized_names(&dir);
        let mut dir_terms: Vec<String> = Vec::new();
        if include_dir_terms && depth > 0 {
            if let Some(raw_dir) = dir.file_name().map(|s| s.to_string_lossy().into_owned()) {
                if !is_generic_shortcut_dir(&raw_dir) && !is_noise_app_name(&raw_dir, &raw_dir) {
                    dir_terms.push(raw_dir);
                }
            }
            if let Some(loc_dir) = dir_loc {
                if !is_generic_shortcut_dir(&loc_dir)
                    && !is_noise_app_name(&loc_dir, &loc_dir)
                    && !dir_terms.iter().any(|x| x.eq_ignore_ascii_case(&loc_dir))
                {
                    dir_terms.push(loc_dir);
                }
            }
        }

        for ent_res in rd {
            let Ok(ent) = ent_res else {
                continue;
            };
            let path = ent.path();
            if path.is_dir() {
                if depth < max_depth {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if ext != "lnk" && ext != "appref-ms" {
                continue;
            }
            let fname_lower = ent.file_name().to_string_lossy().to_ascii_lowercase();
            let raw_stem = path_stem(&path);
            let display_name = loc_map
                .get(&fname_lower)
                .cloned()
                .unwrap_or_else(|| raw_stem.clone());

            if ext == "appref-ms" {
                if is_noise_app_name(&display_name, &raw_stem) {
                    continue;
                }
                let launch = path.to_string_lossy().into_owned();
                let (size, mtime_sec) = file_size_and_mtime(&path);
                let mut terms = vec![raw_stem];
                terms.extend(dir_terms.iter().cloned());
                let e = AppEntry {
                    display_name,
                    display_path: parent_dir_string(&path),
                    canonical_key: normalize_path_key(&launch),
                    target: AppLaunchTarget::FilePath {
                        launch_path: launch,
                        resolved_exe: None,
                    },
                    size,
                    mtime_sec,
                    search_terms: terms,
                    acronyms: Vec::new(),
                    has_hanzi: false,
                    letter_mask: 0,
                    priority,
                    query_only: false,
                };
                merge_or_insert_entry(by_key, e);
                continue;
            }

            let Some((target_opt, desc, args)) = resolve_lnk_target(&path) else {
                continue;
            };
            let target_stem = target_opt.as_ref().map(|p| path_stem(p)).unwrap_or_default();
            if is_noise_app_name(&display_name, &raw_stem)
                || (!target_stem.is_empty() && is_noise_app_name(&target_stem, &target_stem))
            {
                continue;
            }

            let mut resolved_exe = None;
            let mut search_terms = vec![raw_stem];
            search_terms.extend(dir_terms.iter().cloned());
            if !desc.is_empty() && desc.chars().count() <= 80 {
                search_terms.push(desc);
            }
            if let Some(tp) = target_opt {
                if tp.is_dir() {
                    continue;
                }
                let text = tp
                    .extension()
                    .map(|e| e.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                if !text.is_empty() && is_non_app_target_ext(&text) {
                    continue;
                }
                if is_launchable_ext(&text) && tp.is_file() {
                    if !target_stem.is_empty() {
                        search_terms.push(target_stem.clone());
                    }
                    let (_, meta_terms) = read_exe_and_mui_metadata(&tp);
                    search_terms.extend(meta_terms);
                    resolved_exe = Some(tp.to_string_lossy().into_owned());
                } else if !text.is_empty() && !is_launchable_ext(&text) {
                    continue;
                }
            }

            let launch = path.to_string_lossy().into_owned();
            let args_trim = args.trim();
            let canon = match resolved_exe.as_ref() {
                Some(exe) if !args_trim.is_empty() && is_wrapper_exe_stem(&target_stem) => {
                    format!("{}|{}", normalize_path_key(exe), args_trim.to_ascii_lowercase())
                }
                Some(exe) => normalize_path_key(exe),
                None => normalize_path_key(&launch),
            };
            let display_path = resolved_exe
                .as_ref()
                .map(|s| parent_dir_string(Path::new(s)))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| parent_dir_string(&path));
            let (size, mtime_sec) = resolved_exe
                .as_ref()
                .map(|s| file_size_and_mtime(Path::new(s)))
                .unwrap_or_else(|| file_size_and_mtime(&path));

            let e = AppEntry {
                display_name,
                display_path,
                canonical_key: canon,
                target: AppLaunchTarget::FilePath {
                    launch_path: launch,
                    resolved_exe,
                },
                size,
                mtime_sec,
                search_terms,
                acronyms: Vec::new(),
                has_hanzi: false,
                letter_mask: 0,
                priority,
                query_only: false,
            };
            merge_or_insert_entry(by_key, e);
        }
    }
}

fn collect_start_menu_apps(by_key: &mut HashMap<String, AppEntry>) {
    let mut roots = Vec::new();
    if let Ok(pd) = std::env::var("ProgramData") {
        roots.push(PathBuf::from(pd).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    if let Ok(ad) = std::env::var("APPDATA") {
        roots.push(PathBuf::from(ad).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    collect_shortcuts_from_roots(by_key, roots, 5, 3, true);
}

fn collect_taskbar_pinned_apps(by_key: &mut HashMap<String, AppEntry>) {
    let Ok(ad) = std::env::var("APPDATA") else {
        return;
    };
    let root = PathBuf::from(ad)
        .join("Microsoft\\Internet Explorer\\Quick Launch\\User Pinned\\TaskBar");
    if root.is_dir() {
        collect_shortcuts_from_roots(by_key, vec![root], 0, 3, false);
    }
}

fn collect_desktop_apps(by_key: &mut HashMap<String, AppEntry>, opts: &AppLauncherOpts) {
    let mut roots = Vec::new();
    if let Ok(pub_dir) = std::env::var("PUBLIC") {
        roots.push(PathBuf::from(pub_dir).join("Desktop"));
    }
    if let Ok(prof) = std::env::var("USERPROFILE") {
        roots.push(PathBuf::from(prof).join("Desktop"));
    }
    collect_shortcuts_from_roots(by_key, roots.clone(), 0, 2, false);

    // Also include standalone .exe / .bat / .cmd tools dropped directly onto Desktop.
    for root in roots {
        let Ok(rd) = fs::read_dir(&root) else {
            continue;
        };
        for ent in rd.flatten() {
            let pb = ent.path();
            if !pb.is_file() {
                continue;
            }
            let ext = pb
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if !opts.supports_ext(&ext) {
                continue;
            }
            let file_name = pb
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if opts.exclude_kbuild_cmd && is_kbuild_cmd_artifact(&file_name) {
                continue;
            }
            let full_str = pb.to_string_lossy().into_owned();
            let canon = normalize_path_key(&full_str);
            if matches_app_exclude_patterns(&canon, &file_name.to_ascii_lowercase(), &opts.exclude_patterns) {
                continue;
            }
            let stem = path_stem(&pb);
            let stem_low = stem.to_ascii_lowercase();
            if stem.is_empty() || is_supplemental_noise_exe_name(&stem_low) {
                continue;
            }
            let mut terms = vec![stem.clone()];
            if !file_name.is_empty() && !terms.iter().any(|x| x.eq_ignore_ascii_case(&file_name)) {
                terms.push(file_name.clone());
            }
            terms.extend(split_camel_words(&stem));
            let is_exe = ext == "exe";
            let disp_name = if is_exe {
                let (pe_lbl, pe_terms) = read_exe_and_mui_metadata(&pb);
                if let Some(ref lbl) = pe_lbl {
                    if !terms.iter().any(|x| x.eq_ignore_ascii_case(lbl)) {
                        terms.push(lbl.clone());
                    }
                }
                for t in pe_terms {
                    if !terms.iter().any(|x| x.eq_ignore_ascii_case(&t)) {
                        terms.push(t);
                    }
                }
                if opts.preserve_version_name {
                    choose_portable_display_name(&stem, pe_lbl.as_deref())
                } else {
                    pe_lbl.unwrap_or(stem)
                }
            } else if opts.show_script_ext {
                file_name
            } else {
                stem
            };
            let (size, mtime_sec) = file_size_and_mtime(&pb);
            let e = AppEntry {
                display_name: disp_name,
                display_path: parent_dir_string(&pb),
                canonical_key: canon,
                target: AppLaunchTarget::FilePath {
                    launch_path: full_str.clone(),
                    resolved_exe: is_exe.then_some(full_str),
                },
                size,
                mtime_sec,
                search_terms: terms,
                acronyms: Vec::new(),
                has_hanzi: false,
                letter_mask: 0,
                priority: 2,
                query_only: false,
            };
            merge_or_insert_entry(by_key, e);
        }
    }
}

fn split_camel_words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for ch in s.chars() {
        if !ch.is_alphanumeric() {
            if cur.len() >= 2 {
                words.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
            prev_lower = false;
            continue;
        }
        if ch.is_uppercase() && prev_lower && cur.len() >= 2 {
            words.push(std::mem::take(&mut cur));
        }
        cur.push(ch);
        prev_lower = ch.is_lowercase();
    }
    if cur.len() >= 2 {
        words.push(cur);
    }
    words
}

fn strret_to_string(
    sf: *mut c_void,
    vtbl: &IShellFolderVtbl,
    pidl: *const ITEMIDLIST,
    flags: u32,
) -> String {
    let mut sr: StrRet = unsafe { std::mem::zeroed() };
    let hr = unsafe { (vtbl.get_display_name_of)(sf, pidl, flags, &mut sr) };
    if hr < 0 {
        return String::new();
    }
    let mut buf = [0u16; 520];
    let hr2 = unsafe { StrRetToBufW(&mut sr, pidl, buf.as_mut_ptr(), buf.len() as u32) };
    if hr2 >= 0 {
        from_wide_nul(&buf).trim().to_string()
    } else {
        String::new()
    }
}

fn collect_uwp_apps(
    by_key: &mut HashMap<String, AppEntry>,
    aumid_packages: &mut HashSet<String>,
) {
    unsafe {
        let mut apps_pidl: *mut ITEMIDLIST = null_mut();
        let folder_w = wide("shell:AppsFolder");
        if SHParseDisplayName(folder_w.as_ptr(), null_mut(), &mut apps_pidl, 0, null_mut()) < 0
            || apps_pidl.is_null()
        {
            return;
        }
        let mut desktop: *mut c_void = null_mut();
        if SHGetDesktopFolder(&mut desktop) < 0 || desktop.is_null() {
            ILFree(apps_pidl);
            return;
        }
        let desk_vtbl = &*(*(desktop as *const *const IShellFolderVtbl));
        let mut apps_sf: *mut c_void = null_mut();
        let hr_bind = (desk_vtbl.bind_to_object)(
            desktop,
            apps_pidl,
            null_mut(),
            &IID_ISHELL_FOLDER,
            &mut apps_sf,
        );
        com_release(desktop);
        ILFree(apps_pidl);
        if hr_bind < 0 || apps_sf.is_null() {
            return;
        }

        let apps_vtbl = &*(*(apps_sf as *const *const IShellFolderVtbl));
        let mut enum_list: *mut c_void = null_mut();
        let hr_enum = (apps_vtbl.enum_objects)(
            apps_sf,
            null_mut(),
            SHCONTF_FOLDERS | SHCONTF_NONFOLDERS,
            &mut enum_list,
        );
        if hr_enum < 0 || enum_list.is_null() {
            com_release(apps_sf);
            return;
        }
        let enum_vtbl = &*(*(enum_list as *const *const IEnumIDListVtbl));

        loop {
            let mut item_pidl: *mut ITEMIDLIST = null_mut();
            let mut fetched = 0u32;
            let hr_next = (enum_vtbl.next)(enum_list, 1, &mut item_pidl, &mut fetched);
            if hr_next != 0 || fetched == 0 || item_pidl.is_null() {
                break;
            }
            let disp_name = strret_to_string(apps_sf, apps_vtbl, item_pidl, SHGDN_NORMAL);
            let parsing = strret_to_string(apps_sf, apps_vtbl, item_pidl, SHGDN_FORPARSING);
            ILFree(item_pidl);

            // UWP / MSIX apps have AUMID syntax `<PackageFamilyName>!<AppId>`, without drive paths.
            if parsing.is_empty()
                || disp_name.is_empty()
                || !parsing.contains('!')
                || parsing.contains(":\\")
            {
                continue;
            }
            if is_noise_app_name(&disp_name, &disp_name) {
                continue;
            }

            let pkg_prefix = parsing.split('!').next().unwrap_or("");
            let pkg_base = pkg_prefix.split('_').next().unwrap_or(pkg_prefix);
            aumid_packages.insert(pkg_base.to_ascii_lowercase());

            let mut search_terms = Vec::new();
            for seg in pkg_base.split('.').chain(parsing.split('!').nth(1).into_iter()) {
                let clean = seg.trim();
                if clean.len() >= 2 && !clean.eq_ignore_ascii_case("App") {
                    search_terms.push(clean.to_string());
                    for w in split_camel_words(clean) {
                        if !search_terms.iter().any(|x| x.eq_ignore_ascii_case(&w)) {
                            search_terms.push(w);
                        }
                    }
                }
            }
            let pkg_words = pkg_base
                .split('.')
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("Microsoft"))
                .collect::<Vec<_>>()
                .join(" ");
            if !pkg_words.is_empty() {
                search_terms.push(pkg_words);
            }

            let aumid = parsing.clone();
            let e = AppEntry {
                display_name: disp_name,
                display_path: format!("shell:AppsFolder\\{aumid}"),
                canonical_key: format!("shell:appsfolder\\{}", aumid.to_ascii_lowercase()),
                target: AppLaunchTarget::UwpAumid { aumid },
                size: None,
                mtime_sec: 0,
                search_terms,
                acronyms: Vec::new(),
                has_hanzi: false,
                letter_mask: 0,
                priority: 3,
                query_only: false,
            };
            merge_or_insert_entry(by_key, e);
        }

        com_release(enum_list);
        com_release(apps_sf);
    }
}

fn reg_read_string(hkey: HKEY, value_name: Option<&str>) -> Option<String> {
    let wname = value_name.map(wide);
    let name_ptr = wname.as_ref().map_or(null(), |v| v.as_ptr());
    let mut ty = 0u32;
    let mut cb = 0u32;
    let rc = unsafe { RegQueryValueExW(hkey, name_ptr, null(), &mut ty, null_mut(), &mut cb) };
    if rc != 0 || cb == 0 || cb > 32768 || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
        return None;
    }
    let mut buf = vec![0u16; (cb as usize).div_ceil(2) + 1];
    let mut actual_cb = (buf.len() * 2) as u32;
    let rc2 = unsafe {
        RegQueryValueExW(
            hkey,
            name_ptr,
            null(),
            &mut ty,
            buf.as_mut_ptr() as *mut u8,
            &mut actual_cb,
        )
    };
    if rc2 != 0 {
        return None;
    }
    let s = from_wide_nul(&buf).trim().to_string();
    if s.is_empty() {
        None
    } else if ty == REG_EXPAND_SZ {
        Some(expand_env_vars(&s))
    } else {
        Some(s)
    }
}

fn reg_read_dword(hkey: HKEY, value_name: &str) -> Option<u32> {
    let wname = wide(value_name);
    let mut ty = 0u32;
    let mut val = 0u32;
    let mut cb = std::mem::size_of::<u32>() as u32;
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            wname.as_ptr(),
            null(),
            &mut ty,
            &mut val as *mut u32 as *mut u8,
            &mut cb,
        )
    };
    if rc == 0 && ty == REG_DWORD {
        Some(val)
    } else {
        None
    }
}

fn reg_enum_subkeys(root: HKEY, subkey: &str) -> Vec<String> {
    let mut hkey: HKEY = null_mut();
    let wsub = wide(subkey);
    if unsafe { RegOpenKeyExW(root, wsub.as_ptr(), 0, KEY_READ, &mut hkey) } != 0 {
        return Vec::new();
    }
    let mut names = Vec::new();
    let mut idx = 0u32;
    let mut name_buf = [0u16; 260];
    loop {
        let mut len = name_buf.len() as u32;
        let rc = unsafe {
            RegEnumKeyExW(
                hkey,
                idx,
                name_buf.as_mut_ptr(),
                &mut len,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if rc != 0 {
            break;
        }
        names.push(String::from_utf16_lossy(&name_buf[..len as usize]));
        idx += 1;
    }
    unsafe {
        RegCloseKey(hkey);
    }
    names
}

fn collect_app_paths_registry(by_key: &mut HashMap<String, AppEntry>) {
    const SUB: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths";
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        for sub_name in reg_enum_subkeys(root, SUB) {
            let full_sub = format!("{SUB}\\{sub_name}");
            let mut hk: HKEY = null_mut();
            let wfull = wide(&full_sub);
            if unsafe { RegOpenKeyExW(root, wfull.as_ptr(), 0, KEY_READ, &mut hk) } != 0 {
                continue;
            }
            let raw_exe = reg_read_string(hk, None);
            unsafe {
                RegCloseKey(hk);
            }
            let Some(raw) = raw_exe else {
                continue;
            };
            let Some(exe_pb) = clean_exe_command_path(&raw) else {
                continue;
            };
            let stem = path_stem(&exe_pb);
            let key_stem = Path::new(&sub_name)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| stem.clone());
            if is_noise_app_name(&key_stem, &stem) {
                continue;
            }
            let mut terms = vec![stem.clone(), key_stem.clone()];
            let (pe_lbl, pe_strings) = read_exe_and_mui_metadata(&exe_pb);
            let display_name = pe_lbl.unwrap_or(key_stem);
            for s in pe_strings {
                terms.push(s);
            }
            let full_str = exe_pb.to_string_lossy().into_owned();
            let (size, mtime_sec) = file_size_and_mtime(&exe_pb);
            let e = AppEntry {
                display_name,
                display_path: parent_dir_string(&exe_pb),
                canonical_key: normalize_path_key(&full_str),
                target: AppLaunchTarget::FilePath {
                    launch_path: full_str.clone(),
                    resolved_exe: Some(full_str),
                },
                size,
                mtime_sec,
                search_terms: terms,
                acronyms: Vec::new(),
                has_hanzi: false,
                letter_mask: 0,
                priority: 2,
                query_only: false,
            };
            merge_or_insert_entry(by_key, e);
        }
    }
}

fn collect_uninstall_registry(
    by_key: &mut HashMap<String, AppEntry>,
    install_dir_meta: &mut HashMap<String, Vec<String>>,
) {
    let locs = [
        (
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
        ),
        (
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
        ),
        (
            HKEY_CURRENT_USER,
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
        ),
    ];
    for (root, sub) in locs {
        for sub_name in reg_enum_subkeys(root, sub) {
            let full_sub = format!("{sub}\\{sub_name}");
            let mut hk: HKEY = null_mut();
            let wfull = wide(&full_sub);
            if unsafe { RegOpenKeyExW(root, wfull.as_ptr(), 0, KEY_READ, &mut hk) } != 0 {
                continue;
            }
            let sys_comp = reg_read_dword(hk, "SystemComponent").unwrap_or(0);
            let disp_name = reg_read_string(hk, Some("DisplayName"));
            let disp_icon = reg_read_string(hk, Some("DisplayIcon"));
            let publisher = reg_read_string(hk, Some("Publisher"));
            let install_loc = reg_read_string(hk, Some("InstallLocation"));
            unsafe {
                RegCloseKey(hk);
            }
            if sys_comp == 1 {
                continue;
            }
            let Some(name) = disp_name else {
                continue;
            };
            if is_uninstall_system_component(&name) || is_noise_app_name(&name, &name) {
                continue;
            }

            if let Some(ref loc_raw) = install_loc {
                let norm_dir = normalize_path_key(loc_raw)
                    .trim_end_matches('\\')
                    .to_string();
                if norm_dir.len() > 3 {
                    let bucket = install_dir_meta.entry(norm_dir).or_default();
                    if !bucket.iter().any(|x| x.eq_ignore_ascii_case(&name)) {
                        bucket.push(name.clone());
                    }
                    if let Some(ref pub_s) = publisher {
                        if !is_generic_pe_string(pub_s)
                            && !bucket.iter().any(|x| x.eq_ignore_ascii_case(pub_s))
                        {
                            bucket.push(pub_s.clone());
                        }
                    }
                }
            }

            let Some(icon) = disp_icon else {
                continue;
            };
            let Some(exe_pb) = clean_exe_command_path(&icon) else {
                continue;
            };
            let stem = path_stem(&exe_pb);
            if is_noise_app_name(&name, &stem) {
                continue;
            }
            let mut terms = vec![stem];
            if let Some(pub_s) = publisher {
                if !is_generic_pe_string(&pub_s) {
                    terms.push(pub_s);
                }
            }
            let (_, meta_terms) = read_exe_and_mui_metadata(&exe_pb);
            terms.extend(meta_terms);
            let full_str = exe_pb.to_string_lossy().into_owned();
            let (size, mtime_sec) = file_size_and_mtime(&exe_pb);
            let e = AppEntry {
                display_name: name,
                display_path: parent_dir_string(&exe_pb),
                canonical_key: normalize_path_key(&full_str),
                target: AppLaunchTarget::FilePath {
                    launch_path: full_str.clone(),
                    resolved_exe: Some(full_str),
                },
                size,
                mtime_sec,
                search_terms: terms,
                acronyms: Vec::new(),
                has_hanzi: false,
                letter_mask: 0,
                priority: 1,
                query_only: false,
            };
            merge_or_insert_entry(by_key, e);
        }
    }
}

fn enrich_entries_from_install_dirs(
    by_key: &mut HashMap<String, AppEntry>,
    install_dir_meta: &HashMap<String, Vec<String>>,
) {
    if install_dir_meta.is_empty() {
        return;
    }
    for entry in by_key.values_mut() {
        let AppLaunchTarget::FilePath {
            launch_path,
            resolved_exe,
        } = &entry.target
        else {
            continue;
        };
        let target_str = resolved_exe.as_deref().unwrap_or(launch_path.as_str());
        let Some(dir) = Path::new(target_str).parent() else {
            continue;
        };
        let dir_key = normalize_path_key(&dir.to_string_lossy())
            .trim_end_matches('\\')
            .to_string();
        let parent_key = dir.parent().map(|par| {
            normalize_path_key(&par.to_string_lossy())
                .trim_end_matches('\\')
                .to_string()
        });
        for cand_dir in std::iter::once(Some(dir_key)).chain(std::iter::once(parent_key)).flatten() {
            if let Some(extra_terms) = install_dir_meta.get(&cand_dir) {
                for t in extra_terms {
                    if !entry.search_terms.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                        entry.search_terms.push(t.clone());
                    }
                }
            }
        }
    }
}

fn collect_builtin_windows_tools(
    by_key: &mut HashMap<String, AppEntry>,
    aumid_packages: &HashSet<String>,
) {
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| String::from("C:\\Windows"));
    let sys32 = PathBuf::from(&sys_root).join("System32");
    let win_dir = PathBuf::from(&sys_root);

    let tools: &[(&str, Option<&str>)] = &[
        ("cmd.exe", None),
        ("powershell.exe", None),
        ("mstsc.exe", None),
        ("regedit.exe", None),
        ("taskmgr.exe", None),
        ("control.exe", None),
        ("explorer.exe", None),
        ("notepad.exe", Some("microsoft.windowsnotepad")),
        ("mspaint.exe", Some("microsoft.paint")),
        ("calc.exe", Some("microsoft.windowscalculator")),
        ("snippingtool.exe", Some("microsoft.screensketch")),
        ("dxdiag.exe", None),
        ("services.msc", None),
        ("devmgmt.msc", None),
        ("diskmgmt.msc", None),
        ("eventvwr.msc", None),
        ("resmon.exe", None),
        ("perfmon.exe", None),
        ("cleanmgr.exe", None),
        ("charmap.exe", None),
    ];

    for &(file_name, uwp_pkg) in tools {
        if let Some(pkg) = uwp_pkg {
            if aumid_packages.contains(pkg) {
                continue;
            }
        }
        let pb = if sys32.join(file_name).is_file() {
            sys32.join(file_name)
        } else if win_dir.join(file_name).is_file() {
            win_dir.join(file_name)
        } else {
            continue;
        };
        let full_str = pb.to_string_lossy().into_owned();
        let stem = path_stem(&pb);
        let (mui_label, meta_terms) = read_exe_and_mui_metadata(&pb);
        let disp_label = mui_label.unwrap_or_else(|| stem.clone());
        let mut terms = vec![stem];
        terms.extend(meta_terms);
        let (size, mtime_sec) = file_size_and_mtime(&pb);
        let e = AppEntry {
            display_name: disp_label,
            display_path: parent_dir_string(&pb),
            canonical_key: normalize_path_key(&full_str),
            target: AppLaunchTarget::FilePath {
                launch_path: full_str.clone(),
                resolved_exe: Some(full_str),
            },
            size,
            mtime_sec,
            search_terms: terms,
            acronyms: Vec::new(),
            has_hanzi: false,
            letter_mask: 0,
            priority: 2,
            query_only: false,
        };
        merge_or_insert_entry(by_key, e);
    }
}

fn reg_enum_string_values(root: HKEY, subkey: &str) -> Vec<(String, Option<String>)> {
    let mut hkey: HKEY = null_mut();
    let wsub = wide(subkey);
    if unsafe { RegOpenKeyExW(root, wsub.as_ptr(), 0, KEY_READ, &mut hkey) } != 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut idx = 0u32;
    let mut name_buf = vec![0u16; 1024];
    let mut data_buf = vec![0u8; 4096];
    loop {
        let mut name_len = name_buf.len() as u32;
        let mut ty = 0u32;
        let mut data_len = data_buf.len() as u32;
        let rc = unsafe {
            RegEnumValueW(
                hkey,
                idx,
                name_buf.as_mut_ptr(),
                &mut name_len,
                null(),
                &mut ty,
                data_buf.as_mut_ptr(),
                &mut data_len,
            )
        };
        if rc == 259 {
            // ERROR_NO_MORE_ITEMS
            break;
        }
        idx += 1;
        if rc != 0 {
            continue;
        }
        let val_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        let val_str = if (ty == REG_SZ || ty == REG_EXPAND_SZ) && data_len >= 2 {
            let word_count = (data_len as usize) / 2;
            let words: Vec<u16> = data_buf[..word_count * 2]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let raw = from_wide_nul(&words).trim().to_string();
            if raw.is_empty() {
                None
            } else if ty == REG_EXPAND_SZ {
                Some(expand_env_vars(&raw))
            } else {
                Some(raw)
            }
        } else {
            None
        };
        out.push((val_name, val_str));
    }
    unsafe {
        RegCloseKey(hkey);
    }
    out
}

#[cfg(test)]
pub fn build_portable_exe_entry(
    full_path: &str,
    size: Option<u64>,
    mtime_sec: i64,
    query_only: bool,
) -> Option<AppEntry> {
    build_portable_exe_entry_with_opts(
        full_path,
        size,
        mtime_sec,
        query_only,
        &AppLauncherOpts::default(),
    )
}

pub fn build_portable_exe_entry_with_opts(
    full_path: &str,
    size: Option<u64>,
    mtime_sec: i64,
    query_only: bool,
    opts: &AppLauncherOpts,
) -> Option<AppEntry> {
    let p = Path::new(full_path);
    let ext = p
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if !opts.supports_ext(&ext) {
        return None;
    }
    let file_name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if opts.exclude_kbuild_cmd && is_kbuild_cmd_artifact(&file_name) {
        return None;
    }
    let canon = normalize_path_key(full_path);
    if is_noisy_portable_exe_path(&canon)
        || matches_app_exclude_patterns(&canon, &file_name.to_ascii_lowercase(), &opts.exclude_patterns)
    {
        return None;
    }
    let stem = path_stem(p);
    let stem_low = stem.to_ascii_lowercase();
    if stem.is_empty() || is_noise_app_name(&stem, &stem) || stem_low.contains("build-script") {
        return None;
    }
    let mut terms = vec![stem.clone()];
    if !file_name.is_empty() && !terms.iter().any(|x| x.eq_ignore_ascii_case(&file_name)) {
        terms.push(file_name.clone());
    }
    for w in split_camel_words(&stem) {
        if !terms.iter().any(|x| x.eq_ignore_ascii_case(&w)) {
            terms.push(w);
        }
    }
    if let Some(parent) = p.parent().and_then(|par| par.file_name()) {
        let par_str = parent.to_string_lossy().into_owned();
        if !is_generic_parent_dir(&par_str) && !is_noise_app_name(&par_str, &par_str) {
            if !terms.iter().any(|x| x.eq_ignore_ascii_case(&par_str)) {
                terms.push(par_str.clone());
            }
            for w in split_camel_words(&par_str) {
                if !terms.iter().any(|x| x.eq_ignore_ascii_case(&w)) {
                    terms.push(w);
                }
            }
        }
    }
    let is_exe = ext == "exe";
    let display_name = if is_exe || !opts.show_script_ext {
        stem
    } else {
        file_name
    };
    let full_owned = full_path.to_string();
    Some(AppEntry {
        display_name,
        display_path: parent_dir_string(p),
        canonical_key: canon,
        target: AppLaunchTarget::FilePath {
            launch_path: full_owned.clone(),
            resolved_exe: is_exe.then_some(full_owned),
        },
        size,
        mtime_sec,
        search_terms: terms,
        acronyms: Vec::new(),
        has_hanzi: false,
        letter_mask: 0,
        priority: 0,
        query_only,
    })
}

#[cfg(test)]
pub fn build_supplement_exe_entry(
    full_path: &str,
    size: Option<u64>,
    mtime_sec: i64,
    alias_rules: &[AppAliasRule],
) -> Option<AppEntry> {
    build_supplement_exe_entry_with_opts(
        full_path,
        size,
        mtime_sec,
        alias_rules,
        &AppLauncherOpts::default(),
    )
}

pub fn build_supplement_exe_entry_with_opts(
    full_path: &str,
    size: Option<u64>,
    mtime_sec: i64,
    alias_rules: &[AppAliasRule],
    opts: &AppLauncherOpts,
) -> Option<AppEntry> {
    let mut entry = build_portable_exe_entry_with_opts(full_path, size, mtime_sec, true, opts)?;
    finalize_app_entry(&mut entry, alias_rules);
    Some(entry)
}

fn collect_mui_cache_apps(by_key: &mut HashMap<String, AppEntry>, opts: &AppLauncherOpts) {
    const SUB: &str =
        "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\Shell\\MuiCache";
    let values = reg_enum_string_values(HKEY_CURRENT_USER, SUB);
    if values.is_empty() {
        return;
    }

    struct MuiRow {
        raw_exe: String,
        friendly: Option<String>,
        company: Option<String>,
    }
    let mut rows: HashMap<String, MuiRow> = HashMap::new();
    for (name, val_opt) in values {
        let Some(val) = val_opt else {
            continue;
        };
        if let Some(exe_part) = name.strip_suffix(".FriendlyAppName") {
            let key = normalize_path_key(exe_part);
            let slot = rows.entry(key).or_insert_with(|| MuiRow {
                raw_exe: exe_part.to_string(),
                friendly: None,
                company: None,
            });
            slot.friendly = Some(val);
        } else if let Some(exe_part) = name.strip_suffix(".ApplicationCompany") {
            let key = normalize_path_key(exe_part);
            let slot = rows.entry(key).or_insert_with(|| MuiRow {
                raw_exe: exe_part.to_string(),
                friendly: None,
                company: None,
            });
            slot.company = Some(val);
        }
    }

    for (key, row) in rows {
        if by_key.contains_key(&key) || !key.ends_with(".exe") || is_noisy_portable_exe_path(&key) {
            continue;
        }
        let pb = PathBuf::from(&row.raw_exe);
        let stem = path_stem(&pb);
        let stem_low = stem.to_ascii_lowercase();
        if stem.is_empty() || is_supplemental_noise_exe_name(&stem_low) || !pb.is_file() {
            continue;
        }
        let friendly_clean = row
            .friendly
            .filter(|f| !f.trim().is_empty() && !is_generic_pe_string(f) && !is_noise_app_name(f, &stem));
        let Some(mut entry) = build_portable_exe_entry_with_opts(&row.raw_exe, None, 0, false, opts) else {
            continue;
        };
        let (size, mtime_sec) = file_size_and_mtime(&pb);
        entry.size = size;
        entry.mtime_sec = mtime_sec;
        entry.priority = 1;
        if let Some(f) = friendly_clean {
            let chosen = if opts.preserve_version_name {
                choose_portable_display_name(&stem, Some(&f))
            } else {
                f.clone()
            };
            if !entry.search_terms.iter().any(|x| x.eq_ignore_ascii_case(&f)) {
                entry.search_terms.push(f.clone());
            }
            for w in split_camel_words(&f) {
                if !entry.search_terms.iter().any(|x| x.eq_ignore_ascii_case(&w)) {
                    entry.search_terms.push(w);
                }
            }
            if chosen != entry.display_name {
                if !entry
                    .search_terms
                    .iter()
                    .any(|x| x.eq_ignore_ascii_case(&entry.display_name))
                {
                    entry.search_terms.push(entry.display_name.clone());
                }
                entry.display_name = chosen;
            }
        }
        if let Some(comp) = row.company {
            if !is_generic_pe_string(&comp)
                && !entry.search_terms.iter().any(|x| x.eq_ignore_ascii_case(&comp))
            {
                entry.search_terms.push(comp);
            }
        }
        merge_or_insert_entry(by_key, entry);
    }
}

fn collect_pca_store_apps(by_key: &mut HashMap<String, AppEntry>, opts: &AppLauncherOpts) {
    const SUB: &str =
        "Software\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags\\Compatibility Assistant\\Store";
    let values = reg_enum_string_values(HKEY_CURRENT_USER, SUB);
    for (raw_exe, _) in values {
        let key = normalize_path_key(&raw_exe);
        if !key.ends_with(".exe") || by_key.contains_key(&key) || is_noisy_portable_exe_path(&key) {
            continue;
        }
        let pb = PathBuf::from(&raw_exe);
        let stem = path_stem(&pb);
        let stem_low = stem.to_ascii_lowercase();
        if stem.is_empty() || is_supplemental_noise_exe_name(&stem_low) || !pb.is_file() {
            continue;
        }
        let Some(mut entry) = build_portable_exe_entry_with_opts(&raw_exe, None, 0, false, opts) else {
            continue;
        };
        let (size, mtime_sec) = file_size_and_mtime(&pb);
        entry.size = size;
        entry.mtime_sec = mtime_sec;
        entry.priority = 1;
        let (pe_lbl, pe_terms) = read_exe_and_mui_metadata(&pb);
        if let Some(lbl) = pe_lbl.filter(|l| !is_noise_app_name(l, &stem)) {
            let chosen = if opts.preserve_version_name {
                choose_portable_display_name(&stem, Some(&lbl))
            } else {
                lbl.clone()
            };
            if !entry.search_terms.iter().any(|x| x.eq_ignore_ascii_case(&lbl)) {
                entry.search_terms.push(lbl);
            }
            if chosen != entry.display_name {
                if !entry
                    .search_terms
                    .iter()
                    .any(|x| x.eq_ignore_ascii_case(&entry.display_name))
                {
                    entry.search_terms.push(entry.display_name.clone());
                }
                entry.display_name = chosen;
            }
        }
        for t in pe_terms {
            if !entry.search_terms.iter().any(|x| x.eq_ignore_ascii_case(&t)) {
                entry.search_terms.push(t);
            }
        }
        merge_or_insert_entry(by_key, entry);
    }
}

unsafe fn com_add_ref(obj: *mut c_void) {
    if !obj.is_null() {
        let vtbl = *(obj as *const *const IUnknownVtbl);
        ((*vtbl).add_ref)(obj);
    }
}

fn variant_bstr(s: &str) -> VARIANT {
    let w = wide(s);
    let bstr = unsafe { SysAllocString(w.as_ptr()) };
    let mut v = VARIANT::default();
    v.Anonymous.Anonymous.vt = VT_BSTR;
    v.Anonymous.Anonymous.Anonymous.bstrVal = bstr;
    v
}

fn variant_i4(val: i32) -> VARIANT {
    let mut v = VARIANT::default();
    v.Anonymous.Anonymous.vt = VT_I4;
    v.Anonymous.Anonymous.Anonymous.lVal = val;
    v
}

unsafe fn variant_to_string(v: &VARIANT) -> Option<String> {
    if v.Anonymous.Anonymous.vt != VT_BSTR {
        return None;
    }
    let bstr = v.Anonymous.Anonymous.Anonymous.bstrVal;
    if bstr.is_null() {
        return None;
    }
    let len = SysStringLen(bstr) as usize;
    if len == 0 {
        return Some(String::new());
    }
    let slice = std::slice::from_raw_parts(bstr, len);
    Some(String::from_utf16_lossy(slice))
}

unsafe fn disp_get_id(disp: *mut c_void, name: &str) -> Option<i32> {
    if disp.is_null() {
        return None;
    }
    let vtbl = *(disp as *const *const IDispatchVtbl);
    let wname = wide(name);
    let names = [wname.as_ptr()];
    let mut dispid = 0i32;
    let hr = ((*vtbl).get_ids_of_names)(disp, &IID_NULL, names.as_ptr(), 1, 0x0400, &mut dispid);
    if hr >= 0 {
        Some(dispid)
    } else {
        None
    }
}

unsafe fn disp_invoke(
    disp: *mut c_void,
    name: &str,
    flags: u16,
    args_in_call_order: &mut [VARIANT],
) -> Option<VARIANT> {
    let dispid = disp_get_id(disp, name)?;
    args_in_call_order.reverse();
    let mut dp = DISPPARAMS {
        rgvarg: if args_in_call_order.is_empty() {
            null_mut()
        } else {
            args_in_call_order.as_mut_ptr()
        },
        rgdispidNamedArgs: null_mut(),
        cArgs: args_in_call_order.len() as u32,
        cNamedArgs: 0,
    };
    let mut result = VARIANT::default();
    let vtbl = *(disp as *const *const IDispatchVtbl);
    let hr = ((*vtbl).invoke)(
        disp,
        dispid,
        &IID_NULL,
        0x0400,
        flags,
        &mut dp,
        &mut result,
        null_mut(),
        null_mut(),
    );
    for arg in args_in_call_order.iter_mut() {
        let _ = VariantClear(arg);
    }
    if hr >= 0 {
        Some(result)
    } else {
        let _ = VariantClear(&mut result);
        None
    }
}

fn query_windows_search_system_index() -> Option<String> {
    unsafe {
        let progid = wide("ADODB.Connection");
        let mut clsid = GUID::from_u128(0);
        if CLSIDFromProgID(progid.as_ptr(), &mut clsid) < 0 {
            return None;
        }
        let mut conn: *mut c_void = null_mut();
        if CoCreateInstance(
            &clsid,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_IDISPATCH,
            &mut conn,
        ) < 0
            || conn.is_null()
        {
            return None;
        }

        let mut open_args = [variant_bstr(
            "Provider=Search.CollatorDSO;Extended Properties='Application=Windows';",
        )];
        let Some(mut open_res) = disp_invoke(conn, "Open", DISPATCH_METHOD, &mut open_args) else {
            com_release(conn);
            return None;
        };
        let _ = VariantClear(&mut open_res);

        let mut exec_args = [variant_bstr(
            "SELECT System.ItemPathDisplay, System.Size FROM SystemIndex WHERE System.FileExtension = '.exe'",
        )];
        let mut exec_res = match disp_invoke(conn, "Execute", DISPATCH_METHOD, &mut exec_args) {
            Some(v) => v,
            None => {
                if let Some(mut c) = disp_invoke(conn, "Close", DISPATCH_METHOD, &mut []) {
                    let _ = VariantClear(&mut c);
                }
                com_release(conn);
                return None;
            }
        };

        let rs = if exec_res.Anonymous.Anonymous.vt == VT_DISPATCH {
            let ptr = exec_res.Anonymous.Anonymous.Anonymous.pdispVal;
            if !ptr.is_null() {
                com_add_ref(ptr);
            }
            ptr
        } else {
            null_mut()
        };
        let _ = VariantClear(&mut exec_res);

        if rs.is_null() {
            if let Some(mut c) = disp_invoke(conn, "Close", DISPATCH_METHOD, &mut []) {
                let _ = VariantClear(&mut c);
            }
            com_release(conn);
            return None;
        }

        let is_eof = if let Some(mut eof_v) = disp_invoke(rs, "EOF", DISPATCH_PROPERTYGET, &mut []) {
            let eof = eof_v.Anonymous.Anonymous.vt == VT_BOOL
                && eof_v.Anonymous.Anonymous.Anonymous.boolVal != 0;
            let _ = VariantClear(&mut eof_v);
            eof
        } else {
            true
        };

        let text = if is_eof {
            Some(String::new())
        } else {
            // adClipString = 2, NumRows = -1, ColumnDelimiter = "\t", RowDelimiter = "\n", NullExpr = ""
            let mut gs_args = [
                variant_i4(2),
                variant_i4(-1),
                variant_bstr("\t"),
                variant_bstr("\n"),
                variant_bstr(""),
            ];
            disp_invoke(rs, "GetString", DISPATCH_METHOD, &mut gs_args).and_then(|mut v| {
                let s = variant_to_string(&v);
                let _ = VariantClear(&mut v);
                s
            })
        };

        if let Some(mut c) = disp_invoke(rs, "Close", DISPATCH_METHOD, &mut []) {
            let _ = VariantClear(&mut c);
        }
        com_release(rs);
        if let Some(mut c) = disp_invoke(conn, "Close", DISPATCH_METHOD, &mut []) {
            let _ = VariantClear(&mut c);
        }
        com_release(conn);
        text
    }
}

fn collect_windows_search_exes(by_key: &mut HashMap<String, AppEntry>, opts: &AppLauncherOpts) {
    if !opts.supports_ext("exe") {
        return;
    }
    let Some(tsv) = query_windows_search_system_index() else {
        return;
    };
    for raw_line in tsv.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let (raw_path, size) = match line.split_once('\t') {
            Some((p, sz)) => (p.trim(), sz.trim().parse::<u64>().ok()),
            None => (line.trim(), None),
        };
        if raw_path.is_empty() {
            continue;
        }
        let norm = normalize_path_key(raw_path);
        if by_key.contains_key(&norm) || !norm.ends_with(".exe") {
            continue;
        }
        if let Some(entry) = build_portable_exe_entry_with_opts(raw_path, size, 0, true, opts) {
            merge_or_insert_entry(by_key, entry);
        }
    }
}

/// Default seed written to `%LOCALAPPDATA%\Lighthing\app_aliases.ini` on first use.
/// Users can freely add, edit, or delete lines; pressing F5 inside the APP filter reloads it live.
const DEFAULT_APP_ALIASES_INI: &str = r#"; Lighthing APP Quick-Launcher Bilingual Alias Rules
; 格式说明 / Format:
;   trigger1, trigger2 = alias1, alias2, 别名3
;
; 当本机扫描到的应用名称/exe/元数据包含左侧任一触发词时，将自动附加右侧全部别名用于中英互搜与拼音检索。
; 你可以自由增删或清空本文件；在 APP 模式下按 F5 即可立即重新加载生效。

[Aliases]
; Windows 系统工具
calculator, 计算器, windowscalculator, calc = Calculator, 计算器, calc
notepad, 记事本, windowsnotepad = Notepad, 记事本, 文本编辑器
paint, 画图, mspaint = Paint, 画图, 绘图
snipping tool, 截图工具, screensketch, snippingtool = Snipping Tool, 截图工具, 截图
windows terminal, 终端, windowsterminal, wt = Windows Terminal, 终端, 命令行
command prompt, 命令提示符, cmd = Command Prompt, 命令提示符, 命令行, cmd
powershell, windows powershell, pwsh = PowerShell, 命令行, 终端
task manager, 任务管理器, taskmgr = Task Manager, 任务管理器, 进程
control panel, 控制面板, control = Control Panel, 控制面板
settings, 设置, windows.immersivecontrolpanel = Settings, 系统设置, 设置
remote desktop, 远程桌面, 远程桌面连接, mstsc = Remote Desktop Connection, 远程桌面连接, 远程桌面, mstsc, rdp
registry editor, 注册表编辑器, regedit = Registry Editor, 注册表编辑器, regedit
device manager, 设备管理器, devmgmt = Device Manager, 设备管理器
disk management, 磁盘管理, diskmgmt = Disk Management, 磁盘管理
services, 服务, services.msc = Services, 系统服务, 服务
resource monitor, 资源监视器, resmon = Resource Monitor, 资源监视器
file explorer, 文件资源管理器, explorer = File Explorer, 文件资源管理器, 资源管理器
microsoft store, 应用商店, windowsstore = Microsoft Store, 微软应用商店, 应用商店
photos, 照片, windows.photos = Photos, 照片, 看图

; 浏览器 / Browsers
google chrome, chrome = Google Chrome, 谷歌浏览器, 浏览器
microsoft edge, msedge, edge = Microsoft Edge, 微软浏览器, 浏览器, Edge
firefox, mozilla firefox = Firefox, 火狐浏览器, 浏览器
brave, brave browser = Brave, 浏览器
arc = Arc Browser, 浏览器
360安全浏览器, 360极速浏览器, 360se, 360chrome = 360 Browser, 浏览器, 360浏览器
qqbrowser, qq浏览器 = QQ Browser, QQ浏览器, 浏览器

; 通讯与办公协同 / Communication & Collaboration
weixin, wechat, 微信 = WeChat, Weixin, 微信
wecom, wxwork, 企业微信 = WeCom, 企业微信, 企微
qq, qqnt, tencent qq = QQ, 腾讯QQ
dingtalk, 钉钉 = DingTalk, 钉钉
feishu, lark, 飞书 = Feishu, Lark, 飞书
tencent meeting, wemeetapp, wemeet, 腾讯会议 = Tencent Meeting, 腾讯会议, 会议
microsoft teams, msteams, teams = Microsoft Teams, 微软团队, 会议
zoom = Zoom, 视频会议, 会议
outlook, olk, microsoft outlook = Outlook, 邮箱, 邮件
foxmail = Foxmail, 邮箱, 邮件
thunderbird = Thunderbird, 雷鸟邮件, 邮箱
telegram = Telegram, 电报, 纸飞机
discord = Discord, 语音开黑
slack = Slack, 团队沟通

; Office / PDF / 笔记 / 翻译
winword, microsoft word, word = Microsoft Word, Word 文档, 文档编辑器
excel, microsoft excel = Microsoft Excel, Excel 表格, 电子表格
powerpnt, powerpoint, microsoft powerpoint = PowerPoint, PPT, 演示文稿
onenote, microsoft onenote = OneNote, 微软笔记, 笔记本
wps, wps office, et, wpp = WPS Office, 金山文档, 办公文档
acrobat, adobe acrobat = Adobe Acrobat, PDF阅读器, PDF编辑器
foxit, foxitreader, foxitpdfeditor, 福昕 = Foxit PDF, 福昕PDF, PDF阅读器
sumatrapdf = SumatraPDF, PDF阅读器, 看书
typora = Typora, Markdown 编辑器, 笔记
obsidian = Obsidian, 双链笔记, 黑曜石笔记
notion = Notion, 知识库笔记
xmind = XMind, 思维导图, 脑图
youdao, youdaodict, 网易有道翻译, 有道词典 = Youdao Dict, 有道词典, 翻译
deepl = DeepL, 翻译软件, 翻译

; 开发工具与 EDA / Dev, Terminal & EDA
visual studio code, vscode, code = Visual Studio Code, VSCode, 代码编辑器
visual studio, devenv = Visual Studio, VS, 开发工具
cursor = Cursor, AI 代码编辑器
antigravity = Antigravity, AI 编程
windsurf = Windsurf, AI 编辑器
pycharm, pycharm64 = PyCharm, Python 开发
idea64, intellij idea = IntelliJ IDEA, Java 开发
clion, clion64 = CLion, C++ 开发
rustrover, rustrover64 = RustRover, Rust 开发
webstorm, webstorm64 = WebStorm, 前端开发
goland, goland64 = GoLand, Go 开发
notepad++ = Notepad++, 文本编辑器, 代码记事本
sublime text, sublime_text = Sublime Text, 文本编辑器
git, git bash, git-bash, git-gui = Git Bash, 命令行, 版本控制
sourcetree = SourceTree, Git 客户端
fork = Fork, Git 客户端
docker desktop, docker = Docker Desktop, 容器, 虚拟化
postman = Postman, 接口调试, API 工具
apifox = Apifox, 接口调试, API 工具
wireshark = Wireshark, 网络抓包, 抓包工具
xshell = Xshell, SSH 终端
xftp = Xftp, SFTP 文件传输
mobaxterm = MobaXterm, SSH 终端, 远程终端
putty = PuTTY, SSH 终端, 串口工具
winscp = WinSCP, SFTP 文件传输
tabby = Tabby, SSH 终端
navicat = Navicat, 数据库管理
dbeaver = DBeaver, 数据库管理
beyond compare, bcompare = Beyond Compare, 文件对比, 目录比对
winmerge, winmergeu = WinMerge, 文件对比
vmware, vmware workstation = VMware Workstation, 虚拟机
virtualbox = VirtualBox, 虚拟机
altium designer, x2 = Altium Designer, AD, PCB 设计, 原理图
kicad = KiCad, PCB 设计, 开源EDA
easyeda, lceda, lceda-pro, 嘉立创eda, 立创eda = EasyEDA Pro, 嘉立创EDA, 立创EDA, PCB 设计
vivado = Vivado, FPGA 开发
quartus = Quartus, FPGA 开发
efinity, 易灵思 = Efinity, 易灵思, FPGA 开发
keil, uv4 = Keil uVision, 单片机开发, 嵌入式
matlab = MATLAB, 数学仿真, 科学计算
autocad, acad = AutoCAD, CAD 制图
solidworks, sldworks = SolidWorks, 三维设计, 3D建模
blender = Blender, 三维建模, 3D渲染

; 设计 / 音视频 / 截图
photoshop = Adobe Photoshop, PS, 修图, 图片处理
illustrator = Adobe Illustrator, AI, 矢量绘图
premiere, adobe premiere pro = Adobe Premiere Pro, PR, 视频剪辑
afterfx, after effects = Adobe After Effects, AE, 视频特效
jianyingpro, capcut, 剪映, 剪映专业版 = Jianying Pro, CapCut, 剪映, 视频剪辑
obs64, obs studio = OBS Studio, 录屏, 直播推流
potplayermini64, potplayer = PotPlayer, 视频播放器, 播放器
vlc = VLC Media Player, 视频播放器
spotify = Spotify, 音乐播放器
cloudmusic, 网易云音乐 = NetEase Cloud Music, 网易云音乐, 音乐
qqmusic, qq音乐 = QQ Music, QQ音乐, 音乐
bilibili, 哔哩哔哩 = Bilibili, 哔哩哔哩, B站
snipaste = Snipaste, 截图贴图, 截图
pixpin = PixPin, 截图贴图, 截图
sharex = ShareX, 截图录屏, 截图
figmadesktop, figma = Figma, UI 设计, 原型设计

; 压缩 / 网盘 / 代理 / 远控 / 硬件工具
7zfm, 7-zip = 7-Zip, 压缩解压, 解压缩
winrar = WinRAR, 压缩解压, 解压缩
bandizip = Bandizip, 压缩解压, 解压缩
baidunetdisk, 百度网盘 = Baidu Netdisk, 百度网盘, 网盘
aliyundrive, alipan, 阿里云盘 = Aliyun Drive, 阿里云盘, 网盘
onedrive = OneDrive, 微软云盘, 网盘
thunder, 迅雷 = Thunder, 迅雷, 下载器
idman, internet download manager = Internet Download Manager, IDM, 下载器
clash, clash-verge, clash for windows, mihomo party = Clash, 网络代理, 代理工具
v2rayn = v2rayN, 网络代理
powertoys = Microsoft PowerToys, 效率工具箱
everything = Everything, 文件搜索
lighthing, lighthing-gui = Lighthing, 极速文件搜索
steam = Steam, 游戏平台
todesk = ToDesk, 远程控制, 远程桌面
sunloginclient, 向日葵, 向日葵远程控制 = Sunlogin, 向日葵, 远程控制
teamviewer = TeamViewer, 远程控制
anydesk = AnyDesk, 远程控制
rustdesk = RustDesk, 开源远程桌面, 远程控制
cpuz, cpu-z = CPU-Z, 处理器检测, 硬件检测
gpuz, gpu-z = GPU-Z, 显卡检测, 硬件检测
hwinfo64, hwinfo = HWiNFO, 硬件监控, 温度检测
rufus = Rufus, 启动盘制作, U盘写入
ventoy2disk, ventoy = Ventoy, 多系统启动盘
"#;

fn attach_bilingual_aliases(entry: &mut AppEntry, alias_rules: &[AppAliasRule]) {
    if alias_rules.is_empty() {
        return;
    }
    let mut keys: Vec<String> = Vec::with_capacity(entry.search_terms.len() + 3);
    keys.push(entry.display_name.to_lowercase());
    if let AppLaunchTarget::FilePath {
        launch_path,
        resolved_exe,
    } = &entry.target
    {
        if let Some(ex) = resolved_exe {
            let st = path_stem(Path::new(ex)).to_lowercase();
            if !st.is_empty() {
                keys.push(st);
            }
        }
        let lst = path_stem(Path::new(launch_path)).to_lowercase();
        if !lst.is_empty() {
            keys.push(lst);
        }
    }
    for t in &entry.search_terms {
        keys.push(t.to_lowercase());
    }

    // Split display_name on `" ("` as well so `"Notepad (记事本)"` triggers `"notepad"` cleanly.
    let base_disp = entry
        .display_name
        .split(" (")
        .next()
        .unwrap_or(&entry.display_name)
        .trim()
        .to_lowercase();
    if !base_disp.is_empty() {
        keys.push(base_disp);
    }

    for rule in alias_rules {
        let matched = rule.triggers.iter().any(|trig| {
            let tl = trig.to_lowercase();
            keys.iter().any(|k| {
                k == &tl
                    || (tl.len() >= 4
                        && k.split(|c: char| !c.is_alphanumeric())
                            .any(|w| w == tl))
            })
        });
        if matched {
            for alias in &rule.aliases {
                if !entry
                    .search_terms
                    .iter()
                    .any(|x| x.eq_ignore_ascii_case(alias))
                {
                    entry.search_terms.push(alias.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_exe_app(name: &str, exe: &str) -> AppEntry {
        AppEntry {
            display_name: name.to_string(),
            display_path: parent_dir_string(Path::new(exe)),
            canonical_key: normalize_path_key(exe),
            target: AppLaunchTarget::FilePath {
                launch_path: exe.to_string(),
                resolved_exe: Some(exe.to_string()),
            },
            size: Some(1024),
            mtime_sec: 1_700_000_000,
            search_terms: vec![path_stem(Path::new(exe))],
            acronyms: Vec::new(),
            has_hanzi: false,
            letter_mask: 0,
            priority: 3,
            query_only: false,
        }
    }

    fn mk_uwp_app(name: &str, aumid: &str) -> AppEntry {
        AppEntry {
            display_name: name.to_string(),
            display_path: format!("shell:AppsFolder\\{aumid}"),
            canonical_key: format!("shell:appsfolder\\{}", aumid.to_ascii_lowercase()),
            target: AppLaunchTarget::UwpAumid {
                aumid: aumid.to_string(),
            },
            size: None,
            mtime_sec: 0,
            search_terms: aumid
                .split(['_', '.', '!'])
                .filter(|s| s.len() >= 2 && !s.eq_ignore_ascii_case("app"))
                .map(str::to_string)
                .collect(),
            acronyms: Vec::new(),
            has_hanzi: false,
            letter_mask: 0,
            priority: 3,
            query_only: false,
        }
    }

    #[test]
    fn bilingual_pinyin_and_fuzzy_matching() {
        let cat = AppCatalog::from_entries(vec![
            mk_exe_app("微信", r"C:\Program Files\Tencent\Weixin\Weixin.exe"),
            mk_exe_app("Visual Studio Code", r"C:\Users\demo\AppData\Local\Programs\Microsoft VS Code\Code.exe"),
            mk_exe_app("Google Chrome", r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
            mk_uwp_app("计算器", "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
            mk_exe_app("Altium Designer", r"C:\Program Files\Altium\AD24\X2.EXE"),
            mk_exe_app("Remote Desktop Connection (远程桌面连接)", r"C:\Windows\System32\mstsc.exe"),
        ]);

        // English -> Chinese app
        let r_wechat = cat.search("wechat", None);
        assert!(r_wechat.iter().any(|h| h.entry.display_name == "微信"));
        let r_wx_py = cat.search("weixin", None);
        assert_eq!(r_wx_py[0].entry.display_name, "微信");
        let r_wx_init = cat.search("wx", None);
        assert!(r_wx_init.iter().any(|h| h.entry.display_name == "微信"));

        let r_calc = cat.search("calc", None);
        assert_eq!(r_calc[0].entry.display_name, "计算器");

        // Chinese -> English app
        let r_llq = cat.search("浏览器", None);
        assert!(r_llq.iter().any(|h| h.entry.display_name == "Google Chrome"));
        let r_dm = cat.search("代码编辑器", None);
        assert!(r_dm.iter().any(|h| h.entry.display_name == "Visual Studio Code"));
        let r_gg = cat.search("谷歌", None);
        assert_eq!(r_gg[0].entry.display_name, "Google Chrome");

        // Pinyin over bilingual alias -> English app ("liulanqi" -> 浏览器 -> Google Chrome)
        let r_py_alias = cat.search("liulanqi", None);
        assert!(r_py_alias.iter().any(|h| h.entry.display_name == "Google Chrome"));

        // Acronyms & fuzzy / typo matching
        let r_vsc = cat.search("vsc", None);
        assert_eq!(r_vsc[0].entry.display_name, "Visual Studio Code");
        let r_vscode = cat.search("vscode", None);
        assert_eq!(r_vscode[0].entry.display_name, "Visual Studio Code");
        let r_typo = cat.search("chorme", None);
        assert!(r_typo.iter().any(|h| h.entry.display_name == "Google Chrome"));
        let r_ad = cat.search("ad", None);
        assert_eq!(r_ad[0].entry.display_name, "Altium Designer");
    }

    #[test]
    fn highlight_spans_cover_pinyin_substring_and_fuzzy() {
        assert_eq!(app_highlight_spans("Google Chrome", "chr"), vec![(7, 10)]);
        let py_spans = app_highlight_spans("腾讯会议", "txhy");
        assert!(!py_spans.is_empty());
        let fz_spans = app_highlight_spans("Visual Studio Code", "vsc");
        assert!(!fz_spans.is_empty());
    }

    #[test]
    fn clean_exe_and_noise_filters_work() {
        assert!(is_noise_app_name("Uninstall Foo", "foo"));
        assert!(is_noise_app_name("卸载微信", "uninst"));
        assert!(!is_noise_app_name("微信", "Weixin"));
        assert_eq!(expand_env_vars("%SystemRoot%\\System32\\cmd.exe"), {
            let root = std::env::var("SystemRoot").unwrap_or_else(|_| "%SystemRoot%".into());
            format!("{root}\\System32\\cmd.exe")
        });
    }

    #[test]
    fn dedup_merges_aliases_and_run_history_boosts_ranking() {
        let mut by_key: HashMap<String, AppEntry> = HashMap::new();
        let mut e1 = mk_exe_app("Edge Old", r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe");
        e1.priority = 1;
        let mut e2 = mk_exe_app("Microsoft Edge", r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe");
        e2.priority = 3;
        merge_or_insert_entry(&mut by_key, e1);
        merge_or_insert_entry(&mut by_key, e2);
        assert_eq!(by_key.len(), 1);
        let merged = by_key.into_values().next().unwrap();
        assert_eq!(merged.display_name, "Microsoft Edge");
        assert!(merged.search_terms.iter().any(|t| t == "Edge Old"));

        let dir = std::env::temp_dir().join("lighthing_apps_rh_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut rh = RunHistory::load_from(dir.join("rh.wal"));
        let app_b = mk_exe_app("Beta Browser", r"C:\Apps\beta.exe");
        let app_a = mk_exe_app("Alpha Browser", r"C:\Apps\alpha.exe");
        rh.record_run(r"C:\Apps\beta.exe");
        rh.record_run(r"C:\Apps\beta.exe");
        let cat = AppCatalog::from_entries(vec![app_a, app_b]);
        let empty_hits = cat.search("", Some(&rh));
        assert_eq!(empty_hits[0].entry.display_name, "Beta Browser");
        let q_hits = cat.search("browser", Some(&rh));
        assert_eq!(q_hits[0].entry.display_name, "Beta Browser");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_windows_app_scan_finds_real_apps() {
        let cat = AppCatalog::scan_installed_with_aliases(&[]);
        assert!(cat.len() >= 5, "expected >= 5 installed Windows apps, got {}", cat.len());
        let cmd_hits = cat.search("cmd", None);
        let np_hits = cat.search("notepad", None);
        assert!(
            !cmd_hits.is_empty() || !np_hits.is_empty(),
            "expected 'cmd' or 'notepad' to match in live Windows app scan"
        );
    }

    #[test]
    fn alias_ini_parsing_custom_user_rules_and_empty_override() {
        let dir = std::env::temp_dir().join("lighthing_apps_alias_ini_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let alias_file = dir.join("app_aliases.ini");

        // Missing file -> seeds default rules
        let seeded = load_app_aliases_from(&alias_file);
        assert!(!seeded.is_empty());
        assert!(alias_file.is_file());

        // User adds custom alias rule
        fs::write(
            &alias_file,
            "; custom aliases\n[Aliases]\nmytool = 我的工具, customapp\n",
        )
        .unwrap();
        let custom = load_app_aliases_from(&alias_file);
        assert_eq!(custom.len(), 1);
        let cat = AppCatalog::from_entries_with_aliases(
            vec![mk_exe_app("MyTool", r"C:\Tools\mytool.exe")],
            &custom,
        );
        assert_eq!(cat.search("我的工具", None)[0].entry.display_name, "MyTool");
        assert_eq!(cat.search("wdgj", None)[0].entry.display_name, "MyTool");

        // User empties file -> stays empty (no hidden defaults re-injected)
        fs::write(&alias_file, "; disabled by user\n").unwrap();
        let empty = load_app_aliases_from(&alias_file);
        assert!(empty.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn camel_case_splitting_and_real_mui_metadata_extraction() {
        assert_eq!(
            split_camel_words("WindowsCalculator"),
            vec!["Windows", "Calculator"]
        );
        assert_eq!(split_camel_words("ScreenSketch"), vec!["Screen", "Sketch"]);

        let mstsc = PathBuf::from(
            std::env::var("SystemRoot").unwrap_or_else(|_| String::from("C:\\Windows")),
        )
        .join("System32\\mstsc.exe");
        if mstsc.is_file() {
            let (lbl, terms) = read_exe_and_mui_metadata(&mstsc);
            assert!(lbl.is_some() || !terms.is_empty());
        }
    }

    #[test]
    fn query_only_portable_apps_and_installer_demotion() {
        let usb = build_portable_exe_entry(
            r"F:\downloads\software\apps\UsbTreeView_x64\UsbTreeView.exe",
            Some(777_744),
            0,
            true,
        )
        .expect("portable exe entry");
        let aida_real = build_portable_exe_entry(
            r"F:\downloads\software\apps\AIDA64 Extreme\aida64.exe",
            Some(35_587_632),
            0,
            true,
        )
        .unwrap();
        let aida_setup = build_portable_exe_entry(
            r"F:\downloads\software\apps\aida64_setup.exe",
            Some(50_000_000),
            0,
            true,
        )
        .unwrap();
        let notepad = mk_exe_app("Notepad", r"C:\Windows\notepad.exe");

        let cat = AppCatalog::from_entries(vec![notepad, usb, aida_setup, aida_real]);

        // Empty query hides query_only portable entries.
        let empty = cat.search("", None);
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[0].entry.display_name, "Notepad");

        // Multi-token + camel-case queries find UsbTreeView immediately.
        for q in ["USB tree", "usbtree", "utv", "usb view"] {
            let hits = cat.search(q, None);
            assert!(
                !hits.is_empty() && hits[0].entry.display_name == "UsbTreeView",
                "query {q:?} expected UsbTreeView first, got {:?}",
                hits.iter().map(|h| &h.entry.display_name).collect::<Vec<_>>()
            );
        }

        // Installer-like portable exe is demoted below real portable exe.
        let aida_hits = cat.search("aida64", None);
        assert_eq!(aida_hits[0].entry.display_name, "aida64");
        assert_eq!(aida_hits[1].entry.display_name, "aida64_setup");
    }

    #[test]
    fn noisy_portable_exe_paths_are_filtered() {
        assert!(is_noisy_portable_exe_path(
            r"c:\windows\winsxs\amd64_foo\bar.exe"
        ));
        assert!(is_noisy_portable_exe_path(
            r"d:\documents\mobaxterm\slash\bin\bash.exe"
        ));
        assert!(is_noisy_portable_exe_path(
            r"c:\users\demo\proj\target\release\build\foo\build-script-build.exe"
        ));
        assert!(is_noisy_portable_exe_path(
            r"c:\users\demo\app\node_modules\esbuild\esbuild.exe"
        ));
        assert!(!is_noisy_portable_exe_path(
            r"f:\downloads\software\apps\usbtreeview_x64\usbtreeview.exe"
        ));
        assert!(!is_noisy_portable_exe_path(
            r"d:\project\git\3rdparty\argus\target\debug\argus.exe"
        ));
        assert!(is_noisy_portable_exe_path(
            r"d:\project\git\3rdparty\argus\target\debug\deps\argus-1234.exe"
        ));
        assert!(is_noisy_portable_exe_path(
            r"d:\project\git\3rdparty\argus\target\debug\build\foo\build-script-build.exe"
        ));
    }

    #[test]
    fn live_windows_search_query_safe_and_finds_usbtree_if_present() {
        let _com = ComAptGuard::enter();
        let mut by_key = HashMap::new();
        collect_windows_search_exes(&mut by_key, &AppLauncherOpts::default());
        let usb_path = Path::new(r"F:\downloads\software\apps\UsbTreeView_x64\UsbTreeView.exe");
        let usb_key = normalize_path_key(&usb_path.to_string_lossy());
        if by_key.contains_key(&usb_key) && usb_path.is_file() {
            let cat = AppCatalog::scan_installed_with_aliases(&[]);
            let hits = cat.search("USB tree", None);
            assert!(
                hits.iter().any(|h| {
                    h.entry.display_name.eq_ignore_ascii_case("UsbTreeView")
                        || h.entry.canonical_key == usb_key
                }),
                "expected Windows Search live scan to include UsbTreeView"
            );
        }
    }

    #[test]
    fn merge_supplement_hits_preserves_and_ranks_portable_exes_with_run_history() {
        let installed = AppEntry {
            display_name: "Clipchamp App".into(),
            display_path: r"C:\Apps\Clipchamp.exe".into(),
            canonical_key: r"c:\apps\clipchamp.exe".into(),
            target: AppLaunchTarget::FilePath {
                launch_path: r"C:\Apps\Clipchamp.exe".into(),
                resolved_exe: None,
            },
            size: None,
            mtime_sec: 0,
            search_terms: vec!["clipchamp".into()],
            acronyms: vec!["ca".into()],
            has_hanzi: false,
            letter_mask: letter_mask_of_name("Clipchamp"),
            priority: 6,
            query_only: false,
        };
        let mut portable_clippi =
            build_supplement_exe_entry(r"D:\Tools\clippi\clippi.exe", Some(4096), 100, &[])
                .expect("portable clippi");
        portable_clippi.priority = 0;

        // Duplicate canonical_key should not create a second entry.
        let dup_installed = installed.clone();
        let dir = std::env::temp_dir().join("lighthing_apps_supplement_merge_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut rh = RunHistory::load_from(dir.join("rh.wal"));
        let cat = AppCatalog::from_entries(vec![installed]);

        // Initial search + merge includes portable clippi.
        let base = cat.search("clipp", Some(&rh));
        let merged = merge_supplement_hits(
            base,
            &[dup_installed.clone(), portable_clippi.clone()],
            "clipp",
            Some(&rh),
        );
        assert_eq!(merged.len(), 2);
        assert!(merged
            .iter()
            .any(|h| h.entry.display_name.eq_ignore_ascii_case("clippi")));

        // Empty query leaves base hits untouched.
        let empty_base = cat.search("", Some(&rh));
        let empty_merged = merge_supplement_hits(
            empty_base.clone(),
            std::slice::from_ref(&portable_clippi),
            "",
            Some(&rh),
        );
        assert_eq!(empty_merged.len(), empty_base.len());

        // Recording a run on launch_full_path boosts & preserves clippi on re-merge.
        rh.record_run(&portable_clippi.launch_full_path());
        let re_base = cat.search("clipp", Some(&rh));
        let re_merged = merge_supplement_hits(
            re_base,
            &[dup_installed, portable_clippi],
            "clipp",
            Some(&rh),
        );
        assert_eq!(re_merged.len(), 2);
        assert_eq!(re_merged[0].entry.display_name, "clippi");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn portable_app_supports_bat_cmd_and_rejects_kbuild_cmd_artifacts() {
        let cmd_app =
            build_portable_exe_entry(r"D:\Tools\x31\X31_GUI_v2.cmd", Some(128), 100, true)
                .expect(".cmd script should be included");
        assert_eq!(cmd_app.display_name, "X31_GUI_v2.cmd");
        assert!(matches!(
            cmd_app.target,
            AppLaunchTarget::FilePath {
                resolved_exe: None,
                ..
            }
        ));

        let bat_app =
            build_portable_exe_entry(r"D:\Tools\build_v2.bat", Some(256), 100, true)
                .expect(".bat script should be included");
        assert_eq!(bat_app.display_name, "build_v2.bat");

        assert!(build_portable_exe_entry(
            r"D:\kernel\.capture_v20.o.cmd",
            Some(42265),
            100,
            true
        )
        .is_none());
        assert!(build_portable_exe_entry(r"D:\kernel\foo.ko.cmd", Some(512), 100, true).is_none());
        assert!(
            build_portable_exe_entry(r"D:\kernel\.built-in.a.cmd", Some(512), 100, true).is_none()
        );

        let cat = AppCatalog::from_entries(vec![cmd_app, bat_app]);
        assert_eq!(cat.search("v2", None).len(), 2);
        assert_eq!(cat.search("x31", None).len(), 1);
        assert_eq!(cat.search("cmd", None).len(), 1);
        assert_eq!(cat.search("bat", None).len(), 1);
    }

    #[test]
    fn choose_portable_display_name_preserves_version_suffix_over_generic_pe_name() {
        assert_eq!(
            choose_portable_display_name("x12_gui_demo_v2.1.4", Some("x12_gui_demo")),
            "x12_gui_demo_v2.1.4"
        );
        assert_eq!(
            choose_portable_display_name("x31_gui_v2", Some("x31_gui_v2.exe")),
            "x31_gui_v2"
        );
        assert_eq!(
            choose_portable_display_name("chrome", Some("Google Chrome")),
            "Google Chrome"
        );
        assert_eq!(
            choose_portable_display_name("apprelay", Some("应用接力")),
            "应用接力"
        );
    }

    #[test]
    fn app_search_and_merge_sort_by_run_count_first_when_enabled_and_score_first_when_disabled() {
        let dir = std::env::temp_dir().join("lighthing_app_sort_run_count_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut rh = RunHistory::load_from(dir.join("rh.wal"));

        let exact_match = build_portable_exe_entry(r"C:\Apps\v2.exe", Some(1024), 100, false)
            .expect("v2.exe");
        let freq_portable =
            build_portable_exe_entry(r"D:\Tools\x31_gui_v2.exe", Some(2048), 90, true)
                .expect("x31_gui_v2.exe");
        rh.set_count(&freq_portable.launch_full_path(), 21);

        let cat = AppCatalog::from_entries(vec![exact_match.clone()]);
        let rc_first = merge_supplement_hits_with_opts(
            cat.search_with_opts("v2", Some(&rh), true),
            std::slice::from_ref(&freq_portable),
            "v2",
            Some(&rh),
            true,
        );
        assert_eq!(rc_first[0].entry.display_name, "x31_gui_v2");

        let score_first = merge_supplement_hits_with_opts(
            cat.search_with_opts("v2", Some(&rh), false),
            &[freq_portable],
            "v2",
            Some(&rh),
            false,
        );
        assert_eq!(score_first[0].entry.display_name, "v2");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn app_launcher_opts_custom_exts_and_exclude_patterns_work() {
        let mut opts = AppLauncherOpts {
            portable_exts: vec!["exe".into(), "ps1".into(), "cmd".into()],
            exclude_kbuild_cmd: false,
            exclude_patterns: vec!["*setup*".into(), r"*\backup\*".into()],
            show_script_ext: false,
            ..AppLauncherOpts::default()
        };

        let ps1 = build_portable_exe_entry_with_opts(
            r"D:\Scripts\deploy_v2.ps1",
            Some(512),
            100,
            true,
            &opts,
        )
        .expect("custom ps1 ext allowed");
        assert_eq!(ps1.display_name, "deploy_v2");

        // exclude_kbuild_cmd = false lets .o.cmd through when cmd is listed
        assert!(build_portable_exe_entry_with_opts(
            r"D:\kernel\.capture_v20.o.cmd",
            Some(100),
            100,
            true,
            &opts
        )
        .is_some());

        // exclude_patterns filter matching filename & folder path
        assert!(build_portable_exe_entry_with_opts(
            r"D:\Tools\app_v2_setup.exe",
            Some(100),
            100,
            true,
            &opts
        )
        .is_none());
        assert!(build_portable_exe_entry_with_opts(
            r"D:\Backup\old_v2.exe",
            Some(100),
            100,
            true,
            &opts
        )
        .is_none());

        opts.portable_exts.clear();
        assert!(
            build_portable_exe_entry_with_opts(r"D:\Tools\v2.exe", Some(100), 100, true, &opts)
                .is_none()
        );
    }

    #[test]
    fn two_char_query_skips_scattered_fuzzy_noise_and_matches_run_count_order() {
        let dir = std::env::temp_dir().join("lighthing_app_v2_run_count_order_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut rh = RunHistory::load_from(dir.join("rh.wal"));

        let v2ray = build_portable_exe_entry(r"E:\v2rayN-Core\v2rayN.exe", Some(100), 10, false)
            .expect("v2rayN");
        let x31 = build_portable_exe_entry(r"D:\sw\x31_gui_v2\x31_gui_v2.exe", Some(100), 10, false)
            .expect("x31");
        let x12_14 = build_portable_exe_entry(
            r"D:\sdk\x12_gui_demo_v2.1.4.exe",
            Some(100),
            10,
            true,
        )
        .expect("x12_14");
        let x12_15 = build_portable_exe_entry(
            r"D:\sdk\x12_gui_demo_v2.1.5.exe",
            Some(100),
            10,
            true,
        )
        .expect("x12_15");

        let coolview = build_portable_exe_entry(
            r"D:\vendor\CoolViewPro2-2.29.1.0_release\CoolViewPro.exe",
            Some(100),
            10,
            false,
        )
        .expect("coolview");
        let mipi_82 = build_portable_exe_entry(
            r"D:\sw\depeye_mipi_viewer_v1.1.82.exe",
            Some(100),
            10,
            false,
        )
        .expect("mipi_82");
        let mipi_2 = build_portable_exe_entry(
            r"D:\sw\depeye_mipi_viewer_2.exe",
            Some(100),
            10,
            false,
        )
        .expect("mipi_2");

        rh.set_count(&x31.launch_full_path(), 21);
        rh.set_count(&v2ray.launch_full_path(), 22);
        rh.set_count(&x12_14.launch_full_path(), 16);
        rh.set_count(&coolview.launch_full_path(), 7);
        rh.set_count(&mipi_82.launch_full_path(), 6);
        rh.set_count(&x12_15.launch_full_path(), 4);
        rh.set_count(&mipi_2.launch_full_path(), 2);

        let cat = AppCatalog::from_entries(vec![v2ray, x31, coolview, mipi_82, mipi_2]);
        let hits = merge_supplement_hits_with_opts(
            cat.search_with_opts("v2", Some(&rh), true),
            &[x12_15, x12_14],
            "v2",
            Some(&rh),
            true,
        );
        let names: Vec<&str> = hits.iter().map(|h| h.entry.display_name.as_str()).collect();
        assert_eq!(
            names,
            vec!["v2rayN", "x31_gui_v2", "x12_gui_demo_v2.1.4", "x12_gui_demo_v2.1.5"]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn strong_match_outranks_weak_fuzzy_match_even_with_higher_run_count() {
        let dir = std::env::temp_dir().join("lighthing_app_strong_vs_fuzzy_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut rh = RunHistory::load_from(dir.join("rh.wal"));

        let direct = mk_exe_app("Clippi", r"D:\Tools\clippi.exe");
        let fuzzy_only = mk_exe_app("cxlxixp", r"D:\Tools\cxlxixp.exe");
        rh.set_count(&direct.launch_full_path(), 2);
        rh.set_count(&fuzzy_only.launch_full_path(), 20);

        let cat = AppCatalog::from_entries(vec![fuzzy_only, direct]);
        let hits = cat.search_with_opts("clip", Some(&rh), true);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].entry.display_name, "Clippi");
        assert!(hits[0].strong_match);
        assert_eq!(hits[1].entry.display_name, "cxlxixp");
        assert!(!hits[1].strong_match);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn generic_pe_string_filters_msvc_todo_placeholders() {
        assert!(is_generic_pe_string("TODO: <文件说明>"));
        assert!(is_generic_pe_string("TODO: <File description>"));
        assert!(is_generic_pe_string("TODO: <产品名>"));
        assert!(!is_generic_pe_string("Google Chrome"));
    }
}
