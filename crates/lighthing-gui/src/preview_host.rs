use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows_sys::core::{GUID, PCWSTR};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::System::Com::{
    CLSIDFromString, CoCreateInstance, CoFreeUnusedLibrariesEx, CoInitializeEx, CoUninitialize,
    CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows_sys::Win32::System::Threading::{
    OpenProcess, TerminateProcess, CREATE_NO_WINDOW, PROCESS_TERMINATE,
};
use windows_sys::Win32::UI::Shell::{SHCreateItemFromParsingName, SHCreateStreamOnFileEx};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, PostMessageW, PostQuitMessage, RegisterClassW, SetWindowLongPtrW,
    TranslateMessage, CREATESTRUCTW, GWLP_USERDATA, HWND_MESSAGE, MSG, WM_APP, WM_CREATE,
    WM_DESTROY, WNDCLASSW,
};

use crate::theme::wide;

pub const WM_SHELL_PREVIEW_EVENT: u32 = WM_APP + 81;
const WM_HOST_CMD: u32 = WM_APP + 1;
const PROTO_PREFIX: &str = "\x1ELTHG_PH:";

const STGM_READ: u32 = 0x0000_0000;
const STGM_SHARE_DENY_NONE: u32 = 0x0000_0040;
const REGDB_E_CLASSNOTREG: i32 = 0x8004_0154u32 as i32;

const IID_ISHELLITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);
const IID_IPREVIEW_HANDLER: GUID = GUID::from_u128(0x8895b1c6_b41f_4c1c_a562_0d564250836f);
const IID_IINITIALIZE_WITH_FILE: GUID = GUID::from_u128(0xb7d14566_0509_4cce_a71f_0a554233bd9b);
const IID_IINITIALIZE_WITH_STREAM: GUID = GUID::from_u128(0xb824b49d_22ac_4161_ac8a_9916e8fa3f7f);
const IID_IINITIALIZE_WITH_ITEM: GUID = GUID::from_u128(0x7f73be3f_fb79_493c_a6c7_7ee14e245841);

#[repr(C)]
struct IUnknownVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct ComPtr {
    vtbl: *const IUnknownVtbl,
}

#[repr(C)]
struct IPreviewHandlerVtbl {
    base: IUnknownVtbl,
    set_window: unsafe extern "system" fn(this: *mut c_void, hwnd: HWND, prc: *const RECT) -> i32,
    set_rect: unsafe extern "system" fn(this: *mut c_void, prc: *const RECT) -> i32,
    do_preview: unsafe extern "system" fn(this: *mut c_void) -> i32,
    unload: unsafe extern "system" fn(this: *mut c_void) -> i32,
    set_focus: unsafe extern "system" fn(this: *mut c_void) -> i32,
    query_focus: unsafe extern "system" fn(this: *mut c_void, phwnd: *mut HWND) -> i32,
    translate_accelerator: unsafe extern "system" fn(this: *mut c_void, pmsg: *const c_void) -> i32,
}

#[repr(C)]
struct IInitializeWithFileVtbl {
    base: IUnknownVtbl,
    initialize:
        unsafe extern "system" fn(this: *mut c_void, psz_file_path: PCWSTR, grf_mode: u32) -> i32,
}

#[repr(C)]
struct IInitializeWithStreamVtbl {
    base: IUnknownVtbl,
    initialize:
        unsafe extern "system" fn(this: *mut c_void, pstream: *mut c_void, grf_mode: u32) -> i32,
}

#[repr(C)]
struct IInitializeWithItemVtbl {
    base: IUnknownVtbl,
    initialize:
        unsafe extern "system" fn(this: *mut c_void, psi: *mut c_void, grf_mode: u32) -> i32,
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

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum HostRequest {
    Load {
        gen: u64,
        host_hwnd: isize,
        width: i32,
        height: i32,
        path: String,
        clsid: String,
    },
    Resize {
        gen: u64,
        width: i32,
        height: i32,
    },
    Unload {
        gen: u64,
    },
    Ping {
        seq: u64,
    },
    Quit,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum HostResponse {
    Loaded {
        gen: u64,
        ok: bool,
        error: Option<String>,
    },
    Resized {
        gen: u64,
    },
    Unloaded {
        gen: u64,
    },
    Pong {
        seq: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellPreviewEvent {
    Loaded {
        gen: u64,
        clsid: String,
        requested_w: i32,
        requested_h: i32,
    },
    Failed {
        gen: u64,
        clsid: String,
        error: String,
    },
    TimedOut {
        gen: u64,
        clsid: String,
    },
    CrashedOrHung {
        gen: u64,
        clsid: Option<String>,
    },
}

impl ShellPreviewEvent {
    pub fn gen(&self) -> u64 {
        match self {
            Self::Loaded { gen, .. }
            | Self::Failed { gen, .. }
            | Self::TimedOut { gen, .. }
            | Self::CrashedOrHung { gen, .. } => *gen,
        }
    }
}

fn encode_response(resp: &HostResponse) -> String {
    let json = serde_json::to_string(resp).unwrap_or_default();
    format!("\n{PROTO_PREFIX}{json}\n")
}

fn decode_response_line(line: &str) -> Option<HostResponse> {
    let pos = line.find(PROTO_PREFIX)?;
    let payload = line[pos + PROTO_PREFIX.len()..].trim();
    if payload.is_empty() {
        return None;
    }
    serde_json::from_str::<HostResponse>(payload).ok()
}

fn write_host_response(out: &mut io::Stdout, resp: &HostResponse) {
    let encoded = encode_response(resp);
    let _ = out.write_all(encoded.as_bytes());
    let _ = out.flush();
}

struct ActiveHandler {
    gen: u64,
    handler: *mut c_void,
}

impl ActiveHandler {
    unsafe fn resize(&self, width: i32, height: i32) {
        if self.handler.is_null() {
            return;
        }
        let rc = RECT {
            left: 0,
            top: 0,
            right: width.max(1),
            bottom: height.max(1),
        };
        let vtbl = &*(*(self.handler as *const *const IPreviewHandlerVtbl));
        let _ = (vtbl.set_rect)(self.handler, &rc);
    }

    unsafe fn unload(&mut self) {
        if !self.handler.is_null() {
            let vtbl = &*(*(self.handler as *const *const IPreviewHandlerVtbl));
            let _ = (vtbl.unload)(self.handler);
            com_release(self.handler);
            self.handler = null_mut();
        }
    }
}

impl Drop for ActiveHandler {
    fn drop(&mut self) {
        unsafe {
            self.unload();
        }
    }
}

unsafe fn open_handler_in_host(
    gen: u64,
    host_hwnd: isize,
    width: i32,
    height: i32,
    path: &str,
    clsid_str: &str,
) -> Result<ActiveHandler, String> {
    let w_clsid = wide(clsid_str);
    let mut clsid = GUID::from_u128(0);
    let hr_clsid = CLSIDFromString(w_clsid.as_ptr(), &mut clsid);
    if hr_clsid < 0 {
        return Err(format!("Invalid previewer CLSID (0x{:08X})", hr_clsid as u32));
    }

    let mut ph: *mut c_void = null_mut();
    let mut hr = CoCreateInstance(
        &clsid,
        null_mut(),
        CLSCTX_LOCAL_SERVER,
        &IID_IPREVIEW_HANDLER,
        &mut ph,
    );
    if (hr == REGDB_E_CLASSNOTREG || hr < 0 || ph.is_null())
        && (hr == REGDB_E_CLASSNOTREG || ph.is_null())
    {
        hr = CoCreateInstance(
            &clsid,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_IPREVIEW_HANDLER,
            &mut ph,
        );
    }
    if hr < 0 || ph.is_null() {
        return Err(format!("CoCreateInstance failed (0x{:08X})", hr as u32));
    }

    let wpath = wide(path);
    let mut initialized = false;

    let init_file = com_qi(ph, &IID_IINITIALIZE_WITH_FILE);
    if !init_file.is_null() {
        let vtbl = &*(*(init_file as *const *const IInitializeWithFileVtbl));
        initialized = (vtbl.initialize)(init_file, wpath.as_ptr(), STGM_READ) >= 0;
        com_release(init_file);
    }

    if !initialized {
        let init_stream = com_qi(ph, &IID_IINITIALIZE_WITH_STREAM);
        if !init_stream.is_null() {
            let mut pstm: *mut c_void = null_mut();
            if SHCreateStreamOnFileEx(
                wpath.as_ptr(),
                STGM_READ | STGM_SHARE_DENY_NONE,
                0,
                0,
                null_mut(),
                &mut pstm,
            ) >= 0
                && !pstm.is_null()
            {
                let vtbl = &*(*(init_stream as *const *const IInitializeWithStreamVtbl));
                initialized = (vtbl.initialize)(init_stream, pstm, STGM_READ) >= 0;
                com_release(pstm);
            }
            com_release(init_stream);
        }
    }

    if !initialized {
        let init_item = com_qi(ph, &IID_IINITIALIZE_WITH_ITEM);
        if !init_item.is_null() {
            let mut psi: *mut c_void = null_mut();
            if SHCreateItemFromParsingName(wpath.as_ptr(), null_mut(), &IID_ISHELLITEM, &mut psi)
                >= 0
                && !psi.is_null()
            {
                let vtbl = &*(*(init_item as *const *const IInitializeWithItemVtbl));
                initialized = (vtbl.initialize)(init_item, psi, STGM_READ) >= 0;
                com_release(psi);
            }
            com_release(init_item);
        }
    }

    if !initialized {
        com_release(ph);
        return Err(String::from("Preview handler initialization failed"));
    }

    let rc = RECT {
        left: 0,
        top: 0,
        right: width.max(1),
        bottom: height.max(1),
    };
    let vtbl = &*(*(ph as *const *const IPreviewHandlerVtbl));
    let hr_sw = (vtbl.set_window)(ph, host_hwnd as HWND, &rc);
    if hr_sw < 0 {
        com_release(ph);
        return Err(format!("IPreviewHandler::SetWindow failed (0x{:08X})", hr_sw as u32));
    }
    let hr_dp = (vtbl.do_preview)(ph);
    if hr_dp < 0 {
        let _ = (vtbl.unload)(ph);
        com_release(ph);
        return Err(format!("IPreviewHandler::DoPreview failed (0x{:08X})", hr_dp as u32));
    }

    Ok(ActiveHandler { gen, handler: ph })
}

struct HostAppState {
    queue: Arc<Mutex<VecDeque<HostRequest>>>,
    active: Option<ActiveHandler>,
    stdout: io::Stdout,
    quit_posted: bool,
}

impl HostAppState {
    unsafe fn process_queued(&mut self, hwnd: HWND) {
        let items: Vec<HostRequest> = {
            let Ok(mut q) = self.queue.lock() else {
                return;
            };
            q.drain(..).collect()
        };
        if items.is_empty() {
            return;
        }

        let mut last_load_idx: Option<usize> = None;
        let mut quit_requested = false;
        for (idx, req) in items.iter().enumerate() {
            match req {
                HostRequest::Quit => quit_requested = true,
                HostRequest::Load { .. } => last_load_idx = Some(idx),
                _ => {}
            }
        }
        if quit_requested {
            if let Some(mut h) = self.active.take() {
                h.unload();
            }
            CoFreeUnusedLibrariesEx(0, 0);
            if !self.quit_posted {
                self.quit_posted = true;
                PostQuitMessage(0);
            }
            let _ = hwnd;
            return;
        }

        let start_idx = last_load_idx.unwrap_or(0);
        let mut coalesced_resize: Option<(u64, i32, i32)> = None;
        let mut executed_other = Vec::new();
        for req in items.into_iter().skip(start_idx) {
            match req {
                HostRequest::Resize { gen, width, height } => {
                    coalesced_resize = Some((gen, width, height));
                }
                HostRequest::Load { .. } | HostRequest::Unload { .. } | HostRequest::Ping { .. } => {
                    coalesced_resize = None;
                    executed_other.push(req);
                }
                HostRequest::Quit => {}
            }
        }

        for req in executed_other {
            match req {
                HostRequest::Ping { seq } => {
                    write_host_response(&mut self.stdout, &HostResponse::Pong { seq });
                }
                HostRequest::Unload { gen } => {
                    if let Some(mut h) = self.active.take() {
                        h.unload();
                    }
                    CoFreeUnusedLibrariesEx(0, 0);
                    write_host_response(&mut self.stdout, &HostResponse::Unloaded { gen });
                }
                HostRequest::Load {
                    gen,
                    host_hwnd,
                    width,
                    height,
                    path,
                    clsid,
                } => {
                    if let Some(mut old) = self.active.take() {
                        old.unload();
                    }
                    match open_handler_in_host(gen, host_hwnd, width, height, &path, &clsid) {
                        Ok(handler) => {
                            self.active = Some(handler);
                            write_host_response(
                                &mut self.stdout,
                                &HostResponse::Loaded {
                                    gen,
                                    ok: true,
                                    error: None,
                                },
                            );
                        }
                        Err(err) => {
                            write_host_response(
                                &mut self.stdout,
                                &HostResponse::Loaded {
                                    gen,
                                    ok: false,
                                    error: Some(err),
                                },
                            );
                        }
                    }
                }
                HostRequest::Resize { .. } | HostRequest::Quit => {}
            }
        }

        if let Some((gen, width, height)) = coalesced_resize {
            if let Some(active) = &self.active {
                if active.gen == gen {
                    active.resize(width, height);
                }
            }
            write_host_response(&mut self.stdout, &HostResponse::Resized { gen });
        }
    }
}

unsafe extern "system" fn preview_host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            let cs = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            0
        }
        WM_HOST_CMD => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostAppState;
            if !ptr.is_null() {
                (*ptr).process_queued(hwnd);
            }
            0
        }
        WM_DESTROY => {
            let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut HostAppState;
            if !ptr.is_null() {
                if let Some(mut h) = (*ptr).active.take() {
                    h.unload();
                }
            }
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn run_preview_host_process() -> i32 {
    unsafe {
        let ole_ok = OleInitialize(null()) >= 0;
        let com_ok = if !ole_ok {
            CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) >= 0
        } else {
            false
        };

        let hinst = GetModuleHandleW(null());
        let cls_name = wide("LighthingPreviewHostMsg");
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(preview_host_wnd_proc);
        wc.hInstance = hinst;
        wc.lpszClassName = cls_name.as_ptr();
        let _ = RegisterClassW(&wc);

        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let mut state = Box::new(HostAppState {
            queue: Arc::clone(&queue),
            active: None,
            stdout: io::stdout(),
            quit_posted: false,
        });

        let hwnd_cmd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            wide("").as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            hinst,
            (&mut *state as *mut HostAppState).cast::<c_void>(),
        );
        if hwnd_cmd.is_null() {
            if ole_ok {
                OleUninitialize();
            } else if com_ok {
                CoUninitialize();
            }
            return 1;
        }

        let hwnd_raw = hwnd_cmd as isize;
        thread::spawn(move || {
            let stdin = io::stdin();
            let mut reader = BufReader::new(stdin.lock());
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => {
                        if let Ok(mut q) = queue.lock() {
                            q.push_back(HostRequest::Quit);
                        }
                        PostMessageW(hwnd_raw as HWND, WM_HOST_CMD, 0, 0);
                        thread::spawn(|| {
                            thread::sleep(Duration::from_millis(300));
                            std::process::exit(0);
                        });
                        break;
                    }
                    Ok(_) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Ok(req) = serde_json::from_str::<HostRequest>(trimmed) {
                            let is_quit = matches!(req, HostRequest::Quit);
                            if let Ok(mut q) = queue.lock() {
                                q.push_back(req);
                            }
                            PostMessageW(hwnd_raw as HWND, WM_HOST_CMD, 0, 0);
                            if is_quit {
                                thread::spawn(|| {
                                    thread::sleep(Duration::from_millis(300));
                                    std::process::exit(0);
                                });
                                break;
                            }
                        }
                    }
                }
            }
        });

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if let Some(mut h) = state.active.take() {
            h.unload();
        }
        DestroyWindow(hwnd_cmd);
        drop(state);
        if ole_ok {
            OleUninitialize();
        } else if com_ok {
            CoUninitialize();
        }
        0
    }
}

struct JobGuard(HANDLE);

unsafe impl Send for JobGuard {}

impl JobGuard {
    fn new_kill_on_close() -> Option<Self> {
        unsafe {
            let h = CreateJobObjectW(null(), null());
            if h.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) != 0;
            if !ok {
                CloseHandle(h);
                return None;
            }
            Some(Self(h))
        }
    }

    fn assign(&self, process_handle: HANDLE) -> bool {
        if self.0.is_null() || process_handle.is_null() {
            return false;
        }
        unsafe { AssignProcessToJobObject(self.0, process_handle) != 0 }
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
            self.0 = null_mut();
        }
    }
}

fn terminate_child_fast(child: &mut std::process::Child, job: Option<JobGuard>) {
    unsafe {
        let _ = TerminateProcess(child.as_raw_handle() as HANDLE, 1);
    }
    drop(job);
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => break,
            Ok(None) => {
                if start.elapsed() >= Duration::from_millis(50) {
                    break;
                }
                thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct WatchdogConfig {
    load_timeout: Duration,
    op_timeout: Duration,
    cancel_grace: Duration,
    idle_reap: Duration,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            load_timeout: Duration::from_millis(3500),
            op_timeout: Duration::from_millis(1000),
            cancel_grace: Duration::from_millis(150),
            idle_reap: Duration::from_secs(30),
        }
    }
}

struct SpawnedHost {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: Option<std::process::ChildStdout>,
    job: Option<JobGuard>,
}

impl SpawnedHost {
    fn from_child(mut child: std::process::Child) -> io::Result<Self> {
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("missing child stdin pipe"))?;
        let stdout = child.stdout.take();
        let job = JobGuard::new_kill_on_close().filter(|j| j.assign(child.as_raw_handle() as HANDLE));
        Ok(Self {
            child,
            stdin,
            stdout,
            job,
        })
    }
}

fn spawn_default_preview_host() -> io::Result<SpawnedHost> {
    let exe = std::env::current_exe()?;
    let child = std::process::Command::new(exe)
        .arg("--preview-host")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    SpawnedHost::from_child(child)
}

#[derive(Clone)]
struct LoadReq {
    gen: u64,
    host_hwnd: isize,
    width: i32,
    height: i32,
    path: PathBuf,
    clsid: String,
}

enum SupervisorMsg {
    RequestLoad(LoadReq),
    RequestResize { gen: u64, width: i32, height: i32 },
    RequestUnload { gen: u64 },
    ShutdownAsync,
    ShutdownFast(mpsc::Sender<()>),
    ChildResp { host_id: u64, resp: HostResponse },
    ChildExited { host_id: u64 },
}

enum InFlightKind {
    Load {
        gen: u64,
        clsid: String,
        width: i32,
        height: i32,
    },
    Resize {
        gen: u64,
    },
    Unload {
        gen: u64,
    },
}

struct InFlightOp {
    kind: InFlightKind,
    deadline: Instant,
    cancelled_by_user: bool,
}

struct RunningHost {
    id: u64,
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    job: Option<JobGuard>,
    reaping: Arc<AtomicBool>,
}

type EventSink = Arc<dyn Fn(ShellPreviewEvent) + Send + Sync>;
type HostSpawner = Box<dyn FnMut() -> io::Result<SpawnedHost> + Send>;

fn send_host_req(host: &mut RunningHost, req: &HostRequest) -> bool {
    let Some(stdin) = host.stdin.as_mut() else {
        return false;
    };
    let Ok(mut line) = serde_json::to_string(req) else {
        return false;
    };
    line.push('\n');
    stdin.write_all(line.as_bytes()).is_ok() && stdin.flush().is_ok()
}

fn kill_running_host(host: &mut Option<RunningHost>, active_pid: &AtomicU32) {
    active_pid.store(0, Ordering::Release);
    if let Some(mut h) = host.take() {
        h.reaping.store(true, Ordering::Release);
        drop(h.stdin.take());
        terminate_child_fast(&mut h.child, h.job.take());
    }
}

fn spawn_host_into(
    host_slot: &mut Option<RunningHost>,
    next_host_id: &mut u64,
    spawner: &mut HostSpawner,
    tx: &mpsc::Sender<SupervisorMsg>,
    active_pid: &AtomicU32,
) -> Result<(), String> {
    let mut spawned = spawner().map_err(|e| format!("Failed to spawn preview host: {e}"))?;
    *next_host_id = next_host_id.wrapping_add(1);
    let host_id = *next_host_id;
    let pid = spawned.child.id();
    let reaping = Arc::new(AtomicBool::new(false));

    if let Some(stdout) = spawned.stdout.take() {
        let tx_reader = tx.clone();
        let reaping_reader = Arc::clone(&reaping);
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => {
                        if !reaping_reader.load(Ordering::Acquire) {
                            let _ = tx_reader.send(SupervisorMsg::ChildExited { host_id });
                        }
                        break;
                    }
                    Ok(_) => {
                        if let Some(resp) = decode_response_line(&line) {
                            let _ = tx_reader.send(SupervisorMsg::ChildResp { host_id, resp });
                        }
                    }
                }
            }
        });
    } else {
        let tx_reader = tx.clone();
        let reaping_reader = Arc::clone(&reaping);
        thread::spawn(move || {
            if !reaping_reader.load(Ordering::Acquire) {
                let _ = tx_reader.send(SupervisorMsg::ChildExited { host_id });
            }
        });
    }

    active_pid.store(pid, Ordering::Release);
    *host_slot = Some(RunningHost {
        id: host_id,
        child: spawned.child,
        stdin: Some(spawned.stdin),
        job: spawned.job,
        reaping,
    });
    Ok(())
}

struct SupervisorState {
    host: Option<RunningHost>,
    next_host_id: u64,
    active_gen: Option<(u64, String)>,
    inflight: Option<InFlightOp>,
    pending_load: Option<LoadReq>,
    pending_resize: Option<(u64, i32, i32)>,
    pending_unload: Option<u64>,
    idle_deadline: Option<Instant>,
}

impl SupervisorState {
    fn new() -> Self {
        Self {
            host: None,
            next_host_id: 0,
            active_gen: None,
            inflight: None,
            pending_load: None,
            pending_resize: None,
            pending_unload: None,
            idle_deadline: None,
        }
    }

    fn dispatch_next(
        &mut self,
        spawner: &mut HostSpawner,
        tx: &mpsc::Sender<SupervisorMsg>,
        sink: &EventSink,
        active_pid: &AtomicU32,
        cfg: WatchdogConfig,
    ) {
        if self.inflight.is_some() {
            return;
        }

        if let Some(unload_gen) = self.pending_unload.take() {
            self.active_gen = None;
            if self.host.is_some() {
                let req = HostRequest::Unload { gen: unload_gen };
                let ok = self
                    .host
                    .as_mut()
                    .is_some_and(|h| send_host_req(h, &req));
                if ok {
                    self.inflight = Some(InFlightOp {
                        kind: InFlightKind::Unload { gen: unload_gen },
                        deadline: Instant::now() + cfg.op_timeout,
                        cancelled_by_user: false,
                    });
                    self.idle_deadline = None;
                    return;
                }
                kill_running_host(&mut self.host, active_pid);
            }
        }

        while let Some(load) = self.pending_load.take() {
            self.active_gen = None;
            if self.host.is_none() {
                if let Err(err) =
                    spawn_host_into(&mut self.host, &mut self.next_host_id, spawner, tx, active_pid)
                {
                    sink(ShellPreviewEvent::Failed {
                        gen: load.gen,
                        clsid: load.clsid,
                        error: err,
                    });
                    continue;
                }
            }
            let req = HostRequest::Load {
                gen: load.gen,
                host_hwnd: load.host_hwnd,
                width: load.width,
                height: load.height,
                path: load.path.to_string_lossy().into_owned(),
                clsid: load.clsid.clone(),
            };
            let sent = self
                .host
                .as_mut()
                .is_some_and(|h| send_host_req(h, &req));
            if sent {
                self.inflight = Some(InFlightOp {
                    kind: InFlightKind::Load {
                        gen: load.gen,
                        clsid: load.clsid,
                        width: load.width,
                        height: load.height,
                    },
                    deadline: Instant::now() + cfg.load_timeout,
                    cancelled_by_user: false,
                });
                self.idle_deadline = None;
                return;
            }
            kill_running_host(&mut self.host, active_pid);
            sink(ShellPreviewEvent::CrashedOrHung {
                gen: load.gen,
                clsid: Some(load.clsid),
            });
            return;
        }

        if let Some((gen, width, height)) = self.pending_resize.take() {
            if let Some((active_g, active_clsid)) = self.active_gen.as_ref().cloned() {
                if active_g == gen && self.host.is_some() {
                    let req = HostRequest::Resize { gen, width, height };
                    let sent = self
                        .host
                        .as_mut()
                        .is_some_and(|h| send_host_req(h, &req));
                    if sent {
                        self.inflight = Some(InFlightOp {
                            kind: InFlightKind::Resize { gen },
                            deadline: Instant::now() + cfg.op_timeout,
                            cancelled_by_user: false,
                        });
                        self.idle_deadline = None;
                        return;
                    }
                    kill_running_host(&mut self.host, active_pid);
                    self.active_gen = None;
                    sink(ShellPreviewEvent::CrashedOrHung {
                        gen,
                        clsid: Some(active_clsid),
                    });
                }
            }
        }

        if self.host.is_some() && self.active_gen.is_none() && self.inflight.is_none() {
            if self.idle_deadline.is_none() {
                self.idle_deadline = Some(Instant::now() + cfg.idle_reap);
            }
        } else {
            self.idle_deadline = None;
        }
    }
}

fn run_supervisor_loop(
    rx: mpsc::Receiver<SupervisorMsg>,
    tx: mpsc::Sender<SupervisorMsg>,
    mut spawner: HostSpawner,
    sink: EventSink,
    active_pid: Arc<AtomicU32>,
    cfg: WatchdogConfig,
) {
    let mut st = SupervisorState::new();

    loop {
        let now = Instant::now();
        let next_deadline = st
            .inflight
            .as_ref()
            .map(|op| op.deadline)
            .or(st.idle_deadline);

        let msg = match next_deadline {
            Some(dl) => {
                let wait = dl.saturating_duration_since(now);
                match rx.recv_timeout(wait) {
                    Ok(m) => Some(m),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            None => match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => break,
            },
        };

        if let Some(m) = msg {
            let mut apply_one = |msg_item: SupervisorMsg| -> Option<mpsc::Sender<()>> {
                match msg_item {
                    SupervisorMsg::RequestLoad(req) => {
                        st.pending_unload = None;
                        st.pending_resize = None;
                        st.pending_load = Some(req);
                        st.idle_deadline = None;
                        if let Some(op) = st.inflight.as_mut() {
                            op.cancelled_by_user = true;
                            let grace_dl = Instant::now() + cfg.cancel_grace;
                            if grace_dl < op.deadline {
                                op.deadline = grace_dl;
                            }
                        }
                        None
                    }
                    SupervisorMsg::RequestResize { gen, width, height } => {
                        if st.pending_load.is_some() || st.pending_unload.is_some() {
                            return None;
                        }
                        if st.active_gen.as_ref().is_some_and(|(g, _)| *g == gen)
                            || st
                                .inflight
                                .as_ref()
                                .is_some_and(|op| matches!(&op.kind, InFlightKind::Load { gen: lg, .. } if *lg == gen))
                        {
                            st.pending_resize = Some((gen, width, height));
                        }
                        None
                    }
                    SupervisorMsg::RequestUnload { gen } => {
                        st.pending_load = None;
                        st.pending_resize = None;
                        st.active_gen = None;
                        if st.host.is_some() {
                            st.pending_unload = Some(gen);
                            if let Some(op) = st.inflight.as_mut() {
                                op.cancelled_by_user = true;
                                let grace_dl = Instant::now() + cfg.cancel_grace;
                                if grace_dl < op.deadline {
                                    op.deadline = grace_dl;
                                }
                            }
                        } else {
                            st.pending_unload = None;
                        }
                        None
                    }
                    SupervisorMsg::ShutdownAsync => {
                        st.pending_load = None;
                        st.pending_resize = None;
                        st.pending_unload = None;
                        st.active_gen = None;
                        st.inflight = None;
                        st.idle_deadline = None;
                        if let Some(h) = st.host.as_mut() {
                            h.reaping.store(true, Ordering::Release);
                            let _ = send_host_req(h, &HostRequest::Quit);
                        }
                        kill_running_host(&mut st.host, &active_pid);
                        None
                    }
                    SupervisorMsg::ShutdownFast(ack) => Some(ack),
                    SupervisorMsg::ChildResp { host_id, resp } => {
                        let is_current = st.host.as_ref().is_some_and(|h| h.id == host_id);
                        if !is_current {
                            return None;
                        }
                        match resp {
                            HostResponse::Loaded { gen, ok, error } => {
                                let cancelled = st
                                    .inflight
                                    .as_ref()
                                    .is_some_and(|op| op.cancelled_by_user);
                                let req_meta = match st.inflight.take().map(|op| op.kind) {
                                    Some(InFlightKind::Load {
                                        gen: op_gen,
                                        clsid,
                                        width,
                                        height,
                                    }) if op_gen == gen => Some((clsid, width, height)),
                                    _ => None,
                                };
                                if let Some((clsid, requested_w, requested_h)) = req_meta {
                                    if ok
                                        && !cancelled
                                        && st.pending_load.is_none()
                                        && st.pending_unload.is_none()
                                    {
                                        st.active_gen = Some((gen, clsid.clone()));
                                        sink(ShellPreviewEvent::Loaded {
                                            gen,
                                            clsid,
                                            requested_w,
                                            requested_h,
                                        });
                                    } else if ok {
                                        st.active_gen = Some((gen, clsid));
                                    } else if !cancelled
                                        && st.pending_load.is_none()
                                        && st.pending_unload.is_none()
                                    {
                                        st.active_gen = None;
                                        sink(ShellPreviewEvent::Failed {
                                            gen,
                                            clsid,
                                            error: error.unwrap_or_default(),
                                        });
                                    }
                                }
                            }
                            HostResponse::Resized { gen } => {
                                if matches!(
                                    st.inflight.as_ref().map(|op| &op.kind),
                                    Some(InFlightKind::Resize { gen: rg }) if *rg == gen
                                ) {
                                    st.inflight = None;
                                }
                            }
                            HostResponse::Unloaded { gen } => {
                                if matches!(
                                    st.inflight.as_ref().map(|op| &op.kind),
                                    Some(InFlightKind::Unload { gen: ug }) if *ug == gen
                                ) {
                                    st.inflight = None;
                                }
                            }
                            HostResponse::Pong { .. } => {}
                        }
                        None
                    }
                    SupervisorMsg::ChildExited { host_id } => {
                        let is_current = st.host.as_ref().is_some_and(|h| h.id == host_id);
                        if !is_current {
                            return None;
                        }
                        kill_running_host(&mut st.host, &active_pid);
                        let inflight = st.inflight.take();
                        let prev_active = st.active_gen.take();
                        if st.pending_load.is_none() && st.pending_unload.is_none() {
                            if let Some(op) = inflight {
                                if !op.cancelled_by_user {
                                    if let InFlightKind::Load { gen, clsid, .. } = op.kind {
                                        sink(ShellPreviewEvent::CrashedOrHung {
                                            gen,
                                            clsid: Some(clsid),
                                        });
                                    } else if let InFlightKind::Resize { gen } = op.kind {
                                        sink(ShellPreviewEvent::CrashedOrHung {
                                            gen,
                                            clsid: prev_active.map(|(_, c)| c),
                                        });
                                    }
                                }
                            } else if let Some((gen, clsid)) = prev_active {
                                sink(ShellPreviewEvent::CrashedOrHung {
                                    gen,
                                    clsid: Some(clsid),
                                });
                            }
                        }
                        None
                    }
                }
            };

            let mut ack_shutdown = apply_one(m);
            while ack_shutdown.is_none() {
                match rx.try_recv() {
                    Ok(extra) => ack_shutdown = apply_one(extra),
                    Err(_) => break,
                }
            }

            if let Some(ack) = ack_shutdown {
                if let Some(h) = st.host.as_mut() {
                    h.reaping.store(true, Ordering::Release);
                    let _ = send_host_req(h, &HostRequest::Quit);
                }
                kill_running_host(&mut st.host, &active_pid);
                let _ = ack.send(());
                break;
            }
        } else {
            let now = Instant::now();
            if let Some(op) = st.inflight.take() {
                if now >= op.deadline {
                    kill_running_host(&mut st.host, &active_pid);
                    let prev_active = st.active_gen.take();
                    if !op.cancelled_by_user && st.pending_load.is_none() && st.pending_unload.is_none()
                    {
                        match op.kind {
                            InFlightKind::Load { gen, clsid, .. } => {
                                sink(ShellPreviewEvent::TimedOut { gen, clsid });
                            }
                            InFlightKind::Resize { gen } => {
                                sink(ShellPreviewEvent::CrashedOrHung {
                                    gen,
                                    clsid: prev_active.map(|(_, c)| c),
                                });
                            }
                            InFlightKind::Unload { .. } => {}
                        }
                    }
                } else {
                    st.inflight = Some(op);
                }
            } else if st.idle_deadline.is_some_and(|dl| now >= dl) {
                st.idle_deadline = None;
                if let Some(h) = st.host.as_mut() {
                    h.reaping.store(true, Ordering::Release);
                    let _ = send_host_req(h, &HostRequest::Quit);
                }
                kill_running_host(&mut st.host, &active_pid);
            }
        }

        st.dispatch_next(&mut spawner, &tx, &sink, &active_pid, cfg);
    }

    kill_running_host(&mut st.host, &active_pid);
}

pub struct ShellPreviewManager {
    tx: mpsc::Sender<SupervisorMsg>,
    active_pid: Arc<AtomicU32>,
}

impl ShellPreviewManager {
    pub fn new(hwnd_pane: HWND) -> Self {
        let hwnd_raw = hwnd_pane as isize;
        let sink: EventSink = Arc::new(move |ev: ShellPreviewEvent| {
            let target = hwnd_raw as HWND;
            if target.is_null() {
                return;
            }
            let raw = Box::into_raw(Box::new(ev));
            unsafe {
                if PostMessageW(target, WM_SHELL_PREVIEW_EVENT, 0, raw as LPARAM) == 0 {
                    drop(Box::from_raw(raw));
                }
            }
        });
        Self::new_with_hooks(
            Box::new(spawn_default_preview_host),
            sink,
            WatchdogConfig::default(),
        )
    }

    fn new_with_hooks(spawner: HostSpawner, sink: EventSink, cfg: WatchdogConfig) -> Self {
        let (tx, rx) = mpsc::channel::<SupervisorMsg>();
        let tx_loop = tx.clone();
        let active_pid = Arc::new(AtomicU32::new(0));
        let pid_loop = Arc::clone(&active_pid);
        thread::spawn(move || {
            run_supervisor_loop(rx, tx_loop, spawner, sink, pid_loop, cfg);
        });
        Self { tx, active_pid }
    }

    pub fn request_load(
        &self,
        gen: u64,
        host_hwnd: HWND,
        width: i32,
        height: i32,
        path: PathBuf,
        clsid: String,
    ) {
        let _ = self.tx.send(SupervisorMsg::RequestLoad(LoadReq {
            gen,
            host_hwnd: host_hwnd as isize,
            width: width.max(1),
            height: height.max(1),
            path,
            clsid,
        }));
    }

    pub fn request_resize(&self, gen: u64, width: i32, height: i32) {
        let _ = self.tx.send(SupervisorMsg::RequestResize {
            gen,
            width: width.max(1),
            height: height.max(1),
        });
    }

    pub fn request_unload(&self, gen: u64) {
        let _ = self.tx.send(SupervisorMsg::RequestUnload { gen });
    }

    pub fn shutdown_async(&self) {
        let _ = self.tx.send(SupervisorMsg::ShutdownAsync);
    }

    pub fn shutdown_fast(&self, max_wait: Duration) {
        let (ack_tx, ack_rx) = mpsc::channel();
        if self.tx.send(SupervisorMsg::ShutdownFast(ack_tx)).is_ok()
            && ack_rx.recv_timeout(max_wait).is_ok()
        {
            return;
        }
        let pid = self.active_pid.swap(0, Ordering::AcqRel);
        if pid != 0 {
            unsafe {
                let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
                if !h.is_null() {
                    let _ = TerminateProcess(h, 1);
                    CloseHandle(h);
                }
            }
        }
    }
}

impl Drop for ShellPreviewManager {
    fn drop(&mut self) {
        self.shutdown_fast(Duration::from_millis(120));
    }
}

#[derive(Default)]
struct ClsidBreakerEntry {
    consecutive_timeouts: u32,
    open_until: Option<Instant>,
}

#[derive(Default)]
pub struct ClsidCircuitBreaker {
    entries: HashMap<String, ClsidBreakerEntry>,
}

impl ClsidCircuitBreaker {
    const TRIP_THRESHOLD: u32 = 2;
    const COOLDOWN: Duration = Duration::from_secs(300);

    pub fn is_open(&mut self, clsid: &str, now: Instant) -> bool {
        let key = clsid.to_ascii_lowercase();
        let Some(entry) = self.entries.get_mut(&key) else {
            return false;
        };
        if let Some(until) = entry.open_until {
            if now < until {
                return true;
            }
            entry.open_until = None;
            entry.consecutive_timeouts = 0;
        }
        false
    }

    pub fn record_timeout(&mut self, clsid: &str, now: Instant) -> bool {
        let key = clsid.to_ascii_lowercase();
        let entry = self.entries.entry(key).or_default();
        entry.consecutive_timeouts = entry.consecutive_timeouts.saturating_add(1);
        if entry.consecutive_timeouts >= Self::TRIP_THRESHOLD {
            entry.open_until = Some(now + Self::COOLDOWN);
            true
        } else {
            false
        }
    }

    pub fn record_success(&mut self, clsid: &str) {
        let key = clsid.to_ascii_lowercase();
        self.entries.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_framing_ignores_dll_stdout_noise() {
        let resp = HostResponse::Loaded {
            gen: 42,
            ok: true,
            error: None,
        };
        let encoded = encode_response(&resp);
        for line in encoded.lines() {
            if line.is_empty() {
                continue;
            }
            assert_eq!(decode_response_line(line), Some(resp.clone()));
        }

        let noisy = format!("Some third-party DLL stdout warning {PROTO_PREFIX}{{\"Resized\":{{\"gen\":7}}}}  ");
        assert_eq!(
            decode_response_line(&noisy),
            Some(HostResponse::Resized { gen: 7 })
        );
        assert_eq!(decode_response_line("unrelated debug line\n"), None);
    }

    #[test]
    fn clsid_circuit_breaker_trips_resets_and_allows_retry() {
        let mut cb = ClsidCircuitBreaker::default();
        let clsid = "{DC6EFB56-9CFA-464D-8880-44885D7DC193}";
        let t0 = Instant::now();

        assert!(!cb.is_open(clsid, t0));
        assert!(!cb.record_timeout(clsid, t0));
        assert!(!cb.is_open(clsid, t0 + Duration::from_secs(1)));

        assert!(cb.record_timeout(clsid, t0 + Duration::from_secs(2)));
        assert!(cb.is_open("{dc6efb56-9cfa-464d-8880-44885d7dc193}", t0 + Duration::from_secs(10)));

        // Expired after cooldown
        assert!(!cb.is_open(clsid, t0 + Duration::from_secs(305)));

        // Re-trip then reset via success
        assert!(!cb.record_timeout(clsid, t0 + Duration::from_secs(310)));
        assert!(cb.record_timeout(clsid, t0 + Duration::from_secs(311)));
        assert!(cb.is_open(clsid, t0 + Duration::from_secs(312)));
        cb.record_success(clsid);
        assert!(!cb.is_open(clsid, t0 + Duration::from_secs(313)));
    }

    #[test]
    fn job_guard_and_terminate_kill_hung_process_fast() {
        let mut child = std::process::Command::new("ping.exe")
            .args(["-n", "30", "127.0.0.1"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("spawn ping");
        let spawned_job =
            JobGuard::new_kill_on_close().filter(|j| j.assign(child.as_raw_handle() as HANDLE));

        let t0 = Instant::now();
        terminate_child_fast(&mut child, spawned_job);
        assert!(t0.elapsed() < Duration::from_millis(500));
        assert!(child.try_wait().unwrap().is_some());

        // Also verify JobGuard drop kills an assigned child automatically.
        let mut child2 = std::process::Command::new("ping.exe")
            .args(["-n", "30", "127.0.0.1"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("spawn ping 2");
        if let Some(job2) = JobGuard::new_kill_on_close() {
            if job2.assign(child2.as_raw_handle() as HANDLE) {
                drop(job2);
                let start = Instant::now();
                while child2.try_wait().unwrap().is_none() {
                    assert!(start.elapsed() < Duration::from_millis(500));
                    thread::sleep(Duration::from_millis(10));
                }
                return;
            }
        }
        terminate_child_fast(&mut child2, None);
    }

    #[test]
    fn supervisor_watchdog_triggers_timeout_and_kills_hung_host() {
        let (ev_tx, ev_rx) = mpsc::channel::<ShellPreviewEvent>();
        let hung_pid = Arc::new(AtomicU32::new(0));
        let hung_pid_spawn = Arc::clone(&hung_pid);

        let spawner: HostSpawner = Box::new(move || {
            let child = std::process::Command::new("ping.exe")
                .args(["-n", "30", "127.0.0.1"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()?;
            hung_pid_spawn.store(child.id(), Ordering::Release);
            SpawnedHost::from_child(child)
        });
        let sink: EventSink = Arc::new(move |ev| {
            let _ = ev_tx.send(ev);
        });
        let cfg = WatchdogConfig {
            load_timeout: Duration::from_millis(150),
            op_timeout: Duration::from_millis(100),
            cancel_grace: Duration::from_millis(50),
            idle_reap: Duration::from_secs(5),
        };

        let mgr = ShellPreviewManager::new_with_hooks(spawner, sink, cfg);
        mgr.request_load(
            9,
            null_mut(),
            400,
            300,
            PathBuf::from(r"C:\test\hung.pdf"),
            String::from("{DC6EFB56-9CFA-464D-8880-44885D7DC193}"),
        );

        let ev = ev_rx
            .recv_timeout(Duration::from_millis(1500))
            .expect("watchdog must emit TimedOut");
        assert_eq!(
            ev,
            ShellPreviewEvent::TimedOut {
                gen: 9,
                clsid: String::from("{DC6EFB56-9CFA-464D-8880-44885D7DC193}"),
            }
        );

        let pid = hung_pid.load(Ordering::Acquire);
        assert_ne!(pid, 0);
        // Verify the hung host process was killed and is no longer running.
        unsafe {
            let h = OpenProcess(
                windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE,
                0,
                pid,
            );
            if !h.is_null() {
                let wait = windows_sys::Win32::System::Threading::WaitForSingleObject(h, 500);
                CloseHandle(h);
                assert_eq!(wait, windows_sys::Win32::Foundation::WAIT_OBJECT_0);
            }
        }
        mgr.shutdown_fast(Duration::from_millis(100));
    }
}
