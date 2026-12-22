use std::io;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use lighthing_core::format::to_wide_null;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_INVALID_PARAMETER, ERROR_NOTIFY_ENUM_DIR,
    ERROR_OPERATION_ABORTED, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadDirectoryChangesW, FILE_ACTION_ADDED, FILE_ACTION_MODIFIED,
    FILE_ACTION_REMOVED, FILE_ACTION_RENAMED_NEW_NAME, FILE_ACTION_RENAMED_OLD_NAME,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_NOTIFY_CHANGE_DIR_NAME,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, ResetEvent, SetEvent, SetThreadPriority, WaitForMultipleObjects,
    INFINITE,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

const FILE_LIST_DIRECTORY: u32 = 0x0001;
const WATCH_BUF_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsChangeKind {
    Added,
    Removed,
    Modified,
    RenamedOld,
    RenamedNew,
    Overflow,
}

#[derive(Clone, Debug)]
pub struct FsChangeEvent {
    pub full_path: String,
    pub kind: FsChangeKind,
}

struct HandleSend(HANDLE);
unsafe impl Send for HandleSend {}

/// Zero-admin recursive `ReadDirectoryChangesW` watcher pool across one or more roots.
pub struct DirChangeWatcher {
    stop_flag: Arc<AtomicBool>,
    stop_event: HandleSend,
    threads: Vec<JoinHandle<()>>,
    active_roots: Vec<PathBuf>,
    errors: Vec<String>,
}

impl DirChangeWatcher {
    pub fn start(roots: &[PathBuf], tx: Sender<FsChangeEvent>) -> io::Result<Self> {
        let stop_event_raw = unsafe { CreateEventW(null(), 1, 0, null()) };
        if stop_event_raw.is_null() {
            return Err(io::Error::from_raw_os_error(unsafe { GetLastError() as i32 }));
        }
        let stop_flag = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        let mut active_roots = Vec::new();
        let mut errors = Vec::new();

        let mut rdy_rxs = Vec::new();
        for root in roots {
            match open_watch_dir(root) {
                Ok(dir_h) => {
                    let root_clean = normalize_root_str(root);
                    let tx_c = tx.clone();
                    let stop_f = Arc::clone(&stop_flag);
                    let dir_send = HandleSend(dir_h);
                    let stop_send = HandleSend(stop_event_raw);
                    let (rtx, rrx) = mpsc::channel::<()>();
                    rdy_rxs.push(rrx);
                    active_roots.push(root.clone());
                    let jh = thread::spawn(move || {
                        watch_loop(dir_send, stop_send, stop_f, root_clean, tx_c, Some(rtx));
                    });
                    threads.push(jh);
                }
                Err(e) => {
                    errors.push(format!("{}: {e}", root.display()));
                }
            }
        }
        for rrx in rdy_rxs {
            let _ = rrx.recv_timeout(std::time::Duration::from_millis(500));
        }

        Ok(Self {
            stop_flag,
            stop_event: HandleSend(stop_event_raw),
            threads,
            active_roots,
            errors,
        })
    }

    pub fn active_roots(&self) -> &[PathBuf] {
        &self.active_roots
    }

    pub fn errors(&self) -> &[String] {
        &self.errors
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        unsafe {
            if !self.stop_event.0.is_null() {
                let _ = SetEvent(self.stop_event.0);
            }
        }
        for jh in self.threads.drain(..) {
            let _ = jh.join();
        }
        unsafe {
            if !self.stop_event.0.is_null() {
                CloseHandle(self.stop_event.0);
                self.stop_event.0 = null_mut();
            }
        }
    }
}

impl Drop for DirChangeWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn normalize_root_str(root: &Path) -> String {
    let s = root.to_string_lossy();
    let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
    stripped.trim_end_matches('\\').to_string()
}

fn open_watch_dir(root: &Path) -> io::Result<HANDLE> {
    let w = to_wide_null(root);
    unsafe {
        let h = CreateFileW(
            w.as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
            null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::from_raw_os_error(GetLastError() as i32));
        }
        Ok(h)
    }
}

fn watch_loop(
    dir_wrap: HandleSend,
    stop_wrap: HandleSend,
    stop_flag: Arc<AtomicBool>,
    root_prefix: String,
    tx: Sender<FsChangeEvent>,
    mut ready_tx: Option<Sender<()>>,
) {
    unsafe {
        // Keep filesystem watcher threads strictly below Search & UI threads.
        let _ = SetThreadPriority(GetCurrentThread(), -1);
    }
    let dir_h = dir_wrap.0;
    let stop_ev = stop_wrap.0;
    let io_ev = unsafe { CreateEventW(null(), 1, 0, null()) };
    if io_ev.is_null() {
        let _ = ready_tx.take();
        unsafe {
            CloseHandle(dir_h);
        }
        return;
    }

    let mut buf = vec![0u32; WATCH_BUF_BYTES / 4];
    let filter_flags = FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_SIZE
        | FILE_NOTIFY_CHANGE_LAST_WRITE;
    let mut needs_trim = false;

    'watch: while !stop_flag.load(Ordering::Relaxed) {
        unsafe {
            ResetEvent(io_ev);
        }
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = io_ev;

        let mut ok = unsafe {
            ReadDirectoryChangesW(
                dir_h,
                buf.as_mut_ptr() as *mut _,
                (buf.len() * 4) as u32,
                1,
                filter_flags,
                null_mut(),
                &mut ov,
                None,
            )
        };
        if ok == 0 {
            let mut err = unsafe { GetLastError() };
            if err == ERROR_INVALID_PARAMETER {
                for fallback_bytes in [256 * 1024usize, 64 * 1024usize] {
                    if buf.len() * 4 <= fallback_bytes {
                        continue;
                    }
                    buf = vec![0u32; fallback_bytes / 4];
                    unsafe {
                        ResetEvent(io_ev);
                    }
                    ov = unsafe { std::mem::zeroed() };
                    ov.hEvent = io_ev;
                    ok = unsafe {
                        ReadDirectoryChangesW(
                            dir_h,
                            buf.as_mut_ptr() as *mut _,
                            (buf.len() * 4) as u32,
                            1,
                            filter_flags,
                            null_mut(),
                            &mut ov,
                            None,
                        )
                    };
                    if ok != 0 {
                        break;
                    }
                    err = unsafe { GetLastError() };
                    if err != ERROR_INVALID_PARAMETER {
                        break;
                    }
                }
            }
            if ok == 0 && err != 997 /* ERROR_IO_PENDING */ {
                if let Some(rtx) = ready_tx.take() {
                    let _ = rtx.send(());
                }
                break 'watch;
            }
        }
        if let Some(rtx) = ready_tx.take() {
            let _ = rtx.send(());
        }

        let handles = [stop_ev, io_ev];
        let wait_res = loop {
            let timeout = if needs_trim { 10_000 } else { INFINITE };
            let r = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout) };
            if r == WAIT_TIMEOUT && needs_trim {
                lighthing_core::trim_process_heap();
                needs_trim = false;
                continue;
            }
            break r;
        };
        if wait_res == WAIT_OBJECT_0
            || stop_flag.load(Ordering::Relaxed)
            || wait_res != WAIT_OBJECT_0 + 1
        {
            unsafe {
                let _ = CancelIoEx(dir_h, &ov);
                let mut drained = 0u32;
                let _ = GetOverlappedResult(dir_h, &ov, &mut drained, 1);
            }
            break 'watch;
        }

        let mut transferred = 0u32;
        let ov_ok = unsafe { GetOverlappedResult(dir_h, &ov, &mut transferred, 1) };
        if ov_ok == 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_OPERATION_ABORTED {
                break 'watch;
            }
            if err == ERROR_NOTIFY_ENUM_DIR
                && tx
                    .send(FsChangeEvent {
                        full_path: root_prefix.clone(),
                        kind: FsChangeKind::Overflow,
                    })
                    .is_err()
            {
                break 'watch;
            }
            continue;
        }
        if transferred == 0 {
            if tx
                .send(FsChangeEvent {
                    full_path: root_prefix.clone(),
                    kind: FsChangeKind::Overflow,
                })
                .is_err()
            {
                break 'watch;
            }
            continue;
        }

        let buf_bytes =
            unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, buf.len() * 4) };
        let mut off = 0usize;
        let max_len = (transferred as usize).min(buf_bytes.len());
        while off + 12 <= max_len {
            let next_off = u32::from_le_bytes(buf_bytes[off..off + 4].try_into().unwrap()) as usize;
            let action = u32::from_le_bytes(buf_bytes[off + 4..off + 8].try_into().unwrap());
            let name_bytes =
                u32::from_le_bytes(buf_bytes[off + 8..off + 12].try_into().unwrap()) as usize;
            let name_start = off + 12;
            if name_bytes <= max_len - name_start {
                let even_bytes = name_bytes & !1;
                let utf16: Vec<u16> = buf_bytes[name_start..name_start + even_bytes]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let rel = String::from_utf16_lossy(&utf16);
                let full_path = if rel.is_empty() {
                    root_prefix.clone()
                } else {
                    format!("{root_prefix}\\{rel}")
                };
                let kind = match action {
                    FILE_ACTION_ADDED => Some(FsChangeKind::Added),
                    FILE_ACTION_REMOVED => Some(FsChangeKind::Removed),
                    FILE_ACTION_MODIFIED => Some(FsChangeKind::Modified),
                    FILE_ACTION_RENAMED_OLD_NAME => Some(FsChangeKind::RenamedOld),
                    FILE_ACTION_RENAMED_NEW_NAME => Some(FsChangeKind::RenamedNew),
                    _ => None,
                };
                if let Some(k) = kind {
                    if tx.send(FsChangeEvent { full_path, kind: k }).is_err() {
                        break 'watch;
                    }
                }
            }
            if next_off == 0 {
                break;
            }
            match off.checked_add(next_off) {
                Some(nxt) if nxt > off => off = nxt,
                _ => break,
            }
        }
        needs_trim = true;
    }

    lighthing_core::trim_process_heap();
    unsafe {
        CloseHandle(io_ev);
        CloseHandle(dir_h);
    }
}
