use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use lighthing_core::filter::CompiledExclude;
use lighthing_core::format::to_wide_null;
use lighthing_core::RawInputEntry;
use rayon::prelude::*;
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
    FIND_FIRST_EX_LARGE_FETCH, WIN32_FIND_DATAW,
};

use crate::VolumeSource;

const FILE_ATTR_HIDDEN: u32 = 0x0000_0002;
const FILE_ATTR_SYSTEM: u32 = 0x0000_0004;
const FILE_ATTR_DIRECTORY: u32 = 0x0000_0010;
const FILE_ATTR_REPARSE_POINT: u32 = 0x0000_0400;
const FILETIME_UNIX_DIFF_100NS: u64 = 116_444_736_000_000_000;

/// Fast parallel Win32 directory enumerator (`FindFirstFileExW` + `rayon`), working cleanly
/// without Administrator privileges.
pub struct WalkdirSource {
    root: PathBuf,
}

impl WalkdirSource {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }

    pub fn enumerate_with_filter(
        &self,
        filter: &CompiledExclude,
        progress: Option<&AtomicU64>,
        cancel: Option<&AtomicBool>,
    ) -> io::Result<Vec<RawInputEntry>> {
        Self::enumerate_roots_with_filter(std::slice::from_ref(&self.root), filter, progress, cancel)
    }

    pub fn enumerate_roots_with_filter(
        roots: &[PathBuf],
        filter: &CompiledExclude,
        progress: Option<&AtomicU64>,
        cancel: Option<&AtomicBool>,
    ) -> io::Result<Vec<RawInputEntry>> {
        let mut seed_dirs: Vec<PathBuf> = Vec::new();
        let mut all_entries: Vec<RawInputEntry> = Vec::with_capacity(16_384);

        for root in roots {
            let clean_root = clean_path(root);
            let Ok(meta) = fs::metadata(&clean_root) else {
                continue;
            };
            let full_str = clean_root.to_string_lossy().into_owned();
            let name = full_str.rsplit('\\').next().unwrap_or(&full_str);
            if !filter.allows_entry(&full_str, name, meta.is_dir(), false) {
                continue;
            }
            all_entries.push(RawInputEntry {
                full_path: full_str,
                is_dir: meta.is_dir(),
                size: if meta.is_dir() { None } else { Some(meta.len()) },
                mtime_sec: meta_mtime_sec(&meta),
            });
            if meta.is_dir() {
                // Collect top-level subdirectories first so rayon fans out cleanly per subtree.
                let mut local = Vec::with_capacity(256);
                let mut top_subs = Vec::new();
                scan_single_dir(
                    &clean_root,
                    filter,
                    progress,
                    cancel,
                    &mut local,
                    &mut top_subs,
                );
                all_entries.append(&mut local);
                seed_dirs.append(&mut top_subs);
            }
        }

        let per_subtree: Vec<Vec<RawInputEntry>> = seed_dirs
            .par_iter()
            .map(|sub| {
                let mut out = Vec::with_capacity(1024);
                let mut stack = vec![sub.clone()];
                let mut subdirs = Vec::with_capacity(32);
                while let Some(dir) = stack.pop() {
                    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                        break;
                    }
                    subdirs.clear();
                    scan_single_dir(&dir, filter, progress, cancel, &mut out, &mut subdirs);
                    stack.append(&mut subdirs);
                }
                out
            })
            .collect();

        for mut chunk in per_subtree {
            all_entries.append(&mut chunk);
        }
        Ok(all_entries)
    }
}

impl VolumeSource for WalkdirSource {
    fn enumerate(&self) -> io::Result<Vec<RawInputEntry>> {
        self.enumerate_with_filter(&CompiledExclude::default(), None, None)
    }
}

fn clean_path(raw: &Path) -> PathBuf {
    let canonical = fs::canonicalize(raw).unwrap_or_else(|_| raw.to_path_buf());
    let s = canonical.to_string_lossy();
    let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
    PathBuf::from(stripped)
}

fn meta_mtime_sec(meta: &fs::Metadata) -> u32 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs().min(u32::MAX as u64) as u32)
}

#[inline]
fn filetime_to_unix_sec(low: u32, high: u32) -> u32 {
    let raw = ((high as u64) << 32) | (low as u64);
    if raw <= FILETIME_UNIX_DIFF_100NS {
        0
    } else {
        ((raw - FILETIME_UNIX_DIFF_100NS) / 10_000_000).min(u32::MAX as u64) as u32
    }
}

fn scan_single_dir(
    dir: &Path,
    filter: &CompiledExclude,
    progress: Option<&AtomicU64>,
    cancel: Option<&AtomicBool>,
    out_entries: &mut Vec<RawInputEntry>,
    out_subdirs: &mut Vec<PathBuf>,
) {
    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        return;
    }
    let dir_str = dir.to_string_lossy();
    let base = dir_str.trim_end_matches('\\');
    let pattern = format!("{base}\\*");
    let wpat = to_wide_null(Path::new(&pattern));

    unsafe {
        let mut fd: WIN32_FIND_DATAW = std::mem::zeroed();
        let h: HANDLE = FindFirstFileExW(
            wpat.as_ptr(),
            FindExInfoBasic,
            &mut fd as *mut _ as *mut _,
            FindExSearchNameMatch,
            std::ptr::null_mut(),
            FIND_FIRST_EX_LARGE_FETCH,
        );
        if h == INVALID_HANDLE_VALUE {
            return;
        }
        struct FindGuard(HANDLE);
        impl Drop for FindGuard {
            fn drop(&mut self) {
                unsafe {
                    FindClose(self.0);
                }
            }
        }
        let _find_guard = FindGuard(h);

        loop {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                break;
            }
            let len = fd
                .cFileName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(fd.cFileName.len());
            let name = String::from_utf16_lossy(&fd.cFileName[..len]);
            if name != "." && name != ".." {
                let attrs = fd.dwFileAttributes;
                let is_reparse = (attrs & FILE_ATTR_REPARSE_POINT) != 0;
                if !is_reparse {
                    let is_dir = (attrs & FILE_ATTR_DIRECTORY) != 0;
                    let hidden_sys = (attrs & (FILE_ATTR_HIDDEN | FILE_ATTR_SYSTEM)) != 0;
                    let full_path = format!("{base}\\{name}");
                    if filter.allows_entry(&full_path, &name, is_dir, hidden_sys) {
                        let size = if is_dir {
                            None
                        } else {
                            Some(((fd.nFileSizeHigh as u64) << 32) | (fd.nFileSizeLow as u64))
                        };
                        let mtime_sec = filetime_to_unix_sec(
                            fd.ftLastWriteTime.dwLowDateTime,
                            fd.ftLastWriteTime.dwHighDateTime,
                        );
                        out_entries.push(RawInputEntry {
                            full_path: full_path.clone(),
                            is_dir,
                            size,
                            mtime_sec,
                        });
                        if let Some(p) = progress {
                            p.fetch_add(1, Ordering::Relaxed);
                        }
                        if is_dir && filter.allows_dir_descent(&full_path, &name, hidden_sys) {
                            out_subdirs.push(PathBuf::from(full_path));
                        }
                    }
                }
            }
            if FindNextFileW(h, &mut fd) == 0 {
                break;
            }
        }
    }
}
