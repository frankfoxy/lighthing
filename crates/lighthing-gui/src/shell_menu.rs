use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::thread;

use windows_sys::core::{GUID, HRESULT, PCSTR, PCWSTR};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::Ole::{
    DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_SHIFT};
use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
use windows_sys::Win32::UI::Shell::{
    ILCreateFromPathW, ILFindLastID, ILFree, SHBindToParent, SHDoDragDrop, SHParseDisplayName,
    CMINVOKECOMMANDINFOEX, CMF_EXTENDEDVERBS, CMF_NORMAL, CMIC_MASK_CONTROL_DOWN,
    CMIC_MASK_PTINVOKE, CMIC_MASK_SHIFT_DOWN,
};
const CMIC_MASK_UNICODE: u32 = 0x0000_4000;
const CMF_EXPLORE: u32 = 0x0000_0004;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, InsertMenuW, TrackPopupMenu, HMENU, MF_BYPOSITION,
    MF_SEPARATOR, MF_STRING, SW_SHOWNORMAL, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TPM_TOPALIGN, WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR,
};

use crate::theme::wide;

pub const CTX_TOP_OPEN_PATH: u32 = 1;
pub const CTX_TOP_TERMINAL: u32 = 2;
pub const CTX_TOP_COPY_NAME: u32 = 3;
pub const CTX_TOP_COPY_PATH: u32 = 4;
pub const CTX_TOP_COPY_WSL: u32 = 5;
pub const CTX_TOP_DELETE_WSL: u32 = 6;
pub const CTX_TOP_SET_RUN_COUNT: u32 = 7;

const SHELL_ID_FIRST: u32 = 100;
const SHELL_ID_LAST: u32 = 0x7FFF;

const IID_ISHELLFOLDER: GUID = GUID::from_u128(0x000214E6_0000_0000_C000_000000000046);
const IID_ICONTEXTMENU: GUID = GUID::from_u128(0x000214E4_0000_0000_C000_000000000046);
const IID_ICONTEXTMENU2: GUID = GUID::from_u128(0x000214F4_0000_0000_C000_000000000046);
const IID_ICONTEXTMENU3: GUID = GUID::from_u128(0xBCFCE0A0_EC17_11D0_8D10_00A0C90F2719);
const IID_IDATAOBJECT: GUID = GUID::from_u128(0x0000010E_0000_0000_C000_000000000046);
const BHID_SFUIOBJECT: GUID = GUID::from_u128(0x3981e225_f559_11d3_8e3a_00c04f6837d5);
const BHID_DATAOBJECT: GUID = GUID::from_u128(0xB8C0BD9F_ED24_455C_83E6_D5390C4FE8C4);
const DRAGDROP_S_DROP: i32 = 0x0004_0100;

#[link(name = "shell32")]
extern "system" {
    fn SHCreateShellItemArrayFromIDLists(
        cidl: u32,
        rgpidl: *const *const ITEMIDLIST,
        ppsi_item_array: *mut *mut c_void,
    ) -> HRESULT;
}

#[repr(C)]
struct IShellItemArrayVtbl {
    base: IUnknownVtbl,
    bind_to_handler: unsafe extern "system" fn(
        this: *mut c_void,
        pbc: *mut c_void,
        bhid: *const GUID,
        riid: *const GUID,
        ppv_out: *mut *mut c_void,
    ) -> HRESULT,
}

#[repr(C)]
struct IUnknownVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct IShellFolderVtbl {
    base: IUnknownVtbl,
    parse_display_name: *const c_void,
    enum_objects: *const c_void,
    bind_to_object: *const c_void,
    bind_to_storage: *const c_void,
    compare_ids: *const c_void,
    create_view_object: *const c_void,
    get_attributes_of: *const c_void,
    get_ui_object_of: unsafe extern "system" fn(
        this: *mut c_void,
        hwnd_owner: HWND,
        cidl: u32,
        apidl: *const *const ITEMIDLIST,
        riid: *const GUID,
        rgf_reserved: *mut u32,
        ppv: *mut *mut c_void,
    ) -> HRESULT,
    get_display_name_of: *const c_void,
    set_name_of: *const c_void,
}

#[repr(C)]
struct IContextMenuVtbl {
    base: IUnknownVtbl,
    query_context_menu: unsafe extern "system" fn(
        this: *mut c_void,
        hmenu: HMENU,
        index_menu: u32,
        id_cmd_first: u32,
        id_cmd_last: u32,
        u_flags: u32,
    ) -> HRESULT,
    invoke_command:
        unsafe extern "system" fn(this: *mut c_void, pici: *const CMINVOKECOMMANDINFOEX) -> HRESULT,
    get_command_string: unsafe extern "system" fn(
        this: *mut c_void,
        id_cmd: usize,
        u_type: u32,
        p_reserved: *mut u32,
        psz_name: PCSTR,
        cch_max: u32,
    ) -> HRESULT,
}

#[repr(C)]
struct IContextMenu2Vtbl {
    base: IContextMenuVtbl,
    handle_menu_msg: unsafe extern "system" fn(
        this: *mut c_void,
        u_msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> HRESULT,
}

#[repr(C)]
struct IContextMenu3Vtbl {
    base: IContextMenu2Vtbl,
    handle_menu_msg2: unsafe extern "system" fn(
        this: *mut c_void,
        u_msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        presult: *mut LRESULT,
    ) -> HRESULT,
}

#[repr(C)]
struct ComPtr {
    vtbl: *const IUnknownVtbl,
}

unsafe fn com_add_ref(ptr: *mut c_void) {
    if !ptr.is_null() {
        let obj = ptr as *const ComPtr;
        ((*(*obj).vtbl).add_ref)(ptr);
    }
}

unsafe fn com_release(ptr: *mut c_void) {
    if !ptr.is_null() {
        let obj = ptr as *const ComPtr;
        ((*(*obj).vtbl).release)(ptr);
    }
}

unsafe fn com_qi(ptr: *mut c_void, iid: &GUID) -> *mut c_void {
    if ptr.is_null() {
        return null_mut();
    }
    let mut out: *mut c_void = null_mut();
    let obj = ptr as *const ComPtr;
    let hr = ((*(*obj).vtbl).query_interface)(ptr, iid as *const GUID, &mut out);
    if hr >= 0 && !out.is_null() {
        out
    } else {
        null_mut()
    }
}

#[derive(Clone, Copy)]
struct ActiveMenu {
    icm2: *mut c_void,
    icm3: *mut c_void,
}

thread_local! {
    static ACTIVE_SHELL_MENU: RefCell<Option<ActiveMenu>> = const { RefCell::new(None) };
    static LAST_PARENT_FOLDER: RefCell<Option<(String, *mut c_void)>> = const { RefCell::new(None) };
}

struct ActiveMenuGuard {
    prev: Option<ActiveMenu>,
    icm2: *mut c_void,
    icm3: *mut c_void,
}

impl ActiveMenuGuard {
    fn install(icm2: *mut c_void, icm3: *mut c_void) -> Self {
        let prev = ACTIVE_SHELL_MENU
            .with(|slot| slot.borrow_mut().replace(ActiveMenu { icm2, icm3 }));
        Self { prev, icm2, icm3 }
    }
}

impl Drop for ActiveMenuGuard {
    fn drop(&mut self) {
        let prev = self.prev.take();
        ACTIVE_SHELL_MENU.with(|slot| {
            *slot.borrow_mut() = prev;
        });
        unsafe {
            com_release(self.icm3);
            com_release(self.icm2);
        }
    }
}

struct PidlList {
    items: Vec<(String, *mut ITEMIDLIST)>,
}

impl PidlList {
    fn new() -> Self {
        Self { items: Vec::new() }
    }
}

impl Drop for PidlList {
    fn drop(&mut self) {
        unsafe {
            for (_, pidl) in self.items.drain(..) {
                if !pidl.is_null() {
                    ILFree(pidl);
                }
            }
        }
    }
}

fn normalize_shell_path(raw: &str) -> String {
    let stripped = raw.trim_matches(['\r', '\n', '\0']);
    let no_ext = if let Some(unc) = stripped.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        stripped.strip_prefix(r"\\?\").unwrap_or(stripped).to_string()
    };
    let slashed = no_ext.replace('/', "\\");
    let is_unc = slashed.starts_with(r"\\");
    let mut collapsed = String::with_capacity(slashed.len());
    let mut prev_slash = false;
    for (idx, ch) in slashed.chars().enumerate() {
        if ch == '\\' {
            if !prev_slash || (is_unc && idx == 1) {
                collapsed.push(ch);
            }
            prev_slash = true;
        } else {
            collapsed.push(ch);
            prev_slash = false;
        }
    }
    let bytes = collapsed.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return format!("{collapsed}\\");
    }
    if collapsed.len() > 3 && collapsed.ends_with('\\') {
        return collapsed.trim_end_matches('\\').to_string();
    }
    collapsed
}

unsafe fn try_parse_pidl(path: &str) -> *mut ITEMIDLIST {
    let wp = wide(path);
    let mut pidl: *mut ITEMIDLIST = null_mut();
    let hr = SHParseDisplayName(wp.as_ptr(), null_mut(), &mut pidl, 0, null_mut());
    if hr >= 0 && !pidl.is_null() {
        return pidl;
    }
    ILCreateFromPathW(wp.as_ptr())
}

unsafe fn path_to_pidl(path: &str) -> *mut ITEMIDLIST {
    let pidl = try_parse_pidl(path);
    if !pidl.is_null() {
        return pidl;
    }
    let ext = if let Some(unc) = path.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{unc}")
    } else {
        format!(r"\\?\{path}")
    };
    let we = wide(&ext);
    let mut short_buf = [0u16; 1024];
    let slen = GetShortPathNameW(we.as_ptr(), short_buf.as_mut_ptr(), short_buf.len() as u32);
    if slen > 0 && (slen as usize) < short_buf.len() {
        let short_str = String::from_utf16_lossy(&short_buf[..slen as usize]);
        let short_clean = normalize_shell_path(&short_str);
        let spidl = try_parse_pidl(&short_clean);
        if !spidl.is_null() {
            return spidl;
        }
    }
    try_parse_pidl(&ext)
}

unsafe fn bind_context_menu_via_item_array(abs_pidls: &PidlList) -> *mut c_void {
    let raw_pidls: Vec<*const ITEMIDLIST> = abs_pidls
        .items
        .iter()
        .map(|(_, p)| *p as *const ITEMIDLIST)
        .collect();
    let mut item_array: *mut c_void = null_mut();
    let hr_arr = SHCreateShellItemArrayFromIDLists(
        raw_pidls.len() as u32,
        raw_pidls.as_ptr(),
        &mut item_array,
    );
    if hr_arr >= 0 && !item_array.is_null() {
        let vtbl = *(item_array as *const *const IShellItemArrayVtbl);
        let mut icm: *mut c_void = null_mut();
        let hr_bind = ((*vtbl).bind_to_handler)(
            item_array,
            null_mut(),
            &BHID_SFUIOBJECT,
            &IID_ICONTEXTMENU,
            &mut icm,
        );
        com_release(item_array);
        if hr_bind >= 0 && !icm.is_null() {
            return icm;
        }
    }
    null_mut()
}

unsafe fn resolve_context_menu(
    hwnd: HWND,
    abs_pidls: &PidlList,
    first_parent: &str,
    use_cache: bool,
) -> *mut c_void {
    let all_same_parent = abs_pidls.items.len() <= 1
        || abs_pidls.items[1..].iter().all(|(item_path, _)| {
            Path::new(item_path)
                .parent()
                .map(|p| p.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default()
                == first_parent
        });

    // Multi-selection across different directories uses IShellItemArray::BindToHandler(BHID_SFUIObject)
    // so Explorer shows the unified native context menu for all selected items.
    if !all_same_parent && abs_pidls.items.len() > 1 {
        let icm = bind_context_menu_via_item_array(abs_pidls);
        if !icm.is_null() {
            return icm;
        }
    }

    let mut parent_folder: *mut c_void = null_mut();
    let mut direct_child_pidl: *mut ITEMIDLIST = null_mut();
    let mut used_cached = false;

    if use_cache && !first_parent.is_empty() {
        LAST_PARENT_FOLDER.with(|slot| {
            if let Some((ref dir, pf)) = *slot.borrow() {
                if dir == first_parent && !pf.is_null() {
                    com_add_ref(pf);
                    parent_folder = pf;
                    used_cached = true;
                }
            }
        });
    }

    if parent_folder.is_null() {
        let hr_bind = SHBindToParent(
            abs_pidls.items[0].1,
            &IID_ISHELLFOLDER,
            &mut parent_folder,
            &mut direct_child_pidl,
        );
        if hr_bind < 0 || parent_folder.is_null() {
            com_release(parent_folder);
            return bind_context_menu_via_item_array(abs_pidls);
        }
        if !first_parent.is_empty() {
            let old_pf = LAST_PARENT_FOLDER.with(|slot| {
                let mut guard = slot.borrow_mut();
                let old = guard.take().map(|(_, p)| p);
                com_add_ref(parent_folder);
                *guard = Some((first_parent.to_string(), parent_folder));
                old
            });
            if let Some(old) = old_pf {
                com_release(old);
            }
        }
    }

    let mut rel_pidls: Vec<*const ITEMIDLIST> = Vec::with_capacity(abs_pidls.items.len());
    if abs_pidls.items.len() == 1 && !direct_child_pidl.is_null() {
        rel_pidls.push(direct_child_pidl as *const ITEMIDLIST);
    } else {
        for (idx, (item_path, abs_p)) in abs_pidls.items.iter().enumerate() {
            if idx == 0 {
                let rel = ILFindLastID(*abs_p);
                if !rel.is_null() {
                    rel_pidls.push(rel as *const ITEMIDLIST);
                }
            } else {
                let item_parent = Path::new(item_path)
                    .parent()
                    .map(|p| p.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                if item_parent == first_parent {
                    let rel = ILFindLastID(*abs_p);
                    if !rel.is_null() {
                        rel_pidls.push(rel as *const ITEMIDLIST);
                    }
                }
            }
        }
    }
    if rel_pidls.is_empty() {
        com_release(parent_folder);
        return bind_context_menu_via_item_array(abs_pidls);
    }

    let sf_vtbl = *(parent_folder as *const *const IShellFolderVtbl);
    let mut icm: *mut c_void = null_mut();
    let hr_ui = ((*sf_vtbl).get_ui_object_of)(
        parent_folder,
        hwnd,
        rel_pidls.len() as u32,
        rel_pidls.as_ptr(),
        &IID_ICONTEXTMENU,
        null_mut(),
        &mut icm,
    );
    com_release(parent_folder);

    if hr_ui >= 0 && !icm.is_null() {
        return icm;
    }

    if used_cached {
        release_shell_cache();
        return resolve_context_menu(hwnd, abs_pidls, first_parent, false);
    }

    bind_context_menu_via_item_array(abs_pidls)
}

unsafe fn build_native_shell_menu(
    hwnd: HWND,
    paths: &[String],
    extended: bool,
) -> Option<(*mut c_void, HMENU)> {
    if paths.is_empty() {
        return None;
    }
    let mut abs_pidls = PidlList::new();
    for p in paths {
        let norm = normalize_shell_path(p);
        let pidl = path_to_pidl(&norm);
        if !pidl.is_null() {
            abs_pidls.items.push((norm, pidl));
        }
    }
    if abs_pidls.items.is_empty() {
        return None;
    }

    let first_parent = Path::new(&abs_pidls.items[0].0)
        .parent()
        .map(|p| p.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    let icm = resolve_context_menu(hwnd, &abs_pidls, &first_parent, true);
    if icm.is_null() {
        return None;
    }

    let mut hmenu = CreatePopupMenu();
    if hmenu.is_null() {
        com_release(icm);
        return None;
    }

    let ext_flag = if extended { CMF_EXTENDEDVERBS } else { 0 };
    let icm_vtbl = *(icm as *const *const IContextMenuVtbl);
    let mut hr_qcm = ((*icm_vtbl).query_context_menu)(
        icm,
        hmenu,
        0,
        SHELL_ID_FIRST,
        SHELL_ID_LAST,
        CMF_NORMAL | CMF_EXPLORE | ext_flag,
    );
    if hr_qcm < 0 {
        DestroyMenu(hmenu);
        hmenu = CreatePopupMenu();
        if hmenu.is_null() {
            com_release(icm);
            return None;
        }
        hr_qcm = ((*icm_vtbl).query_context_menu)(
            icm,
            hmenu,
            0,
            SHELL_ID_FIRST,
            SHELL_ID_LAST,
            CMF_NORMAL | ext_flag,
        );
    }
    if hr_qcm < 0 {
        DestroyMenu(hmenu);
        com_release(icm);
        return None;
    }

    Some((icm, hmenu))
}

/// Releases any thread-local cached parent `IShellFolder` before window shutdown.
pub fn release_shell_cache() {
    let old_pf = LAST_PARENT_FOLDER.with(|slot| slot.borrow_mut().take().map(|(_, p)| p));
    if let Some(pf) = old_pf {
        unsafe { com_release(pf) };
    }
}

/// Silently pre-warms Explorer shell context-menu DLLs in a background STA thread after startup.
pub fn spawn_shell_warmup(sample_path: PathBuf) {
    thread::spawn(move || unsafe {
        let co_ok = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) >= 0;
        let target = if sample_path.exists() {
            sample_path
        } else if let Ok(exe) = std::env::current_exe() {
            exe
        } else {
            PathBuf::from("C:\\")
        };
        let wt = wide(&target.to_string_lossy());
        let pidl = ILCreateFromPathW(wt.as_ptr());
        if !pidl.is_null() {
            let mut pf: *mut c_void = null_mut();
            let mut child: *mut ITEMIDLIST = null_mut();
            if SHBindToParent(pidl, &IID_ISHELLFOLDER, &mut pf, &mut child) >= 0
                && !pf.is_null()
                && !child.is_null()
            {
                let sf_vtbl = *(pf as *const *const IShellFolderVtbl);
                let mut icm: *mut c_void = null_mut();
                let child_const = child as *const ITEMIDLIST;
                if ((*sf_vtbl).get_ui_object_of)(
                    pf,
                    null_mut(),
                    1,
                    &child_const,
                    &IID_ICONTEXTMENU,
                    null_mut(),
                    &mut icm,
                ) >= 0
                    && !icm.is_null()
                {
                    let hmenu = CreatePopupMenu();
                    if !hmenu.is_null() {
                        let icm_vtbl = *(icm as *const *const IContextMenuVtbl);
                        let _ = ((*icm_vtbl).query_context_menu)(
                            icm,
                            hmenu,
                            0,
                            SHELL_ID_FIRST,
                            SHELL_ID_LAST,
                            CMF_NORMAL,
                        );
                        DestroyMenu(hmenu);
                    }
                    com_release(icm);
                }
            }
            com_release(pf);
            ILFree(pidl);
        }
        if co_ok {
            CoUninitialize();
        }
        lighthing_core::trim_process_heap();
    });
}

/// Forwards menu-only owner-drawn / dynamic submenu messages to active `IContextMenu3`/`IContextMenu2`.
pub fn forward_menu_message(msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    if !matches!(
        msg,
        WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
    ) {
        return None;
    }
    // Control owner-draw (status bar / filter combobox / chip) uses CtlID != 0; never hijack it.
    if matches!(msg, WM_DRAWITEM | WM_MEASUREITEM) && (wparam != 0 || lparam == 0) {
        return None;
    }
    let active = ACTIVE_SHELL_MENU.with(|slot| {
        let m = (*slot.borrow())?;
        unsafe {
            if !m.icm3.is_null() {
                com_add_ref(m.icm3);
            }
            if !m.icm2.is_null() {
                com_add_ref(m.icm2);
            }
        }
        Some(m)
    })?;
    let mut out = None;
    unsafe {
        if !active.icm3.is_null() {
            let vtbl = *(active.icm3 as *const *const IContextMenu3Vtbl);
            let mut lres: LRESULT = 0;
            if ((*vtbl).handle_menu_msg2)(active.icm3, msg, wparam, lparam, &mut lres) >= 0 {
                out = Some(lres);
            }
        } else if !active.icm2.is_null() && msg != WM_MENUCHAR {
            let vtbl = *(active.icm2 as *const *const IContextMenu2Vtbl);
            if ((*vtbl).handle_menu_msg)(active.icm2, msg, wparam, lparam) >= 0 {
                out = Some(if msg == WM_INITMENUPOPUP { 0 } else { 1 });
            }
        }
        com_release(active.icm3);
        com_release(active.icm2);
    }
    out
}

pub struct ShellTopLabels<'a> {
    pub open_path: Option<&'a str>,
    pub terminal: Option<&'a str>,
    pub copy_name: Option<&'a str>,
    pub copy_path: Option<&'a str>,
    pub copy_wsl: Option<&'a str>,
    pub set_run_count: Option<&'a str>,
    pub delete_wsl: Option<&'a str>,
}

pub enum ShellMenuOutcome {
    Cancelled,
    Custom(u32),
    ShellInvoked,
    FallbackNeeded,
}

pub fn show_explorer_context_menu(
    hwnd: HWND,
    paths: &[String],
    pt: POINT,
    top_labels: &ShellTopLabels<'_>,
) -> ShellMenuOutcome {
    if paths.is_empty() {
        return ShellMenuOutcome::Cancelled;
    }
    unsafe {
        let shift_down = GetKeyState(VK_SHIFT as i32) < 0;
        let Some((icm, hmenu)) = build_native_shell_menu(hwnd, paths, shift_down) else {
            return ShellMenuOutcome::FallbackNeeded;
        };

        // Prepend enabled Lighthing quick actions at the top of the native Explorer menu
        let top_items: [(u32, Option<&str>); 7] = [
            (CTX_TOP_OPEN_PATH, top_labels.open_path),
            (CTX_TOP_TERMINAL, top_labels.terminal),
            (CTX_TOP_COPY_NAME, top_labels.copy_name),
            (CTX_TOP_COPY_PATH, top_labels.copy_path),
            (CTX_TOP_COPY_WSL, top_labels.copy_wsl),
            (CTX_TOP_SET_RUN_COUNT, top_labels.set_run_count),
            (CTX_TOP_DELETE_WSL, top_labels.delete_wsl),
        ];
        let mut pos = 0u32;
        for (cid, label_opt) in top_items {
            if let Some(label) = label_opt {
                InsertMenuW(
                    hmenu,
                    pos,
                    MF_BYPOSITION | MF_STRING,
                    cid as usize,
                    wide(label).as_ptr(),
                );
                pos += 1;
            }
        }
        if pos > 0 {
            InsertMenuW(hmenu, pos, MF_BYPOSITION | MF_SEPARATOR, 0, null());
        }

        let icm_vtbl = *(icm as *const *const IContextMenuVtbl);
        let icm3 = com_qi(icm, &IID_ICONTEXTMENU3);
        let icm2 = if icm3.is_null() {
            com_qi(icm, &IID_ICONTEXTMENU2)
        } else {
            null_mut()
        };
        let _guard = ActiveMenuGuard::install(icm2, icm3);

        let cmd = TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        ) as u32;

        drop(_guard);

        let outcome = if cmd == 0 {
            ShellMenuOutcome::Cancelled
        } else if cmd < SHELL_ID_FIRST {
            ShellMenuOutcome::Custom(cmd)
        } else if cmd <= SHELL_ID_LAST {
            let shift_invoked = GetKeyState(VK_SHIFT as i32) < 0;
            let ctrl_invoked = GetKeyState(VK_CONTROL as i32) < 0;
            let offset = (cmd - SHELL_ID_FIRST) as usize;
            let mut ici: CMINVOKECOMMANDINFOEX = std::mem::zeroed();
            ici.cbSize = std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32;
            ici.fMask = CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE;
            if shift_invoked {
                ici.fMask |= CMIC_MASK_SHIFT_DOWN;
            }
            if ctrl_invoked {
                ici.fMask |= CMIC_MASK_CONTROL_DOWN;
            }
            ici.hwnd = hwnd;
            ici.lpVerb = offset as PCSTR;
            ici.lpVerbW = offset as PCWSTR;
            ici.nShow = SW_SHOWNORMAL;
            ici.ptInvoke = pt;
            let _ = ((*icm_vtbl).invoke_command)(icm, &ici);
            ShellMenuOutcome::ShellInvoked
        } else {
            ShellMenuOutcome::Cancelled
        };

        DestroyMenu(hmenu);
        com_release(icm);
        outcome
    }
}

unsafe fn resolve_data_object(hwnd: HWND, paths: &[String]) -> *mut c_void {
    let mut abs_pidls = PidlList::new();
    for raw in paths {
        let norm = normalize_shell_path(raw);
        if norm.is_empty() {
            continue;
        }
        let pidl = path_to_pidl(&norm);
        if !pidl.is_null() {
            abs_pidls.items.push((norm, pidl));
        }
    }
    if abs_pidls.items.is_empty() {
        return null_mut();
    }

    let raw_pidls: Vec<*const ITEMIDLIST> = abs_pidls
        .items
        .iter()
        .map(|(_, p)| *p as *const ITEMIDLIST)
        .collect();
    let mut item_array: *mut c_void = null_mut();
    let hr_arr = SHCreateShellItemArrayFromIDLists(
        raw_pidls.len() as u32,
        raw_pidls.as_ptr(),
        &mut item_array,
    );
    if hr_arr >= 0 && !item_array.is_null() {
        let vtbl = *(item_array as *const *const IShellItemArrayVtbl);
        let mut pdata: *mut c_void = null_mut();
        let hr_bind = ((*vtbl).bind_to_handler)(
            item_array,
            null_mut(),
            &BHID_DATAOBJECT,
            &IID_IDATAOBJECT,
            &mut pdata,
        );
        com_release(item_array);
        if hr_bind >= 0 && !pdata.is_null() {
            return pdata;
        }
    }

    // Fallback for single item or same-parent selection via IShellFolder::GetUIObjectOf
    let first_parent = Path::new(&abs_pidls.items[0].0)
        .parent()
        .map(|p| p.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let all_same_parent = abs_pidls.items.len() <= 1
        || abs_pidls.items[1..].iter().all(|(p, _)| {
            Path::new(p)
                .parent()
                .map(|par| par.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default()
                == first_parent
        });
    if all_same_parent {
        let mut pf: *mut c_void = null_mut();
        let mut first_child: *mut ITEMIDLIST = null_mut();
        let hr = SHBindToParent(
            abs_pidls.items[0].1 as *const ITEMIDLIST,
            &IID_ISHELLFOLDER,
            &mut pf,
            &mut first_child,
        );
        if hr >= 0 && !pf.is_null() {
            let mut children: Vec<*const ITEMIDLIST> = Vec::with_capacity(abs_pidls.items.len());
            for (_, pidl) in &abs_pidls.items {
                let child = ILFindLastID(*pidl as *const ITEMIDLIST);
                if !child.is_null() {
                    children.push(child);
                }
            }
            let mut pdata: *mut c_void = null_mut();
            let mut hr_ui = -1;
            if !children.is_empty() {
                let sf_vtbl = *(pf as *const *const IShellFolderVtbl);
                hr_ui = ((*sf_vtbl).get_ui_object_of)(
                    pf,
                    hwnd,
                    children.len() as u32,
                    children.as_ptr(),
                    &IID_IDATAOBJECT,
                    null_mut(),
                    &mut pdata,
                );
            }
            com_release(pf);
            if hr_ui >= 0 && !pdata.is_null() {
                return pdata;
            }
        }
    }

    null_mut()
}

pub fn start_file_drag_drop(hwnd: HWND, paths: &[String]) -> Option<DROPEFFECT> {
    if paths.is_empty() {
        return None;
    }
    unsafe {
        let pdata = resolve_data_object(hwnd, paths);
        if pdata.is_null() {
            return None;
        }
        let mut out_effect: DROPEFFECT = 0;
        let hr = SHDoDragDrop(
            hwnd,
            pdata,
            null_mut(),
            DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
            &mut out_effect,
        );
        com_release(pdata);
        if hr == DRAGDROP_S_DROP {
            Some(out_effect)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Mutex;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetMenuItemCount;

    static SHELL_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn explorer_context_menu_resolves_for_dirs_files_and_drive_root() {
        let _guard = SHELL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let co_ok = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) >= 0;

            let dir_tmp = std::env::temp_dir();
            let dir_cur = std::env::current_dir().unwrap();
            let test_file = dir_tmp.join("lighthing_shell_menu_probe.txt");
            let dot_lock_dir = dir_tmp.join("session-test.json.lock");
            fs::write(&test_file, b"probe").unwrap();
            let _ = fs::create_dir_all(&dot_lock_dir);
            let dbl_slash_dir = dot_lock_dir.to_string_lossy().replacen('\\', r"\\", 1);
            let trailing_slash_dir = format!(r"{}\\", dir_cur.display());

            for target in [
                dir_tmp.to_string_lossy().into_owned(),
                dir_cur.to_string_lossy().into_owned(),
                test_file.to_string_lossy().into_owned(),
                dot_lock_dir.to_string_lossy().into_owned(),
                trailing_slash_dir,
                dbl_slash_dir,
                String::from("C:"),
                String::from(r"C:\"),
            ] {
                let res = build_native_shell_menu(null_mut(), std::slice::from_ref(&target), false);
                assert!(
                    res.is_some(),
                    "Expected native Explorer context menu to resolve for '{target}'"
                );
                let (icm, hmenu) = res.unwrap();
                let count = GetMenuItemCount(hmenu);
                DestroyMenu(hmenu);
                com_release(icm);
                assert!(
                    count >= 3,
                    "Expected >= 3 native Explorer menu items for '{target}', got {count}"
                );
            }
            assert_eq!(normalize_shell_path(r"G:\\ClaudeDesktop\\"), r"G:\ClaudeDesktop");

            let _ = fs::remove_dir_all(&dot_lock_dir);

            let missing = dir_tmp.join("__definitely_missing_path_for_menu_test_9999__");
            assert!(
                build_native_shell_menu(
                    null_mut(),
                    &[missing.to_string_lossy().into_owned()],
                    false
                )
                .is_none(),
                "Nonexistent path should fall back instead of resolving shell menu"
            );

            let _ = fs::remove_file(&test_file);
            release_shell_cache();
            if co_ok {
                CoUninitialize();
            }
        }
    }

    #[test]
    fn explorer_context_menu_resolves_for_multi_select_same_and_cross_folder() {
        let _guard = SHELL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let co_ok = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) >= 0;
            let base = std::env::temp_dir().join("lighthing_multi_menu_test");
            let sub_a = base.join("a");
            let sub_b = base.join("b");
            let _ = fs::remove_dir_all(&base);
            fs::create_dir_all(&sub_a).unwrap();
            fs::create_dir_all(&sub_b).unwrap();
            let f1 = sub_a.join("one.txt");
            let f2 = sub_a.join("two.txt");
            let f3 = sub_b.join("three.txt");
            fs::write(&f1, b"1").unwrap();
            fs::write(&f2, b"2").unwrap();
            fs::write(&f3, b"3").unwrap();

            // Same folder multi-select
            let same_paths = vec![
                f1.to_string_lossy().into_owned(),
                f2.to_string_lossy().into_owned(),
            ];
            let same_res = build_native_shell_menu(null_mut(), &same_paths, false);
            assert!(same_res.is_some(), "Expected same-folder multi-select menu");
            let (icm1, hm1) = same_res.unwrap();
            let c1 = GetMenuItemCount(hm1);
            DestroyMenu(hm1);
            com_release(icm1);
            assert!(c1 >= 3, "Expected >= 3 items for same-folder multi-select, got {c1}");

            // Cross-folder multi-select via SHCreateShellItemArrayFromIDLists + BHID_SFUIObject
            let cross_paths = vec![
                f1.to_string_lossy().into_owned(),
                f3.to_string_lossy().into_owned(),
            ];
            let cross_res = build_native_shell_menu(null_mut(), &cross_paths, false);
            assert!(cross_res.is_some(), "Expected cross-folder multi-select menu");
            let (icm2, hm2) = cross_res.unwrap();
            let c2 = GetMenuItemCount(hm2);
            DestroyMenu(hm2);
            com_release(icm2);
            assert!(c2 >= 2, "Expected >= 2 items for cross-folder multi-select, got {c2}");

            let _ = fs::remove_dir_all(&base);
            release_shell_cache();
            if co_ok {
                CoUninitialize();
            }
        }
    }

    #[test]
    fn drag_drop_data_object_resolves_for_single_folder_and_cross_folder_files() {
        let _guard = SHELL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let co_ok = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) >= 0;
            let base = std::env::temp_dir().join("lighthing_drag_drop_test");
            let sub_a = base.join("a");
            let sub_b = base.join("b");
            let _ = fs::remove_dir_all(&base);
            fs::create_dir_all(&sub_a).unwrap();
            fs::create_dir_all(&sub_b).unwrap();
            let f1 = sub_a.join("drag1.txt");
            let f2 = sub_b.join("drag2.txt");
            fs::write(&f1, b"hello").unwrap();
            fs::write(&f2, b"world").unwrap();

            for sel in [
                vec![f1.to_string_lossy().into_owned()],
                vec![sub_a.to_string_lossy().into_owned()],
                vec![
                    f1.to_string_lossy().into_owned(),
                    f2.to_string_lossy().into_owned(),
                ],
            ] {
                let pdata = resolve_data_object(null_mut(), &sel);
                assert!(
                    !pdata.is_null(),
                    "Expected valid IDataObject for drag-drop selection {sel:?}"
                );
                com_release(pdata);
            }

            let _ = fs::remove_dir_all(&base);
            if co_ok {
                CoUninitialize();
            }
        }
    }
}
