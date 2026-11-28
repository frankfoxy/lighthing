use std::io;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, Ordering};

use hashbrown::HashMap;
use lighthing_core::filter::CompiledExclude;
use lighthing_core::format::to_wide_null;
use lighthing_core::RawInputEntry;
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

use crate::usn::UsnJournalState;
use crate::VolumeSource;

const FILETIME_UNIX_DIFF_SEC: i64 = 11_644_473_600;
const ROOT_FRN: u64 = 5;
const FILE_ATTR_HIDDEN_SYS: u32 = 0x0000_0002 | 0x0000_0004;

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
        let res = enumerate_handle(self.drive, handle, filter, progress);
        unsafe {
            CloseHandle(handle);
        }
        res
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
    let mut buf = vec![0u8; 64 * 1024];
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
                buf.len() as u32,
                &mut got,
                null_mut(),
            )
        };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_HANDLE_EOF {
                break;
            }
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        if got < 8 {
            break;
        }
        med.StartFileReferenceNumber = i64::from_le_bytes(buf[..8].try_into().unwrap()) as u64;

        let mut offset = 8usize;
        while offset + std::mem::size_of::<USN_RECORD_V2>() <= got as usize {
            let rec = unsafe { &*(buf[offset..].as_ptr() as *const USN_RECORD_V2) };
            if rec.RecordLength == 0 || offset + rec.RecordLength as usize > got as usize {
                break;
            }
            if rec.MajorVersion == 2 {
                let name_off = offset + rec.FileNameOffset as usize;
                let name_len = (rec.FileNameLength as usize) / 2;
                if name_off + name_len * 2 <= got as usize {
                    let utf16 = unsafe {
                        std::slice::from_raw_parts(buf[name_off..].as_ptr() as *const u16, name_len)
                    };
                    let name = String::from_utf16_lossy(utf16);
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
                }
            }
            offset += rec.RecordLength as usize;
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
        if let Some(p) = progress {
            p.fetch_add(1, Ordering::Relaxed);
        }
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
