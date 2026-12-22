use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use hashbrown::{HashMap, HashSet};
use lighthing_core::filter::CompiledExclude;
use lighthing_core::format::to_wide_null;
use lighthing_core::overlay::normalize_win_path;
use rayon::prelude::*;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_HANDLE_EOF, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FileIdType, GetFinalPathNameByHandleW, OpenFileById, FILE_ATTRIBUTE_DIRECTORY,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_DESCRIPTOR, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    FSCTL_ENUM_USN_DATA, FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_UNPRIVILEGED_USN_JOURNAL,
    FSCTL_READ_USN_JOURNAL, MFT_ENUM_DATA_V0, READ_USN_JOURNAL_DATA_V0, READ_USN_JOURNAL_DATA_V1,
    USN_JOURNAL_DATA_V0, USN_REASON_FILE_CREATE, USN_REASON_FILE_DELETE,
    USN_REASON_RENAME_NEW_NAME, USN_REASON_RENAME_OLD_NAME, USN_RECORD_V2,
};

use crate::mft::open_volume_handle;

const FILE_TRAVERSE_ACCESS: u32 = 0x0000_0020;
const FILE_READ_ATTRIBUTES_ACCESS: u32 = 0x0000_0080;
const FILETIME_UNIX_DIFF_SEC: i64 = 11_644_473_600;
const CATCHUP_REASON_MASK: u32 = 0x0000_0001 // USN_REASON_DATA_OVERWRITE
    | 0x0000_0002 // USN_REASON_DATA_EXTEND
    | 0x0000_0004 // USN_REASON_DATA_TRUNCATION
    | USN_REASON_FILE_CREATE
    | USN_REASON_FILE_DELETE
    | USN_REASON_RENAME_OLD_NAME
    | USN_REASON_RENAME_NEW_NAME
    | 0x8000_0000; // USN_REASON_CLOSE
const MAX_UNPRIVILEGED_DIR_FRNS: usize = 25_000;
const USN_V2_FILENAME_OFFSET: usize = std::mem::offset_of!(USN_RECORD_V2, FileName);
const USN_READ_BUF_BYTES: usize = 512 * 1024;
const USN_FALLBACK_BUF_BYTES: usize = 64 * 1024;
const USN_UNPRIV_FALLBACK_BUF_BYTES: usize = 256 * 1024;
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
pub fn now_unix_sec() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[inline]
fn filetime_to_unix_sec(ft: i64) -> u64 {
    let secs = (ft / 10_000_000) - FILETIME_UNIX_DIFF_SEC;
    if secs > 0 { secs as u64 } else { 0 }
}

#[inline]
fn unix_sec_to_filetime(sec: u64) -> i64 {
    (sec as i64).saturating_add(FILETIME_UNIX_DIFF_SEC).saturating_mul(10_000_000)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsnJournalInfo {
    pub journal_id: u64,
    pub first_usn: i64,
    pub next_usn: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsnVolumeCursor {
    pub drive: char,
    pub journal_id: u64,
    pub next_usn: i64,
    pub saved_unix_sec: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsnCursorStore {
    pub base_sig: u64,
    pub cursors: HashMap<char, UsnVolumeCursor>,
    pub audited_unix_sec: HashMap<char, u64>,
}

impl UsnCursorStore {
    pub fn default_path_for(index_path: &Path) -> PathBuf {
        let mut s = index_path.as_os_str().to_os_string();
        s.push(".usn");
        PathBuf::from(s)
    }

    pub fn load(path: &Path) -> Option<Self> {
        let text = fs::read_to_string(path).ok()?;
        let mut store = Self::default();
        let mut saw_version = false;
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if !saw_version {
                if line == "v2" {
                    saw_version = true;
                    continue;
                }
                return None;
            }
            if line == "v2" {
                continue;
            }
            if let Some(rest) = line.strip_prefix("sig=") {
                store.base_sig = rest.trim().parse::<u64>().unwrap_or(0);
                continue;
            }
            if let Some(rest) = line.strip_prefix("audit2.") {
                if let Some((drv_part, ts_part)) = rest.split_once('=') {
                    if let Some(drive) = drv_part
                        .trim()
                        .chars()
                        .next()
                        .map(|c| c.to_ascii_uppercase())
                    {
                        if drive.is_ascii_alphabetic() {
                            if let Ok(ts) = ts_part.trim().parse::<u64>() {
                                if ts > 0 {
                                    store.audited_unix_sec.insert(drive, ts);
                                }
                            }
                        }
                    }
                }
                continue;
            }
            if line.starts_with("audit.") {
                // Ignore legacy audit.* lines written prior to the USN_RECORD_V2 offset fix
                // so affected installs automatically run one clean MFT DirDiff audit.
                continue;
            }
            let Some((drv_part, vals)) = line.split_once('=') else {
                continue;
            };
            let Some(drive) = drv_part.trim().chars().next().map(|c| c.to_ascii_uppercase()) else {
                continue;
            };
            if !drive.is_ascii_alphabetic() {
                continue;
            }
            let parts: Vec<&str> = vals.split(',').map(str::trim).collect();
            if parts.len() < 3 {
                continue;
            }
            let Ok(journal_id) = parts[0].parse::<u64>() else {
                continue;
            };
            let Ok(next_usn) = parts[1].parse::<i64>() else {
                continue;
            };
            let Ok(saved_unix_sec) = parts[2].parse::<u64>() else {
                continue;
            };
            store.cursors.insert(
                drive,
                UsnVolumeCursor {
                    drive,
                    journal_id,
                    next_usn,
                    saved_unix_sec,
                },
            );
        }
        Some(store)
    }

    pub fn save_atomic(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut keys: Vec<char> = self.cursors.keys().copied().collect();
        keys.sort_unstable();
        let mut out = format!("v2\nsig={}\n", self.base_sig);
        for d in keys {
            if let Some(c) = self.cursors.get(&d) {
                out.push_str(&format!(
                    "{}={},{},{}\n",
                    d.to_ascii_uppercase(),
                    c.journal_id,
                    c.next_usn,
                    c.saved_unix_sec
                ));
            }
        }
        let mut audit_keys: Vec<char> = self.audited_unix_sec.keys().copied().collect();
        audit_keys.sort_unstable();
        for d in audit_keys {
            if let Some(&ts) = self.audited_unix_sec.get(&d) {
                if ts > 0 {
                    out.push_str(&format!("audit2.{}={}\n", d.to_ascii_uppercase(), ts));
                }
            }
        }
        let mut tmp_os = path.as_os_str().to_os_string();
        tmp_os.push(".tmp");
        let tmp = PathBuf::from(tmp_os);
        fs::write(&tmp, out.as_bytes())?;
        let _ = fs::remove_file(path);
        fs::rename(&tmp, path)
    }

    pub fn mark_audited(&mut self, drive: char, unix_sec: u64) {
        let d = drive.to_ascii_uppercase();
        if d.is_ascii_alphabetic() && unix_sec > 0 {
            self.audited_unix_sec.insert(d, unix_sec);
        }
    }

    pub fn mark_all_cursors_audited(&mut self, unix_sec: u64) {
        if unix_sec == 0 {
            return;
        }
        let drives: Vec<char> = self.cursors.keys().copied().collect();
        for d in drives {
            self.audited_unix_sec.insert(d.to_ascii_uppercase(), unix_sec);
        }
    }

    pub fn capture_current_for_roots(roots: &[PathBuf], base_sig: u64) -> Self {
        let mut store = Self {
            base_sig,
            cursors: HashMap::new(),
            audited_unix_sec: HashMap::new(),
        };
        let now_sec = now_unix_sec();
        for root in roots {
            if let Some(drive) = extract_drive_root_letter(root) {
                if store.cursors.contains_key(&drive) {
                    continue;
                }
                if let Ok(info) = query_volume_usn_journal(drive) {
                    store.cursors.insert(
                        drive,
                        UsnVolumeCursor {
                            drive,
                            journal_id: info.journal_id,
                            next_usn: info.next_usn,
                            saved_unix_sec: now_sec,
                        },
                    );
                }
            }
        }
        store
    }
}

pub fn extract_drive_root_letter(root: &Path) -> Option<char> {
    let s = root.to_string_lossy();
    let trim = s.trim();
    let bytes = trim.as_bytes();
    if (bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || (bytes.len() == 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/'))
    {
        Some((bytes[0] as char).to_ascii_uppercase())
    } else {
        None
    }
}

fn open_volume_traverse_handle(drive: char) -> io::Result<HANDLE> {
    let path_str = format!(r"\\.\{}:", drive.to_ascii_uppercase());
    let wide = to_wide_null(&PathBuf::from(path_str));
    unsafe {
        let h = CreateFileW(
            wide.as_ptr(),
            FILE_TRAVERSE_ACCESS,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null_mut(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::from_raw_os_error(GetLastError() as i32));
        }
        Ok(h)
    }
}

/// Queries the active USN Change Journal metadata for `drive` without requiring admin privileges.
pub fn query_volume_usn_journal(drive: char) -> io::Result<UsnJournalInfo> {
    let handle = open_volume_traverse_handle(drive)?;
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
    let err = if ok == 0 {
        unsafe { GetLastError() as i32 }
    } else {
        0
    };
    unsafe {
        CloseHandle(handle);
    }
    if ok == 0 {
        return Err(io::Error::from_raw_os_error(err));
    }
    Ok(UsnJournalInfo {
        journal_id: journal.UsnJournalID,
        first_usn: journal.FirstUsn,
        next_usn: journal.NextUsn,
    })
}

pub enum UsnCatchupScan {
    Exact {
        changed_dirs: Vec<String>,
        new_cursor: UsnVolumeCursor,
        records_read: u64,
    },
    Wrapped {
        recent_changed_dirs: Vec<String>,
        new_cursor: UsnVolumeCursor,
        cutoff_unix_sec: u64,
        saved_low_usn: Option<i64>,
        records_read: u64,
    },
}

fn is_under_prefix_ci(path: &str, prefix_lower: &str) -> bool {
    let low = path.to_lowercase();
    low == prefix_lower
        || (low.len() > prefix_lower.len()
            && low.starts_with(prefix_lower)
            && low.as_bytes()[prefix_lower.len()] == b'\\')
}

/// Scans NTFS USN records since `saved` cursor (or `fallback_since_unix_sec` on first launch)
/// using `FSCTL_READ_UNPRIVILEGED_USN_JOURNAL` + `OpenFileById` — zero admin required.
pub fn scan_changed_dirs_unprivileged(
    drive: char,
    saved: Option<UsnVolumeCursor>,
    fallback_since_unix_sec: u64,
    ignore_dir: Option<&Path>,
    filter: &CompiledExclude,
    stop: Option<&AtomicBool>,
) -> io::Result<UsnCatchupScan> {
    let drive = drive.to_ascii_uppercase();
    let info = query_volume_usn_journal(drive)?;
    let now_sec = now_unix_sec();
    let new_cursor = UsnVolumeCursor {
        drive,
        journal_id: info.journal_id,
        next_usn: info.next_usn,
        saved_unix_sec: now_sec,
    };

    let saved_low_usn = saved
        .filter(|prev| prev.journal_id == info.journal_id && prev.next_usn > 0)
        .map(|prev| prev.next_usn);

    let (start_usn, use_time_filter, mut wrapped, cutoff_unix_sec) = match saved {
        Some(prev)
            if prev.journal_id == info.journal_id
                && prev.next_usn >= info.first_usn
                && prev.next_usn <= info.next_usn =>
        {
            (prev.next_usn, false, false, prev.saved_unix_sec.saturating_sub(300))
        }
        Some(prev) => (
            info.first_usn,
            true,
            true,
            prev.saved_unix_sec.saturating_sub(300),
        ),
        None => (
            info.first_usn,
            true,
            false,
            fallback_since_unix_sec.saturating_sub(300),
        ),
    };

    if start_usn >= info.next_usn && !wrapped {
        return Ok(UsnCatchupScan::Exact {
            changed_dirs: Vec::new(),
            new_cursor,
            records_read: 0,
        });
    }

    let handle = open_volume_traverse_handle(drive)?;
    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    let _vol_guard = HandleGuard(handle);

    let cutoff_ft = if cutoff_unix_sec > 0 {
        unix_sec_to_filetime(cutoff_unix_sec)
    } else {
        0
    };
    let mut cur_usn = start_usn;
    let mut buf = vec![0u64; USN_READ_BUF_BYTES / 8];
    let mut records_read = 0u64;
    let mut first_record_unix_sec: Option<u64> = None;
    let mut dir_frns: HashSet<i64> = HashSet::with_capacity(512);
    let rec_min = std::mem::size_of::<USN_RECORD_V2>();

    while cur_usn < info.next_usn {
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
        }
        let mut req = READ_USN_JOURNAL_DATA_V1 {
            StartUsn: cur_usn,
            ReasonMask: CATCHUP_REASON_MASK,
            ReturnOnlyOnClose: 0,
            Timeout: 0,
            BytesToWaitFor: 0,
            UsnJournalID: info.journal_id,
            MinMajorVersion: 2,
            MaxMajorVersion: 2,
        };
        let mut got: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_READ_UNPRIVILEGED_USN_JOURNAL,
                &mut req as *mut _ as *mut _,
                std::mem::size_of::<READ_USN_JOURNAL_DATA_V1>() as u32,
                buf.as_mut_ptr() as *mut _,
                (buf.len() * 8) as u32,
                &mut got,
                null_mut(),
            )
        };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if buf.len() * 8 > USN_UNPRIV_FALLBACK_BUF_BYTES && is_buf_size_error(err) {
                buf = vec![0u64; USN_UNPRIV_FALLBACK_BUF_BYTES / 8];
                continue;
            }
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        let got = got as usize;
        if got <= 8 {
            break;
        }
        let buf_bytes =
            unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, got) };
        let next = i64::from_le_bytes(buf_bytes[..8].try_into().unwrap());
        if next <= cur_usn {
            break;
        }
        cur_usn = next;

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
                records_read += 1;
                if first_record_unix_sec.is_none() {
                    first_record_unix_sec = Some(filetime_to_unix_sec(rec.TimeStamp));
                }
                if !use_time_filter || rec.TimeStamp >= cutoff_ft {
                    dir_frns.insert(rec.ParentFileReferenceNumber as i64);
                    if (rec.FileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0
                        && (rec.Reason & (USN_REASON_FILE_CREATE | USN_REASON_RENAME_NEW_NAME)) != 0
                    {
                        dir_frns.insert(rec.FileReferenceNumber as i64);
                    }
                    if dir_frns.len() > MAX_UNPRIVILEGED_DIR_FRNS {
                        wrapped = true;
                        break;
                    }
                }
            }
            offset += rec_len;
        }
        if wrapped {
            break;
        }
    }

    if saved.is_none() && first_record_unix_sec.is_none_or(|ts| ts > cutoff_unix_sec) {
        wrapped = true;
    }

    let ignore_lower = ignore_dir.map(|p| normalize_win_path(&p.to_string_lossy()).to_lowercase());
    let mut changed_dirs = resolve_dir_frns_to_paths(
        drive,
        &dir_frns,
        ignore_lower.as_deref(),
        filter,
        stop,
    );
    changed_dirs.sort();

    if wrapped {
        Ok(UsnCatchupScan::Wrapped {
            recent_changed_dirs: changed_dirs,
            new_cursor,
            cutoff_unix_sec,
            saved_low_usn,
            records_read,
        })
    } else {
        Ok(UsnCatchupScan::Exact {
            changed_dirs,
            new_cursor,
            records_read,
        })
    }
}

/// Admin kernel-filtered MFT USN scan (`FSCTL_ENUM_USN_DATA` with `LowUsn = low_usn`).
/// Returns `Ok(None)` if touched directory FRNs exceed `MAX_UNPRIVILEGED_DIR_FRNS`.
pub fn scan_changed_dirs_mft_since_usn(
    drive: char,
    low_usn: i64,
    high_usn: i64,
    ignore_dir: Option<&Path>,
    filter: &CompiledExclude,
    stop: Option<&AtomicBool>,
) -> io::Result<Option<Vec<String>>> {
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

    let mut med = MFT_ENUM_DATA_V0 {
        StartFileReferenceNumber: 0,
        LowUsn: low_usn,
        HighUsn: high_usn,
    };
    let mut buf = vec![0u64; USN_READ_BUF_BYTES / 8];
    let mut dir_frns: HashSet<i64> = HashSet::with_capacity(512);
    let rec_min = std::mem::size_of::<USN_RECORD_V2>();

    loop {
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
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
            if buf.len() * 8 > USN_FALLBACK_BUF_BYTES && is_buf_size_error(err) {
                buf = vec![0u64; USN_FALLBACK_BUF_BYTES / 8];
                continue;
            }
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        let got = (got as usize).min(buf.len() * 8);
        if got < 8 {
            break;
        }
        let buf_bytes =
            unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, got) };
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
                if frn48 >= 24 || frn48 == 5 {
                    dir_frns.insert(rec.ParentFileReferenceNumber as i64);
                    if (rec.FileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0 {
                        dir_frns.insert(rec.FileReferenceNumber as i64);
                    }
                    if dir_frns.len() > MAX_UNPRIVILEGED_DIR_FRNS {
                        return Ok(None);
                    }
                }
            }
            offset += rec_len;
        }
    }

    let ignore_lower =
        ignore_dir.map(|p| normalize_win_path(&p.to_string_lossy()).to_lowercase());
    let mut changed_dirs = resolve_dir_frns_to_paths(
        drive,
        &dir_frns,
        ignore_lower.as_deref(),
        filter,
        stop,
    );
    changed_dirs.sort();
    Ok(Some(changed_dirs))
}

fn resolve_dir_frns_to_paths(
    drive: char,
    frns: &HashSet<i64>,
    ignore_lower: Option<&str>,
    filter: &CompiledExclude,
    stop: Option<&AtomicBool>,
) -> Vec<String> {
    if frns.is_empty() {
        return Vec::new();
    }
    let root_str = format!("{drive}:\\");
    let root_wide = to_wide_null(&PathBuf::from(root_str));
    let root_handle = unsafe {
        CreateFileW(
            root_wide.as_ptr(),
            FILE_READ_ATTRIBUTES_ACCESS,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        )
    };
    if root_handle == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    struct RootGuard(HANDLE);
    impl Drop for RootGuard {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    let _rg = RootGuard(root_handle);

    #[derive(Clone, Copy)]
    struct SyncHandle(HANDLE);
    unsafe impl Send for SyncHandle {}
    unsafe impl Sync for SyncHandle {}

    let resolve_one = |root_h: HANDLE, file_id: i64, path_buf: &mut [u16]| -> Option<String> {
        let mut fid = FILE_ID_DESCRIPTOR {
            dwSize: std::mem::size_of::<FILE_ID_DESCRIPTOR>() as u32,
            Type: FileIdType,
            Anonymous: Default::default(),
        };
        fid.Anonymous.FileId = file_id;
        let fh = unsafe {
            OpenFileById(
                root_h,
                &fid,
                FILE_READ_ATTRIBUTES_ACCESS,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                null_mut(),
                FILE_FLAG_BACKUP_SEMANTICS,
            )
        };
        if fh == INVALID_HANDLE_VALUE {
            return None;
        }
        let len = unsafe {
            GetFinalPathNameByHandleW(fh, path_buf.as_mut_ptr(), path_buf.len() as u32, 0)
        } as usize;
        unsafe {
            CloseHandle(fh);
        }
        if len == 0 || len >= path_buf.len() {
            return None;
        }
        let raw = String::from_utf16_lossy(&path_buf[..len]);
        let clean = normalize_win_path(&raw);
        if clean.is_empty() {
            return None;
        }
        if let Some(ign) = ignore_lower {
            if is_under_prefix_ci(&clean, ign) {
                return None;
            }
        }
        if filter.is_under_excluded_folder(&clean) {
            return None;
        }
        Some(clean)
    };

    let mut seen: HashSet<String> = HashSet::with_capacity(frns.len());
    let mut out = Vec::with_capacity(frns.len());

    if frns.len() >= 32 {
        let root_sync = SyncHandle(root_handle);
        let frn_list: Vec<i64> = frns.iter().copied().collect();
        let chunks: Vec<Vec<String>> = frn_list
            .par_chunks(64)
            .map(|chunk| {
                let rh = root_sync;
                let mut path_buf = vec![0u16; 1024];
                let mut local = Vec::with_capacity(chunk.len());
                for &file_id in chunk {
                    if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
                        break;
                    }
                    if let Some(clean) = resolve_one(rh.0, file_id, &mut path_buf) {
                        local.push(clean);
                    }
                }
                local
            })
            .collect();
        for chunk in chunks {
            for clean in chunk {
                let key = clean.to_lowercase();
                if seen.insert(key) {
                    out.push(clean);
                }
            }
        }
    } else {
        let mut path_buf = vec![0u16; 1024];
        for &file_id in frns {
            if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
                break;
            }
            if let Some(clean) = resolve_one(root_handle, file_id, &mut path_buf) {
                let key = clean.to_lowercase();
                if seen.insert(key) {
                    out.push(clean);
                }
            }
        }
    }
    out
}

#[derive(Clone, Copy, Debug)]
pub struct UsnJournalState {
    pub journal_id: u64,
    pub next_usn: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsnAction {
    Create,
    Delete,
    RenameOld,
    RenameNew,
    Modify,
}

#[derive(Clone, Debug)]
pub struct UsnChangeEvent {
    pub frn: u64,
    pub parent_frn: u64,
    pub name: String,
    pub is_dir: bool,
    pub action: UsnAction,
    pub usn: i64,
}

/// Incremental NTFS USN change-journal reader (`FSCTL_READ_USN_JOURNAL`).
pub struct UsnJournalWatcher {
    handle: HANDLE,
    state: UsnJournalState,
}

unsafe impl Send for UsnJournalWatcher {}

impl UsnJournalWatcher {
    pub fn open(drive: char) -> io::Result<Self> {
        let handle = open_volume_handle(drive)?;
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
            let err = unsafe { GetLastError() as i32 };
            unsafe {
                CloseHandle(handle);
            }
            return Err(io::Error::from_raw_os_error(err));
        }
        Ok(Self {
            handle,
            state: UsnJournalState {
                journal_id: journal.UsnJournalID,
                next_usn: journal.NextUsn,
            },
        })
    }

    pub fn state(&self) -> UsnJournalState {
        self.state
    }

    pub fn poll_changes(&mut self) -> io::Result<Vec<UsnChangeEvent>> {
        let mut req = READ_USN_JOURNAL_DATA_V0 {
            StartUsn: self.state.next_usn,
            ReasonMask: 0xFFFF_FFFF,
            ReturnOnlyOnClose: 0,
            Timeout: 0,
            BytesToWaitFor: 0,
            UsnJournalID: self.state.journal_id,
        };
        let mut buf = vec![0u64; USN_READ_BUF_BYTES / 8];
        let mut got: u32;
        let ok = loop {
            got = 0;
            let r = unsafe {
                DeviceIoControl(
                    self.handle,
                    FSCTL_READ_USN_JOURNAL,
                    &mut req as *mut _ as *mut _,
                    std::mem::size_of::<READ_USN_JOURNAL_DATA_V0>() as u32,
                    buf.as_mut_ptr() as *mut _,
                    (buf.len() * 8) as u32,
                    &mut got,
                    null_mut(),
                )
            };
            if r == 0 && buf.len() * 8 > USN_FALLBACK_BUF_BYTES {
                let err = unsafe { GetLastError() };
                if is_buf_size_error(err) {
                    buf = vec![0u64; USN_FALLBACK_BUF_BYTES / 8];
                    continue;
                }
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            break r;
        };
        if ok == 0 {
            return Err(io::Error::from_raw_os_error(unsafe { GetLastError() as i32 }));
        }
        let buf_bytes =
            unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, buf.len() * 8) };
        let got = (got as usize).min(buf_bytes.len());
        if got < 8 {
            return Ok(Vec::new());
        }
        self.state.next_usn = i64::from_le_bytes(buf_bytes[..8].try_into().unwrap());

        let mut events = Vec::new();
        let rec_min = std::mem::size_of::<USN_RECORD_V2>();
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
                let name_off_rel = rec.FileNameOffset as usize;
                let name_bytes = (rec.FileNameLength as usize) & !1;
                if name_off_rel >= USN_V2_FILENAME_OFFSET
                    && name_off_rel
                        .checked_add(name_bytes)
                        .is_some_and(|e| e <= rec_len)
                {
                    let abs_start = offset + name_off_rel;
                    let utf16: Vec<u16> = buf_bytes[abs_start..abs_start + name_bytes]
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .collect();
                    let action = if (rec.Reason & USN_REASON_FILE_DELETE) != 0 {
                        UsnAction::Delete
                    } else if (rec.Reason & USN_REASON_RENAME_OLD_NAME) != 0 {
                        UsnAction::RenameOld
                    } else if (rec.Reason & USN_REASON_RENAME_NEW_NAME) != 0 {
                        UsnAction::RenameNew
                    } else if (rec.Reason & USN_REASON_FILE_CREATE) != 0 {
                        UsnAction::Create
                    } else {
                        UsnAction::Modify
                    };
                    events.push(UsnChangeEvent {
                        frn: rec.FileReferenceNumber & 0x0000_FFFF_FFFF_FFFF,
                        parent_frn: rec.ParentFileReferenceNumber & 0x0000_FFFF_FFFF_FFFF,
                        name: String::from_utf16_lossy(&utf16),
                        is_dir: (rec.FileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0,
                        action,
                        usn: rec.Usn,
                    });
                }
            }
            offset += rec_len;
        }
        Ok(events)
    }
}

impl Drop for UsnJournalWatcher {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usn_cursor_store_roundtrip_and_atomic_save() {
        let dir = std::env::temp_dir().join(format!(
            "lighthing_usn_cursor_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let idx = dir.join("index.lthg");
        let cur_path = UsnCursorStore::default_path_for(&idx);
        assert!(cur_path.to_string_lossy().ends_with("index.lthg.usn"));

        let mut store = UsnCursorStore {
            base_sig: 0xDEAD_BEEF_1234_5678,
            cursors: HashMap::new(),
            audited_unix_sec: HashMap::new(),
        };
        store.cursors.insert(
            'c',
            UsnVolumeCursor {
                drive: 'C',
                journal_id: 132997657568779751,
                next_usn: 146209233872,
                saved_unix_sec: 1_764_900_000,
            },
        );
        store.cursors.insert(
            'D',
            UsnVolumeCursor {
                drive: 'D',
                journal_id: 133361443756197912,
                next_usn: 64068494456,
                saved_unix_sec: 1_764_900_123,
            },
        );
        store.save_atomic(&cur_path).unwrap();
        let saved_txt = fs::read_to_string(&cur_path).unwrap();
        assert!(saved_txt.starts_with("v2\n"));
        let loaded = UsnCursorStore::load(&cur_path).unwrap();
        assert_eq!(loaded.base_sig, store.base_sig);
        assert_eq!(loaded.cursors.len(), 2);
        assert_eq!(loaded.cursors.get(&'C'), store.cursors.get(&'c'));
        assert_eq!(loaded.cursors.get(&'D'), store.cursors.get(&'D'));

        let v1_path = dir.join("legacy_v1.usn");
        fs::write(&v1_path, "v1\nsig=123\nC=1,2,3\n").unwrap();
        assert!(UsnCursorStore::load(&v1_path).is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn usn_cursor_store_audit_timestamps_roundtrip_and_backward_compat() {
        let dir = std::env::temp_dir().join(format!(
            "lighthing_usn_audit_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let legacy_v2 = dir.join("legacy_v2.usn");
        fs::write(
            &legacy_v2,
            "v2\nsig=999\nC=11,22,33\nD=44,55,66\naudit.D=1797959878\n",
        )
        .unwrap();
        let mut loaded = UsnCursorStore::load(&legacy_v2).unwrap();
        assert_eq!(loaded.base_sig, 999);
        assert_eq!(loaded.cursors.len(), 2);
        assert!(
            loaded.audited_unix_sec.is_empty(),
            "legacy audit.* lines must be ignored so post-fix MFT audit reruns"
        );

        loaded.mark_audited('d', 1_790_000_111);
        loaded.mark_all_cursors_audited(1_790_000_222);
        loaded.mark_audited('C', 1_790_000_333);
        let roundtrip_path = dir.join("audit_v2.usn");
        loaded.save_atomic(&roundtrip_path).unwrap();
        let txt = fs::read_to_string(&roundtrip_path).unwrap();
        assert!(txt.contains("audit2.C=1790000333\n"));
        assert!(txt.contains("audit2.D=1790000222\n"));

        let reloaded = UsnCursorStore::load(&roundtrip_path).unwrap();
        assert_eq!(reloaded.audited_unix_sec.get(&'C'), Some(&1_790_000_333));
        assert_eq!(reloaded.audited_unix_sec.get(&'D'), Some(&1_790_000_222));
        assert_eq!(reloaded.cursors, loaded.cursors);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unprivileged_usn_query_and_scan_on_system_drive() {
        let sys_drive = std::env::var("SystemDrive")
            .ok()
            .and_then(|s| s.chars().next())
            .filter(|c| c.is_ascii_alphabetic())
            .unwrap_or('C');
        let info = query_volume_usn_journal(sys_drive)
            .expect("unprivileged FSCTL_QUERY_USN_JOURNAL should succeed on NTFS system drive");
        assert_ne!(info.journal_id, 0);
        let saved = UsnVolumeCursor {
            drive: sys_drive,
            journal_id: info.journal_id,
            next_usn: info.next_usn,
            saved_unix_sec: now_unix_sec(),
        };
        let scan = scan_changed_dirs_unprivileged(
            sys_drive,
            Some(saved),
            0,
            None,
            &CompiledExclude::default(),
            None,
        )
        .expect("unprivileged incremental USN scan at head should succeed");
        assert!(matches!(scan, UsnCatchupScan::Exact { .. }));
    }
}
