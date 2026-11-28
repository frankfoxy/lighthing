use std::path::Path;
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

pub fn delete_files(hwnd: HWND, paths: &[String], permanent: bool) {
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
    op.fFlags = if permanent { 0 } else { FOF_ALLOWUNDO };
    unsafe {
        let _ = SHFileOperationW(&mut op);
    }
}

/// Convert a Windows path to an extended-length verbatim path (`\\?\...` or `\\?\UNC\...`)
/// so Win32 APIs preserve trailing spaces, dots, and >260 char segments instead of normalizing them away.
pub fn extended_win_path(path: &str) -> std::path::PathBuf {
    let clean = path.trim_matches(['\r', '\n', '\0']);
    if clean.starts_with(r"\\?\") {
        return std::path::PathBuf::from(clean);
    }
    if let Some(unc) = clean.strip_prefix(r"\\") {
        return std::path::PathBuf::from(format!(r"\\?\UNC\{unc}"));
    }
    std::path::PathBuf::from(format!(r"\\?\{clean}"))
}

/// Exact existence check using extended-length (`\\?\`) paths so folders with trailing spaces
/// or abnormal names are checked accurately.
pub fn path_exists_exact(path: &str) -> bool {
    let ext = extended_win_path(path);
    std::fs::symlink_metadata(&ext).is_ok()
}

/// Guard against catastrophic targets (empty path, drive root `C:\`, UNC root) before running `rm -rf`.
pub fn is_safe_wsl_delete_target(win_path: &str) -> bool {
    let clean = win_path.trim_matches(['\r', '\n', '\0']);
    if clean.is_empty() {
        return false;
    }
    // Drive root like `C:\` or `C:` or `/`
    let bytes = clean.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let rest = &clean[2..];
        if rest.is_empty() || rest.chars().all(|c| c == '\\' || c == '/') {
            return false;
        }
        return true;
    }
    // Reject bare UNC share roots `\\server\share` without subpath
    if let Some(unc) = clean.strip_prefix(r"\\") {
        let non_empty_parts = unc
            .split(['\\', '/'])
            .filter(|seg| !seg.is_empty())
            .count();
        return non_empty_parts >= 3;
    }
    false
}

/// Rename a file or folder in-place while preserving whitespace or unusual names via `\\?\`.
pub fn rename_item_exact(old_path: &str, new_name: &str) -> Result<String, String> {
    if new_name.is_empty()
        || new_name == "."
        || new_name == ".."
        || new_name.contains('\\')
        || new_name.contains('/')
        || new_name.contains('\0')
    {
        return Err("Invalid file or folder name.".to_string());
    }
    let clean_old = old_path.trim_matches(['\r', '\n', '\0']);
    let parent = clean_old
        .rfind(['\\', '/'])
        .map(|pos| &clean_old[..pos])
        .unwrap_or("");
    if parent.is_empty() {
        return Err("Cannot determine parent folder.".to_string());
    }
    let new_path = format!("{parent}\\{new_name}");
    if new_path.eq_ignore_ascii_case(clean_old) && new_path == clean_old {
        return Ok(new_path);
    }
    let ext_old = extended_win_path(clean_old);
    let ext_new = extended_win_path(&new_path);
    // Allow case-only rename on Windows; only reject collision with a different existing entry.
    if !new_path.eq_ignore_ascii_case(clean_old) && std::fs::symlink_metadata(&ext_new).is_ok() {
        return Err(format!("Target already exists: {new_name}"));
    }
    std::fs::rename(&ext_old, &ext_new).map_err(|e| format!("Rename failed: {e}"))?;
    Ok(new_path)
}

#[derive(Debug, Default)]
pub struct WslDeleteReport {
    pub deleted: Vec<(String, bool)>,
    pub failed: Vec<(String, String)>,
}

/// Delete malformed / space-named / undeletable paths via WSL `rm -rf` (with `\\?\` Win32 fallback
/// if WSL cannot resolve the path or succeeds/fails). Runs synchronously — call off the UI thread.
pub fn delete_paths_by_wsl(targets: &[(String, bool)]) -> WslDeleteReport {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut report = WslDeleteReport::default();
    for (raw_path, is_dir) in targets {
        let clean = raw_path.trim_matches(['\r', '\n', '\0']).to_string();
        if !is_safe_wsl_delete_target(&clean) {
            report.failed.push((clean, "Unsafe or root path rejected".to_string()));
            continue;
        }
        let wsl_path = to_wsl_path(&clean);
        if !wsl_path.starts_with("/mnt/") {
            report.failed.push((clean, "Path cannot be mapped to WSL /mnt/...".to_string()));
            continue;
        }

        let out = std::process::Command::new("wsl.exe")
            .args(["--", "rm", "-rf", "--", &wsl_path])
            .creation_flags(CREATE_NO_WINDOW)
            .output();

        let wsl_err = match out {
            Ok(o) if o.status.success() => None,
            Ok(o) => {
                let stderr = String::from_utf8_lossy(&o.stderr).trim().to_string();
                let stdout = String::from_utf8_lossy(&o.stdout).trim().to_string();
                Some(if !stderr.is_empty() {
                    stderr
                } else if !stdout.is_empty() {
                    stdout
                } else {
                    format!("wsl rm exited with {}", o.status)
                })
            }
            Err(e) => Some(format!("Failed to launch wsl.exe: {e}")),
        };

        if !path_exists_exact(&clean) {
            report.deleted.push((clean, *is_dir));
            continue;
        }

        // Win32 extended-path fallback in case WSL doesn't see an exotic volume or trailing space edge case
        let ext = extended_win_path(&clean);
        let win_res = if *is_dir {
            std::fs::remove_dir_all(&ext)
        } else {
            std::fs::remove_file(&ext)
        };
        if win_res.is_ok() || !path_exists_exact(&clean) {
            report.deleted.push((clean, *is_dir));
        } else {
            let err_msg = match (wsl_err, win_res) {
                (Some(w), Err(e)) => format!("{w}; Win32: {e}"),
                (None, Err(e)) => format!("Path still exists after WSL rm: {e}"),
                (Some(w), Ok(())) => w,
                (None, Ok(())) => "Path still exists".to_string(),
            };
            report.failed.push((clean, err_msg));
        }
    }
    report
}

pub fn to_wsl_path(win_path: &str) -> String {
    let trimmed = win_path.strip_prefix(r"\\?\").unwrap_or(win_path);
    let b = trimmed.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        let drive = (b[0] as char).to_ascii_lowercase();
        let rest = &trimmed[2..];
        let norm = rest.replace('\\', "/");
        let clean = norm.trim_start_matches('/');
        if clean.is_empty() {
            format!("/mnt/{drive}")
        } else {
            format!("/mnt/{drive}/{clean}")
        }
    } else {
        trimmed.replace('\\', "/")
    }
}

pub fn format_copy_paths(paths: &[String], double_quote: bool) -> String {
    if !double_quote {
        return paths.join("\r\n");
    }
    paths
        .iter()
        .map(|p| format!("\"{p}\""))
        .collect::<Vec<_>>()
        .join("\r\n")
}

pub fn open_in_terminal(hwnd: HWND, full_path: &str, is_dir: bool, cmd_template: &str) {
    let dir = if is_dir {
        Path::new(full_path)
    } else {
        Path::new(full_path).parent().unwrap_or_else(|| Path::new(full_path))
    };
    let dir_str = dir.to_string_lossy();
    let expanded = cmd_template
        .replace("${fileDirname}", &dir_str)
        .replace("{dir}", &dir_str);
    let trimmed = expanded.trim();

    let (exe, params) = if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end_q) = rest.find('"') {
            (&rest[..end_q], rest[end_q + 1..].trim())
        } else {
            ("wt.exe", "")
        }
    } else if let Some((first, rest)) = trimmed.split_once(char::is_whitespace) {
        (first, rest.trim())
    } else if trimmed.is_empty() {
        ("cmd.exe", "")
    } else {
        (trimmed, "")
    };

    let verb = wide("open");
    let exe_w = wide(exe);
    let params_w = wide(params);
    let dir_w = wide(&dir_str);
    let ret = unsafe {
        ShellExecuteW(
            hwnd,
            verb.as_ptr(),
            exe_w.as_ptr(),
            if params.is_empty() { null() } else { params_w.as_ptr() },
            dir_w.as_ptr(),
            SW_SHOWNORMAL,
        )
    };
    if (ret as isize) <= 32 {
        let cmd_exe = wide("cmd.exe");
        let fallback_params = wide(&format!("/K cd /d \"{dir_str}\""));
        unsafe {
            ShellExecuteW(
                hwnd,
                verb.as_ptr(),
                cmd_exe.as_ptr(),
                fallback_params.as_ptr(),
                dir_w.as_ptr(),
                SW_SHOWNORMAL,
            );
        }
    }
}

pub fn open_folder(hwnd: HWND, dir_path: &Path) {
    let verb = wide("open");
    let target = wide(&dir_path.to_string_lossy());
    unsafe {
        ShellExecuteW(
            hwnd,
            verb.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wsl_and_quote_formatting() {
        assert_eq!(to_wsl_path(r"D:\project\top.v"), "/mnt/d/project/top.v");
        assert_eq!(to_wsl_path(r"C:\"), "/mnt/c");
        assert_eq!(to_wsl_path(r"\\?\E:\Work Dir\a b.pdf"), "/mnt/e/Work Dir/a b.pdf");
        assert_eq!(to_wsl_path(r"D:\tmp\ "), "/mnt/d/tmp/ ");
        assert_eq!(
            format_copy_paths(&[r"C:\a.txt".into(), r"D:\b c.txt".into()], true),
            "\"C:\\a.txt\"\r\n\"D:\\b c.txt\""
        );
    }

    #[test]
    fn wsl_safety_and_extended_path_and_rename() {
        assert_eq!(
            extended_win_path(r"D:\foo\bar "),
            std::path::PathBuf::from(r"\\?\D:\foo\bar ")
        );
        assert_eq!(
            extended_win_path(r"\\server\share\dir"),
            std::path::PathBuf::from(r"\\?\UNC\server\share\dir")
        );
        assert!(!is_safe_wsl_delete_target(""));
        assert!(!is_safe_wsl_delete_target("C:"));
        assert!(!is_safe_wsl_delete_target(r"C:\"));
        assert!(!is_safe_wsl_delete_target(r"\\server\share"));
        assert!(is_safe_wsl_delete_target(r"D:\tmp\ "));
        assert!(is_safe_wsl_delete_target(r"\\server\share\sub"));

        let base = std::env::temp_dir().join("lighthing_rename_test");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let src = base.join("orig_name.txt");
        std::fs::write(&src, b"hello").unwrap();
        let renamed = rename_item_exact(&src.to_string_lossy(), "new name.txt").unwrap();
        assert!(!path_exists_exact(&src.to_string_lossy()));
        assert!(path_exists_exact(&renamed));
        assert!(rename_item_exact(&renamed, "bad/name").is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
