pub mod builder;
pub mod engine;
pub mod format;
pub mod overlay;
pub mod query;

pub use builder::{BuildSummary, IndexBuilder, RawInputEntry};
pub use engine::{
    HybridEngine, SearchHit, SearchStats, StorageMode, VirtualBacking, VirtualSearchResult,
};
pub use format::{DirTable, ExtTable, FileHeader, ProcessMem};
pub use overlay::{DeltaEntry, DeltaOverlay};
pub use query::{SearchOptions, SortKey};
