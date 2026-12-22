use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::io;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::RwLock;

use hashbrown::{HashMap, HashSet};
use lighthing_core::filter::CompiledExclude;
use lighthing_core::format::to_wide_null;
use lighthing_core::{
    path_hash128_full, path_hash128_step, DeltaSnapshot, DriveDirBaseSummary, HybridEngine,
    RawInputEntry, PATH_HASH128_INIT,
};
use rayon::prelude::*;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_HANDLE_EOF, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    FSCTL_ENUM_USN_DATA, FSCTL_QUERY_USN_JOURNAL, MFT_ENUM_DATA_V0, USN_JOURNAL_DATA_V0,
    USN_RECORD_V2,
};

use crate::usn::{now_unix_sec, UsnJournalState};
use crate::walk::query_dir_mtime_ctime_win32;
use crate::VolumeSource;

const FILETIME_UNIX_DIFF_SEC: i64 = 11_644_473_600;
const ROOT_FRN: u64 = 5;
const FILE_ATTR_HIDDEN_SYS: u32 = 0x0000_0002 | 0x0000_0004;
const FILE_ATTR_REPARSE_POINT: u32 = 0x0000_0400;
const USN_V2_FILENAME_OFFSET: usize = std::mem::offset_of!(USN_RECORD_V2, FileName);
const MFT_ENUM_BUF_BYTES: usize = 1024 * 1024;
const MFT_ENUM_FALLBACK_BUF_BYTES: usize = 64 * 1024;
const ERR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERR_INVALID_PARAMETER: u32 = 87;
const ERR_NO_SYSTEM_RESOURCES: u32 = 1450;

#[inline]
fn is_buf_size_error(err: u32) -> bool {
    matches!(
        err,
        ERR_INVALID_PARAMETER | ERR_NOT_ENOUGH_MEMORY | ERR_NO_SYSTEM_RESOURCES
    )
}

#[inline]
fn parse_usn_v2_name_span(rec: &USN_RECORD_V2, rec_len: usize) -> Option<(usize, usize)> {
    let name_off_rel = rec.FileNameOffset as usize;
    let name_bytes = (rec.FileNameLength as usize) & !1;
    if name_off_rel >= USN_V2_FILENAME_OFFSET
        && name_off_rel
            .checked_add(name_bytes)
            .is_some_and(|e| e <= rec_len)
    {
        Some((name_off_rel, name_bytes))
    } else {
        None
    }
}

struct RawUsnItem {
    frn: u64,
    parent_frn: u64,
    name: String,
    is_dir: bool,
    hidden_or_sys: bool,
    mtime_sec: u32,
}

/// Direct NTFS MFT enumerator using `FSCTL_ENUM_USN_DATA` (requires Administrator
/// privileges on local NTFS volumes).
pub struct NtfsVolumeEnumerator {
    drive: char,
}

impl NtfsVolumeEnumerator {
    pub fn new(drive: char) -> Self {
        Self {
            drive: drive.to_ascii_uppercase(),
        }
    }

    pub fn drive(&self) -> char {
        self.drive
    }

    pub fn enumerate_with_filter(
        &self,
        filter: &CompiledExclude,
        progress: Option<&AtomicU64>,
    ) -> io::Result<(Vec<RawInputEntry>, UsnJournalState)> {
        let handle = open_volume_handle(self.drive)?;
        struct VolumeGuard(HANDLE);
        impl Drop for VolumeGuard {
            fn drop(&mut self) {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
        let guard = VolumeGuard(handle);
        enumerate_handle(self.drive, guard.0, filter, progress)
    }
}

pub(crate) fn open_volume_handle(drive: char) -> io::Result<HANDLE> {
    let path_str = format!(r"\\.\{}:", drive.to_ascii_uppercase());
    let wide = to_wide_null(&PathBuf::from(path_str));
    unsafe {
        let h = CreateFileW(
            wide.as_ptr(),
            0x8000_0000,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null_mut(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::from_raw_os_error(GetLastError() as i32));
        }
        Ok(h)
    }
}

impl VolumeSource for NtfsVolumeEnumerator {
    fn enumerate(&self) -> io::Result<Vec<RawInputEntry>> {
        let (entries, _) = self.enumerate_with_filter(&CompiledExclude::default(), None)?;
        Ok(entries)
    }
}

fn enumerate_handle(
    drive: char,
    handle: HANDLE,
    filter: &CompiledExclude,
    progress: Option<&AtomicU64>,
) -> io::Result<(Vec<RawInputEntry>, UsnJournalState)> {
    let mut journal: USN_JOURNAL_DATA_V0 = unsafe { std::mem::zeroed() };
    let mut bytes_returned: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_QUERY_USN_JOURNAL,
            null_mut(),
            0,
            &mut journal as *mut _ as *mut _,
            std::mem::size_of::<USN_JOURNAL_DATA_V0>() as u32,
            &mut bytes_returned,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::from_raw_os_error(unsafe { GetLastError() as i32 }));
    }

    let jstate = UsnJournalState {
        journal_id: journal.UsnJournalID,
        next_usn: journal.NextUsn,
    };

    let mut med = MFT_ENUM_DATA_V0 {
        StartFileReferenceNumber: 0,
        LowUsn: 0,
        HighUsn: journal.NextUsn,
    };
    let mut buf = vec![0u64; MFT_ENUM_BUF_BYTES / 8];
    let mut raw_items = Vec::with_capacity(65_536);

    loop {
        let mut got: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_ENUM_USN_DATA,
                &mut med as *mut _ as *mut _,
                std::mem::size_of::<MFT_ENUM_DATA_V0>() as u32,
                buf.as_mut_ptr() as *mut _,
                (buf.len() * 8) as u32,
                &mut got,
                null_mut(),
            )
        };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_HANDLE_EOF {
                break;
            }
            if buf.len() * 8 > MFT_ENUM_FALLBACK_BUF_BYTES && is_buf_size_error(err) {
                buf = vec![0u64; MFT_ENUM_FALLBACK_BUF_BYTES / 8];
                continue;
            }
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        let buf_bytes =
            unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, buf.len() * 8) };
        let got = (got as usize).min(buf_bytes.len());
        if got < 8 {
            break;
        }
        med.StartFileReferenceNumber = i64::from_le_bytes(buf_bytes[..8].try_into().unwrap()) as u64;

        let rec_min = std::mem::size_of::<USN_RECORD_V2>();
        let mut offset = 8usize;
        let mut batch_count = 0u64;
        while offset + rec_min <= got {
            let rec = unsafe {
                std::ptr::read_unaligned(buf_bytes[offset..].as_ptr() as *const USN_RECORD_V2)
            };
            let rec_len = rec.RecordLength as usize;
            if rec_len < rec_min || offset.checked_add(rec_len).is_none_or(|e| e > got) {
                break;
            }
            if rec.MajorVersion == 2 {
                if let Some((name_off_rel, name_bytes)) = parse_usn_v2_name_span(&rec, rec_len) {
                    let abs_start = offset + name_off_rel;
                    let utf16: Vec<u16> = buf_bytes[abs_start..abs_start + name_bytes]
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .collect();
                    let name = String::from_utf16_lossy(&utf16);
                    let is_dir = (rec.FileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
                    let hidden_or_sys = (rec.FileAttributes & FILE_ATTR_HIDDEN_SYS) != 0;
                    let secs = (rec.TimeStamp / 10_000_000) - FILETIME_UNIX_DIFF_SEC;
                    let mtime_sec = if secs > 0 { secs.min(u32::MAX as i64) as u32 } else { 0 };
                    raw_items.push(RawUsnItem {
                        frn: rec.FileReferenceNumber & 0x0000_FFFF_FFFF_FFFF,
                        parent_frn: rec.ParentFileReferenceNumber & 0x0000_FFFF_FFFF_FFFF,
                        name,
                        is_dir,
                        hidden_or_sys,
                        mtime_sec,
                    });
                    batch_count += 1;
                }
            }
            offset += rec_len;
        }
        if batch_count > 0 {
            if let Some(p) = progress {
                p.fetch_add(batch_count, Ordering::Relaxed);
            }
        }
    }

    // Reconstruct paths from FRN parent map
    let mut dir_map: HashMap<u64, (u64, String)> = HashMap::with_capacity(raw_items.len() / 6);
    for item in &raw_items {
        if item.is_dir {
            dir_map.insert(item.frn, (item.parent_frn, item.name.clone()));
        }
    }

    let root_prefix = format!("{drive}:");
    let mut entries = Vec::with_capacity(raw_items.len() + 1);
    entries.push(RawInputEntry {
        full_path: root_prefix.clone(),
        is_dir: true,
        size: None,
        mtime_sec: 0,
    });

    let mut path_cache: HashMap<u64, String> = HashMap::with_capacity(dir_map.len() + 1);
    path_cache.insert(ROOT_FRN, root_prefix);

    for item in raw_items {
        let Some(parent_path) = resolve_dir_path(item.parent_frn, &dir_map, &mut path_cache) else {
            continue;
        };
        let full_path = format!("{parent_path}\\{}", item.name);
        if !filter.allows_entry(&full_path, &item.name, item.is_dir, item.hidden_or_sys) {
            continue;
        }
        entries.push(RawInputEntry {
            full_path,
            is_dir: item.is_dir,
            size: None,
            mtime_sec: item.mtime_sec,
        });
    }
    Ok((entries, jstate))
}

fn resolve_dir_path(
    frn: u64,
    dir_map: &HashMap<u64, (u64, String)>,
    cache: &mut HashMap<u64, String>,
) -> Option<String> {
    if let Some(p) = cache.get(&frn) {
        return Some(p.clone());
    }
    let mut chain: Vec<&str> = Vec::with_capacity(16);
    let mut cur = frn;
    for _ in 0..256 {
        if let Some(base) = cache.get(&cur) {
            let mut full = base.clone();
            for &name in chain.iter().rev() {
                full.push('\\');
                full.push_str(name);
            }
            cache.insert(frn, full.clone());
            return Some(full);
        }
        let (parent, name) = dir_map.get(&cur)?;
        chain.push(name.as_str());
        if *parent == cur {
            return None;
        }
        cur = *parent;
    }
    None
}

pub(crate) struct MftDirDiff {
    pub dirty_dirs: Vec<String>,
    pub deleted_dirs: Vec<String>,
    pub journal_state: UsnJournalState,
}

#[derive(Clone, Copy)]
struct CompactMftDir {
    frn48: u64,
    parent_frn48: u64,
    name_off: u32,
    name_len: u16,
    hidden_sys: bool,
    max_usn: i64,
}

#[inline]
fn decode_utf16_bytes_into(bytes: &[u8], out: &mut String) {
    out.clear();
    let iter = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]));
    for r in std::char::decode_utf16(iter) {
        out.push(r.unwrap_or('\u{FFFD}'));
    }
}

#[inline]
fn is_ignored_dir_ci(path: &str, ignore_prefix_lower: Option<&str>) -> bool {
    let Some(pref) = ignore_prefix_lower else {
        return false;
    };
    let low = path.to_lowercase();
    low == pref
        || (low.len() > pref.len()
            && low.starts_with(pref)
            && low.as_bytes()[pref.len()] == b'\\')
}

fn reconstruct_mft_dir_path(
    idx: usize,
    dirs: &[CompactMftDir],
    dir_names: &[u8],
    frn_to_idx: &HashMap<u64, u32>,
    out: &mut String,
) -> bool {
    out.clear();
    let mut chain: Vec<usize> = Vec::with_capacity(32);
    let mut cur = idx;
    for _ in 0..256 {
        chain.push(cur);
        if cur == 0 || dirs[cur].frn48 == ROOT_FRN {
            for &ni in chain.iter().rev() {
                if !out.is_empty() {
                    out.push('\\');
                }
                let d = &dirs[ni];
                let s = d.name_off as usize;
                let e = s + d.name_len as usize;
                if e <= dir_names.len() {
                    out.push_str(std::str::from_utf8(&dir_names[s..e]).unwrap_or(""));
                }
            }
            return true;
        }
        let Some(&p_idx) = frn_to_idx.get(&dirs[cur].parent_frn48) else {
            return false;
        };
        let pi = p_idx as usize;
        if pi == cur {
            return false;
        }
        cur = pi;
    }
    false
}

/// Streams `FSCTL_ENUM_USN_DATA` (Admin) and diffs the volume directory tree against `base_summary + overlay_snap`
/// without allocating per-file Strings or relying on USN timestamps (which `FSCTL_ENUM_USN_DATA` leaves 0).
#[allow(clippy::too_many_arguments)]
pub(crate) fn diff_mft_dirs_against_base(
    drive: char,
    base_summary: DriveDirBaseSummary,
    overlay_snap: &DeltaSnapshot,
    cutoff_unix_sec: u64,
    equal_probe_limit: usize,
    ignore_prefix_lower: Option<&str>,
    engine: &RwLock<HybridEngine>,
    filter: &CompiledExclude,
    stop: &AtomicBool,
) -> io::Result<MftDirDiff> {
    let drive = drive.to_ascii_uppercase();
    let handle = open_volume_handle(drive)?;
    struct VolGuard(HANDLE);
    impl Drop for VolGuard {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    let _vg = VolGuard(handle);

    let mut journal: USN_JOURNAL_DATA_V0 = unsafe { std::mem::zeroed() };
    let mut bytes_returned: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_QUERY_USN_JOURNAL,
            null_mut(),
            0,
            &mut journal as *mut _ as *mut _,
            std::mem::size_of::<USN_JOURNAL_DATA_V0>() as u32,
            &mut bytes_returned,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::from_raw_os_error(unsafe { GetLastError() as i32 }));
    }

    let jstate = UsnJournalState {
        journal_id: journal.UsnJournalID,
        next_usn: journal.NextUsn,
    };

    let mut dirs: Vec<CompactMftDir> = Vec::with_capacity(65_536);
    let mut dir_names: Vec<u8> = Vec::with_capacity(1024 * 1024);
    let root_label = format!("{drive}:");
    dir_names.extend_from_slice(root_label.as_bytes());
    dirs.push(CompactMftDir {
        frn48: ROOT_FRN,
        parent_frn48: ROOT_FRN,
        name_off: 0,
        name_len: root_label.len() as u16,
        hidden_sys: false,
        max_usn: 0,
    });

    let mut file_counts: HashMap<u64, (u32, i64)> = HashMap::with_capacity(65_536);
    let mut med = MFT_ENUM_DATA_V0 {
        StartFileReferenceNumber: 0,
        LowUsn: 0,
        HighUsn: journal.NextUsn,
    };
    let mut buf = vec![0u64; MFT_ENUM_BUF_BYTES / 8];
    let mut name_buf = String::with_capacity(256);
    let rec_min = std::mem::size_of::<USN_RECORD_V2>();

    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
        }
        let mut got: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_ENUM_USN_DATA,
                &mut med as *mut _ as *mut _,
                std::mem::size_of::<MFT_ENUM_DATA_V0>() as u32,
                buf.as_mut_ptr() as *mut _,
                (buf.len() * 8) as u32,
                &mut got,
                null_mut(),
            )
        };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_HANDLE_EOF {
                break;
            }
            if buf.len() * 8 > MFT_ENUM_FALLBACK_BUF_BYTES && is_buf_size_error(err) {
                buf = vec![0u64; MFT_ENUM_FALLBACK_BUF_BYTES / 8];
                continue;
            }
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        let buf_bytes =
            unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, buf.len() * 8) };
        let got = (got as usize).min(buf_bytes.len());
        if got < 8 {
            break;
        }
        med.StartFileReferenceNumber =
            i64::from_le_bytes(buf_bytes[..8].try_into().unwrap()) as u64;

        let mut offset = 8usize;
        while offset + rec_min <= got {
            let rec = unsafe {
                std::ptr::read_unaligned(buf_bytes[offset..].as_ptr() as *const USN_RECORD_V2)
            };
            let rec_len = rec.RecordLength as usize;
            if rec_len < rec_min || offset.checked_add(rec_len).is_none_or(|e| e > got) {
                break;
            }
            if rec.MajorVersion == 2 {
                let frn48 = rec.FileReferenceNumber & 0x0000_FFFF_FFFF_FFFF;
                let parent_frn48 = rec.ParentFileReferenceNumber & 0x0000_FFFF_FFFF_FFFF;
                let is_meta = (frn48 < 24 && frn48 != ROOT_FRN) || parent_frn48 == 11;
                let is_reparse = (rec.FileAttributes & FILE_ATTR_REPARSE_POINT) != 0;
                if !is_meta && !is_reparse && frn48 != ROOT_FRN {
                    if let Some((name_off_rel, name_bytes)) = parse_usn_v2_name_span(&rec, rec_len) {
                        let abs_start = offset + name_off_rel;
                        decode_utf16_bytes_into(
                            &buf_bytes[abs_start..abs_start + name_bytes],
                            &mut name_buf,
                        );
                        let is_dir = (rec.FileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
                        let hidden_sys = (rec.FileAttributes & FILE_ATTR_HIDDEN_SYS) != 0;
                        if is_dir {
                            if !name_buf.is_empty() && name_buf.len() <= u16::MAX as usize {
                                if let Ok(off_u32) = u32::try_from(dir_names.len()) {
                                    dir_names.extend_from_slice(name_buf.as_bytes());
                                    dirs.push(CompactMftDir {
                                        frn48,
                                        parent_frn48,
                                        name_off: off_u32,
                                        name_len: name_buf.len() as u16,
                                        hidden_sys,
                                        max_usn: rec.Usn,
                                    });
                                }
                            }
                        } else if filter.allows_file_name_only(&name_buf, hidden_sys) {
                            let ent = file_counts.entry(parent_frn48).or_insert((0, 0));
                            ent.0 = ent.0.saturating_add(1);
                            if rec.Usn > ent.1 {
                                ent.1 = rec.Usn;
                            }
                        }
                    }
                }
            }
            offset += rec_len;
        }
    }

    let mut frn_to_idx: HashMap<u64, u32> = HashMap::with_capacity(dirs.len());
    for (i, d) in dirs.iter().enumerate() {
        frn_to_idx.insert(d.frn48, i as u32);
    }

    let valid_upper = (now_unix_sec().min(u32::MAX as u64) as u32).saturating_add(300);
    let mut base_dirs: HashMap<(u64, u64), (u32, u32, u32, bool)> =
        HashMap::with_capacity(base_summary.dirs.len() + 256);
    for (h, (did, cnt, mt)) in base_summary.dirs {
        base_dirs.insert(h, (did, cnt, mt, false));
    }
    for i in 0..overlay_snap.added_len() {
        let Some(de) = overlay_snap.added_get(i) else {
            continue;
        };
        if de.deleted {
            continue;
        }
        let fp = de.full_path();
        let fb = fp.as_bytes();
        if fb.len() < 2
            || !fb[0].to_ascii_uppercase().eq(&(drive as u8))
            || fb[1] != b':'
        {
            continue;
        }
        let parent = de.parent_path();
        if !parent.is_empty() {
            let ph = path_hash128_full(parent);
            let mt = if de.mtime_sec <= valid_upper {
                de.mtime_sec
            } else {
                0
            };
            let entry = base_dirs.entry(ph).or_insert((u32::MAX, 0, 0, false));
            entry.1 = entry.1.saturating_add(1);
            if mt > entry.2 {
                entry.2 = mt;
            }
        }
        if de.is_dir {
            let dh = path_hash128_full(fp);
            base_dirs.entry(dh).or_insert((u32::MAX, 0, 0, false));
        }
    }

    let m = dirs.len();
    let mut states = vec![0u8; m]; // 0=unvisited, 1=valid, 2=excluded/orphan, 3=visiting
    let mut dir_hashes = vec![(0u64, 0u64); m];
    let mut subdir_counts = vec![0u32; m];
    states[0] = 1;
    dir_hashes[0] = path_hash128_step(PATH_HASH128_INIT, &root_label);

    let mut path_buf = String::with_capacity(260);
    let mut chain: Vec<usize> = Vec::with_capacity(64);

    for idx in 1..m {
        if (idx & 4095) == 0 && stop.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
        }
        if states[idx] == 1 || states[idx] == 2 {
            continue;
        }
        chain.clear();
        let mut cur = idx;
        let resolved_parent = loop {
            match states[cur] {
                1 => break Some(cur),
                2 | 3 => break None,
                _ => {}
            }
            states[cur] = 3;
            chain.push(cur);
            let Some(&pi_u32) = frn_to_idx.get(&dirs[cur].parent_frn48) else {
                break None;
            };
            let pi = pi_u32 as usize;
            if pi == cur {
                break None;
            }
            cur = pi;
        };

        let Some(mut parent_idx) = resolved_parent else {
            for &ni in &chain {
                states[ni] = 2;
            }
            continue;
        };

        if !reconstruct_mft_dir_path(parent_idx, &dirs, &dir_names, &frn_to_idx, &mut path_buf) {
            for &ni in &chain {
                states[ni] = 2;
            }
            continue;
        }
        let mut parent_hash = dir_hashes[parent_idx];
        let mut aborted = false;

        for &ni in chain.iter().rev() {
            if aborted {
                states[ni] = 2;
                continue;
            }
            let d = &dirs[ni];
            let s = d.name_off as usize;
            let e = s + d.name_len as usize;
            let name = std::str::from_utf8(&dir_names[s..e]).unwrap_or("");
            if name.is_empty() {
                states[ni] = 2;
                aborted = true;
                continue;
            }
            path_buf.push('\\');
            path_buf.push_str(name);
            if !filter.allows_dir_descent(&path_buf, name, d.hidden_sys)
                || is_ignored_dir_ci(&path_buf, ignore_prefix_lower)
            {
                states[ni] = 2;
                aborted = true;
                continue;
            }
            let h = path_hash128_step(parent_hash, name);
            dir_hashes[ni] = h;
            states[ni] = 1;
            subdir_counts[parent_idx] = subdir_counts[parent_idx].saturating_add(1);
            parent_idx = ni;
            parent_hash = h;
        }
    }

    let mut dirty_dirs: Vec<String> = Vec::new();
    let mut dirty_seen: HashSet<usize> = HashSet::new();
    let mut shrink_candidates: Vec<(usize, u32, String)> = Vec::new();
    let mut equal_heap: BinaryHeap<(Reverse<i64>, usize)> =
        BinaryHeap::with_capacity(equal_probe_limit);

    for idx in 0..m {
        if (idx & 4095) == 0 && stop.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
        }
        if states[idx] != 1 {
            continue;
        }
        let (f_cnt, f_max_usn) = file_counts
            .get(&dirs[idx].frn48)
            .copied()
            .unwrap_or((0, 0));
        let mft_count = subdir_counts[idx].saturating_add(f_cnt);
        let dir_max_usn = dirs[idx].max_usn.max(f_max_usn);

        if let Some(base_ent) = base_dirs.get_mut(&dir_hashes[idx]) {
            base_ent.3 = true;
            let base_cnt = base_ent.1;
            let base_mt = base_ent.2;
            if mft_count > base_cnt {
                if dirty_seen.insert(idx)
                    && reconstruct_mft_dir_path(idx, &dirs, &dir_names, &frn_to_idx, &mut path_buf)
                {
                    dirty_dirs.push(path_buf.clone());
                }
            } else if mft_count < base_cnt {
                if reconstruct_mft_dir_path(idx, &dirs, &dir_names, &frn_to_idx, &mut path_buf) {
                    shrink_candidates.push((idx, base_mt, path_buf.clone()));
                }
            } else if equal_probe_limit > 0 && dir_max_usn > 0 {
                if equal_heap.len() < equal_probe_limit {
                    equal_heap.push((Reverse(dir_max_usn), idx));
                } else if let Some(&min_top) = equal_heap.peek() {
                    if dir_max_usn > (min_top.0).0 {
                        equal_heap.pop();
                        equal_heap.push((Reverse(dir_max_usn), idx));
                    }
                }
            }
        } else {
            // Walk up to the nearest ancestor present in `base_dirs` (or root 0) so `reconcile_changed_dirs`
            // picks up the new subtree once from its root.
            let mut anc = idx;
            for _ in 0..256 {
                if anc == 0 {
                    break;
                }
                let Some(&pi_u32) = frn_to_idx.get(&dirs[anc].parent_frn48) else {
                    anc = 0;
                    break;
                };
                let pi = pi_u32 as usize;
                if let Some(ent) = base_dirs.get_mut(&dir_hashes[pi]) {
                    ent.3 = true;
                    anc = pi;
                    break;
                }
                if pi == anc {
                    anc = 0;
                    break;
                }
                anc = pi;
            }
            if dirty_seen.insert(anc)
                && reconstruct_mft_dir_path(anc, &dirs, &dir_names, &frn_to_idx, &mut path_buf)
            {
                dirty_dirs.push(path_buf.clone());
            }
        }
    }

    let check_candidate_dirty = |base_mt: u32, path: &str| -> bool {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let Some((disk_mt, disk_ct)) = query_dir_mtime_ctime_win32(path) else {
            return false;
        };
        base_mt == 0
            || disk_mt > base_mt.saturating_add(1)
            || disk_ct > base_mt.saturating_add(1)
            || (cutoff_unix_sec > 0
                && ((disk_mt as u64) >= cutoff_unix_sec
                    || (disk_ct as u64) >= cutoff_unix_sec))
    };

    if !shrink_candidates.is_empty() {
        let filtered: Vec<(usize, u32, String)> = shrink_candidates
            .into_iter()
            .filter(|(idx, _, _)| !dirty_seen.contains(idx))
            .collect();
        let hits: Vec<(usize, String)> = if filtered.len() >= 32 {
            filtered
                .into_par_iter()
                .filter_map(|(idx, base_mt, path)| {
                    check_candidate_dirty(base_mt, &path).then_some((idx, path))
                })
                .collect()
        } else {
            filtered
                .into_iter()
                .filter_map(|(idx, base_mt, path)| {
                    check_candidate_dirty(base_mt, &path).then_some((idx, path))
                })
                .collect()
        };
        if stop.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
        }
        for (idx, path) in hits {
            if dirty_seen.insert(idx) {
                dirty_dirs.push(path);
            }
        }
    }

    if equal_probe_limit > 0 {
        let mut equal_candidates: Vec<(usize, u32, String)> = Vec::with_capacity(equal_heap.len());
        for (_, eq_idx) in equal_heap.into_iter() {
            if dirty_seen.contains(&eq_idx) {
                continue;
            }
            let Some(&(_, _, base_mt, _)) = base_dirs.get(&dir_hashes[eq_idx]) else {
                continue;
            };
            if reconstruct_mft_dir_path(eq_idx, &dirs, &dir_names, &frn_to_idx, &mut path_buf) {
                equal_candidates.push((eq_idx, base_mt, path_buf.clone()));
            }
        }
        let hits: Vec<(usize, String)> = if equal_candidates.len() >= 32 {
            equal_candidates
                .into_par_iter()
                .filter_map(|(idx, base_mt, path)| {
                    check_candidate_dirty(base_mt, &path).then_some((idx, path))
                })
                .collect()
        } else {
            equal_candidates
                .into_iter()
                .filter_map(|(idx, base_mt, path)| {
                    check_candidate_dirty(base_mt, &path).then_some((idx, path))
                })
                .collect()
        };
        if stop.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
        }
        for (idx, path) in hits {
            if dirty_seen.insert(idx) {
                dirty_dirs.push(path);
            }
        }
    }

    // Free large MFT tables before reconstructing deleted dir paths
    drop(dirs);
    drop(dir_names);
    drop(frn_to_idx);
    drop(file_counts);
    drop(states);
    drop(dir_hashes);
    drop(subdir_counts);

    let unseen_dids: HashSet<u32> = base_dirs
        .into_values()
        .filter_map(|(did, _, _, seen)| {
            if !seen && did != u32::MAX {
                Some(did)
            } else {
                None
            }
        })
        .collect();

    let mut deleted_dirs = Vec::new();
    if !unseen_dids.is_empty() && !stop.load(Ordering::Relaxed) {
        let candidate_paths = {
            let eng = engine.read().unwrap();
            if eng.snapshot_signature() == base_summary.base_sig {
                let mut top_dids: Vec<u32> = Vec::new();
                for &did in &unseen_dids {
                    if let Some(pid) = eng.dir_parent_id(did) {
                        if unseen_dids.contains(&pid) {
                            continue;
                        }
                    }
                    top_dids.push(did);
                }
                eng.reconstruct_dir_paths_by_ids(&top_dids)
            } else {
                Vec::new()
            }
        };
        if candidate_paths.len() >= 32 {
            deleted_dirs = candidate_paths
                .into_par_iter()
                .filter(|p| {
                    if stop.load(Ordering::Relaxed) {
                        return false;
                    }
                    let check = if p.len() == 2 && p.as_bytes()[1] == b':' {
                        format!("{p}\\")
                    } else {
                        p.clone()
                    };
                    !Path::new(&check).exists()
                })
                .collect();
        } else {
            for p in candidate_paths {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let check = if p.len() == 2 && p.as_bytes()[1] == b':' {
                    format!("{p}\\")
                } else {
                    p.clone()
                };
                if !Path::new(&check).exists() {
                    deleted_dirs.push(p);
                }
            }
        }
    }

    Ok(MftDirDiff {
        dirty_dirs,
        deleted_dirs,
        journal_state: jstate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usn_record_v2_filename_offset_handles_60_byte_header_and_rejects_bad_spans() {
        assert_eq!(USN_V2_FILENAME_OFFSET, 60);
        assert_eq!(std::mem::size_of::<USN_RECORD_V2>(), 64);

        let make_rec = |rec_len: u32, name_off: u16, name_utf16: &[u16]| -> Vec<u8> {
            let mut buf = vec![0u8; rec_len as usize];
            buf[0..4].copy_from_slice(&rec_len.to_le_bytes());
            buf[4..6].copy_from_slice(&2u16.to_le_bytes()); // MajorVersion = 2
            let name_bytes = (name_utf16.len() * 2) as u16;
            buf[56..58].copy_from_slice(&name_bytes.to_le_bytes());
            buf[58..60].copy_from_slice(&name_off.to_le_bytes());
            for (i, &ch) in name_utf16.iter().enumerate() {
                let pos = name_off as usize + i * 2;
                if pos + 2 <= buf.len() {
                    buf[pos..pos + 2].copy_from_slice(&ch.to_le_bytes());
                }
            }
            buf
        };

        let mut decoded = String::new();

        // Standard 72-byte record with "a.txt" (10 bytes UTF-16LE) at offset 60
        let name1: Vec<u16> = "a.txt".encode_utf16().collect();
        let b1 = make_rec(72, 60, &name1);
        let r1 = unsafe { std::ptr::read_unaligned(b1.as_ptr() as *const USN_RECORD_V2) };
        let (off1, len1) = parse_usn_v2_name_span(&r1, r1.RecordLength as usize)
            .expect("offset 60 must be accepted");
        decode_utf16_bytes_into(&b1[off1..off1 + len1], &mut decoded);
        assert_eq!(decoded, "a.txt");

        // Minimum 64-byte record with 1-char name "x" (2 bytes UTF-16LE) at offset 60
        let name2: Vec<u16> = "x".encode_utf16().collect();
        let b2 = make_rec(64, 60, &name2);
        let r2 = unsafe { std::ptr::read_unaligned(b2.as_ptr() as *const USN_RECORD_V2) };
        let (off2, len2) = parse_usn_v2_name_span(&r2, r2.RecordLength as usize)
            .expect("64-byte record with offset 60 must be accepted");
        decode_utf16_bytes_into(&b2[off2..off2 + len2], &mut decoded);
        assert_eq!(decoded, "x");

        // Offset 58 points inside the header -> rejected
        let b_bad_off = make_rec(72, 58, &name1);
        let r_bad_off =
            unsafe { std::ptr::read_unaligned(b_bad_off.as_ptr() as *const USN_RECORD_V2) };
        assert!(parse_usn_v2_name_span(&r_bad_off, r_bad_off.RecordLength as usize).is_none());

        // Out-of-bounds FileNameLength -> rejected
        let mut r_oob = r1;
        r_oob.FileNameLength = 20;
        assert!(parse_usn_v2_name_span(&r_oob, r_oob.RecordLength as usize).is_none());
    }
}
