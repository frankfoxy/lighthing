use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
use std::thread;
use std::time::UNIX_EPOCH;

use lighthing_core::{parse_efu_file, write_efu_file, CompiledExclude, RawInputEntry};
use lighthing_ntfs::WalkdirSource;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, InvalidateRect, SetBkColor, SetTextColor, HBRUSH,
    HDC, HFONT,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST,
    OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Controls::{
    LVCF_FMT, LVCF_TEXT, LVCF_WIDTH, LVCFMT_LEFT, LVCFMT_RIGHT, LVCOLUMNW, LVIF_TEXT,
    LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT, LVS_OWNERDATA, LVS_REPORT, LVS_SHOWSELALWAYS,
    LVM_GETNEXTITEM, LVM_INSERTCOLUMNW, LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMCOUNT,
    LVNI_SELECTED, LVN_GETDISPINFOW, NMHDR, NMLVDISPINFOW, WC_LISTVIEWW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, VK_DELETE, VK_ESCAPE};
use windows_sys::Win32::UI::Shell::{SHBrowseForFolderW, SHGetPathFromIDListW, BROWSEINFOW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, IsWindow, LoadCursorW,
    MessageBoxW, PostMessageW, RegisterClassExW, SendMessageW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, BS_PUSHBUTTON, CREATESTRUCTW,
    CS_HREDRAW, CS_VREDRAW, EN_CHANGE, ES_AUTOHSCROLL, GWLP_USERDATA, IDC_ARROW, IDYES,
    MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO, SWP_NOACTIVATE,
    SWP_NOZORDER, SW_SHOW, WM_APP, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORBTN,
    WM_CTLCOLORDLG, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_ERASEBKGND, WM_KEYDOWN, WM_NCDESTROY,
    WM_NOTIFY, WM_SETFONT, WM_SIZE, WNDCLASSEXW, WS_BORDER, WS_CHILD, WS_CLIPCHILDREN,
    WS_EX_CLIENTEDGE, WS_OVERLAPPEDWINDOW, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

use crate::dialogs::{
    center_on_parent, clone_window_rc, edit_text, find_existing_dialog, register_modeless_hwnd,
    take_window_rc, unregister_modeless_hwnd,
};
use crate::i18n::I18n;
use crate::theme::{
    apply_control_theme, apply_listview_theme, apply_window_dark_mode, create_ui_font,
    load_app_icon, scale, wide, window_dpi, ThemePalette,
};

pub const WM_EFU_SAVED: u32 = WM_APP + 31;
const WM_EFU_SCAN_DONE: u32 = WM_APP + 85;

const CLS_EFU_EDITOR: &str = "LighthingEfuEditorDlg";
static REG_EFU_EDITOR: Once = Once::new();

const BIF_RETURNONLYFSDIRS: u32 = 0x0001;
const BIF_NEWDIALOGSTYLE: u32 = 0x0040;
const LVSICF_NOINVALIDATEALL: usize = 0x0001;

const ID_EE_NEW: usize = 3201;
const ID_EE_OPEN: usize = 3202;
const ID_EE_ADD_FOLDER: usize = 3203;
const ID_EE_ADD_FILES: usize = 3204;
const ID_EE_REMOVE: usize = 3205;
const ID_EE_SAVE: usize = 3206;
const ID_EE_SAVE_AS: usize = 3207;
const ID_EE_FILTER: usize = 3208;
const ID_EE_LIST: usize = 3209;
const ID_EE_STATUS: usize = 3210;

#[inline]
fn tr<'a>(is_zh: bool, en: &'a str, zh: &'a str) -> &'a str {
    if is_zh { zh } else { en }
}

fn fmt_size_bytes(sz: Option<u64>, is_dir: bool) -> String {
    if is_dir {
        return String::new();
    }
    let Some(v) = sz else {
        return String::new();
    };
    if v >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", v as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if v >= 1024 * 1024 {
        format!("{:.1} MB", v as f64 / (1024.0 * 1024.0))
    } else if v >= 1024 {
        format!("{:.1} KB", v as f64 / 1024.0)
    } else {
        format!("{v} B")
    }
}

fn fmt_unix_sec_local(sec: u32) -> String {
    if sec == 0 {
        return String::new();
    }
    let local_sec = (sec as i64).saturating_add(lighthing_core::local_utc_offset_sec() as i64);
    let days = local_sec.div_euclid(86400);
    let rem = local_sec.rem_euclid(86400);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}")
}

struct EfuScanOutcome {
    entries: Vec<RawInputEntry>,
    error: Option<String>,
}

struct EfuEditorState {
    hwnd: HWND,
    owner: HWND,
    dark: bool,
    is_zh: bool,
    pal: ThemePalette,
    brush_bg: HBRUSH,
    brush_edit: HBRUSH,
    font: HFONT,
    file_path: Option<PathBuf>,
    entries: Vec<RawInputEntry>,
    seen_paths: HashSet<String>,
    filtered_indices: Vec<usize>,
    dirty: bool,
    scanning: bool,
    scan_cancel: Option<Arc<AtomicBool>>,
    disp_buf: Vec<u16>,
    hwnd_btns: Vec<HWND>,
    hwnd_filter_lbl: HWND,
    hwnd_filter: HWND,
    hwnd_list: HWND,
    hwnd_status: HWND,
}

struct EfuEditorWindow {
    syncing: Cell<bool>,
    state: RefCell<EfuEditorState>,
}

fn update_title(st: &EfuEditorState) {
    let fname = st
        .file_path
        .as_ref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| tr(st.is_zh, "Untitled.efu", "未命名.efu").to_string());
    let star = if st.dirty { "*" } else { "" };
    let suffix = tr(st.is_zh, "File List Editor — Lighthing", "EFU 文件列表编辑器 — Lighthing");
    let title = format!("{star}{fname} — {suffix}");
    unsafe {
        SetWindowTextW(st.hwnd, wide(&title).as_ptr());
    }
}

fn rebuild_seen_and_filter(st: &mut EfuEditorState) {
    st.seen_paths.clear();
    st.seen_paths.reserve(st.entries.len());
    for e in &st.entries {
        st.seen_paths.insert(e.full_path.to_lowercase());
    }
    apply_filter(st);
}

fn apply_filter(st: &mut EfuEditorState) {
    let q = if !st.hwnd_filter.is_null() {
        edit_text(st.hwnd_filter).trim().to_lowercase()
    } else {
        String::new()
    };
    st.filtered_indices.clear();
    if q.is_empty() {
        st.filtered_indices.extend(0..st.entries.len());
    } else {
        let terms: Vec<&str> = q.split_whitespace().collect();
        for (i, e) in st.entries.iter().enumerate() {
            let low = e.full_path.to_lowercase();
            if terms.iter().all(|t| low.contains(t)) {
                st.filtered_indices.push(i);
            }
        }
    }
    let path_disp = st
        .file_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| tr(st.is_zh, "(unsaved)", "(未保存)").to_string());
    let scan_tag = if st.scanning {
        tr(st.is_zh, " | Scanning...", " | 正在扫描...")
    } else {
        ""
    };
    let status = if st.is_zh {
        format!(
            "显示 {} / 共 {} 项 | {}{scan_tag}",
            st.filtered_indices.len(),
            st.entries.len(),
            path_disp
        )
    } else {
        format!(
            "Showing {} / {} items | {}{scan_tag}",
            st.filtered_indices.len(),
            st.entries.len(),
            path_disp
        )
    };
    unsafe {
        if !st.hwnd_list.is_null() {
            SendMessageW(
                st.hwnd_list,
                LVM_SETITEMCOUNT,
                st.filtered_indices.len(),
                LVSICF_NOINVALIDATEALL as LPARAM,
            );
            InvalidateRect(st.hwnd_list, null(), 0);
        }
        if !st.hwnd_status.is_null() {
            SetWindowTextW(st.hwnd_status, wide(&status).as_ptr());
        }
    }
    update_title(st);
}

fn layout_efu_editor(st: &EfuEditorState) {
    if st.hwnd.is_null() {
        return;
    }
    unsafe {
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(st.hwnd, &mut rc);
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        let dpi = window_dpi(st.hwnd);
        let pad = scale(10, dpi);
        let btn_h = scale(26, dpi);
        let gap = scale(6, dpi);
        let row_h = scale(24, dpi);

        let mut bx = pad;
        for &hb in &st.hwnd_btns {
            let bw = scale(88, dpi);
            SetWindowPos(hb, null_mut(), bx, pad, bw, btn_h, SWP_NOZORDER | SWP_NOACTIVATE);
            bx += bw + gap;
        }

        let fy = pad + btn_h + gap;
        let flbl_w = scale(54, dpi);
        SetWindowPos(st.hwnd_filter_lbl, null_mut(), pad, fy + scale(3, dpi), flbl_w, row_h, SWP_NOZORDER | SWP_NOACTIVATE);
        SetWindowPos(
            st.hwnd_filter,
            null_mut(),
            pad + flbl_w,
            fy,
            (w - pad * 2 - flbl_w).max(120),
            row_h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );

        let status_h = scale(20, dpi);
        let list_y = fy + row_h + gap;
        let list_h = (h - pad - status_h - gap - list_y).max(scale(100, dpi));
        SetWindowPos(
            st.hwnd_list,
            null_mut(),
            pad,
            list_y,
            (w - pad * 2).max(120),
            list_h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        SetWindowPos(
            st.hwnd_status,
            null_mut(),
            pad,
            h - pad - status_h,
            (w - pad * 2).max(120),
            status_h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

unsafe fn pick_efu_open_file(owner: HWND, is_zh: bool) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let filter: Vec<u16> = "Everything File List (*.efu)\0*.efu\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title = wide(tr(is_zh, "Open EFU File List", "打开 EFU 文件列表"));
    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if GetOpenFileNameW(&mut ofn) != 0 {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
    } else {
        None
    }
}

unsafe fn pick_efu_save_file(owner: HWND, current: Option<&Path>, is_zh: bool) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    if let Some(p) = current {
        let s: Vec<u16> = p.to_string_lossy().encode_utf16().collect();
        let n = s.len().min(buf.len() - 1);
        buf[..n].copy_from_slice(&s[..n]);
    } else {
        let s: Vec<u16> = "filelist.efu".encode_utf16().collect();
        buf[..s.len()].copy_from_slice(&s);
    }
    let filter: Vec<u16> = "Everything File List (*.efu)\0*.efu\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let def_ext = wide("efu");
    let title = wide(tr(is_zh, "Save EFU File List", "保存 EFU 文件列表"));
    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.lpstrDefExt = def_ext.as_ptr();
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if GetSaveFileNameW(&mut ofn) != 0 {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
    } else {
        None
    }
}

unsafe fn pick_folder(owner: HWND, is_zh: bool) -> Option<PathBuf> {
    let title = wide(tr(is_zh, "Select Folder to Add to EFU", "选择要扫描添加的目录"));
    let mut bi: BROWSEINFOW = std::mem::zeroed();
    bi.hwndOwner = owner;
    bi.lpszTitle = title.as_ptr();
    bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
    let pidl = SHBrowseForFolderW(&bi);
    if pidl.is_null() {
        return None;
    }
    let mut buf = [0u16; 1024];
    let ok = SHGetPathFromIDListW(pidl, buf.as_mut_ptr()) != 0;
    CoTaskMemFree(pidl as _);
    if ok {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
    } else {
        None
    }
}

unsafe fn pick_multiple_files(owner: HWND, is_zh: bool) -> Vec<PathBuf> {
    let mut buf = vec![0u16; 32768];
    let filter: Vec<u16> = "All Files (*.*)\0*.*\0\0".encode_utf16().collect();
    let title = wide(tr(is_zh, "Select Files to Add to EFU", "选择要添加到 EFU 的文件"));
    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_ALLOWMULTISELECT | OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if GetOpenFileNameW(&mut ofn) == 0 {
        return Vec::new();
    }
    let mut parts: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < buf.len() {
        if buf[i] == 0 {
            break;
        }
        let end = buf[i..].iter().position(|&c| c == 0).map_or(buf.len(), |d| i + d);
        parts.push(String::from_utf16_lossy(&buf[i..end]));
        i = end + 1;
    }
    if parts.is_empty() {
        Vec::new()
    } else if parts.len() == 1 {
        vec![PathBuf::from(&parts[0])]
    } else {
        let dir = Path::new(&parts[0]);
        parts[1..].iter().map(|f| dir.join(f)).collect()
    }
}

fn entry_from_path(p: &Path) -> Option<RawInputEntry> {
    let meta = fs::metadata(p).ok()?;
    let mtime_sec = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs().min(u32::MAX as u64) as u32)
        .unwrap_or(0);
    Some(RawInputEntry {
        full_path: p.to_string_lossy().into_owned(),
        is_dir: meta.is_dir(),
        size: if meta.is_dir() { None } else { Some(meta.len()) },
        mtime_sec,
    })
}

fn selected_list_rows(hwnd_list: HWND) -> Vec<usize> {
    let mut rows = Vec::new();
    let mut pos: isize = -1;
    loop {
        pos = unsafe { SendMessageW(hwnd_list, LVM_GETNEXTITEM, pos as usize, LVNI_SELECTED as LPARAM) };
        if pos < 0 {
            break;
        }
        rows.push(pos as usize);
    }
    rows
}

fn save_to_path(win: &EfuEditorWindow, hwnd: HWND, path: PathBuf) {
    let prep = if let Ok(st) = win.state.try_borrow() {
        Some((st.is_zh, st.owner, st.entries.clone()))
    } else {
        None
    };
    let Some((is_zh, owner, entries)) = prep else {
        return;
    };
    match write_efu_file(&path, &entries) {
        Ok(()) => {
            if let Ok(mut st) = win.state.try_borrow_mut() {
                st.file_path = Some(path.clone());
                st.dirty = false;
                apply_filter(&mut st);
            }
            let p_str = path.to_string_lossy().into_owned();
            unsafe {
                PostMessageW(
                    owner,
                    WM_EFU_SAVED,
                    0,
                    Box::into_raw(Box::new(p_str)) as LPARAM,
                );
                let msg = if is_zh {
                    format!("已保存 {} 项到：\n{}", entries.len(), path.display())
                } else {
                    format!("Saved {} entries to:\n{}", entries.len(), path.display())
                };
                MessageBoxW(
                    hwnd,
                    wide(&msg).as_ptr(),
                    wide(tr(is_zh, "EFU Saved — Lighthing", "EFU 已保存 — Lighthing")).as_ptr(),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
        }
        Err(e) => {
            let msg = format!("Failed to save {}:\n{e}", path.display());
            unsafe {
                MessageBoxW(
                    hwnd,
                    wide(&msg).as_ptr(),
                    wide(tr(is_zh, "Save Error — Lighthing", "保存失败 — Lighthing")).as_ptr(),
                    MB_OK | MB_ICONERROR,
                );
            }
        }
    }
}

fn load_file_into_state(st: &mut EfuEditorState, path: &Path) -> Result<(), String> {
    let entries = parse_efu_file(path).map_err(|e| e.to_string())?;
    st.entries = entries;
    st.file_path = Some(path.to_path_buf());
    st.dirty = false;
    rebuild_seen_and_filter(st);
    Ok(())
}

unsafe extern "system" fn efu_editor_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if msg == WM_CREATE {
            let cs = &*(lparam as *const CREATESTRUCTW);
            let slot = &mut *(cs.lpCreateParams as *mut Option<Rc<EfuEditorWindow>>);
            if let Some(win) = slot.take() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(win) as isize);
                if let Some(wref) = clone_window_rc::<EfuEditorWindow>(hwnd) {
                    let hinst = GetModuleHandleW(null());
                    let dpi = window_dpi(hwnd);
                    let font = create_ui_font(dpi);
                    let (dark, is_zh, pal, init_path) = {
                        let mut st = wref.state.borrow_mut();
                        st.hwnd = hwnd;
                        st.font = font;
                        (st.dark, st.is_zh, st.pal, st.file_path.clone())
                    };
                    apply_window_dark_mode(hwnd, dark);

                    let make_btn = |id: usize, title: &str| -> HWND {
                        let h = CreateWindowExW(
                            0,
                            wide("BUTTON").as_ptr(),
                            wide(title).as_ptr(),
                            WS_CHILD | WS_VISIBLE | WS_TABSTOP | (BS_PUSHBUTTON as u32),
                            0,
                            0,
                            88,
                            26,
                            hwnd,
                            id as _,
                            hinst,
                            null(),
                        );
                        SendMessageW(h, WM_SETFONT, font as WPARAM, 0);
                        apply_control_theme(h, dark);
                        h
                    };
                    let btns = vec![
                        make_btn(ID_EE_NEW, tr(is_zh, "New", "新建")),
                        make_btn(ID_EE_OPEN, tr(is_zh, "Open...", "打开...")),
                        make_btn(ID_EE_ADD_FOLDER, tr(is_zh, "Add Folder...", "添加目录...")),
                        make_btn(ID_EE_ADD_FILES, tr(is_zh, "Add Files...", "添加文件...")),
                        make_btn(ID_EE_REMOVE, tr(is_zh, "Remove", "移除选中")),
                        make_btn(ID_EE_SAVE, tr(is_zh, "Save", "保存")),
                        make_btn(ID_EE_SAVE_AS, tr(is_zh, "Save As...", "另存为...")),
                    ];
                    let h_flbl = CreateWindowExW(
                        0,
                        wide("STATIC").as_ptr(),
                        wide(tr(is_zh, "Filter:", "过滤：")).as_ptr(),
                        WS_CHILD | WS_VISIBLE,
                        0,
                        0,
                        50,
                        20,
                        hwnd,
                        null_mut(),
                        hinst,
                        null(),
                    );
                    SendMessageW(h_flbl, WM_SETFONT, font as WPARAM, 0);

                    let h_filter = CreateWindowExW(
                        WS_EX_CLIENTEDGE,
                        wide("EDIT").as_ptr(),
                        wide("").as_ptr(),
                        WS_CHILD | WS_VISIBLE | WS_TABSTOP | (ES_AUTOHSCROLL as u32),
                        0,
                        0,
                        200,
                        24,
                        hwnd,
                        ID_EE_FILTER as _,
                        hinst,
                        null(),
                    );
                    SendMessageW(h_filter, WM_SETFONT, font as WPARAM, 0);
                    apply_control_theme(h_filter, dark);

                    let h_list = CreateWindowExW(
                        0,
                        WC_LISTVIEWW,
                        wide("").as_ptr(),
                        WS_CHILD
                            | WS_VISIBLE
                            | WS_BORDER
                            | WS_TABSTOP
                            | WS_VSCROLL
                            | LVS_REPORT
                            | LVS_OWNERDATA
                            | LVS_SHOWSELALWAYS,
                        0,
                        0,
                        500,
                        300,
                        hwnd,
                        ID_EE_LIST as _,
                        hinst,
                        null(),
                    );
                    SendMessageW(h_list, WM_SETFONT, font as WPARAM, 0);
                    SendMessageW(
                        h_list,
                        LVM_SETEXTENDEDLISTVIEWSTYLE,
                        0,
                        (LVS_EX_DOUBLEBUFFER | LVS_EX_FULLROWSELECT) as LPARAM,
                    );
                    apply_listview_theme(h_list, dark, &pal);
                    let cols = [
                        (tr(is_zh, "Filename", "文件名"), scale(390, dpi), LVCFMT_LEFT),
                        (tr(is_zh, "Size", "大小"), scale(88, dpi), LVCFMT_RIGHT),
                        (tr(is_zh, "Date Modified", "修改日期"), scale(130, dpi), LVCFMT_LEFT),
                        (tr(is_zh, "Type", "类型"), scale(76, dpi), LVCFMT_LEFT),
                    ];
                    for (ci, (title, cw, fmt)) in cols.iter().enumerate() {
                        let mut wt = wide(title);
                        let mut col: LVCOLUMNW = std::mem::zeroed();
                        col.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_FMT;
                        col.fmt = *fmt;
                        col.cx = *cw;
                        col.pszText = wt.as_mut_ptr();
                        SendMessageW(h_list, LVM_INSERTCOLUMNW, ci, &col as *const _ as LPARAM);
                    }

                    let h_status = CreateWindowExW(
                        0,
                        wide("STATIC").as_ptr(),
                        wide("").as_ptr(),
                        WS_CHILD | WS_VISIBLE,
                        0,
                        0,
                        400,
                        20,
                        hwnd,
                        ID_EE_STATUS as _,
                        hinst,
                        null(),
                    );
                    SendMessageW(h_status, WM_SETFONT, font as WPARAM, 0);

                    wref.syncing.set(true);
                    {
                        let mut st = wref.state.borrow_mut();
                        st.hwnd_btns = btns;
                        st.hwnd_filter_lbl = h_flbl;
                        st.hwnd_filter = h_filter;
                        st.hwnd_list = h_list;
                        st.hwnd_status = h_status;
                        if let Some(ref p) = init_path {
                            let _ = load_file_into_state(&mut st, p);
                        } else {
                            apply_filter(&mut st);
                        }
                        layout_efu_editor(&st);
                    }
                    wref.syncing.set(false);
                }
            }
            return 0;
        }

        if msg == WM_NCDESTROY {
            unregister_modeless_hwnd(hwnd);
            if let Some(win) = take_window_rc::<EfuEditorWindow>(hwnd) {
                let mut st = win.state.borrow_mut();
                if let Some(ref c) = st.scan_cancel {
                    c.store(true, Ordering::Relaxed);
                }
                if !st.brush_bg.is_null() {
                    DeleteObject(st.brush_bg);
                    st.brush_bg = null_mut();
                }
                if !st.brush_edit.is_null() {
                    DeleteObject(st.brush_edit);
                    st.brush_edit = null_mut();
                }
                if !st.font.is_null() {
                    DeleteObject(st.font);
                    st.font = null_mut();
                }
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }

        let Some(win) = clone_window_rc::<EfuEditorWindow>(hwnd) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };

        match msg {
            WM_ERASEBKGND => {
                if let Ok(st) = win.state.try_borrow() {
                    let mut rc: RECT = std::mem::zeroed();
                    GetClientRect(hwnd, &mut rc);
                    FillRect(wparam as HDC, &rc, st.brush_bg);
                    return 1;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLORDLG | WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
                if let Ok(st) = win.state.try_borrow() {
                    let hdc = wparam as HDC;
                    SetTextColor(hdc, st.pal.edit_fg);
                    SetBkColor(hdc, st.pal.win_bg);
                    return st.brush_bg as LRESULT;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLOREDIT => {
                if let Ok(st) = win.state.try_borrow() {
                    let hdc = wparam as HDC;
                    SetTextColor(hdc, st.pal.edit_fg);
                    SetBkColor(hdc, st.pal.edit_bg);
                    return st.brush_edit as LRESULT;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_SIZE => {
                if let Ok(st) = win.state.try_borrow() {
                    layout_efu_editor(&st);
                }
                0
            }
            WM_KEYDOWN => {
                let vk = wparam as u16;
                if vk == VK_ESCAPE {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                    return 0;
                }
                if vk == VK_DELETE {
                    PostMessageW(hwnd, WM_COMMAND, ID_EE_REMOVE, 0);
                    return 0;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_EFU_SCAN_DONE => {
                if lparam != 0 {
                    let out = Box::from_raw(lparam as *mut EfuScanOutcome);
                    if let Ok(mut st) = win.state.try_borrow_mut() {
                        st.scanning = false;
                        st.scan_cancel = None;
                        if st.hwnd_btns.len() > 2 {
                            EnableWindow(st.hwnd_btns[2], 1);
                        }
                        if let Some(err) = out.error {
                            let msg_txt = format!("Scan failed: {err}");
                            MessageBoxW(
                                hwnd,
                                wide(&msg_txt).as_ptr(),
                                wide("EFU Editor — Lighthing").as_ptr(),
                                MB_OK | MB_ICONERROR,
                            );
                        } else {
                            let mut added = 0usize;
                            for e in out.entries {
                                let key = e.full_path.to_lowercase();
                                if st.seen_paths.insert(key) {
                                    st.entries.push(e);
                                    added += 1;
                                }
                            }
                            if added > 0 {
                                st.dirty = true;
                            }
                        }
                        apply_filter(&mut st);
                    }
                }
                0
            }
            WM_NOTIFY => {
                let hdr = &*(lparam as *const NMHDR);
                if hdr.idFrom == ID_EE_LIST && hdr.code == LVN_GETDISPINFOW {
                    let di = &mut *(lparam as *mut NMLVDISPINFOW);
                    if di.item.iItem >= 0
                        && (di.item.mask & LVIF_TEXT) != 0
                        && !di.item.pszText.is_null()
                        && di.item.cchTextMax > 0
                    {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            let vis_row = di.item.iItem as usize;
                            let col = di.item.iSubItem;
                            let is_zh = st.is_zh;
                            let txt = st
                                .filtered_indices
                                .get(vis_row)
                                .and_then(|&idx| st.entries.get(idx))
                                .map(|e| match col {
                                    0 => e.full_path.clone(),
                                    1 => fmt_size_bytes(e.size, e.is_dir),
                                    2 => fmt_unix_sec_local(e.mtime_sec),
                                    3 => if e.is_dir {
                                        tr(is_zh, "Folder", "文件夹").to_string()
                                    } else {
                                        tr(is_zh, "File", "文件").to_string()
                                    },
                                    _ => String::new(),
                                });
                            if let Some(t) = txt {
                                st.disp_buf.clear();
                                st.disp_buf.extend(t.encode_utf16());
                                st.disp_buf.push(0);
                                let max_ch = (di.item.cchTextMax as usize).min(st.disp_buf.len());
                                if max_ch > 0 {
                                    std::ptr::copy_nonoverlapping(
                                        st.disp_buf.as_ptr(),
                                        di.item.pszText,
                                        max_ch - 1,
                                    );
                                    *di.item.pszText.add(max_ch - 1) = 0;
                                }
                            }
                        }
                    }
                }
                0
            }
            WM_COMMAND => {
                let id = wparam & 0xFFFF;
                let code = ((wparam >> 16) & 0xFFFF) as u32;
                match id {
                    ID_EE_FILTER if code == EN_CHANGE && !win.syncing.get() => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            apply_filter(&mut st);
                        }
                    }
                    ID_EE_NEW => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            if let Some(ref c) = st.scan_cancel {
                                c.store(true, Ordering::Relaxed);
                            }
                            st.scanning = false;
                            st.entries.clear();
                            st.seen_paths.clear();
                            st.filtered_indices.clear();
                            st.file_path = None;
                            st.dirty = false;
                            apply_filter(&mut st);
                        }
                    }
                    ID_EE_OPEN => {
                        let is_zh = win.state.try_borrow().ok().map(|s| s.is_zh).unwrap_or(false);
                        if let Some(p) = pick_efu_open_file(hwnd, is_zh) {
                            if IsWindow(hwnd) == 0 {
                                return 0;
                            }
                            let res = if let Ok(mut st) = win.state.try_borrow_mut() {
                                load_file_into_state(&mut st, &p)
                            } else {
                                Ok(())
                            };
                            if let Err(err) = res {
                                let msg = format!("Failed to open {}:\n{err}", p.display());
                                MessageBoxW(
                                    hwnd,
                                    wide(&msg).as_ptr(),
                                    wide(tr(is_zh, "Open Error — Lighthing", "打开失败 — Lighthing")).as_ptr(),
                                    MB_OK | MB_ICONERROR,
                                );
                            }
                        }
                    }
                    ID_EE_ADD_FOLDER => {
                        let info = win.state.try_borrow().ok().map(|s| (s.is_zh, s.scanning));
                        if let Some((is_zh, false)) = info {
                            if let Some(folder) = pick_folder(hwnd, is_zh) {
                                if IsWindow(hwnd) == 0 {
                                    return 0;
                                }
                                let cancel = Arc::new(AtomicBool::new(false));
                                if let Ok(mut st) = win.state.try_borrow_mut() {
                                    st.scanning = true;
                                    st.scan_cancel = Some(Arc::clone(&cancel));
                                    if st.hwnd_btns.len() > 2 {
                                        EnableWindow(st.hwnd_btns[2], 0);
                                    }
                                    apply_filter(&mut st);
                                }
                                let hwnd_raw = hwnd as isize;
                                thread::spawn(move || {
                                    let out = match WalkdirSource::new(&folder).enumerate_with_filter(
                                        &CompiledExclude::default(),
                                        None,
                                        Some(&cancel),
                                    ) {
                                        Ok(entries) => EfuScanOutcome { entries, error: None },
                                        Err(e) => EfuScanOutcome {
                                            entries: Vec::new(),
                                            error: Some(e.to_string()),
                                        },
                                    };
                                    PostMessageW(
                                        hwnd_raw as HWND,
                                        WM_EFU_SCAN_DONE,
                                        0,
                                        Box::into_raw(Box::new(out)) as LPARAM,
                                    );
                                });
                            }
                        }
                    }
                    ID_EE_ADD_FILES => {
                        let is_zh = win.state.try_borrow().ok().map(|s| s.is_zh).unwrap_or(false);
                        let files = pick_multiple_files(hwnd, is_zh);
                        if IsWindow(hwnd) == 0 {
                            return 0;
                        }
                        if !files.is_empty() {
                            if let Ok(mut st) = win.state.try_borrow_mut() {
                                let mut added = 0usize;
                                for p in files {
                                    if let Some(e) = entry_from_path(&p) {
                                        let key = e.full_path.to_lowercase();
                                        if st.seen_paths.insert(key) {
                                            st.entries.push(e);
                                            added += 1;
                                        }
                                    }
                                }
                                if added > 0 {
                                    st.dirty = true;
                                    apply_filter(&mut st);
                                }
                            }
                        }
                    }
                    ID_EE_REMOVE => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            let rows = selected_list_rows(st.hwnd_list);
                            if !rows.is_empty() {
                                let mut remove_idx: HashSet<usize> = HashSet::with_capacity(rows.len());
                                for vr in rows {
                                    if let Some(&ei) = st.filtered_indices.get(vr) {
                                        remove_idx.insert(ei);
                                    }
                                }
                                let mut keep = Vec::with_capacity(st.entries.len());
                                for (i, e) in st.entries.drain(..).enumerate() {
                                    if !remove_idx.contains(&i) {
                                        keep.push(e);
                                    }
                                }
                                st.entries = keep;
                                st.dirty = true;
                                rebuild_seen_and_filter(&mut st);
                            }
                        }
                    }
                    ID_EE_SAVE => {
                        let cur = win.state.try_borrow().ok().and_then(|s| s.file_path.clone());
                        let is_zh = win.state.try_borrow().ok().map(|s| s.is_zh).unwrap_or(false);
                        if let Some(p) = cur {
                            save_to_path(&win, hwnd, p);
                        } else if let Some(p) = pick_efu_save_file(hwnd, None, is_zh) {
                            if IsWindow(hwnd) != 0 {
                                save_to_path(&win, hwnd, p);
                            }
                        }
                    }
                    ID_EE_SAVE_AS => {
                        let (cur, is_zh) = win
                            .state
                            .try_borrow()
                            .ok()
                            .map(|s| (s.file_path.clone(), s.is_zh))
                            .unwrap_or((None, false));
                        if let Some(p) = pick_efu_save_file(hwnd, cur.as_deref(), is_zh) {
                            if IsWindow(hwnd) != 0 {
                                save_to_path(&win, hwnd, p);
                            }
                        }
                    }
                    _ => {}
                }
                0
            }
            WM_CLOSE => {
                let prompt = win.state.try_borrow().ok().and_then(|st| {
                    if st.dirty {
                        Some((
                            tr(
                                st.is_zh,
                                "Close EFU editor without saving unsaved changes?",
                                "有未保存的更改，确定放弃保存并关闭编辑器吗？",
                            )
                            .to_string(),
                            tr(st.is_zh, "Unsaved Changes — Lighthing", "未保存的更改 — Lighthing")
                                .to_string(),
                        ))
                    } else {
                        None
                    }
                });
                if let Some((msg_t, title_t)) = prompt {
                    if MessageBoxW(hwnd, wide(&msg_t).as_ptr(), wide(&title_t).as_ptr(), MB_YESNO | MB_ICONQUESTION)
                        != IDYES
                    {
                        return 0;
                    }
                }
                DestroyWindow(hwnd);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }))
    .unwrap_or(0)
}

pub fn open_efu_editor_window(
    owner: HWND,
    initial_path: Option<PathBuf>,
    dark: bool,
    i18n: &I18n,
) {
    if let Some(existing) = find_existing_dialog("efu_editor") {
        unsafe {
            if let Some(ref p) = initial_path {
                if let Some(win) = clone_window_rc::<EfuEditorWindow>(existing) {
                    if let Ok(mut st) = win.state.try_borrow_mut() {
                        if !st.dirty {
                            let _ = load_file_into_state(&mut st, p);
                        }
                    }
                }
            }
            ShowWindow(existing, SW_SHOW);
            SetForegroundWindow(existing);
        }
        return;
    }

    let is_zh = i18n.lang_code().starts_with("zh");
    let pal = ThemePalette::for_mode(dark, crate::config::HighlightStyle::BoldSubtle);
    let cls_w = wide(CLS_EFU_EDITOR);
    unsafe {
        let hinst = GetModuleHandleW(null());
        REG_EFU_EDITOR.call_once(|| {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(efu_editor_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: load_app_icon(hinst, 32),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: cls_w.as_ptr(),
                hIconSm: load_app_icon(hinst, 16),
            };
            RegisterClassExW(&wc);
        });

        let mut init = Some(Rc::new(EfuEditorWindow {
            syncing: Cell::new(false),
            state: RefCell::new(EfuEditorState {
                hwnd: null_mut(),
                owner,
                dark,
                is_zh,
                brush_bg: CreateSolidBrush(pal.win_bg),
                brush_edit: CreateSolidBrush(pal.edit_bg),
                pal,
                font: null_mut(),
                file_path: initial_path,
                entries: Vec::new(),
                seen_paths: HashSet::new(),
                filtered_indices: Vec::new(),
                dirty: false,
                scanning: false,
                scan_cancel: None,
                disp_buf: Vec::new(),
                hwnd_btns: Vec::new(),
                hwnd_filter_lbl: null_mut(),
                hwnd_filter: null_mut(),
                hwnd_list: null_mut(),
                hwnd_status: null_mut(),
            }),
        }));

        let dpi = window_dpi(owner);
        let w = scale(760, dpi);
        let h = scale(540, dpi);
        let title = tr(is_zh, "File List Editor — Lighthing", "EFU 文件列表编辑器 — Lighthing");
        let hwnd = CreateWindowExW(
            0,
            cls_w.as_ptr(),
            wide(title).as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            120,
            120,
            w,
            h,
            owner,
            null_mut(),
            hinst,
            (&mut init as *mut Option<Rc<EfuEditorWindow>>) as *const _,
        );
        if hwnd.is_null() {
            drop(init);
            return;
        }
        register_modeless_hwnd("efu_editor", hwnd);
        center_on_parent(hwnd, owner, w, h);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
}
