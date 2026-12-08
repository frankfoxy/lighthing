use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::Once;
use std::thread;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, InvalidateRect, SetBkColor, SetTextColor, HBRUSH,
    HDC, HFONT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{
    LVCF_FMT, LVCF_TEXT, LVCF_WIDTH, LVCFMT_LEFT, LVCOLUMNW, LVIF_TEXT, LVS_EX_DOUBLEBUFFER,
    LVS_EX_FULLROWSELECT, LVS_OWNERDATA, LVS_REPORT, LVS_SHOWSELALWAYS, LVM_SETEXTENDEDLISTVIEWSTYLE,
    LVM_INSERTCOLUMNW, LVM_SETITEMCOUNT, NMHDR, NMLVCUSTOMDRAW, NMLVDISPINFOW, WC_LISTVIEWW,
    LVN_GETDISPINFOW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, LoadCursorW, PostMessageW,
    RegisterClassExW, SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
    SetWindowTextW, ShowWindow, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON,
    BS_PUSHBUTTON, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL, CBN_SELCHANGE, CBS_DROPDOWNLIST,
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, EN_CHANGE, ES_AUTOHSCROLL, ES_NUMBER, GWLP_USERDATA,
    IDC_ARROW, SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOW, WM_APP, WM_CLOSE, WM_COMMAND, WM_CREATE,
    WM_CTLCOLORBTN, WM_CTLCOLORDLG, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX, WM_CTLCOLORSTATIC,
    WM_ERASEBKGND, WM_KEYDOWN, WM_NCDESTROY, WM_NOTIFY, WM_SETFONT, WM_SIZE, WNDCLASSEXW,
    WS_BORDER, WS_CHILD, WS_CLIPCHILDREN, WS_EX_CLIENTEDGE, WS_OVERLAPPEDWINDOW, WS_TABSTOP,
    WS_VISIBLE, WS_VSCROLL,
};

use crate::dialogs::{
    center_on_parent, clone_window_rc, edit_text, find_existing_dialog, register_modeless_hwnd,
    take_window_rc, unregister_modeless_hwnd,
};
use crate::i18n::I18n;
use crate::shell::{rename_item_with_wsl_fallback, RenameResult};
use crate::theme::{
    apply_combobox_theme, apply_control_theme, apply_listview_theme, apply_window_dark_mode,
    create_ui_font, load_app_icon, scale, wide, window_dpi, ThemePalette,
};

pub const WM_BATCH_RENAME_DONE: u32 = WM_APP + 30;

const CLS_BATCH_RENAME: &str = "LighthingBatchRenameDlg";
static REG_BATCH_RENAME: Once = Once::new();

const BST_UNCHECKED: WPARAM = 0;
const BST_CHECKED: WPARAM = 1;
const CDDS_PREPAINT: u32 = 0x0000_0001;
const CDDS_ITEM: u32 = 0x0001_0000;
const CDDS_SUBITEM: u32 = 0x0002_0000;
const CDDS_ITEMPREPAINT: u32 = CDDS_ITEM | CDDS_PREPAINT;
const CDRF_DODEFAULT: LRESULT = 0x0000_0000;
const CDRF_NEWFONT: LRESULT = 0x0000_0002;
const CDRF_NOTIFYITEMDRAW: LRESULT = 0x0000_0020;
const CDRF_NOTIFYSUBITEMDRAW: LRESULT = 0x0000_0020;
const NM_CUSTOMDRAW: u32 = (-12i32) as u32;
const LVSICF_NOINVALIDATEALL: usize = 0x0001;

const ID_BR_FIND: usize = 3101;
const ID_BR_REPLACE: usize = 3102;
const ID_BR_REGEX: usize = 3103;
const ID_BR_CASE_SENS: usize = 3104;
const ID_BR_INCLUDE_EXT: usize = 3105;
const ID_BR_TEMPLATE: usize = 3106;
const ID_BR_START: usize = 3107;
const ID_BR_STEP: usize = 3108;
const ID_BR_CASE_MODE: usize = 3109;
const ID_BR_LIST: usize = 3110;
const ID_BR_STATUS: usize = 3111;
const ID_BR_OK: usize = 3112;
const ID_BR_CANCEL: usize = 3113;

#[inline]
fn tr<'a>(is_zh: bool, en: &'a str, zh: &'a str) -> &'a str {
    if is_zh { zh } else { en }
}

pub struct BatchRenameDone {
    pub pairs: Vec<(String, String, bool)>,
    pub failed: Vec<(String, String)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CaseMode {
    Unchanged,
    Lower,
    Upper,
    Title,
    ExtLower,
}

#[derive(Clone, Debug)]
pub struct BatchRenameItem {
    pub full_path: String,
    pub name: String,
    pub is_dir: bool,
}

#[derive(Clone, Debug)]
pub struct BatchRenameRule {
    pub find: String,
    pub replace: String,
    pub use_regex: bool,
    pub case_sensitive: bool,
    pub template: String,
    pub start_num: usize,
    pub step: usize,
    pub case_mode: CaseMode,
    pub include_ext: bool,
}

impl Default for BatchRenameRule {
    fn default() -> Self {
        Self {
            find: String::new(),
            replace: String::new(),
            use_regex: false,
            case_sensitive: false,
            template: String::new(),
            start_num: 1,
            step: 1,
            case_mode: CaseMode::Unchanged,
            include_ext: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PreviewRow {
    pub old_name: String,
    pub new_name: String,
    pub full_old: String,
    pub full_new: String,
    pub is_dir: bool,
    pub changed: bool,
    pub conflict: Option<String>,
}

fn split_name_ext(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    if let Some(dot) = name.rfind('.') {
        if dot > 0 && dot + 1 < name.len() {
            return (&name[..dot], &name[dot + 1..]);
        }
    }
    (name, "")
}

fn join_parent_child(full_path: &str, new_name: &str) -> String {
    let clean = full_path.trim_end_matches(['\\', '/']);
    if let Some(pos) = clean.rfind(['\\', '/']) {
        let parent = &clean[..pos];
        format!("{parent}\\{new_name}")
    } else {
        new_name.to_string()
    }
}

fn is_valid_win_filename(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." {
        return false;
    }
    if name.ends_with(' ') || name.ends_with('.') {
        return false;
    }
    !name.chars().any(|c| {
        (c as u32) < 0x20 || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
    })
}

fn to_title_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut word_start = true;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            if word_start {
                for up in ch.to_uppercase() {
                    out.push(up);
                }
                word_start = false;
            } else {
                for lo in ch.to_lowercase() {
                    out.push(lo);
                }
            }
        } else {
            out.push(ch);
            word_start = true;
        }
    }
    out
}

fn apply_case_transform(s: &str, mode: CaseMode) -> String {
    match mode {
        CaseMode::Unchanged | CaseMode::ExtLower => s.to_string(),
        CaseMode::Lower => s.to_lowercase(),
        CaseMode::Upper => s.to_uppercase(),
        CaseMode::Title => to_title_case(s),
    }
}

fn expand_template(tpl: &str, stem: &str, ext: &str, full_name: &str, num: usize) -> String {
    let chars: Vec<char> = tpl.chars().collect();
    let mut out = String::with_capacity(tpl.len() + 16);
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '%' && i + 1 < chars.len() {
            match chars[i + 1] {
                '1' => {
                    out.push_str(stem);
                    i += 2;
                    continue;
                }
                'e' | 'E' => {
                    out.push_str(ext);
                    i += 2;
                    continue;
                }
                'f' | 'F' => {
                    out.push_str(full_name);
                    i += 2;
                    continue;
                }
                'n' | 'N' => {
                    out.push_str(&num.to_string());
                    i += 2;
                    continue;
                }
                '0' if i + 3 < chars.len()
                    && chars[i + 2].is_ascii_digit()
                    && (chars[i + 3] == 'n' || chars[i + 3] == 'N') =>
                {
                    let width = (chars[i + 2] as usize) - ('0' as usize);
                    let width = width.clamp(1, 9);
                    out.push_str(&format!("{num:0width$}"));
                    i += 4;
                    continue;
                }
                '%' => {
                    out.push('%');
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn replace_case_insensitive_literal(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return haystack.to_string();
    }
    let hay_low = haystack.to_lowercase();
    let nee_low = needle.to_lowercase();
    if hay_low.len() == haystack.len() && nee_low.len() == needle.len() {
        let mut out = String::with_capacity(haystack.len());
        let mut last = 0usize;
        for (pos, _) in hay_low.match_indices(&nee_low) {
            out.push_str(&haystack[last..pos]);
            out.push_str(replacement);
            last = pos + needle.len();
        }
        out.push_str(&haystack[last..]);
        out
    } else {
        // Unicode-safe fallback when lowercasing changes byte length
        let pat = regex::escape(needle);
        match regex::RegexBuilder::new(&pat).case_insensitive(true).build() {
            Ok(re) => re.replace_all(haystack, regex::NoExpand(replacement)).into_owned(),
            Err(_) => haystack.to_string(),
        }
    }
}

pub fn compute_batch_preview(
    items: &[BatchRenameItem],
    rule: &BatchRenameRule,
) -> Vec<PreviewRow> {
    let compiled_re = if rule.use_regex && !rule.find.is_empty() {
        let primary = regex::RegexBuilder::new(&rule.find)
            .case_insensitive(!rule.case_sensitive)
            .build();
        Some(match primary {
            Ok(re) => Ok(re),
            Err(_) => regex::RegexBuilder::new(&rule.find)
                .case_insensitive(!rule.case_sensitive)
                .unicode(false)
                .build(),
        })
    } else {
        None
    };
    let regex_err = compiled_re
        .as_ref()
        .and_then(|r| r.as_ref().err())
        .map(|e| format!("Invalid regex: {e}"));
    let active_re = compiled_re.and_then(Result::ok);

    let tpl_trimmed = rule.template.trim();
    let has_tpl = !tpl_trimmed.is_empty();
    let source_set: HashSet<String> = items
        .iter()
        .map(|it| it.full_path.to_lowercase())
        .collect();

    let mut rows: Vec<PreviewRow> = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let (stem, ext) = split_name_ext(&item.name, item.is_dir);
        let num = rule
            .start_num
            .saturating_add(idx.saturating_mul(rule.step));

        let mut candidate = if has_tpl {
            let mut expanded = expand_template(tpl_trimmed, stem, ext, &item.name, num);
            if !item.is_dir
                && !rule.include_ext
                && !ext.is_empty()
                && !tpl_trimmed.contains("%e")
                && !tpl_trimmed.contains("%E")
                && !tpl_trimmed.contains("%f")
                && !tpl_trimmed.contains("%F")
                && !tpl_trimmed.contains('.')
            {
                expanded.push('.');
                expanded.push_str(ext);
            }
            expanded
        } else if rule.include_ext || item.is_dir {
            item.name.clone()
        } else {
            stem.to_string()
        };

        let mut row_err = regex_err.clone();
        if row_err.is_none() && !rule.find.is_empty() {
            if let Some(ref re) = active_re {
                candidate = re.replace_all(&candidate, rule.replace.as_str()).into_owned();
            } else if rule.case_sensitive {
                candidate = candidate.replace(&rule.find, &rule.replace);
            } else {
                candidate = replace_case_insensitive_literal(&candidate, &rule.find, &rule.replace);
            }
        }

        let new_name = if has_tpl {
            match rule.case_mode {
                CaseMode::ExtLower => {
                    let (ns, ne) = split_name_ext(&candidate, item.is_dir);
                    if ne.is_empty() {
                        ns.to_string()
                    } else {
                        format!("{ns}.{}", ne.to_lowercase())
                    }
                }
                _ => {
                    if rule.include_ext || item.is_dir {
                        apply_case_transform(&candidate, rule.case_mode)
                    } else {
                        let (ns, ne) = split_name_ext(&candidate, item.is_dir);
                        let ts = apply_case_transform(ns, rule.case_mode);
                        if ne.is_empty() {
                            ts
                        } else {
                            format!("{ts}.{ne}")
                        }
                    }
                }
            }
        } else if rule.include_ext || item.is_dir {
            match rule.case_mode {
                CaseMode::ExtLower => {
                    let (ns, ne) = split_name_ext(&candidate, item.is_dir);
                    if ne.is_empty() {
                        ns.to_string()
                    } else {
                        format!("{ns}.{}", ne.to_lowercase())
                    }
                }
                other => apply_case_transform(&candidate, other),
            }
        } else {
            let new_stem = apply_case_transform(&candidate, rule.case_mode);
            if ext.is_empty() {
                new_stem
            } else {
                let new_ext = if rule.case_mode == CaseMode::ExtLower {
                    ext.to_lowercase()
                } else {
                    ext.to_string()
                };
                format!("{new_stem}.{new_ext}")
            }
        };

        if row_err.is_none() && !is_valid_win_filename(&new_name) {
            row_err = Some("Invalid file or folder name".to_string());
        }

        let full_new = join_parent_child(&item.full_path, &new_name);
        let changed = new_name != item.name;
        rows.push(PreviewRow {
            old_name: item.name.clone(),
            new_name,
            full_old: item.full_path.clone(),
            full_new,
            is_dir: item.is_dir,
            changed,
            conflict: row_err,
        });
    }

    let mut target_counts: HashMap<String, usize> = HashMap::with_capacity(rows.len());
    for row in &rows {
        *target_counts.entry(row.full_new.to_lowercase()).or_insert(0) += 1;
    }

    for row in &mut rows {
        if row.conflict.is_some() {
            continue;
        }
        let low_new = row.full_new.to_lowercase();
        if target_counts.get(&low_new).copied().unwrap_or(0) > 1 {
            row.conflict = Some("Duplicate target name".to_string());
            continue;
        }
        if row.changed && !source_set.contains(&low_new) && Path::new(&row.full_new).exists() {
            row.conflict = Some("Target already exists on disk".to_string());
        }
    }

    rows
}

fn rename_step_with_fallback(src: &str, dst: &str) -> Result<(), String> {
    if let Err(e) = std::fs::rename(src, dst) {
        let leaf = Path::new(dst)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| dst.to_string());
        let src_parent = Path::new(src).parent();
        let dst_parent = Path::new(dst).parent();
        if src_parent == dst_parent {
            rename_item_with_wsl_fallback(src, &leaf).map(|RenameResult { .. }| ())
        } else {
            Err(e.to_string())
        }
    } else {
        Ok(())
    }
}

pub fn execute_batch_rename(rows: &[PreviewRow]) -> BatchRenameDone {
    let active: Vec<&PreviewRow> = rows
        .iter()
        .filter(|r| r.changed && r.conflict.is_none())
        .collect();
    if active.is_empty() {
        return BatchRenameDone {
            pairs: Vec::new(),
            failed: Vec::new(),
        };
    }

    let src_lows: HashSet<String> = active
        .iter()
        .map(|r| r.full_old.to_lowercase())
        .collect();

    let pid = std::process::id();
    let mut staged_paths: Vec<Option<String>> = vec![None; active.len()];
    let mut failed: Vec<(String, String)> = Vec::new();
    let mut skip_row = vec![false; active.len()];

    // Phase 1: move any source whose target overlaps a batch source (cycles, chains, case-only)
    for (idx, row) in active.iter().enumerate() {
        if src_lows.contains(&row.full_new.to_lowercase()) {
            let tmp_name = format!(".__lthg_tmp_{pid}_{idx}_{}", row.old_name);
            let tmp_path = join_parent_child(&row.full_old, &tmp_name);
            match rename_step_with_fallback(&row.full_old, &tmp_path) {
                Ok(()) => staged_paths[idx] = Some(tmp_path),
                Err(err) => {
                    skip_row[idx] = true;
                    failed.push((row.full_old.clone(), err));
                }
            }
        }
    }

    // Phase 2: rename staged or direct sources into their final destinations
    let mut pairs: Vec<(String, String, bool)> = Vec::new();
    for (idx, row) in active.iter().enumerate() {
        if skip_row[idx] {
            continue;
        }
        let cur_src = staged_paths[idx]
            .as_deref()
            .unwrap_or(row.full_old.as_str());
        match rename_step_with_fallback(cur_src, &row.full_new) {
            Ok(()) => {
                pairs.push((row.full_old.clone(), row.full_new.clone(), row.is_dir));
            }
            Err(err) => {
                if let Some(ref tmp_path) = staged_paths[idx] {
                    let _ = rename_step_with_fallback(tmp_path, &row.full_old);
                }
                failed.push((row.full_old.clone(), err));
            }
        }
    }

    BatchRenameDone { pairs, failed }
}

struct BatchRenameState {
    hwnd: HWND,
    owner: HWND,
    dark: bool,
    is_zh: bool,
    pal: ThemePalette,
    brush_bg: HBRUSH,
    brush_edit: HBRUSH,
    font: HFONT,
    items: Vec<BatchRenameItem>,
    preview: Vec<PreviewRow>,
    disp_buf: Vec<u16>,
    labels: Vec<HWND>,
    hwnd_find: HWND,
    hwnd_replace: HWND,
    hwnd_regex: HWND,
    hwnd_case_sens: HWND,
    hwnd_include_ext: HWND,
    hwnd_template: HWND,
    hwnd_start: HWND,
    hwnd_step: HWND,
    hwnd_case_mode: HWND,
    hwnd_list: HWND,
    hwnd_status: HWND,
    hwnd_ok: HWND,
    hwnd_cancel: HWND,
    running: bool,
}

struct BatchRenameWindow {
    syncing: Cell<bool>,
    state: RefCell<BatchRenameState>,
}

fn read_rule_from_controls(st: &BatchRenameState) -> BatchRenameRule {
    let regex_on = unsafe { SendMessageW(st.hwnd_regex, BM_GETCHECK, 0, 0) as WPARAM } == BST_CHECKED;
    let case_on =
        unsafe { SendMessageW(st.hwnd_case_sens, BM_GETCHECK, 0, 0) as WPARAM } == BST_CHECKED;
    let inc_ext =
        unsafe { SendMessageW(st.hwnd_include_ext, BM_GETCHECK, 0, 0) as WPARAM } == BST_CHECKED;
    let start_num = edit_text(st.hwnd_start)
        .trim()
        .parse::<usize>()
        .unwrap_or(1);
    let step = edit_text(st.hwnd_step)
        .trim()
        .parse::<usize>()
        .unwrap_or(1)
        .max(1);
    let case_idx = unsafe { SendMessageW(st.hwnd_case_mode, CB_GETCURSEL, 0, 0) };
    let case_mode = match case_idx {
        1 => CaseMode::Lower,
        2 => CaseMode::Upper,
        3 => CaseMode::Title,
        4 => CaseMode::ExtLower,
        _ => CaseMode::Unchanged,
    };
    BatchRenameRule {
        find: edit_text(st.hwnd_find),
        replace: edit_text(st.hwnd_replace),
        use_regex: regex_on,
        case_sensitive: case_on,
        template: edit_text(st.hwnd_template),
        start_num,
        step,
        case_mode,
        include_ext: inc_ext,
    }
}

fn refresh_preview(st: &mut BatchRenameState) {
    let rule = read_rule_from_controls(st);
    st.preview = compute_batch_preview(&st.items, &rule);
    let changed = st.preview.iter().filter(|r| r.changed).count();
    let conflicts = st.preview.iter().filter(|r| r.conflict.is_some()).count();
    let total = st.preview.len();
    let msg = if st.is_zh {
        format!("共 {total} 项，将重命名 {changed} 项，冲突 {conflicts} 项")
    } else {
        format!("{total} items | {changed} to rename | {conflicts} conflicts")
    };
    unsafe {
        SetWindowTextW(st.hwnd_status, wide(&msg).as_ptr());
        EnableWindow(
            st.hwnd_ok,
            i32::from(!st.running && changed > 0 && conflicts == 0),
        );
        SendMessageW(
            st.hwnd_list,
            LVM_SETITEMCOUNT,
            st.preview.len(),
            LVSICF_NOINVALIDATEALL as LPARAM,
        );
        InvalidateRect(st.hwnd_list, null(), 0);
    }
}

fn layout_batch_rename(st: &BatchRenameState) {
    if st.hwnd.is_null() {
        return;
    }
    unsafe {
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(st.hwnd, &mut rc);
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        let dpi = window_dpi(st.hwnd);
        let pad = scale(12, dpi);
        let row_h = scale(24, dpi);
        let gap = scale(8, dpi);
        let lbl_w = scale(84, dpi);
        let half_w = ((w - pad * 3) / 2).max(scale(220, dpi));
        let col1_x = pad;
        let col2_x = pad * 2 + half_w;

        let mut y = pad;
        // Row 0: Find | Replace
        if st.labels.len() >= 6 {
            SetWindowPos(st.labels[0], null_mut(), col1_x, y + scale(3, dpi), lbl_w, row_h, SWP_NOZORDER | SWP_NOACTIVATE);
            SetWindowPos(st.hwnd_find, null_mut(), col1_x + lbl_w, y, half_w - lbl_w, row_h, SWP_NOZORDER | SWP_NOACTIVATE);
            SetWindowPos(st.labels[1], null_mut(), col2_x, y + scale(3, dpi), lbl_w, row_h, SWP_NOZORDER | SWP_NOACTIVATE);
            SetWindowPos(st.hwnd_replace, null_mut(), col2_x + lbl_w, y, (w - pad - (col2_x + lbl_w)).max(80), row_h, SWP_NOZORDER | SWP_NOACTIVATE);
            y += row_h + gap;

            // Row 1: Checkboxes
            let chk_w = scale(140, dpi);
            SetWindowPos(st.hwnd_regex, null_mut(), col1_x, y, chk_w, row_h, SWP_NOZORDER | SWP_NOACTIVATE);
            SetWindowPos(st.hwnd_case_sens, null_mut(), col1_x + chk_w + gap, y, chk_w, row_h, SWP_NOZORDER | SWP_NOACTIVATE);
            SetWindowPos(st.hwnd_include_ext, null_mut(), col2_x, y, chk_w + scale(60, dpi), row_h, SWP_NOZORDER | SWP_NOACTIVATE);
            y += row_h + gap;

            // Row 2: Template | Start & Step
            SetWindowPos(st.labels[2], null_mut(), col1_x, y + scale(3, dpi), lbl_w, row_h, SWP_NOZORDER | SWP_NOACTIVATE);
            SetWindowPos(st.hwnd_template, null_mut(), col1_x + lbl_w, y, half_w - lbl_w, row_h, SWP_NOZORDER | SWP_NOACTIVATE);
            let num_lbl_w = scale(54, dpi);
            let num_w = scale(56, dpi);
            SetWindowPos(st.labels[3], null_mut(), col2_x, y + scale(3, dpi), num_lbl_w, row_h, SWP_NOZORDER | SWP_NOACTIVATE);
            SetWindowPos(st.hwnd_start, null_mut(), col2_x + num_lbl_w, y, num_w, row_h, SWP_NOZORDER | SWP_NOACTIVATE);
            SetWindowPos(st.labels[4], null_mut(), col2_x + num_lbl_w + num_w + gap, y + scale(3, dpi), num_lbl_w, row_h, SWP_NOZORDER | SWP_NOACTIVATE);
            SetWindowPos(st.hwnd_step, null_mut(), col2_x + num_lbl_w * 2 + num_w + gap, y, num_w, row_h, SWP_NOZORDER | SWP_NOACTIVATE);
            y += row_h + gap;

            // Row 3: Case mode
            SetWindowPos(st.labels[5], null_mut(), col1_x, y + scale(3, dpi), lbl_w, row_h, SWP_NOZORDER | SWP_NOACTIVATE);
            SetWindowPos(st.hwnd_case_mode, null_mut(), col1_x + lbl_w, y, scale(200, dpi), scale(140, dpi), SWP_NOZORDER | SWP_NOACTIVATE);
            y += row_h + gap;
        }

        let btn_w = scale(96, dpi);
        let btn_h = scale(28, dpi);
        let bottom_y = (h - pad - btn_h).max(y + scale(60, dpi));
        let list_h = (bottom_y - gap - y).max(scale(80, dpi));
        SetWindowPos(st.hwnd_list, null_mut(), pad, y, (w - pad * 2).max(120), list_h, SWP_NOZORDER | SWP_NOACTIVATE);

        let status_w = (w - pad * 3 - btn_w * 2 - gap).max(120);
        SetWindowPos(st.hwnd_status, null_mut(), pad, bottom_y + scale(4, dpi), status_w, scale(20, dpi), SWP_NOZORDER | SWP_NOACTIVATE);
        SetWindowPos(st.hwnd_ok, null_mut(), w - pad - btn_w * 2 - gap, bottom_y, btn_w, btn_h, SWP_NOZORDER | SWP_NOACTIVATE);
        SetWindowPos(st.hwnd_cancel, null_mut(), w - pad - btn_w, bottom_y, btn_w, btn_h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

unsafe extern "system" fn batch_rename_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if msg == WM_CREATE {
            let cs = &*(lparam as *const CREATESTRUCTW);
            let slot = &mut *(cs.lpCreateParams as *mut Option<Rc<BatchRenameWindow>>);
            if let Some(win) = slot.take() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(win) as isize);
                if let Some(wref) = clone_window_rc::<BatchRenameWindow>(hwnd) {
                    let hinst = GetModuleHandleW(null());
                    let dpi = window_dpi(hwnd);
                    let font = create_ui_font(dpi);
                    let (dark, is_zh, pal) = {
                        let mut st = wref.state.borrow_mut();
                        st.hwnd = hwnd;
                        st.font = font;
                        (st.dark, st.is_zh, st.pal)
                    };
                    apply_window_dark_mode(hwnd, dark);

                    let make_lbl = |txt: &str| -> HWND {
                        let h = CreateWindowExW(
                            0,
                            wide("STATIC").as_ptr(),
                            wide(txt).as_ptr(),
                            WS_CHILD | WS_VISIBLE,
                            0,
                            0,
                            80,
                            20,
                            hwnd,
                            null_mut(),
                            hinst,
                            null(),
                        );
                        SendMessageW(h, WM_SETFONT, font as WPARAM, 0);
                        h
                    };
                    let make_edit = |id: usize, init: &str, extra: u32| -> HWND {
                        let h = CreateWindowExW(
                            WS_EX_CLIENTEDGE,
                            wide("EDIT").as_ptr(),
                            wide(init).as_ptr(),
                            WS_CHILD | WS_VISIBLE | WS_TABSTOP | (ES_AUTOHSCROLL as u32) | extra,
                            0,
                            0,
                            120,
                            24,
                            hwnd,
                            id as _,
                            hinst,
                            null(),
                        );
                        SendMessageW(h, WM_SETFONT, font as WPARAM, 0);
                        apply_control_theme(h, dark);
                        h
                    };
                    let make_chk = |id: usize, title: &str| -> HWND {
                        let h = CreateWindowExW(
                            0,
                            wide("BUTTON").as_ptr(),
                            wide(title).as_ptr(),
                            WS_CHILD | WS_VISIBLE | WS_TABSTOP | (BS_AUTOCHECKBOX as u32),
                            0,
                            0,
                            120,
                            24,
                            hwnd,
                            id as _,
                            hinst,
                            null(),
                        );
                        SendMessageW(h, WM_SETFONT, font as WPARAM, 0);
                        apply_control_theme(h, dark);
                        h
                    };
                    let make_btn = |id: usize, title: &str, def: bool| -> HWND {
                        let st_style = if def { BS_DEFPUSHBUTTON } else { BS_PUSHBUTTON } as u32;
                        let h = CreateWindowExW(
                            0,
                            wide("BUTTON").as_ptr(),
                            wide(title).as_ptr(),
                            WS_CHILD | WS_VISIBLE | WS_TABSTOP | st_style,
                            0,
                            0,
                            90,
                            28,
                            hwnd,
                            id as _,
                            hinst,
                            null(),
                        );
                        SendMessageW(h, WM_SETFONT, font as WPARAM, 0);
                        apply_control_theme(h, dark);
                        h
                    };

                    let l_find = make_lbl(tr(is_zh, "Find:", "查找："));
                    let l_repl = make_lbl(tr(is_zh, "Replace:", "替换为："));
                    let l_tpl = make_lbl(tr(is_zh, "Template:", "格式模板："));
                    let l_start = make_lbl(tr(is_zh, "Start:", "起始："));
                    let l_step = make_lbl(tr(is_zh, "Step:", "步长："));
                    let l_case = make_lbl(tr(is_zh, "Case:", "大小写："));

                    let h_find = make_edit(ID_BR_FIND, "", 0);
                    let h_repl = make_edit(ID_BR_REPLACE, "", 0);
                    let h_regex = make_chk(ID_BR_REGEX, tr(is_zh, "Regex", "正则表达式"));
                    let h_csens = make_chk(ID_BR_CASE_SENS, tr(is_zh, "Match case", "区分大小写"));
                    let h_incext = make_chk(ID_BR_INCLUDE_EXT, tr(is_zh, "Include extension", "包含扩展名"));
                    let h_tpl = make_edit(ID_BR_TEMPLATE, "", 0);
                    let h_start = make_edit(ID_BR_START, "1", ES_NUMBER as u32);
                    let h_step = make_edit(ID_BR_STEP, "1", ES_NUMBER as u32);

                    let h_case_mode = CreateWindowExW(
                        0,
                        wide("COMBOBOX").as_ptr(),
                        wide("").as_ptr(),
                        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | (CBS_DROPDOWNLIST as u32),
                        0,
                        0,
                        180,
                        140,
                        hwnd,
                        ID_BR_CASE_MODE as _,
                        hinst,
                        null(),
                    );
                    SendMessageW(h_case_mode, WM_SETFONT, font as WPARAM, 0);
                    apply_combobox_theme(h_case_mode, dark);
                    for lbl in [
                        tr(is_zh, "Unchanged", "保持不变"),
                        tr(is_zh, "lowercase", "全部小写 (lower)"),
                        tr(is_zh, "UPPERCASE", "全部大写 (UPPER)"),
                        tr(is_zh, "Title Case", "首字母大写 (Title)"),
                        tr(is_zh, "ext lowercase", "扩展名小写 (.ext)"),
                    ] {
                        SendMessageW(h_case_mode, CB_ADDSTRING, 0, wide(lbl).as_ptr() as LPARAM);
                    }
                    SendMessageW(h_case_mode, CB_SETCURSEL, 0, 0);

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
                        400,
                        200,
                        hwnd,
                        ID_BR_LIST as _,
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
                        (tr(is_zh, "Old Name", "原名称"), scale(230, dpi)),
                        (tr(is_zh, "New Name", "新名称"), scale(250, dpi)),
                        (tr(is_zh, "Status", "状态"), scale(150, dpi)),
                    ];
                    for (ci, (title, cw)) in cols.iter().enumerate() {
                        let mut wt = wide(title);
                        let mut col: LVCOLUMNW = std::mem::zeroed();
                        col.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_FMT;
                        col.fmt = LVCFMT_LEFT;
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
                        300,
                        20,
                        hwnd,
                        ID_BR_STATUS as _,
                        hinst,
                        null(),
                    );
                    SendMessageW(h_status, WM_SETFONT, font as WPARAM, 0);

                    let h_ok = make_btn(ID_BR_OK, tr(is_zh, "Rename", "重命名"), true);
                    let h_cancel = make_btn(ID_BR_CANCEL, tr(is_zh, "Cancel", "取消"), false);

                    wref.syncing.set(true);
                    {
                        let mut st = wref.state.borrow_mut();
                        st.labels = vec![l_find, l_repl, l_tpl, l_start, l_step, l_case];
                        st.hwnd_find = h_find;
                        st.hwnd_replace = h_repl;
                        st.hwnd_regex = h_regex;
                        st.hwnd_case_sens = h_csens;
                        st.hwnd_include_ext = h_incext;
                        st.hwnd_template = h_tpl;
                        st.hwnd_start = h_start;
                        st.hwnd_step = h_step;
                        st.hwnd_case_mode = h_case_mode;
                        st.hwnd_list = h_list;
                        st.hwnd_status = h_status;
                        st.hwnd_ok = h_ok;
                        st.hwnd_cancel = h_cancel;
                        SendMessageW(h_csens, BM_SETCHECK, BST_UNCHECKED, 0);
                        layout_batch_rename(&st);
                        refresh_preview(&mut st);
                    }
                    wref.syncing.set(false);
                    SetFocus(h_find);
                }
            }
            return 0;
        }

        if msg == WM_NCDESTROY {
            unregister_modeless_hwnd(hwnd);
            if let Some(win) = take_window_rc::<BatchRenameWindow>(hwnd) {
                let mut st = win.state.borrow_mut();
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

        let Some(win) = clone_window_rc::<BatchRenameWindow>(hwnd) else {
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
            WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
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
                    layout_batch_rename(&st);
                }
                0
            }
            WM_KEYDOWN if (wparam as u16) == VK_ESCAPE => {
                DestroyWindow(hwnd);
                0
            }
            WM_NOTIFY => {
                let hdr = &*(lparam as *const NMHDR);
                if hdr.idFrom == ID_BR_LIST {
                    match hdr.code {
                        LVN_GETDISPINFOW => {
                            let di = &mut *(lparam as *mut NMLVDISPINFOW);
                            if di.item.iItem >= 0
                                && (di.item.mask & LVIF_TEXT) != 0
                                && !di.item.pszText.is_null()
                                && di.item.cchTextMax > 0
                            {
                                if let Ok(mut st) = win.state.try_borrow_mut() {
                                    let row_idx = di.item.iItem as usize;
                                    let col = di.item.iSubItem;
                                    let is_zh = st.is_zh;
                                    let text = st.preview.get(row_idx).map(|r| match col {
                                        0 => r.old_name.clone(),
                                        1 => r.new_name.clone(),
                                        2 => {
                                            if let Some(ref err) = r.conflict {
                                                err.clone()
                                            } else if r.changed {
                                                tr(is_zh, "Ready", "待重命名").to_string()
                                            } else {
                                                tr(is_zh, "Unchanged", "未变化").to_string()
                                            }
                                        }
                                        _ => String::new(),
                                    });
                                    if let Some(txt) = text {
                                        st.disp_buf.clear();
                                        st.disp_buf.extend(txt.encode_utf16());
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
                            return 0;
                        }
                        NM_CUSTOMDRAW => {
                            let cd = &mut *(lparam as *mut NMLVCUSTOMDRAW);
                            match cd.nmcd.dwDrawStage {
                                CDDS_PREPAINT => return CDRF_NOTIFYITEMDRAW as LRESULT,
                                CDDS_ITEMPREPAINT => return CDRF_NOTIFYSUBITEMDRAW as LRESULT,
                                s if s == (CDDS_ITEMPREPAINT | CDDS_SUBITEM) => {
                                    if let Ok(st) = win.state.try_borrow() {
                                        if let Some(r) = st.preview.get(cd.nmcd.dwItemSpec) {
                                            cd.clrTextBk = st.pal.list_bg;
                                            if r.conflict.is_some() {
                                                cd.clrText = 0x0055_55FF;
                                            } else if r.changed && cd.iSubItem >= 1 {
                                                cd.clrText = if st.dark {
                                                    crate::theme::rgb(96, 176, 255)
                                                } else {
                                                    crate::theme::rgb(18, 92, 196)
                                                };
                                            } else {
                                                cd.clrText = st.pal.list_fg;
                                            }
                                            return CDRF_NEWFONT as LRESULT;
                                        }
                                    }
                                    return CDRF_DODEFAULT as LRESULT;
                                }
                                _ => return CDRF_DODEFAULT as LRESULT,
                            }
                        }
                        _ => {}
                    }
                }
                0
            }
            WM_COMMAND => {
                let id = wparam & 0xFFFF;
                let code = ((wparam >> 16) & 0xFFFF) as u32;
                match id {
                    ID_BR_FIND | ID_BR_REPLACE | ID_BR_TEMPLATE | ID_BR_START | ID_BR_STEP
                        if code == EN_CHANGE && !win.syncing.get() =>
                    {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            refresh_preview(&mut st);
                        }
                    }
                    ID_BR_REGEX | ID_BR_CASE_SENS | ID_BR_INCLUDE_EXT if !win.syncing.get() => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            refresh_preview(&mut st);
                        }
                    }
                    ID_BR_CASE_MODE if code == CBN_SELCHANGE && !win.syncing.get() => {
                        if let Ok(mut st) = win.state.try_borrow_mut() {
                            refresh_preview(&mut st);
                        }
                    }
                    ID_BR_OK | 1 => {
                        let task = if let Ok(mut st) = win.state.try_borrow_mut() {
                            if st.running {
                                None
                            } else {
                                refresh_preview(&mut st);
                                let has_conflict = st.preview.iter().any(|r| r.conflict.is_some());
                                let has_change = st.preview.iter().any(|r| r.changed);
                                if !has_conflict && has_change {
                                    st.running = true;
                                    EnableWindow(st.hwnd_ok, 0);
                                    Some((st.owner, st.preview.clone()))
                                } else {
                                    None
                                }
                            }
                        } else {
                            None
                        };
                        if let Some((owner, rows)) = task {
                            let owner_raw = owner as isize;
                            thread::spawn(move || {
                                let done = execute_batch_rename(&rows);
                                let boxed = Box::into_raw(Box::new(done)) as LPARAM;
                                PostMessageW(owner_raw as HWND, WM_BATCH_RENAME_DONE, 0, boxed);
                            });
                            DestroyWindow(hwnd);
                        }
                    }
                    ID_BR_CANCEL | 2 => {
                        DestroyWindow(hwnd);
                    }
                    _ => {}
                }
                0
            }
            crate::dialogs::DM_GETDEFID => crate::dialogs::def_id_result(ID_BR_OK),
            WM_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }))
    .unwrap_or(0)
}

pub fn open_batch_rename_window(
    owner: HWND,
    items: Vec<BatchRenameItem>,
    dark: bool,
    i18n: &I18n,
) {
    if items.is_empty() {
        return;
    }
    if let Some(existing) = find_existing_dialog("batch_rename") {
        unsafe {
            ShowWindow(existing, SW_SHOW);
            SetForegroundWindow(existing);
        }
        return;
    }
    let is_zh = i18n.lang_code().starts_with("zh");
    let pal = ThemePalette::for_mode(dark, crate::config::HighlightStyle::BoldSubtle);
    let cls_w = wide(CLS_BATCH_RENAME);
    unsafe {
        let hinst = GetModuleHandleW(null());
        REG_BATCH_RENAME.call_once(|| {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(batch_rename_wnd_proc),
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

        let mut init = Some(Rc::new(BatchRenameWindow {
            syncing: Cell::new(false),
            state: RefCell::new(BatchRenameState {
                hwnd: null_mut(),
                owner,
                dark,
                is_zh,
                brush_bg: CreateSolidBrush(pal.win_bg),
                brush_edit: CreateSolidBrush(pal.edit_bg),
                pal,
                font: null_mut(),
                items,
                preview: Vec::new(),
                disp_buf: Vec::new(),
                labels: Vec::new(),
                hwnd_find: null_mut(),
                hwnd_replace: null_mut(),
                hwnd_regex: null_mut(),
                hwnd_case_sens: null_mut(),
                hwnd_include_ext: null_mut(),
                hwnd_template: null_mut(),
                hwnd_start: null_mut(),
                hwnd_step: null_mut(),
                hwnd_case_mode: null_mut(),
                hwnd_list: null_mut(),
                hwnd_status: null_mut(),
                hwnd_ok: null_mut(),
                hwnd_cancel: null_mut(),
                running: false,
            }),
        }));

        let dpi = window_dpi(owner);
        let w = scale(720, dpi);
        let h = scale(520, dpi);
        let title = tr(is_zh, "Batch Rename — Lighthing", "批量重命名 — Lighthing");
        let hwnd = CreateWindowExW(
            0,
            cls_w.as_ptr(),
            wide(title).as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            100,
            100,
            w,
            h,
            owner,
            null_mut(),
            hinst,
            (&mut init as *mut Option<Rc<BatchRenameWindow>>) as *const _,
        );
        if hwnd.is_null() {
            drop(init);
            return;
        }
        register_modeless_hwnd("batch_rename", hwnd);
        center_on_parent(hwnd, owner, w, h);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn mk_items(names: &[(&str, &str)]) -> Vec<BatchRenameItem> {
        names
            .iter()
            .map(|(dir, name)| BatchRenameItem {
                full_path: format!("{dir}\\{name}"),
                name: (*name).to_string(),
                is_dir: false,
            })
            .collect()
    }

    #[test]
    fn batch_rename_regex_and_case_transform() {
        let items = mk_items(&[(r"Z:\nonexistent", "Photo_001.JPG"), (r"Z:\nonexistent", "Photo_002.JPG")]);
        let rule = BatchRenameRule {
            find: r"^photo_(\d+)$".to_string(),
            replace: "img_$1".to_string(),
            use_regex: true,
            case_sensitive: false,
            case_mode: CaseMode::ExtLower,
            ..Default::default()
        };
        let prev = compute_batch_preview(&items, &rule);
        assert_eq!(prev[0].new_name, "img_001.jpg");
        assert_eq!(prev[1].new_name, "img_002.jpg");
        assert!(prev[0].conflict.is_none());
        assert!(prev[1].conflict.is_none());
    }

    #[test]
    fn batch_rename_template_numbering_preserves_ext() {
        let items = mk_items(&[(r"Z:\nonexistent", "report.pdf"), (r"Z:\nonexistent", "notes.txt")]);
        let rule = BatchRenameRule {
            template: "%1_%03n".to_string(),
            start_num: 5,
            step: 5,
            ..Default::default()
        };
        let prev = compute_batch_preview(&items, &rule);
        assert_eq!(prev[0].new_name, "report_005.pdf");
        assert_eq!(prev[1].new_name, "notes_010.txt");
    }

    #[test]
    fn batch_rename_detects_duplicates_and_illegal_chars() {
        let items = mk_items(&[(r"Z:\nonexistent", "a.txt"), (r"Z:\nonexistent", "b.txt")]);
        let dup_rule = BatchRenameRule {
            template: "same".to_string(),
            ..Default::default()
        };
        let dup_prev = compute_batch_preview(&items, &dup_rule);
        assert!(dup_prev[0].conflict.is_some());
        assert!(dup_prev[1].conflict.is_some());

        let bad_rule = BatchRenameRule {
            template: "bad:name".to_string(),
            ..Default::default()
        };
        let bad_prev = compute_batch_preview(&items, &bad_rule);
        assert!(bad_prev[0].conflict.is_some());
    }

    #[test]
    fn batch_rename_two_phase_cycle_swap_on_disk() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("lthg_br_swap_{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        let p_a = dir.join("a.txt");
        let p_b = dir.join("b.txt");
        std::fs::write(&p_a, b"ALPHA").unwrap();
        std::fs::write(&p_b, b"BETA").unwrap();

        let d_str = dir.to_string_lossy().into_owned();
        let items = vec![
            BatchRenameItem {
                full_path: p_a.to_string_lossy().into_owned(),
                name: "a.txt".to_string(),
                is_dir: false,
            },
            BatchRenameItem {
                full_path: p_b.to_string_lossy().into_owned(),
                name: "b.txt".to_string(),
                is_dir: false,
            },
        ];
        let rule = BatchRenameRule {
            find: "a".to_string(),
            replace: "b".to_string(),
            ..Default::default()
        };
        let mut prev = compute_batch_preview(&items, &rule);
        // Simulate explicit swap a.txt <-> b.txt
        prev[0].new_name = "b.txt".to_string();
        prev[0].full_new = format!("{d_str}\\b.txt");
        prev[0].changed = true;
        prev[0].conflict = None;
        prev[1].new_name = "a.txt".to_string();
        prev[1].full_new = format!("{d_str}\\a.txt");
        prev[1].changed = true;
        prev[1].conflict = None;

        let done = execute_batch_rename(&prev);
        assert!(done.failed.is_empty());
        assert_eq!(done.pairs.len(), 2);
        assert_eq!(std::fs::read(&p_a).unwrap(), b"BETA");
        assert_eq!(std::fs::read(&p_b).unwrap(), b"ALPHA");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
