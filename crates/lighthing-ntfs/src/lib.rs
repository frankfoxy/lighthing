pub mod mft;
pub mod sync;
pub mod usn;
pub mod volumes;
pub mod walk;
pub mod watcher;

use std::io;

use lighthing_core::RawInputEntry;

pub use mft::NtfsVolumeEnumerator;
pub use sync::{
    rescan_folder_into_overlay, CatchupSummary, ChangedItem, DriveCatchupStatus, LiveSyncHandle,
    SearchPriorityGate, SyncPhase, SyncSnapshot, SyncThrottlePolicy,
};
pub use usn::{
    extract_drive_root_letter, now_unix_sec, query_volume_usn_journal,
    scan_changed_dirs_unprivileged, UsnAction, UsnCatchupScan, UsnChangeEvent, UsnCursorStore,
    UsnJournalInfo, UsnJournalState, UsnJournalWatcher, UsnVolumeCursor,
};
pub use volumes::{is_ntfs_admin_available, list_local_volumes, VolumeInfo};
pub use walk::WalkdirSource;
pub use watcher::{DirChangeWatcher, FsChangeEvent, FsChangeKind};

pub trait VolumeSource {
    fn enumerate(&self) -> io::Result<Vec<RawInputEntry>>;
}
