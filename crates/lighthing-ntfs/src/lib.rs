pub mod mft;
pub mod usn;
pub mod walk;

use std::io;

use lighthing_core::RawInputEntry;

pub use mft::NtfsVolumeEnumerator;
pub use usn::{UsnAction, UsnChangeEvent, UsnJournalState, UsnJournalWatcher};
pub use walk::WalkdirSource;

pub trait VolumeSource {
    fn enumerate(&self) -> io::Result<Vec<RawInputEntry>>;
}
