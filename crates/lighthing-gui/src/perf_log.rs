use std::fs::{self, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, SyncSender, TryRecvError};
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;

pub struct PerfLogger {
    path: PathBuf,
    tx: Option<SyncSender<String>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl PerfLogger {
    pub fn default_path() -> PathBuf {
        crate::config::AppConfig::ini_path()
            .parent()
            .map(|p| p.join("perf.log"))
            .unwrap_or_else(|| PathBuf::from("perf.log"))
    }

    pub fn new(path: PathBuf, enabled: bool) -> Self {
        Self::with_max_bytes(path, enabled, MAX_LOG_BYTES)
    }

    fn with_max_bytes(path: PathBuf, enabled: bool, max_bytes: u64) -> Self {
        if !enabled {
            return Self {
                path,
                tx: None,
                worker: Mutex::new(None),
            };
        }
        let (tx, rx) = mpsc::sync_channel::<String>(512);
        let worker_path = path.clone();
        let handle = std::thread::spawn(move || {
            #[cfg(windows)]
            unsafe {
                use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority};
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            if let Some(parent) = worker_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let backup_path = backup_log_path(&worker_path);
            let mut cur_len = fs::metadata(&worker_path).map_or(0, |m| m.len());
            let mut writer = open_append_writer(&worker_path);

            while let Ok(first) = rx.recv() {
                if cur_len > max_bytes {
                    drop(writer.take());
                    let _ = fs::remove_file(&backup_path);
                    let _ = fs::rename(&worker_path, &backup_path);
                    cur_len = 0;
                    writer = open_append_writer(&worker_path);
                }
                if let Some(ref mut w) = writer {
                    let _ = writeln!(w, "{first}");
                    cur_len = cur_len.saturating_add(first.len() as u64 + 1);
                }
                loop {
                    match rx.try_recv() {
                        Ok(line) => {
                            if cur_len > max_bytes {
                                drop(writer.take());
                                let _ = fs::remove_file(&backup_path);
                                let _ = fs::rename(&worker_path, &backup_path);
                                cur_len = 0;
                                writer = open_append_writer(&worker_path);
                            }
                            if let Some(ref mut w) = writer {
                                let _ = writeln!(w, "{line}");
                                cur_len = cur_len.saturating_add(line.len() as u64 + 1);
                            }
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            if let Some(ref mut w) = writer {
                                let _ = w.flush();
                            }
                            return;
                        }
                    }
                }
                if let Some(ref mut w) = writer {
                    let _ = w.flush();
                }
            }
        });
        Self {
            path,
            tx: Some(tx),
            worker: Mutex::new(Some(handle)),
        }
    }

    pub fn log_path(&self) -> &Path {
        &self.path
    }

    fn emit(&self, line: String) {
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(line);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn log_startup(
        &self,
        mode: &str,
        total_entries: usize,
        open_ms: f64,
        wal_bytes: u64,
        wal_replay_ms: f64,
        window_ready_ms: f64,
        priv_mib: f64,
    ) {
        let ts = now_unix_ms();
        self.emit(format!(
            "{{\"ts\":{ts},\"ev\":\"startup\",\"mode\":\"{}\",\"total\":{total_entries},\"open_ms\":{open_ms:.2},\"wal_bytes\":{wal_bytes},\"wal_replay_ms\":{wal_replay_ms:.2},\"ready_ms\":{window_ready_ms:.2},\"priv_mib\":{priv_mib:.1}}}",
            json_escape(mode)
        ));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn log_query(
        &self,
        q_len: usize,
        empty: bool,
        live_refresh: bool,
        sort: &str,
        pinyin: bool,
        first_ms: f64,
        full_ms: f64,
        hits: usize,
        view: usize,
        blocks_scanned: usize,
        blocks_total: usize,
        ssd_bytes: u64,
        priv_mib: f64,
    ) {
        let ts = now_unix_ms();
        self.emit(format!(
            "{{\"ts\":{ts},\"ev\":\"query\",\"q_len\":{q_len},\"empty\":{empty},\"live_refresh\":{live_refresh},\"sort\":\"{}\",\"pinyin\":{pinyin},\"first_ms\":{first_ms:.2},\"full_ms\":{full_ms:.2},\"hits\":{hits},\"view\":{view},\"blk\":{blocks_scanned},\"blk_tot\":{blocks_total},\"ssd_b\":{ssd_bytes},\"priv_mib\":{priv_mib:.1}}}",
            json_escape(sort)
        ));
    }

    pub fn log_ui_slow(&self, op: &str, ms: f64) {
        let ts = now_unix_ms();
        self.emit(format!(
            "{{\"ts\":{ts},\"ev\":\"ui_slow\",\"op\":\"{}\",\"ms\":{ms:.2}}}",
            json_escape(op)
        ));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn log_mutation(
        &self,
        op: &str,
        targets: usize,
        deleted: usize,
        failed: usize,
        cancelled: bool,
        elapsed_ms: f64,
        reconcile_ms: f64,
    ) {
        let ts = now_unix_ms();
        self.emit(format!(
            "{{\"ts\":{ts},\"ev\":\"mutation\",\"op\":\"{}\",\"targets\":{targets},\"deleted\":{deleted},\"failed\":{failed},\"cancelled\":{cancelled},\"ms\":{elapsed_ms:.2},\"reconcile_ms\":{reconcile_ms:.2}}}",
            json_escape(op)
        ));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn log_compact(
        &self,
        trigger: &str,
        delta_added: usize,
        delta_deleted: usize,
        wal_bytes: u64,
        elapsed_ms: f64,
        entries: usize,
        ok: bool,
    ) {
        let ts = now_unix_ms();
        self.emit(format!(
            "{{\"ts\":{ts},\"ev\":\"compact\",\"trigger\":\"{}\",\"added\":{delta_added},\"deleted\":{delta_deleted},\"wal_bytes\":{wal_bytes},\"ms\":{elapsed_ms:.2},\"entries\":{entries},\"ok\":{ok}}}",
            json_escape(trigger)
        ));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn log_sync_sample(
        &self,
        phase: &str,
        ops_per_sec: u32,
        coalesced: u64,
        overflows: u64,
        ov_added: usize,
        ov_deleted: usize,
        wal_bytes: u64,
        priv_mib: f64,
    ) {
        let ts = now_unix_ms();
        self.emit(format!(
            "{{\"ts\":{ts},\"ev\":\"sync_sample\",\"phase\":\"{}\",\"ops_s\":{ops_per_sec},\"coalesced\":{coalesced},\"overflows\":{overflows},\"ov_add\":{ov_added},\"ov_del\":{ov_deleted},\"wal_bytes\":{wal_bytes},\"priv_mib\":{priv_mib:.1}}}",
            json_escape(phase)
        ));
    }
}

impl Drop for PerfLogger {
    fn drop(&mut self) {
        self.tx = None;
        if let Ok(mut g) = self.worker.lock() {
            if let Some(h) = g.take() {
                let _ = h.join();
            }
        }
    }
}

fn open_append_writer(path: &Path) -> Option<BufWriter<fs::File>> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()
        .map(BufWriter::new)
}

fn backup_log_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".1");
    PathBuf::from(name)
}

fn now_unix_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn async_jsonl_logging_and_rotation() {
        let dir = std::env::temp_dir().join("lighthing_perf_log_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("perf.log");

        {
            let logger = PerfLogger::with_max_bytes(path.clone(), true, 1400);
            logger.log_startup("In-RAM", 1000, 12.5, 4096, 1.2, 45.0, 24.5);
            for i in 0..8 {
                logger.log_query(
                    i,
                    i == 0,
                    false,
                    "Name",
                    true,
                    0.5,
                    1.2,
                    10,
                    10,
                    1,
                    2,
                    0,
                    25.0,
                );
            }
            logger.log_ui_slow("query_done", 25.0);
            logger.log_mutation("wsl_delete", 2, 2, 0, false, 18.0, 1.5);
            logger.log_compact("idle_auto", 10, 5, 1024, 90.0, 995, true);
            logger.log_sync_sample("Live", 12, 3, 0, 4, 1, 512, 26.0);
        }

        let bak = backup_log_path(&path);
        assert!(path.is_file(), "perf.log must be created");
        assert!(bak.is_file(), "perf.log.1 rotation backup must exist once cap exceeded");
        let main_txt = fs::read_to_string(&path).unwrap();
        let bak_txt = fs::read_to_string(&bak).unwrap();
        assert!(!main_txt.is_empty());
        assert!(bak_txt.contains("\"ev\":\"startup\""));
        for line in main_txt.lines().chain(bak_txt.lines()) {
            assert!(line.starts_with('{') && line.ends_with('}'));
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
