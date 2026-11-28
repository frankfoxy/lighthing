use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use lighthing_core::RawInputEntry;

use crate::VolumeSource;

/// Portable recursive filesystem walker (works without Administrator privileges).
pub struct WalkdirSource {
    root: PathBuf,
}

impl WalkdirSource {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }
}

impl VolumeSource for WalkdirSource {
    fn enumerate(&self) -> io::Result<Vec<RawInputEntry>> {
        let canonical = fs::canonicalize(&self.root).unwrap_or_else(|_| self.root.clone());
        // Strip Windows verbatim \\?\ prefix when present
        let root_str = canonical.to_string_lossy();
        let clean_root = PathBuf::from(root_str.strip_prefix(r"\\?\").unwrap_or(&root_str));

        let mut out = Vec::with_capacity(4096);
        let root_meta = fs::metadata(&clean_root)?;
        out.push(RawInputEntry {
            full_path: clean_root.to_string_lossy().into_owned(),
            is_dir: root_meta.is_dir(),
            size: if root_meta.is_dir() { None } else { Some(root_meta.len()) },
            mtime_sec: meta_mtime_sec(&root_meta),
        });
        if root_meta.is_dir() {
            walk_dir(&clean_root, &mut out)?;
        }
        Ok(out)
    }
}

fn meta_mtime_sec(meta: &fs::Metadata) -> u32 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs().min(u32::MAX as u64) as u32)
}

fn walk_dir(dir: &Path, out: &mut Vec<RawInputEntry>) -> io::Result<()> {
    let rd = match fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return Ok(()),
    };
    for item in rd {
        let Ok(ent) = item else { continue };
        let Ok(ft) = ent.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let path = ent.path();
        let meta = ent.metadata().ok();
        let is_dir = ft.is_dir();
        let size = if is_dir {
            None
        } else {
            meta.as_ref().map(fs::Metadata::len)
        };
        let mtime_sec = meta.as_ref().map_or(0, meta_mtime_sec);
        out.push(RawInputEntry {
            full_path: path.to_string_lossy().into_owned(),
            is_dir,
            size,
            mtime_sec,
        });
        if is_dir {
            let _ = walk_dir(&path, out);
        }
    }
    Ok(())
}
