use std::io;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use lighthing_core::format::to_wide_null;
use lighthing_core::{
    HybridEngine, ProcessMem, SearchHit, SearchOptions, SharedOverlay, StorageMode,
};
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_IO_PENDING, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL,
    FILE_FLAG_OVERLAPPED, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, INFINITE,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

pub const DEFAULT_PIPE_NAME: &str = r"\\.\pipe\LighthingIPC";
const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;
const MAX_SERVER_REQ_BYTES: usize = 2 * 1024 * 1024;
const MAX_CONCURRENT_CLIENTS: usize = 32;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum IpcRequest {
    Ping,
    Status,
    SwitchMode { mode: StorageMode },
    Search(SearchOptions),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IpcStatus {
    pub entries: usize,
    pub mode: StorageMode,
    pub private_ram_mib: f64,
    pub working_set_mib: f64,
    pub uptime_ms: u64,
    pub index_path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IpcSearchResponse {
    pub total: usize,
    pub returned: usize,
    pub truncated: bool,
    pub total_size_bytes: u64,
    pub took_ms: f64,
    pub mode: StorageMode,
    pub blocks_scanned: usize,
    pub blocks_total: usize,
    pub hits: Vec<SearchHit>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum IpcResponse {
    Pong,
    Ok,
    Status(IpcStatus),
    Search(IpcSearchResponse),
    Error { message: String },
}

fn write_exact(handle: HANDLE, mut data: &[u8], overlapped: bool) -> io::Result<()> {
    let ev = if overlapped {
        let e = unsafe { CreateEventW(null(), 1, 0, null()) };
        if e.is_null() {
            return Err(io::Error::from_raw_os_error(unsafe { GetLastError() as i32 }));
        }
        Some(e)
    } else {
        None
    };
    struct EvGuard(Option<HANDLE>);
    impl Drop for EvGuard {
        fn drop(&mut self) {
            if let Some(e) = self.0 {
                unsafe {
                    CloseHandle(e);
                }
            }
        }
    }
    let _ev_guard = EvGuard(ev);

    while !data.is_empty() {
        let mut written: u32 = 0;
        let chunk = data.len().min(1024 * 1024) as u32;
        if let Some(e) = ev {
            unsafe {
                ResetEvent(e);
            }
            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = e;
            let ok = unsafe { WriteFile(handle, data.as_ptr(), chunk, null_mut(), &mut ov) };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                if err != ERROR_IO_PENDING {
                    return Err(io::Error::from_raw_os_error(err as i32));
                }
            }
            if unsafe { GetOverlappedResult(handle, &ov, &mut written, 1) } == 0 {
                return Err(io::Error::from_raw_os_error(unsafe { GetLastError() as i32 }));
            }
        } else {
            let ok = unsafe { WriteFile(handle, data.as_ptr(), chunk, &mut written, null_mut()) };
            if ok == 0 {
                return Err(io::Error::from_raw_os_error(unsafe { GetLastError() as i32 }));
            }
        }
        if written == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "pipe write zero"));
        }
        data = &data[written as usize..];
    }
    Ok(())
}

fn read_exact(handle: HANDLE, mut dst: &mut [u8], overlapped: bool) -> io::Result<()> {
    let ev = if overlapped {
        let e = unsafe { CreateEventW(null(), 1, 0, null()) };
        if e.is_null() {
            return Err(io::Error::from_raw_os_error(unsafe { GetLastError() as i32 }));
        }
        Some(e)
    } else {
        None
    };
    struct EvGuard(Option<HANDLE>);
    impl Drop for EvGuard {
        fn drop(&mut self) {
            if let Some(e) = self.0 {
                unsafe {
                    CloseHandle(e);
                }
            }
        }
    }
    let _ev_guard = EvGuard(ev);

    while !dst.is_empty() {
        let mut got: u32 = 0;
        let want = dst.len().min(1024 * 1024) as u32;
        if let Some(e) = ev {
            unsafe {
                ResetEvent(e);
            }
            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = e;
            let ok = unsafe { ReadFile(handle, dst.as_mut_ptr(), want, null_mut(), &mut ov) };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                if err != ERROR_IO_PENDING {
                    return Err(io::Error::from_raw_os_error(err as i32));
                }
            }
            if unsafe { GetOverlappedResult(handle, &ov, &mut got, 1) } == 0 {
                return Err(io::Error::from_raw_os_error(unsafe { GetLastError() as i32 }));
            }
        } else {
            let ok = unsafe { ReadFile(handle, dst.as_mut_ptr(), want, &mut got, null_mut()) };
            if ok == 0 {
                return Err(io::Error::from_raw_os_error(unsafe { GetLastError() as i32 }));
            }
        }
        if got == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "pipe closed"));
        }
        dst = &mut dst[got as usize..];
    }
    Ok(())
}

fn send_frame<T: Serialize>(handle: HANDLE, msg: &T, overlapped: bool) -> io::Result<()> {
    let payload = serde_json::to_vec(msg).map_err(io::Error::other)?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    let len_bytes = (payload.len() as u32).to_le_bytes();
    write_exact(handle, &len_bytes, overlapped)?;
    write_exact(handle, &payload, overlapped)?;
    Ok(())
}

fn recv_frame<T: for<'de> Deserialize<'de>>(
    handle: HANDLE,
    max_len: usize,
    overlapped: bool,
) -> io::Result<T> {
    let mut len_bytes = [0u8; 4];
    read_exact(handle, &mut len_bytes, overlapped)?;
    let len = u32::from_le_bytes(len_bytes) as usize;
    if len > max_len {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut buf = vec![0u8; len];
    read_exact(handle, &mut buf, overlapped)?;
    serde_json::from_slice(&buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub struct IpcClient;

impl IpcClient {
    pub fn request(pipe_name: &str, req: &IpcRequest) -> io::Result<IpcResponse> {
        let wide = to_wide_null(Path::new(pipe_name));
        unsafe {
            let mut h = INVALID_HANDLE_VALUE;
            let mut last_err = 0i32;
            for _ in 0..4 {
                h = CreateFileW(
                    wide.as_ptr(),
                    0xC000_0000, // GENERIC_READ | GENERIC_WRITE
                    0,
                    null_mut(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    null_mut(),
                );
                if h != INVALID_HANDLE_VALUE {
                    break;
                }
                last_err = GetLastError() as i32;
                if last_err as u32 == ERROR_PIPE_BUSY {
                    let _ = WaitNamedPipeW(wide.as_ptr(), 250);
                } else {
                    break;
                }
            }
            if h == INVALID_HANDLE_VALUE {
                return Err(io::Error::from_raw_os_error(last_err));
            }
            let res = (|| {
                send_frame(h, req, false)?;
                recv_frame::<IpcResponse>(h, MAX_FRAME_BYTES, false)
            })();
            CloseHandle(h);
            res
        }
    }
}

pub struct IpcServer {
    stop_flag: Arc<AtomicBool>,
    stop_event: HANDLE,
    handle: Option<JoinHandle<()>>,
}

unsafe impl Send for IpcServer {}
unsafe impl Sync for IpcServer {}

impl IpcServer {
    pub fn start(
        pipe_name: &str,
        engine: Arc<RwLock<HybridEngine>>,
        index_path: String,
    ) -> io::Result<Self> {
        Self::start_with_overlay(pipe_name, engine, None, index_path)
    }

    pub fn start_with_overlay(
        pipe_name: &str,
        engine: Arc<RwLock<HybridEngine>>,
        overlay: Option<Arc<SharedOverlay>>,
        index_path: String,
    ) -> io::Result<Self> {
        let stop_event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if stop_event.is_null() {
            return Err(io::Error::from_raw_os_error(unsafe { GetLastError() as i32 }));
        }
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);
        let stop_ev_raw = stop_event as usize;
        let pipe_bg = pipe_name.to_string();
        let started_at = Instant::now();
        let active_clients = Arc::new(AtomicUsize::new(0));

        let join = thread::Builder::new().spawn(move || {
            let wide = to_wide_null(Path::new(&pipe_bg));
            let stop_ev = stop_ev_raw as HANDLE;
            let connect_ev = unsafe { CreateEventW(null(), 1, 0, null()) };
            if connect_ev.is_null() {
                return;
            }
            while !stop_bg.load(Ordering::SeqCst) {
                let pipe_handle = unsafe {
                    CreateNamedPipeW(
                        wide.as_ptr(),
                        PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                        PIPE_TYPE_BYTE
                            | PIPE_READMODE_BYTE
                            | PIPE_WAIT
                            | PIPE_REJECT_REMOTE_CLIENTS,
                        PIPE_UNLIMITED_INSTANCES,
                        65536,
                        65536,
                        0,
                        null_mut(),
                    )
                };
                if pipe_handle == INVALID_HANDLE_VALUE {
                    thread::sleep(std::time::Duration::from_millis(50));
                    continue;
                }
                unsafe {
                    ResetEvent(connect_ev);
                }
                let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
                ov.hEvent = connect_ev;
                let conn_ret = unsafe { ConnectNamedPipe(pipe_handle, &mut ov) };
                let connected = if conn_ret != 0 {
                    true
                } else {
                    let err = unsafe { GetLastError() };
                    if err == ERROR_PIPE_CONNECTED {
                        true
                    } else if err == ERROR_IO_PENDING {
                        let handles = [stop_ev, connect_ev];
                        let w = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                        if w == WAIT_OBJECT_0 + 1 && !stop_bg.load(Ordering::SeqCst) {
                            let mut dummy = 0u32;
                            unsafe { GetOverlappedResult(pipe_handle, &ov, &mut dummy, 1) != 0 }
                        } else {
                            unsafe {
                                let _ = CancelIoEx(pipe_handle, &ov);
                                let mut dummy = 0u32;
                                let _ = GetOverlappedResult(pipe_handle, &ov, &mut dummy, 1);
                            }
                            false
                        }
                    } else {
                        false
                    }
                };
                if !connected || stop_bg.load(Ordering::SeqCst) {
                    unsafe {
                        CloseHandle(pipe_handle);
                    }
                    continue;
                }

                if active_clients.load(Ordering::Acquire) >= MAX_CONCURRENT_CLIENTS {
                    unsafe {
                        DisconnectNamedPipe(pipe_handle);
                        CloseHandle(pipe_handle);
                    }
                    thread::sleep(std::time::Duration::from_millis(5));
                    continue;
                }

                active_clients.fetch_add(1, Ordering::AcqRel);
                let eng_ref = Arc::clone(&engine);
                let ov_ref = overlay.as_ref().map(Arc::clone);
                let idx_path = index_path.clone();
                let clients_ref = Arc::clone(&active_clients);
                let raw_pipe = pipe_handle as usize;
                let spawn_res = thread::Builder::new().spawn(move || {
                    struct PipeHandleGuard(HANDLE, Arc<AtomicUsize>);
                    impl Drop for PipeHandleGuard {
                        fn drop(&mut self) {
                            unsafe {
                                DisconnectNamedPipe(self.0);
                                CloseHandle(self.0);
                            }
                            self.1.fetch_sub(1, Ordering::Release);
                        }
                    }
                    let guard = PipeHandleGuard(raw_pipe as HANDLE, clients_ref);
                    handle_client(guard.0, &eng_ref, ov_ref.as_deref(), &idx_path, started_at);
                    unsafe {
                        let _ = FlushFileBuffers(guard.0);
                    }
                });
                if spawn_res.is_err() {
                    active_clients.fetch_sub(1, Ordering::Release);
                    unsafe {
                        DisconnectNamedPipe(pipe_handle);
                        CloseHandle(pipe_handle);
                    }
                }
            }
            unsafe {
                CloseHandle(connect_ev);
            }
        });

        let join = match join {
            Ok(j) => j,
            Err(e) => {
                unsafe {
                    CloseHandle(stop_event);
                }
                return Err(e);
            }
        };

        Ok(Self {
            stop_flag,
            stop_event,
            handle: Some(join),
        })
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        unsafe {
            if !self.stop_event.is_null() {
                let _ = SetEvent(self.stop_event);
            }
        }
        if let Some(j) = self.handle.take() {
            let _ = j.join();
        }
        unsafe {
            if !self.stop_event.is_null() {
                CloseHandle(self.stop_event);
                self.stop_event = null_mut();
            }
        }
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn handle_client(
    pipe_handle: HANDLE,
    engine: &RwLock<HybridEngine>,
    overlay: Option<&SharedOverlay>,
    index_path: &str,
    started_at: Instant,
) {
    let Ok(req) = recv_frame::<IpcRequest>(pipe_handle, MAX_SERVER_REQ_BYTES, true) else {
        return;
    };
    let resp = match req {
        IpcRequest::Ping => IpcResponse::Pong,
        IpcRequest::Status => {
            let eng = engine.read().unwrap();
            let live_entries = if let Some(ov_rcu) = overlay {
                let ov = ov_rcu.snapshot();
                eng.total_entries()
                    .saturating_sub(ov.deleted_count())
                    .saturating_add(ov.live_added_count())
            } else {
                eng.total_entries()
            };
            let mem = ProcessMem::current();
            IpcResponse::Status(IpcStatus {
                entries: live_entries,
                mode: eng.mode(),
                private_ram_mib: mem.private_mib(),
                working_set_mib: mem.working_set_mib(),
                uptime_ms: started_at.elapsed().as_millis() as u64,
                index_path: index_path.to_string(),
            })
        }
        IpcRequest::SwitchMode { mode } => {
            let prep = {
                let eng = engine.read().unwrap();
                if mode == StorageMode::InMemory {
                    eng.prepare_in_ram()
                } else {
                    None
                }
            };
            let mut eng = engine.write().unwrap();
            eng.apply_mode_switch(mode, prep);
            IpcResponse::Ok
        }
        IpcRequest::Search(opts) => {
            let eng = engine.read().unwrap();
            let ov_snap = overlay.map(SharedOverlay::snapshot);
            let st = eng.search(&opts, ov_snap.as_deref());
            let returned = st.hits.len();
            IpcResponse::Search(IpcSearchResponse {
                total: st.total_hits,
                returned,
                truncated: opts.offset.saturating_add(returned) < st.total_hits,
                total_size_bytes: st.total_size_bytes,
                took_ms: st.elapsed_ms,
                mode: eng.mode(),
                blocks_scanned: st.blocks_scanned,
                blocks_total: st.blocks_total,
                hits: st.hits,
            })
        }
    };
    let _ = send_frame(pipe_handle, &resp, true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use lighthing_core::{IndexBuilder, RawInputEntry};
    use std::fs;

    #[test]
    fn ipc_roundtrip_search_and_switch() {
        let dir = std::env::temp_dir().join("lighthing_ipc_test");
        let _ = fs::create_dir_all(&dir);
        let idx = dir.join("ipc.lthg");
        IndexBuilder::build(
            vec![
                RawInputEntry {
                    full_path: "D:\\proj".into(),
                    is_dir: true,
                    size: None,
                    mtime_sec: 100,
                },
                RawInputEntry {
                    full_path: "D:\\proj\\top.v".into(),
                    is_dir: false,
                    size: Some(2048),
                    mtime_sec: 200,
                },
            ],
            &idx,
        )
        .unwrap();

        let eng = Arc::new(RwLock::new(
            HybridEngine::open(&idx, StorageMode::SsdMmap).unwrap(),
        ));
        let pipe = format!(r"\\.\pipe\LighthingIPC_Test_{}", std::process::id());
        let mut srv = IpcServer::start(&pipe, Arc::clone(&eng), idx.to_string_lossy().into_owned())
            .unwrap();
        thread::sleep(std::time::Duration::from_millis(40));

        assert!(matches!(
            IpcClient::request(&pipe, &IpcRequest::Ping).unwrap(),
            IpcResponse::Pong
        ));

        let st = IpcClient::request(&pipe, &IpcRequest::Status).unwrap();
        assert!(matches!(st, IpcResponse::Status(s) if s.entries == 2 && s.mode == StorageMode::SsdMmap));

        let resp = IpcClient::request(
            &pipe,
            &IpcRequest::Search(SearchOptions {
                query: "ext:v".into(),
                compute_total_size: true,
                ..Default::default()
            }),
        )
        .unwrap();
        match resp {
            IpcResponse::Search(sr) => {
                assert_eq!(sr.total, 1);
                assert_eq!(sr.total_size_bytes, 2048);
                assert_eq!(sr.hits[0].name, "top.v");
            }
            other => panic!("unexpected: {other:?}"),
        }

        assert!(matches!(
            IpcClient::request(&pipe, &IpcRequest::SwitchMode { mode: StorageMode::InMemory })
                .unwrap(),
            IpcResponse::Ok
        ));
        let st2 = IpcClient::request(&pipe, &IpcRequest::Status).unwrap();
        assert!(matches!(st2, IpcResponse::Status(s) if s.mode == StorageMode::InMemory));

        srv.stop();
        drop(eng);
        let _ = fs::remove_dir_all(&dir);
    }
}
