use std::io;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_USN_JOURNAL, READ_USN_JOURNAL_DATA_V0,
    USN_JOURNAL_DATA_V0, USN_REASON_FILE_CREATE, USN_REASON_FILE_DELETE,
    USN_REASON_RENAME_NEW_NAME, USN_REASON_RENAME_OLD_NAME, USN_RECORD_V2,
};

use crate::mft::open_volume_handle;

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
        let mut buf = vec![0u64; (64 * 1024) / 8];
        let mut got: u32 = 0;
        let ok = unsafe {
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
                if name_off_rel >= rec_min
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
