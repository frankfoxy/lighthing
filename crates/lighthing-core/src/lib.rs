pub mod builder;
pub mod date_query;
pub mod efu;
pub mod engine;
pub mod filter;
pub mod format;
pub mod overlay;
pub mod pinyin;
pub mod query;
pub mod wal;

pub use builder::{BuildSummary, IndexBuilder, RawInputEntry};
pub use date_query::{
    find_date_filter_spans, local_utc_offset_sec, strip_date_filter_tokens, DateTokenSpan,
};
pub use efu::{parse_efu_csv, parse_efu_file, write_efu_csv, write_efu_file};
pub use engine::{
    DirectChildInfo, DriveDirBaseSummary, HybridEngine, PreparedInRam, SearchHit, SearchStats,
    StorageMode, VirtualBacking, VirtualSearchResult, DELTA_BIT,
};
pub use filter::{default_exclude_folders, CompiledExclude, ExcludeConfig, DEFAULT_EXCLUDE_FOLDERS};
pub use format::{
    crc32c, register_heap_trim_hook, trim_process_heap, trim_process_heap_thorough,
    trim_process_memory, trim_working_set, DirTable, ExtTable, FileHeader, ProcessMem,
};
pub use overlay::{
    path_hash128_full, path_hash128_step, DeltaEntry, DeltaOverlay, DeltaSnapshot, SharedOverlay,
    PATH_HASH128_INIT,
};
pub use pinyin::{find_pinyin_byte_spans, matches_pinyin};
pub use query::{
    matches_path_query, matches_path_query_lazy, CompiledPathMatcher, FutureMtimeMode,
    SearchOptions, SortKey, WholeMatchMode,
};
pub use wal::{IndexWal, WalStats};

/// Bounds the global Rayon pool for desktop responsiveness and lower idle stack/arena memory.
pub fn configure_desktop_thread_pool() {
    let threads = std::env::var("LIGHTHING_THREADS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| n >= 1)
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .clamp(2, 12)
        });
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|i| format!("lighthing-rayon-{i}"))
        .build_global();
}

/// Returns the canonical default index path (`%LOCALAPPDATA%\Lighthing\index.lthg`,
/// falling back to `index.lthg` in the current directory if `LOCALAPPDATA` is unset).
pub fn default_index_path() -> std::path::PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return std::path::PathBuf::from(local)
            .join("Lighthing")
            .join("index.lthg");
    }
    std::path::PathBuf::from("index.lthg")
}

/// Discovers an existing `.lthg` index file in priority order:
/// 1. `%LOCALAPPDATA%\Lighthing\index.lthg`
/// 2. Most recently modified `*.lthg` file in `%LOCALAPPDATA%\Lighthing\`
/// 3. `index.lthg` next to the current executable
/// 4. `./index.lthg` in the current working directory
pub fn discover_index_path() -> Option<std::path::PathBuf> {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let dir = std::path::PathBuf::from(local).join("Lighthing");
        let canonical = dir.join("index.lthg");
        if canonical.is_file() {
            return Some(canonical);
        }
        if let Ok(rd) = std::fs::read_dir(&dir) {
            let best = rd
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .filter(|path| {
                    path.is_file()
                        && path
                            .extension()
                            .and_then(|ext| ext.to_str())
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("lthg"))
                })
                .max_by_key(|path| {
                    std::fs::metadata(path)
                        .and_then(|meta| meta.modified())
                        .ok()
                });
            if best.is_some() {
                return best;
            }
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let beside_exe = parent.join("index.lthg");
            if beside_exe.is_file() {
                return Some(beside_exe);
            }
        }
    }

    let cwd = std::path::PathBuf::from("index.lthg");
    if cwd.is_file() {
        return Some(cwd);
    }

    None
}
