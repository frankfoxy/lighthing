use std::ptr::{copy_nonoverlapping, null};

use hashbrown::HashMap;
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::UI::Controls::{LVM_SETIMAGELIST, LVSIL_SMALL};
use windows_sys::Win32::UI::Shell::{
    SHFileOperationW, SHGetFileInfoW, ShellExecuteExW, ShellExecuteW, DROPFILES, SHELLEXECUTEINFOW,
    SHFILEINFOW, SHFILEOPSTRUCTW, SHGFI_SMALLICON, SHGFI_SYSICONINDEX, SHGFI_USEFILEATTRIBUTES,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, SW_SHOWNORMAL};

use crate::theme::wide;

const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const GMEM_MOVEABLE: u32 = 0x0002;
const FO_DELETE: u32 = 3;
const FOF_ALLOWUNDO: u16 = 0x0040;
const SEE_MASK_INVOKEIDLIST: u32 = 0x0000_000C;

pub struct IconCache {
    folder_icon: i32,
    default_file_icon: i32,
    ext_icons: HashMap<String, i32>,
}

impl IconCache {
    pub fn attach(hwnd_list: HWND) -> Self {
        let mut sfi: SHFILEINFOW = unsafe { std::mem::zeroed() };
        let dummy = wide("folder");
        let himl = unsafe {
            SHGetFileInfoW(
                dummy.as_ptr(),
                FILE_ATTRIBUTE_DIRECTORY,
                &mut sfi,
                std::mem::size_of::<SHFILEINFOW>() as u32,
                SHGFI_SYSICONINDEX | SHGFI_SMALLICON | SHGFI_USEFILEATTRIBUTES,
            )
        };
        let folder_icon = sfi.iIcon;
        if himl != 0 {
            unsafe {
                SendMessageW(hwnd_list, LVM_SETIMAGELIST, LVSIL_SMALL as WPARAM, himl as LPARAM);
            }
        }
        let default_file_icon = query_file_icon(".bin");
        Self {
            folder_icon,
            default_file_icon,
            ext_icons: HashMap::with_capacity(256),
        }
    }

    pub fn icon_for(&mut self, name: &str, is_dir: bool) -> i32 {
        if is_dir {
            return self.folder_icon;
        }
        let Some(dot) = name.rfind('.') else {
            return self.default_file_icon;
        };
        if dot == 0 || dot + 1 >= name.len() {
            return self.default_file_icon;
        }
        let ext = name[dot..].to_ascii_lowercase();
        if let Some(&idx) = self.ext_icons.get(&ext) {
            return idx;
        }
        let idx = query_file_icon(&ext);
        if self.ext_icons.len() < 4096 {
            self.ext_icons.insert(ext, idx);
        }
        idx
    }
}

fn query_file_icon(ext_with_dot: &str) -> i32 {
    let mut sfi: SHFILEINFOW = unsafe { std::mem::zeroed() };
    let sample = format!("file{ext_with_dot}");
    let ws = wide(&sample);
    unsafe {
        let _ = SHGetFileInfoW(
            ws.as_ptr(),
            FILE_ATTRIBUTE_NORMAL,
            &mut sfi,
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_SYSICONINDEX | SHGFI_SMALLICON | SHGFI_USEFILEATTRIBUTES,
        );
    }
    sfi.iIcon
}

pub fn open_item(hwnd: HWND, full_path: &str) {
    let verb = wide("open");
    let file = wide(full_path);
    unsafe {
        ShellExecuteW(
            hwnd,
            verb.as_ptr(),
            file.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn open_in_explorer(hwnd: HWND, full_path: &str) {
    let verb = wide("open");
    let exe = wide("explorer.exe");
    let params = wide(&format!("/select,\"{full_path}\""));
    unsafe {
        ShellExecuteW(
            hwnd,
            verb.as_ptr(),
            exe.as_ptr(),
            params.as_ptr(),
            null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn show_properties(hwnd: HWND, full_path: &str) {
    let verb = wide("properties");
    let file = wide(full_path);
    let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = SEE_MASK_INVOKEIDLIST;
    sei.hwnd = hwnd;
    sei.lpVerb = verb.as_ptr();
    sei.lpFile = file.as_ptr();
    sei.nShow = SW_SHOWNORMAL;
    unsafe {
        let _ = ShellExecuteExW(&mut sei);
    }
}

pub fn copy_text_to_clipboard(hwnd: HWND, text: &str) {
    let utf16 = wide(text);
    let bytes = utf16.len() * 2;
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return;
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if !hmem.is_null() {
            let ptr = GlobalLock(hmem) as *mut u8;
            if !ptr.is_null() {
                copy_nonoverlapping(utf16.as_ptr() as *const u8, ptr, bytes);
                GlobalUnlock(hmem);
                SetClipboardData(CF_UNICODETEXT, hmem);
            }
        }
        CloseClipboard();
    }
}

pub fn copy_files_to_clipboard(hwnd: HWND, paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    let mut list_u16: Vec<u16> = Vec::new();
    for p in paths {
        use std::os::windows::ffi::OsStrExt;
        list_u16.extend(std::ffi::OsStr::new(p).encode_wide());
        list_u16.push(0);
    }
    list_u16.push(0); // double NUL terminator

    let df_size = std::mem::size_of::<DROPFILES>();
    let total_bytes = df_size + list_u16.len() * 2;
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return;
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, total_bytes);
        if !hmem.is_null() {
            let ptr = GlobalLock(hmem) as *mut u8;
            if !ptr.is_null() {
                let df = DROPFILES {
                    pFiles: df_size as u32,
                    pt: POINT { x: 0, y: 0 },
                    fNC: 0,
                    fWide: 1,
                };
                copy_nonoverlapping(&df as *const _ as *const u8, ptr, df_size);
                copy_nonoverlapping(
                    list_u16.as_ptr() as *const u8,
                    ptr.add(df_size),
                    list_u16.len() * 2,
                );
                GlobalUnlock(hmem);
                SetClipboardData(CF_HDROP, hmem);
            }
        }
        CloseClipboard();
    }
}

pub fn recycle_files(hwnd: HWND, paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    let mut from_u16: Vec<u16> = Vec::new();
    for p in paths {
        use std::os::windows::ffi::OsStrExt;
        from_u16.extend(std::ffi::OsStr::new(p).encode_wide());
        from_u16.push(0);
    }
    from_u16.push(0);

    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    op.hwnd = hwnd;
    op.wFunc = FO_DELETE;
    op.pFrom = from_u16.as_ptr();
    op.fFlags = FOF_ALLOWUNDO;
    unsafe {
        let _ = SHFileOperationW(&mut op);
    }
}
