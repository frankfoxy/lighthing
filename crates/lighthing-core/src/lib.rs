pub mod builder;
pub mod engine;
pub mod filter;
pub mod format;
pub mod overlay;
pub mod pinyin;
pub mod query;
pub mod wal;

pub use builder::{BuildSummary, IndexBuilder, RawInputEntry};
pub use engine::{
    HybridEngine, PreparedInRam, SearchHit, SearchStats, StorageMode, VirtualBacking,
    VirtualSearchResult, DELTA_BIT,
};
pub use filter::{CompiledExclude, ExcludeConfig};
pub use format::{crc32c, trim_process_heap, DirTable, ExtTable, FileHeader, ProcessMem};
pub use overlay::{DeltaEntry, DeltaOverlay, DeltaSnapshot, SharedOverlay};
pub use pinyin::{find_pinyin_byte_spans, matches_pinyin};
pub use query::{
    matches_path_query, matches_path_query_lazy, CompiledPathMatcher, FutureMtimeMode,
    SearchOptions, SortKey, WholeMatchMode,
};
pub use wal::{IndexWal, WalStats};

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
