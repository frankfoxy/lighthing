use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Storage::FileSystem::GetLongPathNameW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW,
    RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, KEY_WRITE,
    REG_SZ,
};
use windows_sys::Win32::UI::Shell::{
    AssocQueryStringW, SHChangeNotify, ShellExecuteW, ASSOCF_NONE, ASSOCSTR_EXECUTABLE,
    SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::theme::wide;

pub const DEFAULT_VIDEO_EXTS: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "mpg", "mpeg", "m2ts", "mts", "flv", "asf",
    "3gp",
];

pub const DEFAULT_IMAGE_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff", "ico", "jfif",
];

pub const PROG_ID: &str = "Lighthing.MediaPreview";
pub const APP_EXE_KEY: &str = r"Software\Classes\Applications\lighthing-gui.exe";
pub const PROG_ID_KEY: &str = r"Software\Classes\Lighthing.MediaPreview";
pub const APP_ROOT_KEY: &str = r"Software\Lighthing";
pub const CAPABILITIES_KEY: &str = r"Software\Lighthing\Capabilities";
pub const REGISTERED_APPS_KEY: &str = r"Software\RegisteredApplications";
pub const APP_PATHS_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\App Paths\lighthing-gui.exe";
pub const MEDIA_CTX_VERB: &str = "LighthingPreview";

const ERROR_FILE_NOT_FOUND: u32 = 2;

pub fn default_media_exts() -> impl Iterator<Item = &'static str> {
    DEFAULT_VIDEO_EXTS
        .iter()
        .chain(DEFAULT_IMAGE_EXTS.iter())
        .copied()
}

pub fn build_open_file_command(exe: &Path) -> String {
    format!("\"{}\" --open-file \"%1\"", exe.display())
}

pub fn build_icon_value(exe: &Path) -> String {
    format!("{},0", exe.display())
}

fn strip_extended_prefix(s: &str) -> String {
    if s.len() >= 4 && s.starts_with(r"\\?\") {
        if s.len() >= 8 && s[4..8].eq_ignore_ascii_case(r"UNC\") {
            format!(r"\\{}", &s[8..])
        } else {
            s[4..].to_string()
        }
    } else {
        s.to_string()
    }
}

pub fn normalize_external_path(raw: &Path) -> PathBuf {
    let raw_s = raw.to_string_lossy();
    let trimmed = raw_s.trim().trim_matches('"');
    if trimmed.is_empty() {
        return PathBuf::new();
    }
    let replaced = trimmed.replace('/', "\\");
    let stripped = strip_extended_prefix(&replaced);
    let candidate = PathBuf::from(&stripped);
    let abs = if candidate.is_relative() {
        std::env::current_dir()
            .map(|cwd| cwd.join(&candidate))
            .unwrap_or(candidate)
    } else {
        candidate
    };
    let abs_s = strip_extended_prefix(&abs.to_string_lossy());
    let wide_in = wide(&abs_s);
    unsafe {
        let needed = GetLongPathNameW(wide_in.as_ptr(), null_mut(), 0);
        if needed > 0 && needed < 32_768 {
            let mut buf = vec![0u16; needed as usize + 1];
            let got = GetLongPathNameW(wide_in.as_ptr(), buf.as_mut_ptr(), buf.len() as u32);
            if got > 0 && (got as usize) < buf.len() {
                return PathBuf::from(String::from_utf16_lossy(&buf[..got as usize]));
            }
        }
    }
    PathBuf::from(abs_s)
}

pub fn build_parent_dir_query(dir: &Path) -> String {
    let raw = dir.to_string_lossy();
    let replaced = raw.trim().trim_matches('"').replace('/', "\\");
    let mut clean = strip_extended_prefix(&replaced);
    while clean.len() > 3 && clean.ends_with('\\') {
        clean.pop();
    }
    if clean.len() == 2 && clean.as_bytes()[0].is_ascii_alphabetic() && clean.ends_with(':') {
        clean.push('\\');
    }
    if clean.contains(|c: char| c.is_whitespace() || matches!(c, '|' | '(' | ')' | '!' | '"')) {
        format!("parent:\"{clean}\"")
    } else {
        format!("parent:{clean}")
    }
}

pub fn looks_like_external_path_arg(arg: &str) -> bool {
    let s = arg.trim().trim_matches('"');
    if s.is_empty() || s.starts_with('-') {
        return false;
    }
    let b = s.as_bytes();
    let has_drive =
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    let is_unc = s.starts_with(r"\\");
    has_drive || is_unc || Path::new(s).exists()
}

fn notify_shell_assoc_changed() {
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null());
    }
}

unsafe fn reg_write_sz(hkey: HKEY, name: Option<&str>, val: &str) -> Result<(), u32> {
    let wide_v = wide(val);
    let bytes = std::slice::from_raw_parts(wide_v.as_ptr() as *const u8, wide_v.len() * 2);
    let name_w = name.map(wide);
    let name_ptr = name_w.as_ref().map_or(null(), |v| v.as_ptr());
    let rc = RegSetValueExW(hkey, name_ptr, 0, REG_SZ, bytes.as_ptr(), bytes.len() as u32);
    if rc == 0 {
        Ok(())
    } else {
        Err(rc)
    }
}

unsafe fn reg_create_key(subkey: &str) -> Result<HKEY, u32> {
    let sub_w = wide(subkey);
    let mut hkey: HKEY = null_mut();
    let rc = RegCreateKeyExW(
        HKEY_CURRENT_USER,
        sub_w.as_ptr(),
        0,
        null(),
        0,
        KEY_WRITE,
        null(),
        &mut hkey,
        null_mut(),
    );
    if rc == 0 {
        Ok(hkey)
    } else {
        Err(rc)
    }
}

unsafe fn reg_key_exists(subkey: &str) -> bool {
    let sub_w = wide(subkey);
    let mut hkey: HKEY = null_mut();
    let rc = RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_READ, &mut hkey);
    if rc == 0 {
        RegCloseKey(hkey);
        true
    } else {
        false
    }
}

unsafe fn reg_value_exists(subkey: &str, name: &str) -> bool {
    let sub_w = wide(subkey);
    let mut hkey: HKEY = null_mut();
    if RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
        return false;
    }
    let name_w = wide(name);
    let mut cb: u32 = 0;
    let rc = RegQueryValueExW(hkey, name_w.as_ptr(), null(), null_mut(), null_mut(), &mut cb);
    RegCloseKey(hkey);
    rc == 0
}

unsafe fn reg_delete_tree_ignore_missing(subkey: &str) -> Result<(), u32> {
    let sub_w = wide(subkey);
    let rc = RegDeleteTreeW(HKEY_CURRENT_USER, sub_w.as_ptr());
    if rc == 0 || rc == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(rc)
    }
}

unsafe fn reg_delete_value_ignore_missing(subkey: &str, name: &str) -> Result<(), u32> {
    let sub_w = wide(subkey);
    let mut hkey: HKEY = null_mut();
    let rc = RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_SET_VALUE, &mut hkey);
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if rc != 0 {
        return Err(rc);
    }
    let name_w = wide(name);
    let drc = RegDeleteValueW(hkey, name_w.as_ptr());
    RegCloseKey(hkey);
    if drc == 0 || drc == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(drc)
    }
}

pub fn is_file_assoc_registered() -> bool {
    unsafe {
        reg_value_exists(REGISTERED_APPS_KEY, "Lighthing")
            && reg_key_exists(&format!(r"{PROG_ID_KEY}\shell\open\command"))
    }
}

pub fn set_file_assoc_registered(enabled: bool, is_zh: bool) -> Result<(), u32> {
    unsafe {
        if !enabled {
            reg_delete_value_ignore_missing(REGISTERED_APPS_KEY, "Lighthing")?;
            reg_delete_tree_ignore_missing(CAPABILITIES_KEY)?;
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, wide(APP_ROOT_KEY).as_ptr());
            reg_delete_tree_ignore_missing(PROG_ID_KEY)?;
            reg_delete_tree_ignore_missing(APP_EXE_KEY)?;
            for ext in default_media_exts() {
                let key = format!(r"Software\Classes\.{ext}\OpenWithProgids");
                reg_delete_value_ignore_missing(&key, PROG_ID)?;
            }
            notify_shell_assoc_changed();
            return Ok(());
        }

        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("lighthing-gui.exe"));
        let exe_str = exe.display().to_string();
        let exe_dir = exe
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let cmd_val = build_open_file_command(&exe);
        let icon_val = build_icon_value(&exe);
        let open_label = if is_zh {
            "用 Lighthing 预览打开"
        } else {
            "Open in Lighthing"
        };
        let prog_label = if is_zh {
            "Lighthing 媒体预览"
        } else {
            "Lighthing Media Preview"
        };
        let app_desc = if is_zh {
            "极速文件搜索与目录级视频/图片即时预览器"
        } else {
            "Fast file search and instant directory media previewer (videos & images)"
        };

        // 1. HKCU\Software\Classes\Applications\lighthing-gui.exe
        {
            let h = reg_create_key(APP_EXE_KEY)?;
            let res = reg_write_sz(h, Some("FriendlyAppName"), "Lighthing")
                .and_then(|_| reg_write_sz(h, Some("ApplicationCompany"), "Zou Yao"));
            RegCloseKey(h);
            res?;

            let h_ico = reg_create_key(&format!(r"{APP_EXE_KEY}\DefaultIcon"))?;
            let r_ico = reg_write_sz(h_ico, None, &icon_val);
            RegCloseKey(h_ico);
            r_ico?;

            let h_open = reg_create_key(&format!(r"{APP_EXE_KEY}\shell\open"))?;
            let r_open = reg_write_sz(h_open, None, open_label)
                .and_then(|_| reg_write_sz(h_open, Some("FriendlyAppName"), "Lighthing"))
                .and_then(|_| reg_write_sz(h_open, Some("Icon"), &icon_val));
            RegCloseKey(h_open);
            r_open?;

            let h_cmd = reg_create_key(&format!(r"{APP_EXE_KEY}\shell\open\command"))?;
            let r_cmd = reg_write_sz(h_cmd, None, &cmd_val);
            RegCloseKey(h_cmd);
            r_cmd?;

            let h_types = reg_create_key(&format!(r"{APP_EXE_KEY}\SupportedTypes"))?;
            let mut r_types = Ok(());
            for ext in default_media_exts() {
                let dot_ext = format!(".{ext}");
                if let Err(e) = reg_write_sz(h_types, Some(&dot_ext), "") {
                    r_types = Err(e);
                    break;
                }
            }
            RegCloseKey(h_types);
            r_types?;
        }

        // 2. HKCU\Software\Classes\Lighthing.MediaPreview
        {
            let h = reg_create_key(PROG_ID_KEY)?;
            let r = reg_write_sz(h, None, prog_label);
            RegCloseKey(h);
            r?;

            let h_ico = reg_create_key(&format!(r"{PROG_ID_KEY}\DefaultIcon"))?;
            let r_ico = reg_write_sz(h_ico, None, &icon_val);
            RegCloseKey(h_ico);
            r_ico?;

            let h_open = reg_create_key(&format!(r"{PROG_ID_KEY}\shell\open"))?;
            let r_open = reg_write_sz(h_open, None, open_label)
                .and_then(|_| reg_write_sz(h_open, Some("Icon"), &icon_val));
            RegCloseKey(h_open);
            r_open?;

            let h_cmd = reg_create_key(&format!(r"{PROG_ID_KEY}\shell\open\command"))?;
            let r_cmd = reg_write_sz(h_cmd, None, &cmd_val);
            RegCloseKey(h_cmd);
            r_cmd?;
        }

        // 3. HKCU\Software\Classes\.<ext>\OpenWithProgids
        for ext in default_media_exts() {
            let key = format!(r"Software\Classes\.{ext}\OpenWithProgids");
            let h = reg_create_key(&key)?;
            let r = reg_write_sz(h, Some(PROG_ID), "");
            RegCloseKey(h);
            r?;
        }

        // 4. HKCU\Software\Lighthing\Capabilities
        {
            let h = reg_create_key(CAPABILITIES_KEY)?;
            let r = reg_write_sz(h, Some("ApplicationName"), "Lighthing")
                .and_then(|_| reg_write_sz(h, Some("ApplicationDescription"), app_desc))
                .and_then(|_| reg_write_sz(h, Some("ApplicationIcon"), &icon_val));
            RegCloseKey(h);
            r?;

            let h_fa = reg_create_key(&format!(r"{CAPABILITIES_KEY}\FileAssociations"))?;
            let mut r_fa = Ok(());
            for ext in default_media_exts() {
                let dot_ext = format!(".{ext}");
                if let Err(e) = reg_write_sz(h_fa, Some(&dot_ext), PROG_ID) {
                    r_fa = Err(e);
                    break;
                }
            }
            RegCloseKey(h_fa);
            r_fa?;
        }

        // 5. HKCU\Software\RegisteredApplications
        {
            let h = reg_create_key(REGISTERED_APPS_KEY)?;
            let r = reg_write_sz(h, Some("Lighthing"), CAPABILITIES_KEY);
            RegCloseKey(h);
            r?;
        }

        // 6. HKCU\Software\Microsoft\Windows\CurrentVersion\App Paths\lighthing-gui.exe
        {
            let h = reg_create_key(APP_PATHS_KEY)?;
            let r = reg_write_sz(h, None, &exe_str)
                .and_then(|_| reg_write_sz(h, Some("Path"), &exe_dir));
            RegCloseKey(h);
            r?;
        }

        notify_shell_assoc_changed();
        Ok(())
    }
}

pub fn is_media_context_menu_enabled() -> bool {
    unsafe {
        reg_key_exists(&format!(
            r"Software\Classes\SystemFileAssociations\.mp4\shell\{MEDIA_CTX_VERB}\command"
        ))
    }
}

pub fn set_media_context_menu(enabled: bool, is_zh: bool) -> Result<(), u32> {
    unsafe {
        if !enabled {
            for ext in default_media_exts() {
                let sub = format!(
                    r"Software\Classes\SystemFileAssociations\.{ext}\shell\{MEDIA_CTX_VERB}"
                );
                reg_delete_tree_ignore_missing(&sub)?;
            }
            notify_shell_assoc_changed();
            return Ok(());
        }

        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("lighthing-gui.exe"));
        let cmd_val = build_open_file_command(&exe);
        let icon_val = build_icon_value(&exe);
        let label = if is_zh {
            "用 Lighthing 预览"
        } else {
            "Preview in Lighthing"
        };

        for ext in default_media_exts() {
            let base = format!(
                r"Software\Classes\SystemFileAssociations\.{ext}\shell\{MEDIA_CTX_VERB}"
            );
            let h = reg_create_key(&base)?;
            let r = reg_write_sz(h, None, label)
                .and_then(|_| reg_write_sz(h, Some("Icon"), &icon_val));
            RegCloseKey(h);
            r?;

            let h_cmd = reg_create_key(&format!(r"{base}\command"))?;
            let r_cmd = reg_write_sz(h_cmd, None, &cmd_val);
            RegCloseKey(h_cmd);
            r_cmd?;
        }

        notify_shell_assoc_changed();
        Ok(())
    }
}

pub fn open_windows_default_apps_settings(hwnd: HWND) {
    let verb = wide("open");
    let target = wide("ms-settings:defaultapps");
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

pub fn is_self_default_open_handler(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return false;
    };
    if ext.is_empty() {
        return false;
    }
    let dot_ext = format!(".{ext}");
    let w_ext = wide(&dot_ext);
    let w_verb = wide("open");
    let mut cch: u32 = 512;
    let mut buf = vec![0u16; cch as usize];
    let assoc_exe = unsafe {
        let hr = AssocQueryStringW(
            ASSOCF_NONE,
            ASSOCSTR_EXECUTABLE,
            w_ext.as_ptr(),
            w_verb.as_ptr(),
            buf.as_mut_ptr(),
            &mut cch,
        );
        if hr < 0 {
            return false;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end]).trim().to_string()
    };
    if assoc_exe.is_empty() {
        return false;
    }
    let assoc_path = Path::new(&assoc_exe);
    if assoc_path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("lighthing-gui.exe"))
    {
        return true;
    }
    if let Ok(cur_exe) = std::env::current_exe() {
        let norm_assoc = normalize_external_path(assoc_path);
        let norm_cur = normalize_external_path(&cur_exe);
        return norm_assoc
            .to_string_lossy()
            .eq_ignore_ascii_case(&norm_cur.to_string_lossy());
    }
    false
}

pub fn open_with_dialog(hwnd: HWND, full_path: &str) {
    let verb = wide("open");
    let exe = wide("rundll32.exe");
    let params = wide(&format!("shell32.dll,OpenAs_RunDLL {full_path}"));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::{classify_preview_kind, PreviewKind};
    use std::collections::HashSet;

    #[test]
    fn default_media_extensions_are_unique_lowercase_and_previewable() {
        let mut seen = HashSet::new();
        for &ext in DEFAULT_VIDEO_EXTS {
            assert!(!ext.is_empty());
            assert!(!ext.starts_with('.'));
            assert_eq!(ext, ext.to_ascii_lowercase());
            assert!(seen.insert(ext), "duplicate video ext: {ext}");
            let sample = format!(r"C:\media\sample.{ext}");
            assert_eq!(
                classify_preview_kind(Path::new(&sample), false),
                PreviewKind::Video,
                "expected Video preview for .{ext}"
            );
        }
        for &ext in DEFAULT_IMAGE_EXTS {
            assert!(!ext.is_empty());
            assert!(!ext.starts_with('.'));
            assert_eq!(ext, ext.to_ascii_lowercase());
            assert!(seen.insert(ext), "duplicate image ext: {ext}");
            let sample = format!(r"C:\media\sample.{ext}");
            assert_eq!(
                classify_preview_kind(Path::new(&sample), false),
                PreviewKind::Image,
                "expected Image preview for .{ext}"
            );
        }
    }

    #[test]
    fn command_icon_and_parent_dir_query_formatting() {
        let exe = Path::new(r"C:\Program Files\Lighthing\lighthing-gui.exe");
        assert_eq!(
            build_open_file_command(exe),
            "\"C:\\Program Files\\Lighthing\\lighthing-gui.exe\" --open-file \"%1\""
        );
        assert_eq!(
            build_icon_value(exe),
            r"C:\Program Files\Lighthing\lighthing-gui.exe,0"
        );

        assert_eq!(
            build_parent_dir_query(Path::new(r"D:\Videos")),
            r"parent:D:\Videos"
        );
        assert_eq!(
            build_parent_dir_query(Path::new(r"D:\Videos\")),
            r"parent:D:\Videos"
        );
        assert_eq!(
            build_parent_dir_query(Path::new(r"D:/My Videos/Sub (1)/")),
            r#"parent:"D:\My Videos\Sub (1)""#
        );
        assert_eq!(
            build_parent_dir_query(Path::new(r"\\?\D:\My Videos\")),
            r#"parent:"D:\My Videos""#
        );
        assert_eq!(
            build_parent_dir_query(Path::new(r"C:\")),
            r"parent:C:\"
        );
        assert_eq!(
            build_parent_dir_query(Path::new(r"C:")),
            r"parent:C:\"
        );
    }

    #[test]
    fn external_path_arg_detection() {
        assert!(looks_like_external_path_arg(r"D:\Videos\a.mp4"));
        assert!(looks_like_external_path_arg(r#""D:\My Videos\a.mp4""#));
        assert!(looks_like_external_path_arg(r"D:/Videos/a.mp4"));
        assert!(looks_like_external_path_arg(r"\\server\share\a.mp4"));
        assert!(!looks_like_external_path_arg("--query"));
        assert!(!looks_like_external_path_arg("-h"));
        assert!(!looks_like_external_path_arg(""));
        assert!(!looks_like_external_path_arg("   "));
    }
}
