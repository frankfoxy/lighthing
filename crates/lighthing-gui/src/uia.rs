use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::{FARPROC, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows_sys::Win32::System::Variant::{VARIANT, VT_I4};

use crate::theme::wide;

pub const WM_GETOBJECT: u32 = 0x003D;
pub const UIA_ROOT_OBJECT_ID: i32 = -25;
pub const OBJID_CLIENT: i32 = -4;

const PROVIDER_OPTIONS_SERVER_SIDE_PROVIDER: i32 = 2;
const PROVIDER_OPTIONS_USE_COM_THREADING: i32 = 32;
const UIA_CONTROL_TYPE_PROPERTY_ID: i32 = 30003;
const UIA_LIST_CONTROL_TYPE_ID: i32 = 50008;

const S_OK: HRESULT = 0;
const E_NOINTERFACE: HRESULT = 0x8000_4002u32 as i32;
const E_POINTER: HRESULT = 0x8000_4003u32 as i32;
const E_FAIL: HRESULT = 0x8000_4005u32 as i32;

const IID_IUNKNOWN: GUID = GUID {
    data1: 0x0000_0000,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

const IID_IRAW_ELEMENT_PROVIDER_SIMPLE: GUID = GUID {
    data1: 0xD6DD_68D1,
    data2: 0x86FD,
    data3: 0x4332,
    data4: [0x86, 0x66, 0x9A, 0xBE, 0xDE, 0xA2, 0xD2, 0x4C],
};

type UiaReturnRawElementProviderFn =
    unsafe extern "system" fn(HWND, WPARAM, LPARAM, *mut c_void) -> LRESULT;
type UiaHostProviderFromHwndFn = unsafe extern "system" fn(HWND, *mut *mut c_void) -> HRESULT;

struct UiaApi {
    return_raw: UiaReturnRawElementProviderFn,
    host_from_hwnd: UiaHostProviderFromHwndFn,
}

static UIA_API: OnceLock<Option<UiaApi>> = OnceLock::new();

fn uia_api() -> Option<&'static UiaApi> {
    UIA_API
        .get_or_init(|| unsafe {
            let mod_name = wide("UIAutomationCore.dll");
            let mut hmod = GetModuleHandleW(mod_name.as_ptr());
            if hmod.is_null() {
                hmod = LoadLibraryExW(mod_name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            }
            if hmod.is_null() {
                return None;
            }
            let ret_raw = GetProcAddress(hmod, c"UiaReturnRawElementProvider".as_ptr().cast())?;
            let host_fn = GetProcAddress(hmod, c"UiaHostProviderFromHwnd".as_ptr().cast())?;
            Some(UiaApi {
                return_raw: std::mem::transmute::<FARPROC, UiaReturnRawElementProviderFn>(Some(
                    ret_raw,
                )),
                host_from_hwnd: std::mem::transmute::<FARPROC, UiaHostProviderFromHwndFn>(Some(
                    host_fn,
                )),
            })
        })
        .as_ref()
}

/// Disconnects any active UIA provider registered for `hwnd` during window teardown
/// without forcing `UIAutomationCore.dll` to load if it isn't already loaded.
pub unsafe fn disconnect_listview_uia_if_loaded(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    let mod_name = wide("UIAutomationCore.dll");
    let hmod = GetModuleHandleW(mod_name.as_ptr());
    if hmod.is_null() {
        return;
    }
    if let Some(proc_ptr) = GetProcAddress(hmod, c"UiaReturnRawElementProvider".as_ptr().cast()) {
        let ret_raw: UiaReturnRawElementProviderFn =
            std::mem::transmute::<FARPROC, UiaReturnRawElementProviderFn>(Some(proc_ptr));
        let _ = ret_raw(hwnd, 0, 0, null_mut());
    }
}

#[repr(C)]
struct IRawElementProviderSimpleVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_provider_options: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
    get_pattern_provider: unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> HRESULT,
    get_property_value: unsafe extern "system" fn(*mut c_void, i32, *mut VARIANT) -> HRESULT,
    get_host_raw_element_provider: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
}

static LEAF_LIST_VTBL: IRawElementProviderSimpleVtbl = IRawElementProviderSimpleVtbl {
    query_interface: leaf_query_interface,
    add_ref: leaf_add_ref,
    release: leaf_release,
    get_provider_options: leaf_get_provider_options,
    get_pattern_provider: leaf_get_pattern_provider,
    get_property_value: leaf_get_property_value,
    get_host_raw_element_provider: leaf_get_host_raw_element_provider,
};

/// Minimal zero-child server-side UIA provider for our virtual 250k-row ListView.
///
/// Returning this for `UiaRootObjectId` prevents `UIAutomationCore.dll` from
/// loading its built-in `SysListView32` MSAA/UIA proxy, which would otherwise
/// walk all 250,000 virtual rows x 10 columns on the UI thread when screen
/// recorders or window pickers inspect the window.
#[repr(C)]
struct LeafListProvider {
    vtbl: *const IRawElementProviderSimpleVtbl,
    ref_count: AtomicU32,
    hwnd: HWND,
}

impl LeafListProvider {
    fn new_raw(hwnd: HWND) -> *mut c_void {
        Box::into_raw(Box::new(Self {
            vtbl: &LEAF_LIST_VTBL,
            ref_count: AtomicU32::new(1),
            hwnd,
        }))
        .cast()
    }
}

#[inline]
fn guid_eq(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

unsafe extern "system" fn leaf_query_interface(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = null_mut();
    if riid.is_null() {
        return E_POINTER;
    }
    if guid_eq(&*riid, &IID_IUNKNOWN) || guid_eq(&*riid, &IID_IRAW_ELEMENT_PROVIDER_SIMPLE) {
        let _ = leaf_add_ref(this);
        *ppv = this;
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "system" fn leaf_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let me = &*(this as *const LeafListProvider);
    me.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn leaf_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let me = &*(this as *const LeafListProvider);
    let prev = me.ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(this as *mut LeafListProvider));
    }
    prev - 1
}

unsafe extern "system" fn leaf_get_provider_options(
    _this: *mut c_void,
    p_ret: *mut i32,
) -> HRESULT {
    if p_ret.is_null() {
        return E_POINTER;
    }
    *p_ret = PROVIDER_OPTIONS_SERVER_SIDE_PROVIDER | PROVIDER_OPTIONS_USE_COM_THREADING;
    S_OK
}

unsafe extern "system" fn leaf_get_pattern_provider(
    _this: *mut c_void,
    _pattern_id: i32,
    p_ret: *mut *mut c_void,
) -> HRESULT {
    if p_ret.is_null() {
        return E_POINTER;
    }
    *p_ret = null_mut();
    S_OK
}

unsafe extern "system" fn leaf_get_property_value(
    _this: *mut c_void,
    property_id: i32,
    p_ret: *mut VARIANT,
) -> HRESULT {
    if p_ret.is_null() {
        return E_POINTER;
    }
    *p_ret = std::mem::zeroed();
    if property_id == UIA_CONTROL_TYPE_PROPERTY_ID {
        (*p_ret).Anonymous.Anonymous.vt = VT_I4;
        (*p_ret).Anonymous.Anonymous.Anonymous.lVal = UIA_LIST_CONTROL_TYPE_ID;
    }
    S_OK
}

unsafe extern "system" fn leaf_get_host_raw_element_provider(
    this: *mut c_void,
    p_ret: *mut *mut c_void,
) -> HRESULT {
    if p_ret.is_null() {
        return E_POINTER;
    }
    *p_ret = null_mut();
    if this.is_null() {
        return E_POINTER;
    }
    let Some(api) = uia_api() else {
        return E_FAIL;
    };
    let me = &*(this as *const LeafListProvider);
    (api.host_from_hwnd)(me.hwnd, p_ret)
}

/// Handles `WM_GETOBJECT` with `lparam == UiaRootObjectId` for the virtual ListView.
pub unsafe fn handle_listview_wm_getobject(
    hwnd: HWND,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(api) = uia_api() else {
        return 0;
    };
    let raw = LeafListProvider::new_raw(hwnd);
    let lr = (api.return_raw)(hwnd, wparam, lparam, raw);
    leaf_release(raw);
    lr
}

/// Releases any COM interface pointer returned in tests.
#[cfg(test)]
unsafe fn release_unknown(ptr: *mut c_void) {
    if !ptr.is_null() {
        let vtbl = *(ptr as *const *const IRawElementProviderSimpleVtbl);
        ((*vtbl).release)(ptr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Variant::VT_EMPTY;
    use windows_sys::Win32::UI::Controls::{
        InitCommonControlsEx, ICC_LISTVIEW_CLASSES, INITCOMMONCONTROLSEX, LVS_OWNERDATA,
        LVS_REPORT, WC_LISTVIEWW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, SendMessageW, WS_CHILD, WS_POPUP,
    };

    #[test]
    fn leaf_provider_com_refcount_and_properties() {
        unsafe {
            let hinst = GetModuleHandleW(null());
            let hwnd = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("").as_ptr(),
                WS_POPUP,
                0,
                0,
                120,
                80,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            assert!(!hwnd.is_null());

            let raw = LeafListProvider::new_raw(hwnd);
            let vtbl = &*(*(raw as *const *const IRawElementProviderSimpleVtbl));

            let mut unk: *mut c_void = null_mut();
            assert_eq!((vtbl.query_interface)(raw, &IID_IUNKNOWN, &mut unk), S_OK);
            assert_eq!(unk, raw);

            let mut simp: *mut c_void = null_mut();
            assert_eq!(
                (vtbl.query_interface)(raw, &IID_IRAW_ELEMENT_PROVIDER_SIMPLE, &mut simp),
                S_OK
            );
            assert_eq!(simp, raw);

            let bogon = GUID {
                data1: 0x1234_5678,
                data2: 0x1111,
                data3: 0x2222,
                data4: [1, 2, 3, 4, 5, 6, 7, 8],
            };
            let mut missing: *mut c_void = std::ptr::dangling_mut::<c_void>();
            assert_eq!(
                (vtbl.query_interface)(raw, &bogon, &mut missing),
                E_NOINTERFACE
            );
            assert!(missing.is_null());

            let mut opts: i32 = 0;
            assert_eq!((vtbl.get_provider_options)(raw, &mut opts), S_OK);
            assert_eq!(
                opts,
                PROVIDER_OPTIONS_SERVER_SIDE_PROVIDER | PROVIDER_OPTIONS_USE_COM_THREADING
            );

            let mut pat: *mut c_void = std::ptr::dangling_mut::<c_void>();
            assert_eq!((vtbl.get_pattern_provider)(raw, 10002, &mut pat), S_OK);
            assert!(pat.is_null());

            let mut v_ctrl: VARIANT = std::mem::zeroed();
            assert_eq!(
                (vtbl.get_property_value)(raw, UIA_CONTROL_TYPE_PROPERTY_ID, &mut v_ctrl),
                S_OK
            );
            assert_eq!(v_ctrl.Anonymous.Anonymous.vt, VT_I4);
            assert_eq!(
                v_ctrl.Anonymous.Anonymous.Anonymous.lVal,
                UIA_LIST_CONTROL_TYPE_ID
            );

            let mut v_other: VARIANT = std::mem::zeroed();
            assert_eq!((vtbl.get_property_value)(raw, 30005, &mut v_other), S_OK);
            assert_eq!(v_other.Anonymous.Anonymous.vt, VT_EMPTY);

            let mut host_prov: *mut c_void = null_mut();
            assert_eq!(
                (vtbl.get_host_raw_element_provider)(raw, &mut host_prov),
                S_OK
            );
            assert!(!host_prov.is_null());
            release_unknown(host_prov);

            assert_eq!((vtbl.release)(simp), 2);
            assert_eq!((vtbl.release)(unk), 1);
            assert_eq!((vtbl.release)(raw), 0);

            DestroyWindow(hwnd);
        }
    }

    #[test]
    fn handle_listview_wm_getobject_succeeds_for_virtual_listview() {
        unsafe {
            let icc = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_LISTVIEW_CLASSES,
            };
            InitCommonControlsEx(&icc);

            let hinst = GetModuleHandleW(null());
            let host = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("").as_ptr(),
                WS_POPUP,
                0,
                0,
                640,
                480,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            assert!(!host.is_null());

            let lv = CreateWindowExW(
                0,
                WC_LISTVIEWW,
                wide("").as_ptr(),
                WS_CHILD | LVS_REPORT | LVS_OWNERDATA,
                0,
                0,
                620,
                440,
                host,
                null_mut(),
                hinst,
                null(),
            );
            assert!(!lv.is_null());
            SendMessageW(lv, 0x102F /* LVM_SETITEMCOUNT */, 250_000, 0);

            let lr = handle_listview_wm_getobject(lv, 0, UIA_ROOT_OBJECT_ID as isize);
            assert_ne!(lr, 0);

            disconnect_listview_uia_if_loaded(lv);
            DestroyWindow(host);
        }
    }
}
