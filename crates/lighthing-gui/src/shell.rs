use std::path::Path;
use std::ptr::{copy_nonoverlapping, null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use hashbrown::HashMap;
use windows_sys::Win32::Foundation::{GlobalFree, HWND, LPARAM, POINT, WPARAM};
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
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

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const GMEM_MOVEABLE: u32 = 0x0002;
const FO_DELETE: u32 = 3;
const FOF_ALLOWUNDO: u16 = 0x0040;
const FOF_WANTNUKEWARNING: u16 = 0x4000;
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
    let Some(bytes) = utf16.len().checked_mul(2) else {
        return;
    };
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return;
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if !hmem.is_null() {
            let ptr = GlobalLock(hmem) as *mut u8;
            if ptr.is_null() {
                let _ = GlobalFree(hmem);
            } else {
                copy_nonoverlapping(utf16.as_ptr() as *const u8, ptr, bytes);
                GlobalUnlock(hmem);
                if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
                    let _ = GlobalFree(hmem);
                }
            }
        }
        CloseClipboard();
    }
}

/// Copies a top-down 32bpp BGRA image frame to the clipboard as a standard bottom-up `CF_DIB`.
pub fn copy_bgra_image_to_clipboard(
    hwnd: HWND,
    width: i32,
    height: i32,
    bgra_top_down: &[u8],
) -> bool {
    if width <= 0 || height <= 0 {
        return false;
    }
    let Some(row_bytes) = (width as usize).checked_mul(4) else {
        return false;
    };
    let Some(total_px_bytes) = row_bytes.checked_mul(height as usize) else {
        return false;
    };
    if bgra_top_down.len() < total_px_bytes {
        return false;
    }
    let Ok(bi_size_image) = u32::try_from(total_px_bytes) else {
        return false;
    };
    #[repr(C)]
    struct BitmapInfoHeaderRaw {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_x_pels_per_meter: i32,
        bi_y_pels_per_meter: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }
    let hdr_size = std::mem::size_of::<BitmapInfoHeaderRaw>();
    let Some(dib_bytes) = hdr_size.checked_add(total_px_bytes) else {
        return false;
    };
    let hdr = BitmapInfoHeaderRaw {
        bi_size: hdr_size as u32,
        bi_width: width,
        bi_height: height,
        bi_planes: 1,
        bi_bit_count: 32,
        bi_compression: 0,
        bi_size_image,
        bi_x_pels_per_meter: 0,
        bi_y_pels_per_meter: 0,
        bi_clr_used: 0,
        bi_clr_important: 0,
    };
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return false;
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, dib_bytes);
        if hmem.is_null() {
            CloseClipboard();
            return false;
        }
        let dst = GlobalLock(hmem) as *mut u8;
        if dst.is_null() {
            let _ = GlobalFree(hmem);
            CloseClipboard();
            return false;
        }
        copy_nonoverlapping(&hdr as *const _ as *const u8, dst, hdr_size);
        let px_dst = dst.add(hdr_size);
        for y in 0..height as usize {
            let src_row = &bgra_top_down[(height as usize - 1 - y) * row_bytes..(height as usize - y) * row_bytes];
            let out_row = std::slice::from_raw_parts_mut(px_dst.add(y * row_bytes), row_bytes);
            out_row.copy_from_slice(src_row);
            for chunk in out_row.chunks_exact_mut(4) {
                chunk[3] = 255;
            }
        }
        GlobalUnlock(hmem);
        let ok = !SetClipboardData(CF_DIB, hmem).is_null();
        if !ok {
            let _ = GlobalFree(hmem);
        }
        CloseClipboard();
        ok
    }
}

fn sanitize_win_shell_path(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let clean = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.to_string()
    };
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

pub fn copy_files_to_clipboard(hwnd: HWND, paths: &[String]) {
    let mut list_u16: Vec<u16> = Vec::new();
    let mut count = 0usize;
    for raw in paths {
        let Some(p) = sanitize_win_shell_path(raw) else {
            continue;
        };
        use std::os::windows::ffi::OsStrExt;
        list_u16.extend(std::ffi::OsStr::new(&p).encode_wide());
        list_u16.push(0);
        count += 1;
    }
    if count == 0 {
        return;
    }
    list_u16.push(0); // double NUL terminator

    let df_size = std::mem::size_of::<DROPFILES>();
    let Some(list_bytes) = list_u16.len().checked_mul(2) else {
        return;
    };
    let Some(total_bytes) = df_size.checked_add(list_bytes) else {
        return;
    };
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return;
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, total_bytes);
        if !hmem.is_null() {
            let ptr = GlobalLock(hmem) as *mut u8;
            if ptr.is_null() {
                let _ = GlobalFree(hmem);
            } else {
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
                    list_bytes,
                );
                GlobalUnlock(hmem);
                if SetClipboardData(CF_HDROP, hmem).is_null() {
                    let _ = GlobalFree(hmem);
                }
            }
        }
        CloseClipboard();
    }
}

pub fn delete_files(hwnd: HWND, paths: &[String], permanent: bool) {
    let mut from_u16: Vec<u16> = Vec::new();
    let mut count = 0usize;
    for raw in paths {
        let Some(p) = sanitize_win_shell_path(raw) else {
            continue;
        };
        use std::os::windows::ffi::OsStrExt;
        from_u16.extend(std::ffi::OsStr::new(&p).encode_wide());
        from_u16.push(0);
        count += 1;
    }
    if count == 0 {
        return;
    }
    from_u16.push(0);

    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    op.hwnd = hwnd;
    op.wFunc = FO_DELETE;
    op.pFrom = from_u16.as_ptr();
    op.fFlags = if permanent {
        0
    } else {
        FOF_ALLOWUNDO | FOF_WANTNUKEWARNING
    };
    unsafe {
        let _ = SHFileOperationW(&mut op);
    }
}

/// Runs `SHFileOperationW` on a worker STA COM apartment so Windows' Recycle Bin / permanent
/// delete confirmation and progress dialog never block Lighthing's main UI loop.
pub fn delete_files_on_sta_thread_sync(paths: &[String], permanent: bool) {
    if paths.is_empty() {
        return;
    }
    unsafe {
        let co_ok = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) >= 0;
        delete_files(null_mut(), paths, permanent);
        if co_ok {
            CoUninitialize();
        }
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

/// Maps Windows path to WSL `/mnt/<drive>/...` while decoding WSL DrvFs PUA characters
/// (`U+F001..=U+F07F`) back to literal POSIX characters (`:`, `*`, `?`, `"`, `<`, `>`, `|`, etc.).
pub fn to_wsl_path_for_exec(win_path: &str) -> String {
    let base = to_wsl_path(win_path);
    let mut out = String::with_capacity(base.len());
    for ch in base.chars() {
        let code = ch as u32;
        if (0xF001..=0xF07F).contains(&code) {
            out.push((code - 0xF000) as u8 as char);
        } else {
            out.push(ch);
        }
    }
    out
}

/// POSIX single-quote escaping strictly for human-readable command preview in confirmation dialogs.
pub fn posix_shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Validates and converts a Windows path to a canonical WSL `/mnt/<drive>/...` path for deletion/rename,
/// rejecting DrvFs PUA `/` (`\u{F02F}`) / `.` (`\u{F02E}`), trailing slashes, and `.`/`..` components.
pub fn windows_path_to_wsl_linux(win_path: &str) -> Option<String> {
    if win_path.contains(['\0', '\r', '\n', '\u{F02F}', '\u{F02E}']) {
        return None;
    }
    let clean = win_path
        .strip_prefix(r"\\?\")
        .unwrap_or(win_path)
        .trim_matches(['\r', '\n', '\0']);
    if !is_safe_wsl_delete_target(clean) || clean.ends_with(['\\', '/']) {
        return None;
    }
    let wsl_path = to_wsl_path_for_exec(clean);
    let wb = wsl_path.as_bytes();
    if !(wb.starts_with(b"/mnt/")
        && wb.len() > 7
        && wb[5].is_ascii_alphabetic()
        && wb[6] == b'/')
    {
        return None;
    }
    if wsl_path.ends_with('/') {
        return None;
    }
    for seg in wsl_path[7..].split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains(['\0', '\r', '\n']) {
            return None;
        }
    }
    Some(wsl_path)
}

/// Strict safety guard rejecting empty/whitespace-only strings, control characters, `.` / `..`,
/// PUA `/` or `.`, drive roots, bare UNC share roots, and protected Windows system/user-profile roots.
pub fn is_safe_wsl_delete_target(win_path: &str) -> bool {
    let clean = win_path
        .strip_prefix(r"\\?\")
        .unwrap_or(win_path)
        .trim_matches(['\r', '\n', '\0']);
    if clean.is_empty() || clean.trim().is_empty() {
        return false;
    }
    if win_path.contains(['\0', '\r', '\n', '\u{F02F}', '\u{F02E}']) {
        return false;
    }
    if clean
        .split(['\\', '/'])
        .any(|seg| seg == "." || seg == "..")
    {
        return false;
    }

    let bytes = clean.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let rest = clean[2..].trim_matches(['\\', '/']);
        if rest.is_empty() {
            return false;
        }
        let segments: Vec<&str> = rest
            .split(['\\', '/'])
            .filter(|seg| !seg.is_empty())
            .collect();
        if segments.is_empty() {
            return false;
        }
        let first_low = segments[0].to_ascii_lowercase();
        if segments.len() == 1
            && matches!(
                first_low.as_str(),
                "windows"
                    | "program files"
                    | "program files (x86)"
                    | "programdata"
                    | "users"
                    | "$recycle.bin"
                    | "system volume information"
                    | "recovery"
            )
        {
            return false;
        }
        if first_low == "users" && segments.len() <= 2 {
            return false;
        }
        return true;
    }

    if let Some(unc) = clean.strip_prefix(r"\\") {
        let non_empty_parts = unc
            .split(['\\', '/'])
            .filter(|seg| !seg.is_empty())
            .count();
        return non_empty_parts >= 3;
    }
    false
}

/// Builds the exact human-readable WSL command string shown in the confirmation window.
pub fn build_wsl_delete_command_preview(
    win_path: &str,
    is_dir: bool,
    allow_recursive: bool,
) -> Result<String, String> {
    let clean = win_path.trim_matches(['\r', '\n', '\0']);
    let Some(wsl_path) = windows_path_to_wsl_linux(clean) else {
        return Err(String::from("BLOCKED: unsafe path or cannot map to WSL /mnt/<drive>/..."));
    };
    let quoted = posix_shell_quote(&wsl_path);
    if !is_dir {
        Ok(format!("wsl.exe -- rm -f -- {quoted}"))
    } else if allow_recursive {
        Ok(format!("wsl.exe -- rm -rf -- {quoted}"))
    } else {
        Ok(format!("wsl.exe -- rmdir -- {quoted}"))
    }
}

#[derive(Debug, Clone)]
pub struct RenameResult {
    pub new_path: String,
    #[allow(dead_code)]
    pub used_wsl: bool,
}

fn is_valid_item_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('\\')
        && !name.contains('/')
        && !name.contains('\0')
        && !name.contains('\r')
        && !name.contains('\n')
}

/// Renames an item via WSL `mv` (used automatically when Win32 `fs::rename` fails on abnormal names).
pub fn rename_via_wsl(old_path: &str, new_path: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let (Some(wsl_old), Some(wsl_new)) = (
        windows_path_to_wsl_linux(old_path),
        windows_path_to_wsl_linux(new_path),
    ) else {
        return Err("Unsafe or protected path rejected for WSL rename.".to_string());
    };
    let case_only = new_path.eq_ignore_ascii_case(old_path);
    let out = if case_only {
        std::process::Command::new("wsl.exe")
            .args(["--", "mv", "--", &wsl_old, &wsl_new])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
    } else {
        std::process::Command::new("wsl.exe")
            .args(["--", "mv", "-n", "--", &wsl_old, &wsl_new])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
    }
    .map_err(|e| format!("Failed to launch wsl.exe: {e}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("wsl mv exited with {}", out.status)
        };
        return Err(detail);
    }

    if !case_only && !path_exists_exact(new_path) && path_exists_exact(old_path) {
        return Err("WSL mv returned success but item was not renamed.".to_string());
    }
    Ok(())
}

/// Rename a file or folder in-place via Win32 `\\?\` first, automatically falling back to
/// WSL `mv` when Windows rejects unusual / malformed / DrvFs names.
pub fn rename_item_with_wsl_fallback(old_path: &str, new_name: &str) -> Result<RenameResult, String> {
    if !is_valid_item_name(new_name) {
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
    if new_path == clean_old {
        return Ok(RenameResult {
            new_path,
            used_wsl: false,
        });
    }
    let ext_old = extended_win_path(clean_old);
    let ext_new = extended_win_path(&new_path);
    if !new_path.eq_ignore_ascii_case(clean_old) && std::fs::symlink_metadata(&ext_new).is_ok() {
        return Err(format!("Target already exists: {new_name}"));
    }
    match std::fs::rename(&ext_old, &ext_new) {
        Ok(()) => Ok(RenameResult {
            new_path,
            used_wsl: false,
        }),
        Err(win_err) => match rename_via_wsl(clean_old, &new_path) {
            Ok(()) => Ok(RenameResult {
                new_path,
                used_wsl: true,
            }),
            Err(wsl_err) => Err(format!("Win32 rename failed ({win_err}); WSL fallback failed ({wsl_err})")),
        },
    }
}

#[derive(Debug, Clone, Default)]
pub struct DeleteImpactScan {
    pub root_dirs: usize,
    pub root_files: usize,
    pub nested_dirs: usize,
    pub nested_files: usize,
    pub total_bytes: u64,
    pub capped: bool,
    pub all_verified_empty_safe_dirs: bool,
    pub any_symlink_or_reparse: bool,
    pub blocked_count: usize,
}

#[derive(Debug, Clone)]
pub struct WslDeleteProgress {
    pub done: usize,
    pub total: usize,
    pub current_path: String,
}

#[derive(Debug, Default)]
pub struct WslDeleteReport {
    pub deleted: Vec<(String, bool)>,
    pub failed: Vec<(String, String)>,
    pub has_non_empty_dir_error: bool,
    pub cancelled: bool,
}

/// Inspects selected targets off the UI thread (without following symlinks or reparse points) to
/// count affected files/directories/bytes and detect whether every target is a verified-empty safe directory.
pub fn scan_wsl_delete_impact(targets: &[(String, bool)], max_entries: usize) -> DeleteImpactScan {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

    let mut scan = DeleteImpactScan {
        all_verified_empty_safe_dirs: !targets.is_empty(),
        ..Default::default()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(350);
    let mut visited = 0usize;

    for (raw_path, hint_is_dir) in targets {
        let clean = raw_path.trim_matches(['\r', '\n', '\0']);
        if windows_path_to_wsl_linux(clean).is_none() {
            scan.blocked_count += 1;
            scan.all_verified_empty_safe_dirs = false;
            continue;
        }

        let ext = extended_win_path(clean);
        let meta_opt = std::fs::symlink_metadata(&ext).ok();
        let is_reparse = meta_opt.as_ref().is_some_and(|m| {
            m.file_type().is_symlink() || (m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
        });
        let is_dir = meta_opt.as_ref().map_or(*hint_is_dir, |m| m.is_dir());

        if is_reparse {
            scan.any_symlink_or_reparse = true;
            scan.all_verified_empty_safe_dirs = false;
            if is_dir {
                scan.root_dirs += 1;
            } else {
                scan.root_files += 1;
            }
            continue;
        }
        if !is_dir {
            scan.root_files += 1;
            scan.total_bytes = scan
                .total_bytes
                .saturating_add(meta_opt.as_ref().map_or(0, |m| m.len()));
            scan.all_verified_empty_safe_dirs = false;
            continue;
        }

        scan.root_dirs += 1;
        if meta_opt.is_none() {
            scan.all_verified_empty_safe_dirs = false;
            continue;
        }
        if scan.capped {
            scan.all_verified_empty_safe_dirs = false;
            continue;
        }

        let mut stack = vec![ext];
        while let Some(dir) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                scan.all_verified_empty_safe_dirs = false;
                break;
            };
            for entry_res in rd {
                if visited >= max_entries || std::time::Instant::now() >= deadline {
                    scan.capped = true;
                    scan.all_verified_empty_safe_dirs = false;
                    stack.clear();
                    break;
                }
                let Ok(entry) = entry_res else {
                    scan.all_verified_empty_safe_dirs = false;
                    continue;
                };
                visited += 1;
                scan.all_verified_empty_safe_dirs = false;
                let child_path = entry.path();
                if let Ok(m) = std::fs::symlink_metadata(&child_path) {
                    let child_reparse = m.file_type().is_symlink()
                        || (m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
                    if child_reparse {
                        scan.any_symlink_or_reparse = true;
                        if m.is_dir() {
                            scan.nested_dirs += 1;
                        } else {
                            scan.nested_files += 1;
                        }
                    } else if m.is_dir() {
                        scan.nested_dirs += 1;
                        stack.push(child_path);
                    } else {
                        scan.nested_files += 1;
                        scan.total_bytes = scan.total_bytes.saturating_add(m.len());
                    }
                } else {
                    scan.nested_files += 1;
                }
            }
        }
    }
    scan
}

fn looks_like_non_empty_dir_error(msg: &str) -> bool {
    let low = msg.to_ascii_lowercase();
    low.contains("not empty")
        || low.contains("os error 145")
        || low.contains("directory is not empty")
}

/// Safe-by-default deletion via WSL with live per-item progress callbacks and optional cancellation:
/// - Files (`!is_dir`): `wsl.exe -- rm -f -- <path>`
/// - Directories (`is_dir`, `allow_recursive == false`): `wsl.exe -- rmdir -- <path>` (NO `-r`!)
/// - Directories (`is_dir`, `allow_recursive == true`): `wsl.exe -- rm -rf -- <path>`
/// - Symlinks / reparse points NEVER recurse into targets.
pub fn delete_paths_by_wsl_with_progress<F>(
    targets: &[(String, bool)],
    allow_recursive: bool,
    cancel: Option<&Arc<AtomicBool>>,
    mut on_progress: F,
) -> WslDeleteReport
where
    F: FnMut(WslDeleteProgress),
{
    use std::io::Read;
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

    let total = targets.len();
    let mut report = WslDeleteReport::default();

    for (idx, (raw_path, _hint_is_dir)) in targets.iter().enumerate() {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            report.cancelled = true;
            break;
        }
        let clean = raw_path.trim_matches(['\r', '\n', '\0']).to_string();
        on_progress(WslDeleteProgress {
            done: idx,
            total,
            current_path: clean.clone(),
        });

        let Some(wsl_path) = windows_path_to_wsl_linux(&clean) else {
            report
                .failed
                .push((clean, "Unsafe or protected path rejected".to_string()));
            continue;
        };

        let ext = extended_win_path(&clean);
        let meta = match std::fs::symlink_metadata(&ext) {
            Ok(m) => m,
            Err(e) => {
                report.failed.push((
                    clean,
                    format!("Cannot verify target metadata before WSL delete: {e}"),
                ));
                continue;
            }
        };
        let is_reparse =
            meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
        let is_dir = meta.is_dir();

        let cmd_args: [&str; 4] = if is_reparse {
            if is_dir {
                ["--", "rmdir", "--", &wsl_path]
            } else {
                ["--", "rm", "-f", "--"]
            }
        } else if !is_dir {
            ["--", "rm", "-f", "--"]
        } else if allow_recursive {
            ["--", "rm", "-rf", "--"]
        } else {
            ["--", "rmdir", "--", &wsl_path]
        };

        let mut command = std::process::Command::new("wsl.exe");
        if matches!(cmd_args, ["--", "rmdir", "--", _]) {
            command.args(cmd_args);
        } else {
            command.args(cmd_args).arg(&wsl_path);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW);

        let wsl_err = match command.spawn() {
            Ok(mut child) => {
                let err_handle = child.stderr.take().map(|mut pipe| {
                    std::thread::spawn(move || {
                        let mut buf = Vec::new();
                        let _ = pipe.read_to_end(&mut buf);
                        String::from_utf8_lossy(&buf).trim().to_string()
                    })
                });
                let mut exit_status = None;
                let mut aborted = false;
                loop {
                    match child.try_wait() {
                        Ok(Some(st)) => {
                            exit_status = Some(st);
                            break;
                        }
                        Ok(None) => {
                            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                                let _ = child.kill();
                                let _ = child.wait();
                                aborted = true;
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(35));
                        }
                        Err(e) => {
                            let _ = child.kill();
                            let _ = child.wait();
                            exit_status = None;
                            let _ = e;
                            break;
                        }
                    }
                }
                let stderr = err_handle
                    .and_then(|h| h.join().ok())
                    .unwrap_or_default();
                if aborted {
                    report.cancelled = true;
                    break;
                }
                match exit_status {
                    Some(st) if st.success() => None,
                    Some(st) => Some(if !stderr.is_empty() {
                        stderr
                    } else {
                        format!("wsl exited with {st}")
                    }),
                    None => Some(if !stderr.is_empty() {
                        stderr
                    } else {
                        String::from("Failed waiting for wsl.exe")
                    }),
                }
            }
            Err(e) => Some(format!("Failed to launch wsl.exe: {e}")),
        };

        if report.cancelled {
            break;
        }

        if !path_exists_exact(&clean) {
            report.deleted.push((clean, is_dir));
            continue;
        }

        // Win32 extended-path fallback strictly honors `allow_recursive` and `is_reparse`!
        let win_res = if is_reparse {
            if is_dir {
                std::fs::remove_dir(&ext)
            } else {
                std::fs::remove_file(&ext)
            }
        } else if !is_dir {
            std::fs::remove_file(&ext)
        } else if allow_recursive {
            std::fs::remove_dir_all(&ext)
        } else {
            std::fs::remove_dir(&ext)
        };

        if win_res.is_ok() || !path_exists_exact(&clean) {
            report.deleted.push((clean, is_dir));
        } else {
            let err_msg = match (wsl_err, win_res) {
                (Some(w), Err(e)) => format!("{w}; Win32: {e}"),
                (None, Err(e)) => format!("Path still exists after WSL delete: {e}"),
                (Some(w), Ok(())) => w,
                (None, Ok(())) => "Path still exists".to_string(),
            };
            if is_dir && !allow_recursive && looks_like_non_empty_dir_error(&err_msg) {
                report.has_non_empty_dir_error = true;
            }
            report.failed.push((clean, err_msg));
        }
    }

    if !report.cancelled {
        on_progress(WslDeleteProgress {
            done: total,
            total,
            current_path: String::new(),
        });
    }
    report
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn delete_paths_by_wsl(targets: &[(String, bool)], allow_recursive: bool) -> WslDeleteReport {
    delete_paths_by_wsl_with_progress(targets, allow_recursive, None, |_| {})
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
    if (ret as usize) <= 32 {
        let cmd_exe = wide("cmd.exe");
        let fallback_params = wide(&format!("/K cd /d \"{dir_str}\""));
        unsafe {
            let _ = ShellExecuteW(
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
        assert!(!is_safe_wsl_delete_target("   "));
        assert!(!is_safe_wsl_delete_target("C:"));
        assert!(!is_safe_wsl_delete_target(r"C:\"));
        assert!(!is_safe_wsl_delete_target(r"C:\Windows"));
        assert!(!is_safe_wsl_delete_target(r"C:\Users"));
        assert!(!is_safe_wsl_delete_target(r"C:\Users\frankfoxy"));
        assert!(!is_safe_wsl_delete_target(r"D:\tmp\..\bad"));
        assert!(!is_safe_wsl_delete_target(r"\\server\share"));
        assert!(is_safe_wsl_delete_target(r"D:\tmp\ "));
        assert!(is_safe_wsl_delete_target(r"C:\Users\frankfoxy\temp\dir "));
        assert!(is_safe_wsl_delete_target(r"\\server\share\sub"));

        assert_eq!(
            build_wsl_delete_command_preview(r"D:\tmp\it's ", true, false).unwrap(),
            "wsl.exe -- rmdir -- '/mnt/d/tmp/it'\\''s '"
        );
        assert_eq!(
            build_wsl_delete_command_preview(r"D:\tmp\file.txt", false, false).unwrap(),
            "wsl.exe -- rm -f -- '/mnt/d/tmp/file.txt'"
        );
        assert_eq!(
            build_wsl_delete_command_preview(r"D:\tmp\dir ", true, true).unwrap(),
            "wsl.exe -- rm -rf -- '/mnt/d/tmp/dir '"
        );

        let base = std::env::temp_dir().join("lighthing_rename_and_safe_wsl_test");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let src = base.join("orig_name.txt");
        std::fs::write(&src, b"hello").unwrap();
        let res = rename_item_with_wsl_fallback(&src.to_string_lossy(), "new name.txt").unwrap();
        assert!(!res.used_wsl);
        assert!(!path_exists_exact(&src.to_string_lossy()));
        assert!(path_exists_exact(&res.new_path));
        assert!(rename_item_with_wsl_fallback(&res.new_path, "bad/name").is_err());

        // Safe WSL delete: empty dir removed by rmdir, non-empty dir refused unless recursive
        let non_empty = base.join("keep_non_empty");
        std::fs::create_dir_all(&non_empty).unwrap();
        let child = non_empty.join("child.txt");
        std::fs::write(&child, b"precious").unwrap();
        let rep_safe = delete_paths_by_wsl(&[(non_empty.to_string_lossy().into_owned(), true)], false);
        assert!(rep_safe.deleted.is_empty());
        assert_eq!(rep_safe.failed.len(), 1);
        assert!(rep_safe.has_non_empty_dir_error);
        assert!(child.is_file(), "Safe mode without -r MUST NOT delete children!");

        let empty_space = format!(r"\\?\{}\empty_space ", base.display());
        std::fs::create_dir(&empty_space).unwrap();
        let rep_empty = delete_paths_by_wsl(&[(empty_space.clone(), true)], false);
        assert_eq!(rep_empty.deleted.len(), 1);
        assert!(!path_exists_exact(&empty_space));

        // Explicit recursive delete succeeds when opted in
        let rep_rec = delete_paths_by_wsl(&[(non_empty.to_string_lossy().into_owned(), true)], true);
        assert_eq!(rep_rec.deleted.len(), 1);
        assert!(!non_empty.exists());

        // Test WSL PUA / colon directory rename & automatic WSL fallback if wsl.exe is available
        if std::process::Command::new("wsl.exe")
            .args(["--", "echo", "ok"])
            .output()
            .is_ok_and(|o| o.status.success())
        {
            // 1) Indexed PUA form (as NTFS/MFT reports DrvFs ':') renames cleanly
            let pua_src = format!(r"{}\wsl_pua:dir", base.display());
            let pua_wsl = to_wsl_path_for_exec(&pua_src);
            if std::process::Command::new("wsl.exe")
                .args(["--", "mkdir", "-p", "--", &pua_wsl])
                .output()
                .is_ok_and(|o| o.status.success())
            {
                let pua_win = format!(r"{}\wsl_pua{}dir", base.display(), '\u{F03A}');
                let probe = if path_exists_exact(&pua_win) { pua_win } else { pua_src };
                let _ = rename_item_with_wsl_fallback(&probe, "wsl_pua_ok").unwrap();
                assert!(base.join("wsl_pua_ok").is_dir());
                assert!(!path_exists_exact(&probe));
            }

            // 2) Path that Win32 fs::rename rejects (literal ':') must automatically fall back to WSL mv
            let colon_win = format!(r"{}\wsl_bad:dir", base.display());
            let colon_wsl = to_wsl_path_for_exec(&colon_win);
            if std::process::Command::new("wsl.exe")
                .args(["--", "mkdir", "-p", "--", &colon_wsl])
                .output()
                .is_ok_and(|o| o.status.success())
            {
                let r_wsl = rename_item_with_wsl_fallback(&colon_win, "wsl_fixed_dir").unwrap();
                assert!(r_wsl.used_wsl, "Expected automatic WSL fallback when Win32 rename fails");
                assert!(base.join("wsl_fixed_dir").is_dir());
                let pua_check = format!(r"{}\wsl_bad{}dir", base.display(), '\u{F03A}');
                assert!(!path_exists_exact(&pua_check));
            }
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn wsl_impact_scan_and_progress_cancel() {
        let base = std::env::temp_dir().join("lighthing_wsl_impact_progress_test");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        // Empty safe directory -> all_verified_empty_safe_dirs == true
        let empty_dir = format!(r"\\?\{}\empty_one ", base.display());
        std::fs::create_dir(&empty_dir).unwrap();
        let s_empty = scan_wsl_delete_impact(&[(empty_dir.clone(), true)], 1000);
        assert_eq!(s_empty.root_dirs, 1);
        assert_eq!(s_empty.root_files, 0);
        assert_eq!(s_empty.nested_dirs, 0);
        assert_eq!(s_empty.nested_files, 0);
        assert!(s_empty.all_verified_empty_safe_dirs);
        assert_eq!(s_empty.blocked_count, 0);

        // Non-empty directory with nested subfolder & files -> accurate recursive counts
        let tree = base.join("tree");
        let sub = tree.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(tree.join("a.txt"), b"12345").unwrap();
        std::fs::write(sub.join("b.txt"), b"abcdefg").unwrap();
        let s_tree = scan_wsl_delete_impact(&[(tree.to_string_lossy().into_owned(), true)], 1000);
        assert_eq!(s_tree.root_dirs, 1);
        assert_eq!(s_tree.nested_dirs, 1);
        assert_eq!(s_tree.nested_files, 2);
        assert_eq!(s_tree.total_bytes, 12);
        assert!(!s_tree.all_verified_empty_safe_dirs);

        // Protected path -> blocked_count == 1
        let s_blk = scan_wsl_delete_impact(&[(String::from(r"C:\Windows"), true)], 1000);
        assert_eq!(s_blk.blocked_count, 1);
        assert!(!s_blk.all_verified_empty_safe_dirs);

        // Progress callbacks & pre-cancelled run
        let f1 = base.join("f1.txt");
        let f2 = base.join("f2.txt");
        std::fs::write(&f1, b"x").unwrap();
        std::fs::write(&f2, b"y").unwrap();
        let cancel = Arc::new(AtomicBool::new(true));
        let rep_c = delete_paths_by_wsl_with_progress(
            &[(f1.to_string_lossy().into_owned(), false)],
            false,
            Some(&cancel),
            |_| {},
        );
        assert!(rep_c.cancelled);
        assert!(f1.is_file());

        let mut events = Vec::new();
        let rep_ok = delete_paths_by_wsl_with_progress(
            &[
                (f1.to_string_lossy().into_owned(), false),
                (f2.to_string_lossy().into_owned(), false),
            ],
            false,
            None,
            |p| events.push((p.done, p.total)),
        );
        assert!(!rep_ok.cancelled);
        assert_eq!(rep_ok.deleted.len(), 2);
        assert_eq!(events.first().copied(), Some((0, 2)));
        assert_eq!(events.last().copied(), Some((2, 2)));
        assert!(!f1.exists() && !f2.exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn windows_path_to_wsl_linux_rejects_pua_slash_dot_and_traversal() {
        assert_eq!(
            windows_path_to_wsl_linux(r"D:\work\foo.txt").as_deref(),
            Some("/mnt/d/work/foo.txt")
        );
        // PUA slash (\u{F02F}) and PUA dot (\u{F02E}) must be rejected
        let pua_slash = format!(r"D:\work\bad{}sub", '\u{F02F}');
        let pua_dot = format!(r"D:\work\{}{}", '\u{F02E}', '\u{F02E}');
        assert_eq!(windows_path_to_wsl_linux(&pua_slash), None);
        assert_eq!(windows_path_to_wsl_linux(&pua_dot), None);
        assert_eq!(windows_path_to_wsl_linux(r"D:\work\dir\"), None);
        assert_eq!(windows_path_to_wsl_linux(r"D:\work\dir/"), None);
        assert_eq!(windows_path_to_wsl_linux(r"D:\work\..\evil"), None);
    }
}
