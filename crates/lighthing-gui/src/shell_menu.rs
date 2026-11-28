use std::cell::RefCell;
use std::ffi::c_void;
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::core::{GUID, HRESULT, PCSTR, PCWSTR};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_CONTROL, VK_SHIFT,
};
use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
use windows_sys::Win32::UI::Shell::{
    CMINVOKECOMMANDINFOEX, CMF_EXPLORE, CMF_EXTENDEDVERBS, CMF_NORMAL, CMIC_MASK_CONTROL_DOWN,
    CMIC_MASK_PTINVOKE, CMIC_MASK_SHIFT_DOWN, SHBindToParent, SHParseDisplayName,
};
const CMIC_MASK_UNICODE: u32 = 0x0000_4000;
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

const SHELL_ID_FIRST: u32 = 100;
const SHELL_ID_LAST: u32 = 0x7FFF;

const IID_ISHELLFOLDER: GUID = GUID::from_u128(0x000214E6_0000_0000_C000_000000000046);
const IID_ICONTEXTMENU: GUID = GUID::from_u128(0x000214E4_0000_0000_C000_000000000046);
const IID_ICONTEXTMENU2: GUID = GUID::from_u128(0x000214F4_0000_0000_C000_000000000046);
const IID_ICONTEXTMENU3: GUID = GUID::from_u128(0xBCFCE0A0_EC17_11D0_8D10_00A0C90F2719);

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
struct IContextMenu3Vtbl {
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
    handle_menu_msg: unsafe extern "system" fn(
        this: *mut c_void,
        u_msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> HRESULT,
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
}

struct ActiveMenuGuard {
    icm2: *mut c_void,
    icm3: *mut c_void,
}

impl ActiveMenuGuard {
    fn install(icm2: *mut c_void, icm3: *mut c_void) -> Self {
        ACTIVE_SHELL_MENU.with(|slot| {
            *slot.borrow_mut() = Some(ActiveMenu { icm2, icm3 });
        });
        Self { icm2, icm3 }
    }
}

impl Drop for ActiveMenuGuard {
    fn drop(&mut self) {
        ACTIVE_SHELL_MENU.with(|slot| {
            *slot.borrow_mut() = None;
        });
        unsafe {
            com_release(self.icm3);
            com_release(self.icm2);
        }
    }
}

struct PidlList {
    items: Vec<*mut ITEMIDLIST>,
}

impl PidlList {
    fn new() -> Self {
        Self { items: Vec::new() }
    }
}

impl Drop for PidlList {
    fn drop(&mut self) {
        unsafe {
            for pidl in self.items.drain(..) {
                if !pidl.is_null() {
                    CoTaskMemFree(pidl as *const _);
                }
            }
        }
    }
}

/// Forwards owner-drawn / dynamic submenu messages to the currently tracked Shell `IContextMenu3`/`IContextMenu2`.
pub fn forward_menu_message(msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    if !matches!(
        msg,
        WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
    ) {
        return None;
    }
    let active = ACTIVE_SHELL_MENU.with(|slot| *slot.borrow())?;
    unsafe {
        if !active.icm3.is_null() {
            let vtbl = *(active.icm3 as *const *const IContextMenu3Vtbl);
            let mut lres: LRESULT = 0;
            if ((*vtbl).handle_menu_msg2)(active.icm3, msg, wparam, lparam, &mut lres) >= 0 {
                return Some(lres);
            }
        }
        if !active.icm2.is_null() {
            let vtbl = *(active.icm2 as *const *const IContextMenu3Vtbl);
            if ((*vtbl).handle_menu_msg)(active.icm2, msg, wparam, lparam) >= 0 {
                return Some(if msg == WM_INITMENUPOPUP { 0 } else { 1 });
            }
        }
    }
    None
}

pub enum ShellMenuOutcome {
    Cancelled,
    Custom(u32),
    ShellInvoked,
    FallbackNeeded,
}

pub fn show_explorer_context_menu(hwnd: HWND, paths: &[String], pt: POINT) -> ShellMenuOutcome {
    if paths.is_empty() {
        return ShellMenuOutcome::Cancelled;
    }
    unsafe {
        let mut abs_pidls = PidlList::new();
        for p in paths {
            let mut pidl: *mut ITEMIDLIST = null_mut();
            let wp = wide(p);
            let hr = SHParseDisplayName(wp.as_ptr(), null_mut(), &mut pidl, 0, null_mut());
            if hr >= 0 && !pidl.is_null() {
                abs_pidls.items.push(pidl);
            }
        }
        if abs_pidls.items.is_empty() {
            return ShellMenuOutcome::FallbackNeeded;
        }

        // Bind first item's parent IShellFolder and gather all sibling items sharing the same parent dir
        let first_parent = Path::new(&paths[0])
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();

        let mut parent_folder: *mut c_void = null_mut();
        let mut child0: *mut ITEMIDLIST = null_mut();
        let hr_bind = SHBindToParent(
            abs_pidls.items[0],
            &IID_ISHELLFOLDER,
            &mut parent_folder,
            &mut child0,
        );
        if hr_bind < 0 || parent_folder.is_null() || child0.is_null() {
            com_release(parent_folder);
            return ShellMenuOutcome::FallbackNeeded;
        }

        let mut rel_pidls: Vec<*const ITEMIDLIST> = vec![child0 as *const ITEMIDLIST];
        let mut extra_folders: Vec<*mut c_void> = Vec::new();
        for (idx, abs_p) in abs_pidls.items.iter().enumerate().skip(1) {
            let item_parent = Path::new(&paths[idx])
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            if item_parent.eq_ignore_ascii_case(&first_parent) {
                let mut pf: *mut c_void = null_mut();
                let mut ch: *mut ITEMIDLIST = null_mut();
                if SHBindToParent(*abs_p, &IID_ISHELLFOLDER, &mut pf, &mut ch) >= 0 && !ch.is_null()
                {
                    rel_pidls.push(ch as *const ITEMIDLIST);
                    extra_folders.push(pf);
                } else {
                    com_release(pf);
                }
            }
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
        for pf in extra_folders {
            com_release(pf);
        }
        com_release(parent_folder);

        if hr_ui < 0 || icm.is_null() {
            return ShellMenuOutcome::FallbackNeeded;
        }

        let hmenu = CreatePopupMenu();
        if hmenu.is_null() {
            com_release(icm);
            return ShellMenuOutcome::FallbackNeeded;
        }

        let shift_down = GetKeyState(VK_SHIFT as i32) < 0;
        let ctrl_down = GetKeyState(VK_CONTROL as i32) < 0;
        let mut qcm_flags = CMF_NORMAL | CMF_EXPLORE;
        if shift_down {
            qcm_flags |= CMF_EXTENDEDVERBS;
        }

        let icm_vtbl = *(icm as *const *const IContextMenu3Vtbl);
        let hr_qcm = ((*icm_vtbl).query_context_menu)(
            icm,
            hmenu,
            0,
            SHELL_ID_FIRST,
            SHELL_ID_LAST,
            qcm_flags,
        );
        if hr_qcm < 0 {
            DestroyMenu(hmenu);
            com_release(icm);
            return ShellMenuOutcome::FallbackNeeded;
        }

        // Prepend Lighthing quick actions at the top of the native Explorer menu
        let top_items: [(u32, u32, &str); 6] = [
            (0, CTX_TOP_OPEN_PATH, "Open &Path\tCtrl+Enter"),
            (1, CTX_TOP_TERMINAL, "Open &Terminal Here\tCtrl+Shift+T"),
            (2, CTX_TOP_COPY_NAME, "Copy &Name\tCtrl+Alt+C"),
            (3, CTX_TOP_COPY_PATH, "Copy Full Path\tCtrl+Shift+C"),
            (4, CTX_TOP_COPY_WSL, "Copy &WSL Path (/mnt/...)\tAlt+Shift+C"),
            (5, 0, ""),
        ];
        for (pos, cid, label) in top_items {
            if label.is_empty() {
                InsertMenuW(hmenu, pos, MF_BYPOSITION | MF_SEPARATOR, 0, null());
            } else {
                InsertMenuW(
                    hmenu,
                    pos,
                    MF_BYPOSITION | MF_STRING,
                    cid as usize,
                    wide(label).as_ptr(),
                );
            }
        }

        let icm3 = com_qi(icm, &IID_ICONTEXTMENU3);
        let icm2 = com_qi(icm, &IID_ICONTEXTMENU2);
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
        } else {
            let offset = (cmd - SHELL_ID_FIRST) as usize;
            let mut ici: CMINVOKECOMMANDINFOEX = std::mem::zeroed();
            ici.cbSize = std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32;
            ici.fMask = CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE;
            if shift_down {
                ici.fMask |= CMIC_MASK_SHIFT_DOWN;
            }
            if ctrl_down {
                ici.fMask |= CMIC_MASK_CONTROL_DOWN;
            }
            ici.hwnd = hwnd;
            ici.lpVerb = offset as PCSTR;
            ici.lpVerbW = offset as PCWSTR;
            ici.nShow = SW_SHOWNORMAL;
            ici.ptInvoke = pt;
            let _ = ((*icm_vtbl).invoke_command)(icm, &ici);
            ShellMenuOutcome::ShellInvoked
        };

        DestroyMenu(hmenu);
        com_release(icm);
        outcome
    }
}
