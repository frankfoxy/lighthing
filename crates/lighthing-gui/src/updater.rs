use std::cell::RefCell;
use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Once};

use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, SetBkColor, SetTextColor, HBRUSH, HDC, HFONT,
};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_INTERNET_SCHEME_HTTPS,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{PBM_SETPOS, PBM_SETRANGE32, PROGRESS_CLASSW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, LoadCursorW, MoveWindow,
    PostMessageW, RegisterClassExW, SendMessageW, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowTextW, ShowWindow, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CREATESTRUCTW, CS_HREDRAW,
    CS_VREDRAW, ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY, GWLP_USERDATA, IDC_ARROW, SW_SHOW,
    WM_APP, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_ERASEBKGND, WM_NCDESTROY, WM_SIZE, WNDCLASSEXW,
    WS_BORDER,
    WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW, WS_SYSMENU, WS_TABSTOP,
    WS_THICKFRAME, WS_VISIBLE, WS_VSCROLL,
};

use crate::config::HighlightStyle;
use crate::dialogs::{
    center_on_parent, clone_window_rc, find_existing_dialog, register_modeless_hwnd,
    take_window_rc, unregister_modeless_hwnd,
};
use crate::i18n::I18n;
use crate::theme::{
    apply_control_theme, apply_window_dark_mode, create_ui_font, create_ui_font_bold_sized,
    load_app_icon, scale, wide, window_dpi, ThemePalette,
};

pub const GITHUB_OWNER: &str = "frankfoxy";
pub const GITHUB_REPO: &str = "lighthing";
pub const GITHUB_RELEASES_API: &str =
    "https://api.github.com/repos/frankfoxy/lighthing/releases/latest";

pub const WM_UPDATE_CHECK_DONE: u32 = WM_APP + 24;
pub const WM_UPDATE_READY_RESTART: u32 = WM_APP + 25;

const WM_UPD_PROGRESS: u32 = WM_APP + 70;
const WM_UPD_FAILED: u32 = WM_APP + 71;
const WM_UPD_DONE: u32 = WM_APP + 72;

const WM_CTLCOLOREDIT: u32 = 0x0133;
const WM_CTLCOLORBTN: u32 = 0x0135;
const WM_CTLCOLORDLG: u32 = 0x0136;
const WM_CTLCOLORSTATIC: u32 = 0x0138;
const WM_SETFONT: u32 = 0x0030;
const WM_GETMINMAXINFO: u32 = 0x0024;
const EM_SETMARGINS: u32 = 0x00D3;
const EC_LEFTMARGIN: usize = 0x0001;
const EC_RIGHTMARGIN: usize = 0x0002;
const SW_SHOWNORMAL: i32 = 1;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const ID_UPD_TITLE: usize = 701;
const ID_UPD_META: usize = 702;
const ID_UPD_EDIT: usize = 703;
const ID_UPD_STATUS: usize = 704;
const ID_UPD_PROGRESS: usize = 705;
const ID_UPD_BTN_INSTALL: usize = 706;
const ID_UPD_BTN_GITHUB: usize = 707;
const ID_UPD_BTN_LATER: usize = 708;

static REG_UPD_CLS: Once = Once::new();

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReleaseChangelog {
    pub features: Vec<String>,
    pub fixes: Vec<String>,
    pub enhancements: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateAsset {
    pub name: String,
    pub download_url: String,
    pub size: u64,
    pub is_zip: bool,
}

#[derive(Clone, Debug)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub version: String,
    #[allow(dead_code)]
    pub name: String,
    pub published_at: String,
    pub html_url: String,
    pub changelog: ReleaseChangelog,
    pub asset: Option<UpdateAsset>,
}

#[derive(Debug)]
pub enum UpdateCheckOutcome {
    Available(Box<ReleaseInfo>),
    UpToDate { latest_tag: String },
    Error(String),
}

pub struct UpdateCheckResult {
    pub manual: bool,
    pub outcome: UpdateCheckOutcome,
}

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let cleaned = raw.trim().trim_start_matches(['v', 'V']);
    let core = cleaned.split(['-', '+']).next()?.trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    Some((major, minor, patch))
}

fn has_prerelease_suffix(raw: &str) -> bool {
    let cleaned = raw.trim().trim_start_matches(['v', 'V']);
    cleaned.split('+').next().is_some_and(|s| s.contains('-'))
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let (Some(curr), Some(cand)) = (parse_semver(current), parse_semver(candidate)) else {
        return false;
    };
    if cand > curr {
        return true;
    }
    if cand == curr {
        return has_prerelease_suffix(current) && !has_prerelease_suffix(candidate);
    }
    false
}

fn strip_md_inline(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.trim().chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '[' {
            if let Some(close_br) = chars[i + 1..].iter().position(|&c| c == ']') {
                let br_end = i + 1 + close_br;
                if br_end + 1 < chars.len() && chars[br_end + 1] == '(' {
                    if let Some(close_pr) = chars[br_end + 2..].iter().position(|&c| c == ')') {
                        for &c in &chars[i + 1..br_end] {
                            out.push(c);
                        }
                        i = br_end + 2 + close_pr + 1;
                        continue;
                    }
                }
            }
        }
        if i + 1 < chars.len()
            && ((chars[i] == '*' && chars[i + 1] == '*')
                || (chars[i] == '_' && chars[i + 1] == '_'))
        {
            i += 2;
            continue;
        }
        if chars[i] == '`' {
            i += 1;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LogSection {
    None,
    Features,
    Fixes,
    Enhancements,
    Ignore,
}

fn classify_heading(line: &str) -> Option<LogSection> {
    let trimmed = line.trim();
    let heading_text = if trimmed.starts_with('#') {
        trimmed.trim_start_matches('#').trim()
    } else if (trimmed.starts_with("**") && trimmed.ends_with("**") && trimmed.len() > 4)
        || trimmed.ends_with(':')
        || trimmed.ends_with('：')
    {
        trimmed.trim_end_matches([':', '：', '*']).trim_start_matches('*').trim()
    } else {
        return None;
    };
    if heading_text.is_empty() {
        return None;
    }
    let low = heading_text.to_ascii_lowercase();
    if low.contains("new feature")
        || low.contains("feature")
        || low.contains("what's new")
        || low == "added"
        || heading_text.contains("新特性")
        || heading_text.contains("新功能")
        || heading_text.contains("新增")
    {
        return Some(LogSection::Features);
    }
    if low.contains("bugfix")
        || low.contains("bug fix")
        || low.contains("fixes")
        || low == "fix"
        || low == "fixed"
        || heading_text.contains("修复")
        || heading_text.contains("缺陷")
    {
        return Some(LogSection::Fixes);
    }
    if low.contains("enhancement")
        || low.contains("improvement")
        || low.contains("perf")
        || low.contains("optimiz")
        || low.contains("changed")
        || low.contains("polish")
        || heading_text.contains("增强")
        || heading_text.contains("优化")
        || heading_text.contains("改进")
        || heading_text.contains("性能")
    {
        return Some(LogSection::Enhancements);
    }
    if low.contains("download")
        || low.contains("checksum")
        || low.contains("sha256")
        || low.contains("asset")
        || heading_text.contains("下载")
        || heading_text.contains("校验")
    {
        return Some(LogSection::Ignore);
    }
    None
}

fn strip_bullet_prefix(line: &str) -> Option<&str> {
    let t = line.trim_start();
    if let Some(rest) = t
        .strip_prefix("- ")
        .or_else(|| t.strip_prefix("* "))
        .or_else(|| t.strip_prefix("• "))
        .or_else(|| t.strip_prefix("+ "))
    {
        return Some(rest.trim());
    }
    let bytes = t.as_bytes();
    let mut digits = 0usize;
    while digits < bytes.len() && bytes[digits].is_ascii_digit() {
        digits += 1;
    }
    if digits > 0 && digits + 1 < bytes.len() && bytes[digits] == b'.' && bytes[digits + 1] == b' '
    {
        return Some(t[digits + 2..].trim());
    }
    None
}

fn classify_unheaded_item(text: &str) -> LogSection {
    let low = text.to_ascii_lowercase();
    if low.starts_with("feat")
        || low.starts_with("[feat")
        || low.starts_with("add ")
        || low.starts_with("added ")
        || low.starts_with("new:")
        || text.starts_with("[新增]")
        || text.starts_with("[新特性]")
        || text.starts_with("新增")
    {
        LogSection::Features
    } else if low.starts_with("fix")
        || low.starts_with("[fix")
        || low.starts_with("bug")
        || text.starts_with("[修复]")
        || text.starts_with("修复")
        || text.starts_with("解决")
    {
        LogSection::Fixes
    } else {
        LogSection::Enhancements
    }
}

pub fn parse_release_changelog(body: &str) -> ReleaseChangelog {
    let mut cl = ReleaseChangelog::default();
    let mut section = LogSection::None;

    for raw_line in body.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with("---") || trimmed.starts_with("```") {
            continue;
        }
        if let Some(sec) = classify_heading(trimmed) {
            section = sec;
            continue;
        }
        if section == LogSection::Ignore {
            continue;
        }
        let item_raw = strip_bullet_prefix(trimmed).unwrap_or(trimmed);
        // Ignore raw markdown table separators or bare SHA256 hashes.
        if item_raw.starts_with('|')
            || (item_raw.len() >= 64
                && item_raw.split_whitespace().next().is_some_and(|tok| {
                    tok.len() == 64 && tok.bytes().all(|b| b.is_ascii_hexdigit())
                }))
        {
            continue;
        }
        let cleaned = strip_md_inline(item_raw);
        if cleaned.is_empty() {
            continue;
        }
        let target = match section {
            LogSection::Features => LogSection::Features,
            LogSection::Fixes => LogSection::Fixes,
            LogSection::Enhancements => LogSection::Enhancements,
            LogSection::None => classify_unheaded_item(&cleaned),
            LogSection::Ignore => continue,
        };
        match target {
            LogSection::Features => cl.features.push(cleaned),
            LogSection::Fixes => cl.fixes.push(cleaned),
            LogSection::Enhancements => cl.enhancements.push(cleaned),
            LogSection::None | LogSection::Ignore => {}
        }
    }
    cl
}

pub fn format_changelog_for_edit(cl: &ReleaseChangelog, i18n: &I18n) -> String {
    let mut out = String::new();
    let sections = [
        (i18n.t("upd.cat.features"), &cl.features),
        (i18n.t("upd.cat.fixes"), &cl.fixes),
        (i18n.t("upd.cat.enhancements"), &cl.enhancements),
    ];
    let mut wrote_any = false;
    for (title, items) in sections {
        if items.is_empty() {
            continue;
        }
        if wrote_any {
            out.push_str("\r\n");
        }
        wrote_any = true;
        out.push_str("■ ");
        out.push_str(title);
        out.push_str("\r\n");
        for item in items {
            out.push_str("  • ");
            out.push_str(item);
            out.push_str("\r\n");
        }
    }
    if !wrote_any {
        out.push_str(i18n.t("upd.no_notes"));
    }
    out
}

fn select_windows_asset(assets: &[serde_json::Value]) -> Option<UpdateAsset> {
    let mut candidates: Vec<(i32, UpdateAsset)> = Vec::new();
    for a in assets {
        let name = a.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
        let url = a
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let size = a.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        if name.is_empty() || url.is_empty() {
            continue;
        }
        let low = name.to_ascii_lowercase();
        if low.contains("arm64")
            || low.contains("x86")
            || low.contains("32bit")
            || low.contains("cli")
            || low.contains("setup")
            || low.contains("installer")
            || low.contains("uninstall")
        {
            continue;
        }
        if low.ends_with(".exe") {
            let score = if low.contains("lighthing-gui") {
                100
            } else if low.contains("lighthing") {
                85
            } else {
                50
            };
            candidates.push((
                score,
                UpdateAsset {
                    name: name.to_string(),
                    download_url: url.to_string(),
                    size,
                    is_zip: false,
                },
            ));
        } else if low.ends_with(".zip") {
            let score = if low.contains("win") && (low.contains("x64") || low.contains("64")) {
                70
            } else if low.contains("win") {
                60
            } else {
                40
            };
            candidates.push((
                score,
                UpdateAsset {
                    name: name.to_string(),
                    download_url: url.to_string(),
                    size,
                    is_zip: true,
                },
            ));
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates.into_iter().next().map(|(_, asset)| asset)
}

pub fn parse_github_release_json(json_str: &str) -> Result<ReleaseInfo, String> {
    let v: serde_json::Value =
        serde_json::from_str(json_str).map_err(|e| format!("Invalid release JSON: {e}"))?;
    if v.get("draft").and_then(|b| b.as_bool()).unwrap_or(false) {
        return Err("Latest release is a draft".to_string());
    }
    if v.get("prerelease")
        .and_then(|b| b.as_bool())
        .unwrap_or(false)
    {
        return Err("Latest release is a prerelease".to_string());
    }
    let tag_name = v
        .get("tag_name")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if tag_name.is_empty() || parse_semver(&tag_name).is_none() {
        return Err(format!("Invalid release tag_name: '{tag_name}'"));
    }
    let version = tag_name.trim_start_matches(['v', 'V']).to_string();
    let name = v
        .get("name")
        .and_then(|s| s.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&tag_name)
        .to_string();
    let published_raw = v
        .get("published_at")
        .and_then(|s| s.as_str())
        .unwrap_or("");
    let published_at = published_raw
        .split('T')
        .next()
        .unwrap_or(published_raw)
        .to_string();
    let html_url = v
        .get("html_url")
        .and_then(|s| s.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            format!("https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/tag/{tag_name}")
        });
    let body = v.get("body").and_then(|s| s.as_str()).unwrap_or("");
    let changelog = parse_release_changelog(body);
    let assets = v
        .get("assets")
        .and_then(|a| a.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let asset = select_windows_asset(assets);

    Ok(ReleaseInfo {
        tag_name,
        version,
        name,
        published_at,
        html_url,
        changelog,
        asset,
    })
}

fn format_bytes_human(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

unsafe fn open_winhttp_request(
    url: &str,
    extra_headers: &str,
    recv_timeout_ms: i32,
) -> Result<(WinHttpHandle, WinHttpHandle, WinHttpHandle, u32, u64), String> {
    let url_w = wide(url);
    let mut host_buf = vec![0u16; 256];
    let mut path_buf = vec![0u16; 2048];
    let mut comp: URL_COMPONENTS = std::mem::zeroed();
    comp.dwStructSize = std::mem::size_of::<URL_COMPONENTS>() as u32;
    comp.lpszHostName = host_buf.as_mut_ptr();
    comp.dwHostNameLength = host_buf.len() as u32;
    comp.lpszUrlPath = path_buf.as_mut_ptr();
    comp.dwUrlPathLength = path_buf.len() as u32;

    if WinHttpCrackUrl(url_w.as_ptr(), 0, 0, &mut comp) == 0 {
        return Err(format!("WinHttpCrackUrl failed (err {})", GetLastError()));
    }
    let host = String::from_utf16_lossy(&host_buf[..comp.dwHostNameLength as usize]);
    let path_str = String::from_utf16_lossy(&path_buf[..comp.dwUrlPathLength as usize]);
    let path = if path_str.is_empty() {
        String::from("/")
    } else {
        path_str
    };
    let is_https = comp.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS;
    if !is_https {
        return Err(String::from("Refusing non-HTTPS update URL"));
    }

    let agent = wide(&format!("Lighthing/{}", env!("LIGHTHING_APP_VERSION")));
    let mut h_sess_raw = WinHttpOpen(
        agent.as_ptr(),
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        null(),
        null(),
        0,
    );
    if h_sess_raw.is_null() {
        h_sess_raw = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            null(),
            null(),
            0,
        );
    }
    if h_sess_raw.is_null() {
        return Err(format!("WinHttpOpen failed (err {})", GetLastError()));
    }
    let sess = WinHttpHandle(h_sess_raw);
    let _ = WinHttpSetTimeouts(sess.0, 8_000, 10_000, 15_000, recv_timeout_ms);

    let host_w = wide(&host);
    let h_conn_raw = WinHttpConnect(sess.0, host_w.as_ptr(), comp.nPort, 0);
    if h_conn_raw.is_null() {
        return Err(format!("WinHttpConnect failed (err {})", GetLastError()));
    }
    let conn = WinHttpHandle(h_conn_raw);

    let verb_w = wide("GET");
    let path_w = wide(&path);
    let flags = if is_https { WINHTTP_FLAG_SECURE } else { 0 };
    let h_req_raw = WinHttpOpenRequest(
        conn.0,
        verb_w.as_ptr(),
        path_w.as_ptr(),
        null(),
        null(),
        null(),
        flags,
    );
    if h_req_raw.is_null() {
        return Err(format!(
            "WinHttpOpenRequest failed (err {})",
            GetLastError()
        ));
    }
    let req = WinHttpHandle(h_req_raw);

    let redir_policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
    let _ = WinHttpSetOption(
        req.0,
        WINHTTP_OPTION_REDIRECT_POLICY,
        &redir_policy as *const _ as *const c_void,
        std::mem::size_of::<u32>() as u32,
    );

    let hdrs_w = wide(extra_headers);
    let hdr_ptr = if extra_headers.is_empty() {
        null()
    } else {
        hdrs_w.as_ptr()
    };
    let hdr_len = if extra_headers.is_empty() { 0 } else { u32::MAX };

    if WinHttpSendRequest(req.0, hdr_ptr, hdr_len, null(), 0, 0, 0) == 0 {
        return Err(format!(
            "Network request failed (WinHTTP err {})",
            GetLastError()
        ));
    }
    if WinHttpReceiveResponse(req.0, null_mut()) == 0 {
        return Err(format!(
            "Network response failed (WinHTTP err {})",
            GetLastError()
        ));
    }

    let mut status_code: u32 = 0;
    let mut status_sz: u32 = std::mem::size_of::<u32>() as u32;
    if WinHttpQueryHeaders(
        req.0,
        WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
        null(),
        &mut status_code as *mut _ as *mut c_void,
        &mut status_sz,
        null_mut(),
    ) == 0
    {
        return Err(format!(
            "Failed to read HTTP status (err {})",
            GetLastError()
        ));
    }

    let mut content_len: u64 = 0;
    let mut len_buf = [0u16; 32];
    let mut len_bytes = (len_buf.len() * std::mem::size_of::<u16>()) as u32;
    if WinHttpQueryHeaders(
        req.0,
        WINHTTP_QUERY_CONTENT_LENGTH,
        null(),
        len_buf.as_mut_ptr() as *mut c_void,
        &mut len_bytes,
        null_mut(),
    ) != 0
    {
        let chars = (len_bytes as usize) / 2;
        let s = String::from_utf16_lossy(&len_buf[..chars.min(len_buf.len())]);
        content_len = s.trim().trim_end_matches('\0').parse::<u64>().unwrap_or(0);
    }

    Ok((sess, conn, req, status_code, content_len))
}

fn http_get_text(url: &str) -> Result<String, String> {
    unsafe {
        let headers = "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n";
        let (_sess, _conn, req, status, _) = open_winhttp_request(url, headers, 20_000)?;
        if status == 404 {
            return Err("No GitHub release published yet (HTTP 404)".to_string());
        }
        if status == 403 || status == 429 {
            return Err(format!("GitHub API rate limit reached (HTTP {status})"));
        }
        if !(200..300).contains(&status) {
            return Err(format!("GitHub API returned HTTP {status}"));
        }

        let mut body = Vec::with_capacity(16 * 1024);
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            let mut read = 0u32;
            if WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut read)
                == 0
            {
                return Err(format!("WinHttpReadData failed (err {})", GetLastError()));
            }
            if read == 0 {
                break;
            }
            body.extend_from_slice(&buf[..read as usize]);
            if body.len() > 4 * 1024 * 1024 {
                return Err("Release API payload too large".to_string());
            }
        }
        String::from_utf8(body).map_err(|e| format!("Invalid UTF-8 response: {e}"))
    }
}

fn http_download_file<F>(
    url: &str,
    dest: &Path,
    expected_size: u64,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(u64, u64),
{
    const MAX_UPDATE_BYTES: u64 = 128 * 1024 * 1024;
    unsafe {
        let (_sess, _conn, req, status, header_len) =
            open_winhttp_request(url, "Accept: application/octet-stream\r\n", 60_000)?;
        if !(200..300).contains(&status) {
            return Err(format!("Download failed with HTTP {status}"));
        }
        if header_len > MAX_UPDATE_BYTES || expected_size > MAX_UPDATE_BYTES {
            return Err(String::from("Update payload exceeds 128 MiB limit"));
        }
        let total = if header_len > 0 { header_len } else { expected_size };

        let mut file =
            fs::File::create(dest).map_err(|e| format!("Cannot write update file: {e}"))?;
        let mut buf = vec![0u8; 32 * 1024];
        let mut downloaded = 0u64;
        let mut last_reported = 0u64;
        loop {
            if cancel.load(Ordering::Acquire) {
                drop(file);
                let _ = fs::remove_file(dest);
                return Err("Download cancelled".to_string());
            }
            let mut read = 0u32;
            if WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut read)
                == 0
            {
                let err = format!("Download interrupted (err {})", GetLastError());
                drop(file);
                let _ = fs::remove_file(dest);
                return Err(err);
            }
            if read == 0 {
                break;
            }
            if downloaded.saturating_add(read as u64) > MAX_UPDATE_BYTES {
                drop(file);
                let _ = fs::remove_file(dest);
                return Err(String::from("Update payload exceeds 128 MiB limit"));
            }
            if let Err(e) = file.write_all(&buf[..read as usize]) {
                drop(file);
                let _ = fs::remove_file(dest);
                return Err(format!("Disk write error: {e}"));
            }
            downloaded += read as u64;
            if downloaded - last_reported >= 64 * 1024 || (total > 0 && downloaded >= total) {
                last_reported = downloaded;
                on_progress(downloaded, total);
            }
        }
        if let Err(e) = file.flush() {
            drop(file);
            let _ = fs::remove_file(dest);
            return Err(format!("Disk flush error: {e}"));
        }
        on_progress(downloaded, total.max(downloaded));
        Ok(())
    }
}

pub fn cleanup_old_update_backup() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let old_path = exe.with_extension("exe.old");
    let new_path = exe.with_extension("exe.new");
    let _ = fs::remove_file(&old_path);
    let _ = fs::remove_file(&new_path);
    if let Some(dir) = exe.parent() {
        let tmp_dir = dir.join("lighthing-update-tmp");
        if tmp_dir.is_dir() {
            let _ = fs::remove_dir_all(&tmp_dir);
        }
        let _ = fs::remove_file(dir.join("lighthing-cli.exe.old"));
    }
}

fn find_file_recursive(dir: &Path, file_name_lower: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(found) = find_file_recursive(&p, file_name_lower) {
                return Some(found);
            }
        } else if p
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(file_name_lower))
        {
            return Some(p);
        }
    }
    None
}

fn validate_pe_magic(path: &Path, min_bytes: u64) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|e| format!("Cannot inspect update binary: {e}"))?;
    if meta.len() < min_bytes {
        return Err(format!(
            "Downloaded binary unexpectedly small ({} bytes)",
            meta.len()
        ));
    }
    let bytes = fs::read(path).map_err(|e| format!("Cannot read downloaded binary: {e}"))?;
    if !bytes.starts_with(b"MZ") {
        return Err("Downloaded file is not a valid Windows executable".to_string());
    }
    Ok(())
}

pub fn stage_and_swap_update(
    downloaded: &Path,
    is_zip: bool,
    current_exe: &Path,
) -> Result<PathBuf, String> {
    let exe_dir = current_exe
        .parent()
        .ok_or_else(|| "Cannot resolve executable directory".to_string())?;
    let tmp_dir = exe_dir.join("lighthing-update-tmp");
    let _ = fs::remove_dir_all(&tmp_dir);

    let (staged_gui, staged_cli) = if is_zip {
        let head = fs::read(downloaded)
            .map_err(|e| format!("Cannot read archive: {e}"))?;
        if head.len() < 10_000 || !head.starts_with(b"PK\x03\x04") {
            return Err("Downloaded package is not a valid ZIP archive".to_string());
        }
        fs::create_dir_all(&tmp_dir)
            .map_err(|e| format!("Cannot create staging directory: {e}"))?;
        let out = Command::new("tar.exe")
            .arg("-xf")
            .arg(downloaded)
            .arg("-C")
            .arg(&tmp_dir)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed to extract ZIP with tar.exe: {e}"))?;
        if !out.status.success() {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(format!(
                "ZIP extraction failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let gui = find_file_recursive(&tmp_dir, "lighthing-gui.exe")
            .ok_or_else(|| "ZIP archive missing lighthing-gui.exe".to_string())?;
        let cli = find_file_recursive(&tmp_dir, "lighthing-cli.exe");
        (gui, cli)
    } else {
        (downloaded.to_path_buf(), None)
    };

    validate_pe_magic(&staged_gui, 100 * 1024)?;

    let target_new = current_exe.with_extension("exe.new");
    let target_old = current_exe.with_extension("exe.old");
    let _ = fs::remove_file(&target_new);
    let _ = fs::remove_file(&target_old);

    fs::copy(&staged_gui, &target_new)
        .map_err(|e| format!("Cannot stage new executable (permission denied?): {e}"))?;

    if let Err(e) = fs::rename(current_exe, &target_old) {
        let _ = fs::remove_file(&target_new);
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(format!("Cannot replace running executable: {e}"));
    }

    if let Err(e) = fs::rename(&target_new, current_exe) {
        let _ = fs::rename(&target_old, current_exe);
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(format!("Failed finalizing executable swap: {e}"));
    }

    // Best-effort update sibling CLI binary if packaged together.
    if let Some(new_cli) = staged_cli {
        let cur_cli = exe_dir.join("lighthing-cli.exe");
        if cur_cli.is_file() && validate_pe_magic(&new_cli, 64 * 1024).is_ok() {
            let old_cli = exe_dir.join("lighthing-cli.exe.old");
            let _ = fs::remove_file(&old_cli);
            if fs::rename(&cur_cli, &old_cli).is_ok() && fs::copy(&new_cli, &cur_cli).is_err() {
                let _ = fs::rename(&old_cli, &cur_cli);
            }
        }
    }

    let _ = fs::remove_dir_all(&tmp_dir);
    Ok(current_exe.to_path_buf())
}

pub fn spawn_update_check(hwnd_main: HWND, current_version: &'static str, manual: bool) {
    let hwnd_raw = hwnd_main as isize;
    std::thread::spawn(move || {
        let outcome = match http_get_text(GITHUB_RELEASES_API) {
            Ok(json) => match parse_github_release_json(&json) {
                Ok(info) => {
                    if is_newer_version(current_version, &info.version) {
                        UpdateCheckOutcome::Available(Box::new(info))
                    } else {
                        UpdateCheckOutcome::UpToDate {
                            latest_tag: info.tag_name,
                        }
                    }
                }
                Err(e) => UpdateCheckOutcome::Error(e),
            },
            Err(e) => UpdateCheckOutcome::Error(e),
        };
        let boxed = Box::new(UpdateCheckResult { manual, outcome });
        let raw = Box::into_raw(boxed);
        unsafe {
            if PostMessageW(
                hwnd_raw as HWND,
                WM_UPDATE_CHECK_DONE,
                0,
                raw as LPARAM,
            ) == 0
            {
                drop(Box::from_raw(raw));
            }
        }
    });
}

fn post_boxed_to_atomic<T>(slot: &AtomicIsize, msg: u32, wparam: WPARAM, val: T) {
    let raw_hwnd = slot.load(Ordering::Acquire);
    if raw_hwnd == 0 {
        return;
    }
    let raw = Box::into_raw(Box::new(val));
    unsafe {
        if PostMessageW(raw_hwnd as HWND, msg, wparam, raw as LPARAM) == 0 {
            drop(Box::from_raw(raw));
        }
    }
}

fn sanitize_update_tag(tag: &str) -> String {
    let cleaned: String = tag
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    if cleaned.is_empty() || cleaned.contains("..") {
        String::from("latest")
    } else {
        cleaned
    }
}

struct UpdateDlgState {
    owner: HWND,
    hwnd: HWND,
    hwnd_atomic: Arc<AtomicIsize>,
    dark: bool,
    pal: ThemePalette,
    i18n: I18n,
    info: ReleaseInfo,
    font: HFONT,
    font_title: HFONT,
    brush_bg: HBRUSH,
    brush_edit: HBRUSH,
    hwnd_title: HWND,
    hwnd_meta: HWND,
    hwnd_edit: HWND,
    hwnd_status: HWND,
    hwnd_prog: HWND,
    hwnd_install: HWND,
    hwnd_github: HWND,
    hwnd_later: HWND,
    busy: bool,
    cancel: Arc<AtomicBool>,
}

impl Drop for UpdateDlgState {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        unsafe {
            for f in [self.font, self.font_title] {
                if !f.is_null() {
                    let _ = DeleteObject(f as _);
                }
            }
            for b in [self.brush_bg, self.brush_edit] {
                if !b.is_null() {
                    let _ = DeleteObject(b as _);
                }
            }
        }
    }
}

fn open_url_in_browser(hwnd: HWND, url: &str) {
    unsafe {
        let op = wide("open");
        let target = wide(url);
        let _ = ShellExecuteW(
            hwnd,
            op.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        );
    }
}

unsafe fn layout_update_dlg(st: &UpdateDlgState) {
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(st.hwnd, &mut rc);
    let w = (rc.right - rc.left).max(400);
    let h = (rc.bottom - rc.top).max(320);
    let dpi = window_dpi(st.hwnd);
    let pad = scale(16, dpi);
    let inner_w = w - pad * 2;
    let btn_w = scale(116, dpi);
    let btn_h = scale(28, dpi);
    let gap = scale(8, dpi);

    MoveWindow(st.hwnd_title, pad, pad, inner_w, scale(24, dpi), 1);
    MoveWindow(
        st.hwnd_meta,
        pad,
        pad + scale(26, dpi),
        inner_w,
        scale(18, dpi),
        1,
    );

    let edit_top = pad + scale(52, dpi);
    let bottom_block = scale(100, dpi);
    let edit_h = (h - edit_top - bottom_block).max(scale(140, dpi));
    MoveWindow(st.hwnd_edit, pad, edit_top, inner_w, edit_h, 1);

    let status_y = edit_top + edit_h + scale(10, dpi);
    MoveWindow(st.hwnd_status, pad, status_y, inner_w, scale(18, dpi), 1);

    let prog_y = status_y + scale(22, dpi);
    MoveWindow(st.hwnd_prog, pad, prog_y, inner_w, scale(12, dpi), 1);

    let btn_y = h - pad - btn_h;
    MoveWindow(
        st.hwnd_later,
        w - pad - btn_w,
        btn_y,
        btn_w,
        btn_h,
        1,
    );
    MoveWindow(
        st.hwnd_github,
        w - pad - btn_w * 2 - gap,
        btn_y,
        btn_w + scale(12, dpi),
        btn_h,
        1,
    );
    MoveWindow(
        st.hwnd_install,
        pad,
        btn_y,
        btn_w + scale(16, dpi),
        btn_h,
        1,
    );
}

fn start_self_update_worker(st: &mut UpdateDlgState) {
    let Some(asset) = st.info.asset.clone() else {
        return;
    };
    st.busy = true;
    st.cancel.store(false, Ordering::Release);
    unsafe {
        EnableWindow(st.hwnd_install, 0);
        SetWindowTextW(st.hwnd_later, wide(st.i18n.t("upd.btn.cancel")).as_ptr());
        SetWindowTextW(
            st.hwnd_status,
            wide(&st.i18n.tf("upd.status.downloading_unknown", &[("done", "0 KB")])).as_ptr(),
        );
        SendMessageW(st.hwnd_prog, PBM_SETPOS, 0, 0);
    }

    let hwnd_atomic = Arc::clone(&st.hwnd_atomic);
    let cancel = Arc::clone(&st.cancel);
    let i18n = st.i18n.clone();
    let tag = sanitize_update_tag(&st.info.tag_name);

    std::thread::spawn(move || {
        let Ok(current_exe) = std::env::current_exe() else {
            post_boxed_to_atomic(
                &hwnd_atomic,
                WM_UPD_FAILED,
                0,
                "Cannot resolve current executable path".to_string(),
            );
            return;
        };

        let ext = if asset.is_zip { "zip" } else { "exe" };
        let download_path = std::env::temp_dir().join(format!("lighthing-update-{tag}.{ext}"));

        let dl_res = http_download_file(
            &asset.download_url,
            &download_path,
            asset.size,
            &cancel,
            |done, total| {
                let permille = if total > 0 {
                    ((done.saturating_mul(1000)) / total).min(1000) as usize
                } else {
                    0
                };
                let status = if total > 0 {
                    let pct = format!("{}%", permille / 10);
                    let done_s = format_bytes_human(done);
                    let total_s = format_bytes_human(total);
                    i18n.tf(
                        "upd.status.downloading",
                        &[("done", &done_s), ("total", &total_s), ("pct", &pct)],
                    )
                } else {
                    let done_s = format_bytes_human(done);
                    i18n.tf("upd.status.downloading_unknown", &[("done", &done_s)])
                };
                post_boxed_to_atomic(&hwnd_atomic, WM_UPD_PROGRESS, permille, status);
            },
        );

        if let Err(err) = dl_res {
            post_boxed_to_atomic(&hwnd_atomic, WM_UPD_FAILED, 0, err);
            return;
        }
        if cancel.load(Ordering::Acquire) {
            let _ = fs::remove_file(&download_path);
            post_boxed_to_atomic(&hwnd_atomic, WM_UPD_FAILED, 0, "Download cancelled".to_string());
            return;
        }

        post_boxed_to_atomic(
            &hwnd_atomic,
            WM_UPD_PROGRESS,
            1000,
            i18n.t("upd.status.installing").to_string(),
        );

        match stage_and_swap_update(&download_path, asset.is_zip, &current_exe) {
            Ok(exe_path) => {
                let _ = fs::remove_file(&download_path);
                post_boxed_to_atomic(&hwnd_atomic, WM_UPD_DONE, 0, exe_path);
            }
            Err(err) => {
                let _ = fs::remove_file(&download_path);
                post_boxed_to_atomic(&hwnd_atomic, WM_UPD_FAILED, 0, err);
            }
        }
    });
}

unsafe extern "system" fn update_dlg_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if msg == WM_CREATE {
            let cs = &*(lparam as *const CREATESTRUCTW);
            let slot = cs.lpCreateParams as *mut Option<Rc<RefCell<UpdateDlgState>>>;
            let Some(rc) = (!slot.is_null()).then(|| (*slot).take()).flatten() else {
                return -1;
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(Rc::clone(&rc)) as isize);

            let dpi = window_dpi(hwnd);
            let (
                dark,
                font,
                font_title,
                heading,
                meta,
                notes_text,
                status_text,
                has_asset,
                btn_install,
                btn_github,
                btn_later,
            ) = {
                let mut st = rc.borrow_mut();
                st.hwnd = hwnd;
                st.hwnd_atomic.store(hwnd as isize, Ordering::Release);
                st.font = create_ui_font(dpi);
                st.font_title = create_ui_font_bold_sized(dpi, 12);
                st.brush_bg = CreateSolidBrush(st.pal.win_bg);
                st.brush_edit = CreateSolidBrush(st.pal.edit_bg);

                let heading = st
                    .i18n
                    .tf("upd.dlg.heading", &[("version", &st.info.tag_name)]);
                let cur_v = format!("v{}", env!("LIGHTHING_APP_VERSION"));
                let meta = if let Some(ref a) = st.info.asset {
                    let sz = format_bytes_human(a.size);
                    st.i18n.tf(
                        "upd.dlg.meta",
                        &[
                            ("current", &cur_v),
                            ("latest", &st.info.tag_name),
                            ("date", &st.info.published_at),
                            ("size", &sz),
                        ],
                    )
                } else {
                    st.i18n.tf(
                        "upd.dlg.meta_nosize",
                        &[
                            ("current", &cur_v),
                            ("latest", &st.info.tag_name),
                            ("date", &st.info.published_at),
                        ],
                    )
                };
                let notes_text = format_changelog_for_edit(&st.info.changelog, &st.i18n);
                let status_text = if st.info.asset.is_some() {
                    st.i18n.t("upd.status.ready").to_string()
                } else {
                    st.i18n.t("upd.status.no_asset").to_string()
                };
                (
                    st.dark,
                    st.font,
                    st.font_title,
                    heading,
                    meta,
                    notes_text,
                    status_text,
                    st.info.asset.is_some(),
                    st.i18n.t("upd.btn.install").to_string(),
                    st.i18n.t("upd.btn.github").to_string(),
                    st.i18n.t("upd.btn.later").to_string(),
                )
            };
            apply_window_dark_mode(hwnd, dark);

            let hinst = GetModuleHandleW(null());
            let static_cls = wide("STATIC");
            let edit_cls = wide("EDIT");
            let btn_cls = wide("BUTTON");

            let hwnd_title = CreateWindowExW(
                0,
                static_cls.as_ptr(),
                wide(&heading).as_ptr(),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                100,
                24,
                hwnd,
                ID_UPD_TITLE as _,
                hinst,
                null(),
            );
            SendMessageW(hwnd_title, WM_SETFONT, font_title as usize, 1);

            let hwnd_meta = CreateWindowExW(
                0,
                static_cls.as_ptr(),
                wide(&meta).as_ptr(),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                100,
                18,
                hwnd,
                ID_UPD_META as _,
                hinst,
                null(),
            );
            SendMessageW(hwnd_meta, WM_SETFONT, font as usize, 1);

            let hwnd_edit = CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                wide(&notes_text).as_ptr(),
                WS_CHILD
                    | WS_VISIBLE
                    | WS_BORDER
                    | WS_TABSTOP
                    | WS_VSCROLL
                    | ES_MULTILINE as u32
                    | ES_READONLY as u32
                    | ES_AUTOVSCROLL as u32,
                0,
                0,
                100,
                100,
                hwnd,
                ID_UPD_EDIT as _,
                hinst,
                null(),
            );
            SendMessageW(hwnd_edit, WM_SETFONT, font as usize, 1);
            let m = scale(8, dpi) as usize;
            SendMessageW(hwnd_edit, EM_SETMARGINS, EC_LEFTMARGIN | EC_RIGHTMARGIN, ((m << 16) | m) as LPARAM);
            apply_control_theme(hwnd_edit, dark);

            let hwnd_status = CreateWindowExW(
                0,
                static_cls.as_ptr(),
                wide(&status_text).as_ptr(),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                100,
                18,
                hwnd,
                ID_UPD_STATUS as _,
                hinst,
                null(),
            );
            SendMessageW(hwnd_status, WM_SETFONT, font as usize, 1);

            let hwnd_prog = CreateWindowExW(
                0,
                PROGRESS_CLASSW,
                null(),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                100,
                12,
                hwnd,
                ID_UPD_PROGRESS as _,
                hinst,
                null(),
            );
            SendMessageW(hwnd_prog, PBM_SETRANGE32, 0, 1000);
            SendMessageW(hwnd_prog, PBM_SETPOS, 0, 0);

            let hwnd_install = CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                wide(&btn_install).as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
                0,
                0,
                110,
                28,
                hwnd,
                ID_UPD_BTN_INSTALL as _,
                hinst,
                null(),
            );
            SendMessageW(hwnd_install, WM_SETFONT, font as usize, 1);
            apply_control_theme(hwnd_install, dark);
            if !has_asset {
                EnableWindow(hwnd_install, 0);
            }

            let hwnd_github = CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                wide(&btn_github).as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
                0,
                0,
                110,
                28,
                hwnd,
                ID_UPD_BTN_GITHUB as _,
                hinst,
                null(),
            );
            SendMessageW(hwnd_github, WM_SETFONT, font as usize, 1);
            apply_control_theme(hwnd_github, dark);

            let hwnd_later = CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                wide(&btn_later).as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
                0,
                0,
                110,
                28,
                hwnd,
                ID_UPD_BTN_LATER as _,
                hinst,
                null(),
            );
            SendMessageW(hwnd_later, WM_SETFONT, font as usize, 1);
            apply_control_theme(hwnd_later, dark);

            if let Ok(mut st) = rc.try_borrow_mut() {
                st.hwnd_title = hwnd_title;
                st.hwnd_meta = hwnd_meta;
                st.hwnd_edit = hwnd_edit;
                st.hwnd_status = hwnd_status;
                st.hwnd_prog = hwnd_prog;
                st.hwnd_install = hwnd_install;
                st.hwnd_github = hwnd_github;
                st.hwnd_later = hwnd_later;
                layout_update_dlg(&st);
            }
            register_modeless_hwnd("update", hwnd);
            return 0;
        }

        let Some(rc) = clone_window_rc::<RefCell<UpdateDlgState>>(hwnd) else {
            if msg == WM_GETMINMAXINFO && lparam != 0 {
                let mmi = &mut *(lparam as *mut windows_sys::Win32::UI::WindowsAndMessaging::MINMAXINFO);
                let dpi = window_dpi(hwnd);
                mmi.ptMinTrackSize.x = scale(440, dpi);
                mmi.ptMinTrackSize.y = scale(360, dpi);
                return 0;
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };

        match msg {
            WM_SIZE => {
                if let Ok(st) = rc.try_borrow() {
                    layout_update_dlg(&st);
                }
                0
            }
            WM_GETMINMAXINFO => {
                if lparam != 0 {
                    let mmi = &mut *(lparam as *mut windows_sys::Win32::UI::WindowsAndMessaging::MINMAXINFO);
                    let dpi = window_dpi(hwnd);
                    mmi.ptMinTrackSize.x = scale(440, dpi);
                    mmi.ptMinTrackSize.y = scale(360, dpi);
                }
                0
            }
            WM_ERASEBKGND => {
                if let Ok(st) = rc.try_borrow() {
                    if !st.brush_bg.is_null() {
                        let mut rc_client: RECT = std::mem::zeroed();
                        GetClientRect(hwnd, &mut rc_client);
                        FillRect(wparam as HDC, &rc_client, st.brush_bg);
                        return 1;
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLORDLG => {
                if let Ok(st) = rc.try_borrow() {
                    return st.brush_bg as LRESULT;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLORSTATIC => {
                if let Ok(st) = rc.try_borrow() {
                    let hdc = wparam as windows_sys::Win32::Graphics::Gdi::HDC;
                    let ctrl = lparam as HWND;
                    let fg = if ctrl == st.hwnd_meta || ctrl == st.hwnd_status {
                        st.pal.key_fg
                    } else {
                        st.pal.list_fg
                    };
                    SetTextColor(hdc, fg);
                    SetBkColor(hdc, st.pal.win_bg);
                    return st.brush_bg as LRESULT;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLOREDIT => {
                if let Ok(st) = rc.try_borrow() {
                    let hdc = wparam as windows_sys::Win32::Graphics::Gdi::HDC;
                    SetTextColor(hdc, st.pal.edit_fg);
                    SetBkColor(hdc, st.pal.edit_bg);
                    return st.brush_edit as LRESULT;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLORBTN => {
                if let Ok(st) = rc.try_borrow() {
                    return st.brush_bg as LRESULT;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_COMMAND => {
                let id = wparam & 0xFFFF;
                match id {
                    ID_UPD_BTN_INSTALL => {
                        if let Ok(mut st) = rc.try_borrow_mut() {
                            if !st.busy {
                                start_self_update_worker(&mut st);
                            }
                        }
                    }
                    ID_UPD_BTN_GITHUB => {
                        let url_opt = rc.try_borrow().ok().map(|st| st.info.html_url.clone());
                        if let Some(url) = url_opt {
                            open_url_in_browser(hwnd, &url);
                        }
                    }
                    ID_UPD_BTN_LATER => {
                        if let Ok(st) = rc.try_borrow() {
                            st.cancel.store(true, Ordering::Release);
                        }
                        let _ = DestroyWindow(hwnd);
                    }
                    _ => {}
                }
                0
            }
            WM_UPD_PROGRESS => {
                if lparam != 0 {
                    let msg_box = Box::from_raw(lparam as *mut String);
                    let targets = rc.try_borrow().ok().map(|st| (st.hwnd_prog, st.hwnd_status));
                    if let Some((hwnd_prog, hwnd_status)) = targets {
                        SendMessageW(hwnd_prog, PBM_SETPOS, wparam.min(1000), 0);
                        SetWindowTextW(hwnd_status, wide(&msg_box).as_ptr());
                    }
                }
                0
            }
            WM_UPD_FAILED => {
                if lparam != 0 {
                    let err_box = Box::from_raw(lparam as *mut String);
                    let ui = rc.try_borrow_mut().ok().map(|mut st| {
                        st.busy = false;
                        (
                            st.info.asset.is_some(),
                            st.hwnd_install,
                            st.hwnd_later,
                            st.i18n.t("upd.btn.later").to_string(),
                            st.hwnd_status,
                            st.i18n.tf("upd.status.failed", &[("err", err_box.as_str())]),
                        )
                    });
                    if let Some((has_asset, hwnd_install, hwnd_later, later_lbl, hwnd_status, fail_txt)) = ui {
                        if has_asset {
                            EnableWindow(hwnd_install, 1);
                        }
                        SetWindowTextW(hwnd_later, wide(&later_lbl).as_ptr());
                        SetWindowTextW(hwnd_status, wide(&fail_txt).as_ptr());
                    }
                }
                0
            }
            WM_UPD_DONE => {
                if lparam != 0 {
                    let exe_box = Box::from_raw(lparam as *mut PathBuf);
                    let done_info = rc.try_borrow_mut().ok().map(|mut st| {
                        st.busy = false;
                        (
                            st.hwnd_status,
                            st.i18n.t("upd.status.restarting").to_string(),
                            st.owner,
                        )
                    });
                    if let Some((hwnd_status, restarting_txt, owner)) = done_info {
                        SetWindowTextW(hwnd_status, wide(&restarting_txt).as_ptr());
                        let _ = DestroyWindow(hwnd);
                        let raw_exe = Box::into_raw(exe_box);
                        if PostMessageW(owner, WM_UPDATE_READY_RESTART, 0, raw_exe as LPARAM) == 0 {
                            drop(Box::from_raw(raw_exe));
                        }
                    }
                }
                0
            }
            WM_CLOSE => {
                if let Ok(st) = rc.try_borrow() {
                    st.cancel.store(true, Ordering::Release);
                }
                let _ = DestroyWindow(hwnd);
                0
            }
            WM_NCDESTROY => {
                unregister_modeless_hwnd(hwnd);
                drop(rc);
                if let Some(taken) = take_window_rc::<RefCell<UpdateDlgState>>(hwnd) {
                    if let Ok(st) = taken.try_borrow() {
                        st.hwnd_atomic.store(0, Ordering::Release);
                        st.cancel.store(true, Ordering::Release);
                    }
                    drop(taken);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }))
    .unwrap_or(0)
}

pub fn show_update_dialog(
    parent: HWND,
    dark: bool,
    i18n: &I18n,
    _current_version: &str,
    info: ReleaseInfo,
) {
    if let Some(existing) = find_existing_dialog("update") {
        unsafe {
            ShowWindow(existing, SW_SHOW);
            SetForegroundWindow(existing);
        }
        return;
    }

    let cls_name = wide("LighthingUpdateDlg");
    let hinst = unsafe { GetModuleHandleW(null()) };
    REG_UPD_CLS.call_once(|| unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(update_dlg_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: load_app_icon(hinst, 32),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: cls_name.as_ptr(),
            hIconSm: load_app_icon(hinst, 16),
        };
        RegisterClassExW(&wc);
    });

    let dpi = window_dpi(parent);
    let w = scale(560, dpi);
    let h = scale(480, dpi);
    let title = i18n.tf("upd.dlg.title", &[("version", &info.tag_name)]);
    let mut init_state = Some(Rc::new(RefCell::new(UpdateDlgState {
        owner: parent,
        hwnd: null_mut(),
        hwnd_atomic: Arc::new(AtomicIsize::new(0)),
        dark,
        pal: ThemePalette::for_mode(dark, HighlightStyle::BoldSubtle),
        i18n: i18n.clone(),
        info,
        font: null_mut(),
        font_title: null_mut(),
        brush_bg: null_mut(),
        brush_edit: null_mut(),
        hwnd_title: null_mut(),
        hwnd_meta: null_mut(),
        hwnd_edit: null_mut(),
        hwnd_status: null_mut(),
        hwnd_prog: null_mut(),
        hwnd_install: null_mut(),
        hwnd_github: null_mut(),
        hwnd_later: null_mut(),
        busy: false,
        cancel: Arc::new(AtomicBool::new(false)),
    })));

    let hwnd = unsafe {
        CreateWindowExW(
            0,
            cls_name.as_ptr(),
            wide(&title).as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_CLIPCHILDREN,
            0,
            0,
            w,
            h,
            parent,
            null_mut(),
            hinst,
            (&mut init_state as *mut Option<Rc<RefCell<UpdateDlgState>>>) as *const c_void,
        )
    };
    if hwnd.is_null() {
        drop(init_state);
        return;
    }
    center_on_parent(hwnd, parent, w, h);
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_cases() {
        assert_eq!(parse_semver("v0.5.0"), Some((0, 5, 0)));
        assert_eq!(parse_semver("0.10.2"), Some((0, 10, 2)));
        assert_eq!(parse_semver("v1.2.3-rc.1"), Some((1, 2, 3)));
        assert!(is_newer_version("0.5.0", "v0.5.1"));
        assert!(is_newer_version("0.5.0", "v0.6.0"));
        assert!(is_newer_version("0.9.9", "v0.10.0"));
        assert!(!is_newer_version("0.5.0", "v0.5.0"));
        assert!(!is_newer_version("0.5.0", "v0.4.9"));
        assert!(!is_newer_version("0.5.0", "v0.5.0-beta.1"));
        assert!(is_newer_version("0.5.0-beta.1", "v0.5.0"));
        assert!(!is_newer_version("0.5.1-dev1", "v0.5.0"));
        assert!(is_newer_version("0.5.1-dev1", "v0.5.1"));
    }

    #[test]
    fn changelog_parser_en_and_zh_sections() {
        let md = "\
## 新特性 (New Features)
- **GitHub Auto-Updater**: Added clickable top-bar badge (`v0.5.1`).
- [Bilingual Homepage](https://github.com/frankfoxy/lighthing) with screenshots

## 修复 (Fixes)
- Fix Alt-hold OSD clipping on high-DPI monitors
- 修复双击 Path 列未能打开父目录的问题

## 增强 (Enhancements)
- Improve `LVM_SUBITEMHITTEST` accuracy in Virtual ListView
- Optimization: ~41 MiB RAM footprint on 14.96M entries

## Checksums (SHA256)
- abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789 lighthing-gui.exe
";
        let cl = parse_release_changelog(md);
        assert_eq!(cl.features.len(), 2);
        assert_eq!(
            cl.features[0],
            "GitHub Auto-Updater: Added clickable top-bar badge (v0.5.1)."
        );
        assert_eq!(
            cl.features[1],
            "Bilingual Homepage with screenshots"
        );
        assert_eq!(cl.fixes.len(), 2);
        assert_eq!(cl.enhancements.len(), 2);

        let zh = I18n::load("zh-CN");
        let text = format_changelog_for_edit(&cl, &zh);
        let pos_feat = text.find("新特性").unwrap();
        let pos_fix = text.find("修复").unwrap();
        let pos_enh = text.find("增强").unwrap();
        assert!(pos_feat < pos_fix && pos_fix < pos_enh);
        assert!(text.contains("\r\n"));
        assert!(!text.contains("abcdef0123456789"));
    }

    #[test]
    fn changelog_parser_uncategorized_fallback() {
        let md = "\
- feat: add 16-page Options dialog
- fix: avoid mutex deadlock on restart
- perf: reduce Hybrid cold query latency
";
        let cl = parse_release_changelog(md);
        assert_eq!(cl.features, vec!["feat: add 16-page Options dialog"]);
        assert_eq!(cl.fixes, vec!["fix: avoid mutex deadlock on restart"]);
        assert_eq!(
            cl.enhancements,
            vec!["perf: reduce Hybrid cold query latency"]
        );
    }

    #[test]
    fn github_release_json_parsing_and_asset_priority() {
        let sample = r###"{
            "tag_name": "v0.5.1",
            "name": "Lighthing v0.5.1",
            "draft": false,
            "prerelease": false,
            "published_at": "2026-12-01T10:20:30Z",
            "html_url": "https://github.com/frankfoxy/lighthing/releases/tag/v0.5.1",
            "body": "## New Features\n- Built-in auto-updater\n## Fixes\n- Fixed crash\n## Enhancements\n- Faster scan",
            "assets": [
                {
                    "name": "lighthing-cli.exe",
                    "browser_download_url": "https://example.com/lighthing-cli.exe",
                    "size": 1000000
                },
                {
                    "name": "lighthing-v0.5.1-windows-x64.zip",
                    "browser_download_url": "https://example.com/lighthing-v0.5.1-windows-x64.zip",
                    "size": 4500000
                },
                {
                    "name": "lighthing-gui.exe",
                    "browser_download_url": "https://example.com/lighthing-gui.exe",
                    "size": 3200000
                }
            ]
        }"###;
        let rel = parse_github_release_json(sample).unwrap();
        assert_eq!(rel.tag_name, "v0.5.1");
        assert_eq!(rel.version, "0.5.1");
        assert_eq!(rel.published_at, "2026-12-01");
        assert_eq!(rel.changelog.features, vec!["Built-in auto-updater"]);
        assert_eq!(rel.changelog.fixes, vec!["Fixed crash"]);
        assert_eq!(rel.changelog.enhancements, vec!["Faster scan"]);
        let asset = rel.asset.unwrap();
        assert_eq!(asset.name, "lighthing-gui.exe");
        assert!(!asset.is_zip);
    }

    #[test]
    fn select_windows_asset_skips_setup_installer_exe() {
        let with_gui = serde_json::json!([
            {
                "name": "lighthing-v0.5.4-windows-x64-setup.exe",
                "browser_download_url": "https://example.com/lighthing-v0.5.4-windows-x64-setup.exe",
                "size": 5200000
            },
            {
                "name": "lighthing-v0.5.4-windows-x64.zip",
                "browser_download_url": "https://example.com/lighthing-v0.5.4-windows-x64.zip",
                "size": 4500000
            },
            {
                "name": "lighthing-gui.exe",
                "browser_download_url": "https://example.com/lighthing-gui.exe",
                "size": 3200000
            }
        ]);
        let picked = select_windows_asset(with_gui.as_array().unwrap()).unwrap();
        assert_eq!(picked.name, "lighthing-gui.exe");
        assert!(!picked.is_zip);

        let zip_and_setup_only = serde_json::json!([
            {
                "name": "lighthing-v0.5.4-windows-x64-setup.exe",
                "browser_download_url": "https://example.com/lighthing-v0.5.4-windows-x64-setup.exe",
                "size": 5200000
            },
            {
                "name": "lighthing-v0.5.4-windows-x64.zip",
                "browser_download_url": "https://example.com/lighthing-v0.5.4-windows-x64.zip",
                "size": 4500000
            }
        ]);
        let picked_zip = select_windows_asset(zip_and_setup_only.as_array().unwrap()).unwrap();
        assert_eq!(picked_zip.name, "lighthing-v0.5.4-windows-x64.zip");
        assert!(picked_zip.is_zip);
    }

    #[test]
    fn stage_and_swap_exe_atomic_roundtrip() {
        let root = std::env::temp_dir().join(format!("lthg_upd_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let cur_exe = root.join("lighthing-gui.exe");
        let dl_exe = root.join("download.exe");

        let mut old_bytes = vec![b'A'; 128 * 1024];
        old_bytes[0] = b'M';
        old_bytes[1] = b'Z';
        fs::write(&cur_exe, &old_bytes).unwrap();

        let mut new_bytes = vec![b'B'; 132 * 1024];
        new_bytes[0] = b'M';
        new_bytes[1] = b'Z';
        fs::write(&dl_exe, &new_bytes).unwrap();

        let res = stage_and_swap_update(&dl_exe, false, &cur_exe).unwrap();
        assert_eq!(res, cur_exe);
        assert_eq!(fs::read(&cur_exe).unwrap()[2], b'B');
        assert!(cur_exe.with_extension("exe.old").is_file());

        let _ = fs::remove_dir_all(&root);
    }
}
