use std::path::PathBuf;

use lighthing_core::format::to_wide_null;
use windows_sys::Win32::Storage::FileSystem::{
    GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};

use crate::mft::open_volume_handle;
use windows_sys::Win32::Foundation::CloseHandle;

const DRIVE_FIXED_TYPE: u32 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeInfo {
    pub drive: char,
    pub root_path: PathBuf,
    pub fs_name: String,
    pub label: String,
    pub is_fixed: bool,
    pub is_ntfs: bool,
}

pub fn list_local_volumes() -> Vec<VolumeInfo> {
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for bit in 0..26u32 {
        if (mask & (1 << bit)) == 0 {
            continue;
        }
        let drive = (b'A' + bit as u8) as char;
        let root_str = format!("{drive}:\\");
        let wroot = to_wide_null(&PathBuf::from(&root_str));
        let dtype = unsafe { GetDriveTypeW(wroot.as_ptr()) };
        let is_fixed = dtype == DRIVE_FIXED_TYPE;

        let mut label_buf = [0u16; 128];
        let mut fs_buf = [0u16; 64];
        let mut serial = 0u32;
        let mut max_comp = 0u32;
        let mut flags = 0u32;
        let ok = unsafe {
            GetVolumeInformationW(
                wroot.as_ptr(),
                label_buf.as_mut_ptr(),
                label_buf.len() as u32,
                &mut serial,
                &mut max_comp,
                &mut flags,
                fs_buf.as_mut_ptr(),
                fs_buf.len() as u32,
            )
        };
        if ok == 0 {
            continue;
        }
        let fs_len = fs_buf.iter().position(|&c| c == 0).unwrap_or(fs_buf.len());
        let lbl_len = label_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(label_buf.len());
        let fs_name = String::from_utf16_lossy(&fs_buf[..fs_len]);
        let label = String::from_utf16_lossy(&label_buf[..lbl_len]);
        let is_ntfs = fs_name.eq_ignore_ascii_case("NTFS");

        out.push(VolumeInfo {
            drive,
            root_path: PathBuf::from(root_str),
            fs_name,
            label,
            is_fixed,
            is_ntfs,
        });
    }
    out
}

pub fn is_ntfs_admin_available() -> bool {
    for v in list_local_volumes() {
        if v.is_fixed && v.is_ntfs {
            if let Ok(h) = open_volume_handle(v.drive) {
                unsafe {
                    CloseHandle(h);
                }
                return true;
            }
            return false;
        }
    }
    false
}
