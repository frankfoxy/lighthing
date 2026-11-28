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
    rescan_folder_into_overlay, ChangedItem, LiveSyncHandle, SearchPriorityGate, SyncPhase,
    SyncSnapshot, SyncThrottlePolicy,
};
pub use usn::{UsnAction, UsnChangeEvent, UsnJournalState, UsnJournalWatcher};
pub use volumes::{is_ntfs_admin_available, list_local_volumes, VolumeInfo};
pub use walk::WalkdirSource;
pub use watcher::{DirChangeWatcher, FsChangeEvent, FsChangeKind};

pub trait VolumeSource {
    fn enumerate(&self) -> io::Result<Vec<RawInputEntry>>;
}
