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
    GetFileAttributesExW, GetFileExInfoStandard, FIND_FIRST_EX_LARGE_FETCH,
    WIN32_FILE_ATTRIBUTE_DATA, WIN32_FIND_DATAW,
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
        let per_root: Vec<Vec<RawInputEntry>> = roots
            .par_iter()
            .map(|root| {
                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    return Vec::new();
                }
                let clean_root = clean_path(root);
                let Ok(meta) = fs::metadata(&clean_root) else {
                    return Vec::new();
                };
                let full_str = clean_root.to_string_lossy().into_owned();
                let name = full_str.rsplit('\\').next().unwrap_or(&full_str);
                if !filter.allows_entry(&full_str, name, meta.is_dir(), false) {
                    return Vec::new();
                }
                let mut out = Vec::with_capacity(4096);
                out.push(RawInputEntry {
                    full_path: full_str,
                    is_dir: meta.is_dir(),
                    size: if meta.is_dir() { None } else { Some(meta.len()) },
                    mtime_sec: meta_mtime_sec(&meta),
                });
                if let Some(p) = progress {
                    p.fetch_add(1, Ordering::Relaxed);
                }
                if meta.is_dir() {
                    let mut sub = walk_dir_parallel(&clean_root, 0, filter, progress, cancel);
                    out.append(&mut sub);
                }
                out
            })
            .collect();

        let total: usize = per_root.iter().map(Vec::len).sum();
        let mut all_entries = Vec::with_capacity(total);
        for mut chunk in per_root {
            all_entries.append(&mut chunk);
        }
        Ok(all_entries)
    }
}

fn walk_subtree_stack(
    root: &Path,
    filter: &CompiledExclude,
    progress: Option<&AtomicU64>,
    cancel: Option<&AtomicBool>,
) -> Vec<RawInputEntry> {
    let mut out = Vec::with_capacity(1024);
    let mut stack = vec![root.to_path_buf()];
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
}

fn walk_dir_parallel(
    dir: &Path,
    depth: usize,
    filter: &CompiledExclude,
    progress: Option<&AtomicU64>,
    cancel: Option<&AtomicBool>,
) -> Vec<RawInputEntry> {
    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(256);
    let mut subdirs = Vec::with_capacity(32);
    scan_single_dir(dir, filter, progress, cancel, &mut out, &mut subdirs);
    if subdirs.is_empty() || cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        return out;
    }

    if (depth < 4 && subdirs.len() > 1) || (depth < 3 && !subdirs.is_empty()) {
        let children: Vec<Vec<RawInputEntry>> = subdirs
            .par_iter()
            .map(|sub| {
                if depth + 1 >= 4 {
                    walk_subtree_stack(sub, filter, progress, cancel)
                } else {
                    walk_dir_parallel(sub, depth + 1, filter, progress, cancel)
                }
            })
            .collect();
        for mut chunk in children {
            out.append(&mut chunk);
        }
    } else {
        for sub in subdirs {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                break;
            }
            let mut chunk = walk_subtree_stack(&sub, filter, progress, cancel);
            out.append(&mut chunk);
        }
    }
    out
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

pub(crate) struct Win32DirItem {
    pub name: String,
    pub is_dir: bool,
    pub is_reparse: bool,
    pub hidden_sys: bool,
    pub size: Option<u64>,
    pub mtime_sec: u32,
    pub ctime_sec: u32,
}

#[inline]
fn with_long_path_prefix(clean_path: &str) -> String {
    if clean_path.len() >= 240 && !clean_path.starts_with(r"\\?\") {
        format!(r"\\?\{clean_path}")
    } else {
        clean_path.to_string()
    }
}

pub(crate) fn query_dir_mtime_ctime_win32(clean_dir: &str) -> Option<(u32, u32)> {
    let base = if clean_dir.len() == 2
        && clean_dir.as_bytes()[0].is_ascii_alphabetic()
        && clean_dir.as_bytes()[1] == b':'
    {
        format!("{clean_dir}\\")
    } else {
        clean_dir.to_string()
    };
    let query_path = with_long_path_prefix(&base);
    let wide = to_wide_null(Path::new(&query_path));
    let mut fad: WIN32_FILE_ATTRIBUTE_DATA = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        GetFileAttributesExW(
            wide.as_ptr(),
            GetFileExInfoStandard,
            &mut fad as *mut _ as *mut _,
        )
    };
    if ok == 0 {
        return None;
    }
    let mtime = filetime_to_unix_sec(
        fad.ftLastWriteTime.dwLowDateTime,
        fad.ftLastWriteTime.dwHighDateTime,
    );
    let ctime = filetime_to_unix_sec(
        fad.ftCreationTime.dwLowDateTime,
        fad.ftCreationTime.dwHighDateTime,
    );
    Some((mtime, ctime))
}

pub(crate) fn list_dir_win32(clean_dir: &str) -> io::Result<Vec<Win32DirItem>> {
    let base = clean_dir.trim_end_matches('\\');
    let pattern_raw = format!("{base}\\*");
    let pattern = with_long_path_prefix(&pattern_raw);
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
            return Err(io::Error::last_os_error());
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

        let mut items = Vec::with_capacity(32);
        loop {
            let len = fd
                .cFileName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(fd.cFileName.len());
            let name = String::from_utf16_lossy(&fd.cFileName[..len]);
            if !name.is_empty() && name != "." && name != ".." {
                let attrs = fd.dwFileAttributes;
                let is_dir = (attrs & FILE_ATTR_DIRECTORY) != 0;
                let is_reparse = (attrs & FILE_ATTR_REPARSE_POINT) != 0;
                let hidden_sys = (attrs & (FILE_ATTR_HIDDEN | FILE_ATTR_SYSTEM)) != 0;
                let size = if is_dir {
                    None
                } else {
                    Some(((fd.nFileSizeHigh as u64) << 32) | (fd.nFileSizeLow as u64))
                };
                let mtime_sec = filetime_to_unix_sec(
                    fd.ftLastWriteTime.dwLowDateTime,
                    fd.ftLastWriteTime.dwHighDateTime,
                );
                let ctime_sec = filetime_to_unix_sec(
                    fd.ftCreationTime.dwLowDateTime,
                    fd.ftCreationTime.dwHighDateTime,
                );
                items.push(Win32DirItem {
                    name,
                    is_dir,
                    is_reparse,
                    hidden_sys,
                    size,
                    mtime_sec,
                    ctime_sec,
                });
            }
            if FindNextFileW(h, &mut fd) == 0 {
                break;
            }
        }
        Ok(items)
    }
}

pub(crate) fn walk_subtree_single_thread(
    root: &Path,
    filter: &CompiledExclude,
    stop: Option<&AtomicBool>,
) -> Vec<RawInputEntry> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut subdirs = Vec::with_capacity(32);
    while let Some(dir) = stack.pop() {
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            break;
        }
        subdirs.clear();
        scan_single_dir(&dir, filter, None, stop, &mut out, &mut subdirs);
        stack.append(&mut subdirs);
    }
    out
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
    let pattern_raw = format!("{base}\\*");
    let pattern = with_long_path_prefix(&pattern_raw);
    let wpat = to_wide_null(Path::new(&pattern));
    let mut local_added = 0u64;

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
                        local_added += 1;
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
    if local_added > 0 {
        if let Some(p) = progress {
            p.fetch_add(local_added, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lighthing_core::ExcludeConfig;

    #[test]
    fn walkdir_parallel_work_stealing_counts_and_filters() {
        let root = std::env::temp_dir().join("lighthing_walk_parallel_test");
        let _ = fs::remove_dir_all(&root);
        let deep = root.join("a").join("b").join("c").join("d").join("e");
        let sib1 = root.join("s1");
        let sib2 = root.join("s2");
        let git_obj = root.join(".git").join("objects");
        fs::create_dir_all(&deep).unwrap();
        fs::create_dir_all(&sib1).unwrap();
        fs::create_dir_all(&sib2).unwrap();
        fs::create_dir_all(&git_obj).unwrap();

        fs::write(deep.join("leaf.txt"), b"hello").unwrap();
        fs::write(sib1.join("f1.rs"), b"fn a(){}").unwrap();
        fs::write(sib2.join("f2.rs"), b"fn b(){}").unwrap();
        fs::write(git_obj.join("pack.idx"), b"123").unwrap();
        fs::write(root.join("skip.tmp"), b"x").unwrap();

        let cfg = ExcludeConfig {
            exclude_files: String::from("*.tmp"),
            ..Default::default()
        };
        let filter = CompiledExclude::from_config(&cfg);
        let progress = AtomicU64::new(0);

        let entries = WalkdirSource::enumerate_roots_with_filter(
            std::slice::from_ref(&root),
            &filter,
            Some(&progress),
            None,
        )
        .unwrap();

        assert_eq!(progress.load(Ordering::Relaxed) as usize, entries.len());
        assert!(entries.iter().any(|e| e.full_path.ends_with(r"a\b\c\d\e\leaf.txt")));
        assert!(entries.iter().any(|e| e.full_path.ends_with(r"s1\f1.rs")));
        assert!(entries.iter().any(|e| e.full_path.ends_with(r"s2\f2.rs")));
        assert!(!entries.iter().any(|e| e.full_path.ends_with("skip.tmp")));
        assert!(!entries.iter().any(|e| e.full_path.contains(r"\.git\objects")));

        let _ = fs::remove_dir_all(&root);
    }
}
