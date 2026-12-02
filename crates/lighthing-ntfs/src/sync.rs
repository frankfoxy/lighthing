use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, UNIX_EPOCH};

use hashbrown::{HashMap, HashSet};
use lighthing_core::filter::CompiledExclude;
use lighthing_core::overlay::{
    normalize_win_path, split_parent_and_name, SharedOverlay,
};
use lighthing_core::{HybridEngine, IndexWal};
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, GetSystemTimes, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
    THREAD_MODE_BACKGROUND_END,
};

use crate::walk::WalkdirSource;
use crate::watcher::{DirChangeWatcher, FsChangeEvent, FsChangeKind};

const MAX_PENDING_PATHS: usize = 100_000;
const RENAMED_DIR_CHILD_WALK_CAP: usize = 2_000;
static MONO_EPOCH: OnceLock<Instant> = OnceLock::new();

#[inline]
fn mono_now_ms() -> u64 {
    // Bias by +1 so `0` remains strictly reserved as the "never received input" sentinel.
    (MONO_EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64).saturating_add(1)
}

/// Lock-free search-first priority coordinator shared across UI, Search Worker, and Live Sync.
pub struct SearchPriorityGate {
    search_in_flight: AtomicBool,
    last_input_ms: AtomicU64,
}

impl Default for SearchPriorityGate {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchPriorityGate {
    pub fn new() -> Self {
        let _ = MONO_EPOCH.get_or_init(Instant::now);
        Self {
            search_in_flight: AtomicBool::new(false),
            last_input_ms: AtomicU64::new(0),
        }
    }

    #[inline]
    pub fn note_user_input(&self) {
        self.last_input_ms.store(mono_now_ms(), Ordering::Release);
    }

    #[inline]
    pub fn set_search_in_flight(&self, active: bool) {
        self.search_in_flight.store(active, Ordering::Release);
    }

    #[inline]
    pub fn is_search_prioritized(&self, grace_ms: u64) -> bool {
        if self.search_in_flight.load(Ordering::Acquire) {
            return true;
        }
        let last = self.last_input_ms.load(Ordering::Acquire);
        last != 0 && mono_now_ms().saturating_sub(last) < grace_ms
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncPhase {
    Live,
    BurstCooldown,
    Throttled,
    DiskBusyDefer,
    Compacting,
    Rebuilding,
    Paused,
    Off,
}

#[derive(Clone, Debug)]
pub struct SyncThrottlePolicy {
    pub enable_burst_cooldown: bool,
    pub burst_ops_per_sec_threshold: u32,
    pub burst_settle_secs: u32,
    pub burst_max_wait_secs: u32,
    pub track_size_updates: bool,
    pub modify_debounce_ms: u32,
    pub enable_frn_coalescing: bool,
    pub cpu_throttle_pct: u8,
    pub cpu_defer_pct: u8,
    pub idle_compact_secs: u32,
}

impl Default for SyncThrottlePolicy {
    fn default() -> Self {
        Self {
            enable_burst_cooldown: true,
            burst_ops_per_sec_threshold: 200,
            burst_settle_secs: 4,
            burst_max_wait_secs: 30,
            track_size_updates: true,
            modify_debounce_ms: 2000,
            enable_frn_coalescing: true,
            cpu_throttle_pct: 40,
            cpu_defer_pct: 75,
            idle_compact_secs: 30,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ChangedItem {
    pub full_path: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub mtime_sec: u32,
    pub is_remove: bool,
}

#[derive(Clone, Debug)]
pub struct SyncSnapshot {
    pub phase: SyncPhase,
    pub backend: String,
    pub watched_roots: Vec<PathBuf>,
    pub events_processed: u64,
    pub coalesced_saved: u64,
    pub overflow_count: u64,
    pub ops_per_sec: u32,
    pub modify_ops_per_sec: u32,
    pub pending_struct: usize,
    pub pending_modify: usize,
    pub cpu_pct: u8,
    pub overlay_added: usize,
    pub overlay_deleted: usize,
    pub wal_frames: u64,
    pub wal_bytes: u64,
    pub rebuild_scanned: u64,
    pub last_error: Option<String>,
}

impl Default for SyncSnapshot {
    fn default() -> Self {
        Self {
            phase: SyncPhase::Off,
            backend: String::from("Off"),
            watched_roots: Vec::new(),
            events_processed: 0,
            coalesced_saved: 0,
            overflow_count: 0,
            ops_per_sec: 0,
            modify_ops_per_sec: 0,
            pending_struct: 0,
            pending_modify: 0,
            cpu_pct: 0,
            overlay_added: 0,
            overlay_deleted: 0,
            wal_frames: 0,
            wal_bytes: 0,
            rebuild_scanned: 0,
            last_error: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StructAction {
    Upsert { is_renamed_new: bool, fresh_create: bool },
    Remove,
}

struct PendingModify {
    full_path: String,
    first_seen: Instant,
    last_seen: Instant,
}

#[inline]
fn path_key_hash128(s: &str) -> (u64, u64) {
    let mut h1 = 0xcbf2_9ce4_8422_2325u64;
    let mut h2 = 0x8422_2325_cbf2_9ce4u64 ^ 0x9e37_79b9_7f4a_7c15u64;
    for &b in s.as_bytes() {
        h1 ^= b as u64;
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
        h2 = (h2 ^ (b as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15))
            .rotate_left(13)
            .wrapping_mul(0xbf58_476d_1ce4_e5b9);
    }
    (h1, h2)
}

/// Core batching, mutation-rate burst cooldown, and per-file modify-debounce state machine
/// (separated cleanly from Win32 handles so unit tests verify every transition deterministically).
struct SyncCoordinatorCore {
    policy: SyncThrottlePolicy,
    ignore_prefix: Option<String>,
    filter: CompiledExclude,
    struct_pending: HashMap<String, (String, StructAction)>,
    modify_pending: HashMap<String, PendingModify>,
    flushed_live_keys: HashSet<(u64, u64)>,
    struct_rate_window: VecDeque<Instant>,
    modify_rate_window: VecDeque<Instant>,
    last_struct_flush: Instant,
    burst_started: Option<Instant>,
    calm_since: Option<Instant>,
    defer_started: Option<Instant>,
    events_processed: u64,
    coalesced_saved: u64,
    overflow_count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FlushedOp {
    full_path: String,
    is_remove: bool,
    is_renamed_new: bool,
}

impl SyncCoordinatorCore {
    fn new(
        policy: SyncThrottlePolicy,
        ignore_dir: Option<&Path>,
        filter: CompiledExclude,
        now: Instant,
    ) -> Self {
        let ignore_prefix = ignore_dir.map(|p| {
            normalize_win_path(&p.to_string_lossy()).to_lowercase()
        });
        Self {
            policy,
            ignore_prefix,
            filter,
            struct_pending: HashMap::new(),
            modify_pending: HashMap::new(),
            flushed_live_keys: HashSet::new(),
            struct_rate_window: VecDeque::with_capacity(512),
            modify_rate_window: VecDeque::with_capacity(512),
            last_struct_flush: now,
            burst_started: None,
            calm_since: None,
            defer_started: None,
            events_processed: 0,
            coalesced_saved: 0,
            overflow_count: 0,
        }
    }

    fn reset_after_base_swap(&mut self) {
        self.flushed_live_keys.clear();
        self.flushed_live_keys.shrink_to_fit();
        self.maybe_shrink_pending();
    }

    fn maybe_shrink_pending(&mut self) {
        if self.struct_pending.is_empty() && self.struct_pending.capacity() > 1024 {
            self.struct_pending.shrink_to_fit();
        }
        if self.modify_pending.is_empty() && self.modify_pending.capacity() > 1024 {
            self.modify_pending.shrink_to_fit();
        }
    }

    fn is_ignored_path(&self, key_lower: &str) -> bool {
        let Some(pref) = &self.ignore_prefix else {
            return false;
        };
        key_lower == pref.as_str()
            || (key_lower.len() > pref.len()
                && key_lower.starts_with(pref.as_str())
                && key_lower.as_bytes()[pref.len()] == b'\\')
    }

    fn trim_rate_windows(&mut self, now: Instant) {
        let cutoff = now.checked_sub(Duration::from_secs(1)).unwrap_or(now);
        while let Some(&t) = self.struct_rate_window.front() {
            if t < cutoff {
                self.struct_rate_window.pop_front();
            } else {
                break;
            }
        }
        while let Some(&t) = self.modify_rate_window.front() {
            if t < cutoff {
                self.modify_rate_window.pop_front();
            } else {
                break;
            }
        }
    }

    fn ingest(&mut self, ev: FsChangeEvent, now: Instant) {
        self.trim_rate_windows(now);
        let clean = normalize_win_path(&ev.full_path);
        if clean.is_empty() {
            return;
        }
        let key = clean.to_lowercase();
        if self.is_ignored_path(&key) {
            return;
        }
        if ev.kind != FsChangeKind::Overflow && self.filter.is_under_excluded_folder(&clean) {
            return;
        }

        self.events_processed += 1;
        match ev.kind {
            FsChangeKind::Overflow => {
                self.overflow_count += 1;
            }
            FsChangeKind::Modified => {
                self.modify_rate_window.push_back(now);
                if !self.policy.track_size_updates {
                    return;
                }
                if self.struct_pending.contains_key(&key) {
                    // Structural Upsert/Remove already captures final state when flushed.
                    self.coalesced_saved += 1;
                    return;
                }
                if let Some(m) = self.modify_pending.get_mut(&key) {
                    m.full_path = clean;
                    m.last_seen = now;
                    self.coalesced_saved += 1;
                } else if self.modify_pending.len() < MAX_PENDING_PATHS {
                    self.modify_pending.insert(
                        key,
                        PendingModify {
                            full_path: clean,
                            first_seen: now,
                            last_seen: now,
                        },
                    );
                }
            }
            FsChangeKind::Added | FsChangeKind::RenamedNew => {
                self.struct_rate_window.push_back(now);
                self.modify_pending.remove(&key);
                let is_ren = ev.kind == FsChangeKind::RenamedNew;
                if let Some((_, prev)) = self.struct_pending.get_mut(&key) {
                    let was_fresh = matches!(prev, StructAction::Upsert { fresh_create: true, .. });
                    *prev = StructAction::Upsert {
                        is_renamed_new: is_ren,
                        fresh_create: was_fresh,
                    };
                    self.coalesced_saved += 1;
                } else if self.struct_pending.len() < MAX_PENDING_PATHS {
                    let fresh_create = ev.kind == FsChangeKind::Added
                        && !self.flushed_live_keys.contains(&path_key_hash128(&key));
                    self.struct_pending.insert(
                        key,
                        (
                            clean,
                            StructAction::Upsert {
                                is_renamed_new: is_ren,
                                fresh_create,
                            },
                        ),
                    );
                }
            }
            FsChangeKind::Removed | FsChangeKind::RenamedOld => {
                self.struct_rate_window.push_back(now);
                self.modify_pending.remove(&key);
                if self.policy.enable_frn_coalescing {
                    if let Some((_, StructAction::Upsert { fresh_create: true, .. })) =
                        self.struct_pending.get(&key)
                    {
                        self.struct_pending.remove(&key);
                        self.coalesced_saved += 1;
                        return;
                    }
                }
                if self.struct_pending.len() < MAX_PENDING_PATHS || self.struct_pending.contains_key(&key) {
                    self.struct_pending.insert(key, (clean, StructAction::Remove));
                }
            }
        }
    }

    fn evaluate_phase_and_flush(
        &mut self,
        now: Instant,
        cpu_pct: u8,
        paused: bool,
        defer_flush: bool,
    ) -> (SyncPhase, Vec<FlushedOp>) {
        self.trim_rate_windows(now);
        if paused {
            return (SyncPhase::Paused, Vec::new());
        }

        let ops_per_sec = self.struct_rate_window.len() as u32;
        let max_wait = Duration::from_secs(self.policy.burst_max_wait_secs.max(1) as u64);

        // 1. Structural mutation burst cooldown
        if self.policy.enable_burst_cooldown {
            let thresh = self.policy.burst_ops_per_sec_threshold.max(10);
            let calm_thresh = (thresh / 4).max(20).min(thresh);
            if ops_per_sec >= thresh {
                if self.burst_started.is_none() {
                    self.burst_started = Some(now);
                }
                self.calm_since = Some(now);
                let waited = now.duration_since(self.burst_started.unwrap());
                if waited < max_wait {
                    return (SyncPhase::BurstCooldown, Vec::new());
                }
            } else if let Some(bstart) = self.burst_started {
                let waited = now.duration_since(bstart);
                if waited < max_wait {
                    if ops_per_sec <= calm_thresh {
                        let cstart = *self.calm_since.get_or_insert(now);
                        if now.duration_since(cstart)
                            < Duration::from_secs(self.policy.burst_settle_secs as u64)
                        {
                            return (SyncPhase::BurstCooldown, Vec::new());
                        }
                    } else {
                        self.calm_since = Some(now);
                        return (SyncPhase::BurstCooldown, Vec::new());
                    }
                }
                self.burst_started = None;
                self.calm_since = None;
            }
        }

        // 2. High-CPU defer (bounded by max_wait)
        if cpu_pct >= self.policy.cpu_defer_pct && self.policy.cpu_defer_pct > 0 {
            let dstart = *self.defer_started.get_or_insert(now);
            if now.duration_since(dstart) < max_wait {
                return (SyncPhase::DiskBusyDefer, Vec::new());
            }
        } else {
            self.defer_started = None;
        }

        // 3. Throttled vs Live flush interval
        let throttled = cpu_pct >= self.policy.cpu_throttle_pct && self.policy.cpu_throttle_pct > 0;
        let phase = if throttled {
            SyncPhase::Throttled
        } else {
            SyncPhase::Live
        };
        if defer_flush {
            return (phase, Vec::new());
        }
        let struct_interval = if throttled {
            Duration::from_millis(2000)
        } else {
            Duration::from_millis(250)
        };

        let mut flushed = Vec::new();
        let mut did_flush = false;
        if !self.struct_pending.is_empty()
            && now.duration_since(self.last_struct_flush) >= struct_interval
        {
            did_flush = true;
            for (key, (path, act)) in self.struct_pending.drain() {
                match act {
                    StructAction::Upsert { is_renamed_new, .. } => {
                        if self.flushed_live_keys.len() < 65_536 {
                            self.flushed_live_keys.insert(path_key_hash128(&key));
                        }
                        flushed.push(FlushedOp {
                            full_path: path,
                            is_remove: false,
                            is_renamed_new,
                        });
                    }
                    StructAction::Remove => {
                        self.flushed_live_keys.remove(&path_key_hash128(&key));
                        flushed.push(FlushedOp {
                            full_path: path,
                            is_remove: true,
                            is_renamed_new: false,
                        });
                    }
                }
            }
            self.last_struct_flush = now;
        }

        let mod_deb = Duration::from_millis(self.policy.modify_debounce_ms as u64);
        let ready_keys: Vec<String> = self
            .modify_pending
            .iter()
            .filter_map(|(k, pm)| {
                let quiet = now.duration_since(pm.last_seen) >= mod_deb;
                let max_aged = now.duration_since(pm.first_seen) >= max_wait;
                if quiet || max_aged {
                    Some(k.clone())
                } else {
                    None
                }
            })
            .collect();
        if !ready_keys.is_empty() {
            did_flush = true;
        }
        for k in ready_keys {
            if let Some(pm) = self.modify_pending.remove(&k) {
                flushed.push(FlushedOp {
                    full_path: pm.full_path,
                    is_remove: false,
                    is_renamed_new: false,
                });
            }
        }
        if did_flush {
            self.maybe_shrink_pending();
        }

        (phase, flushed)
    }
}

pub struct LiveSyncHandle {
    stop_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    reset_live_keys_flag: Arc<AtomicBool>,
    busy_override: Arc<RwLock<Option<SyncPhase>>>,
    rebuild_scanned: Arc<AtomicU64>,
    snapshot: Arc<RwLock<SyncSnapshot>>,
    recent_changes: Arc<Mutex<(Vec<ChangedItem>, bool)>>,
    thread: Option<JoinHandle<()>>,
}

impl LiveSyncHandle {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        roots: Vec<PathBuf>,
        ignore_dir: Option<PathBuf>,
        engine: Arc<RwLock<HybridEngine>>,
        overlay: Arc<SharedOverlay>,
        wal: Arc<Mutex<IndexWal>>,
        filter: CompiledExclude,
        policy: SyncThrottlePolicy,
        on_change: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Self> {
        Self::start_with_priority(
            roots,
            ignore_dir,
            engine,
            overlay,
            wal,
            filter,
            policy,
            None,
            on_change,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_with_priority(
        roots: Vec<PathBuf>,
        ignore_dir: Option<PathBuf>,
        engine: Arc<RwLock<HybridEngine>>,
        overlay: Arc<SharedOverlay>,
        wal: Arc<Mutex<IndexWal>>,
        filter: CompiledExclude,
        policy: SyncThrottlePolicy,
        priority_gate: Option<Arc<SearchPriorityGate>>,
        on_change: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel::<FsChangeEvent>();
        let watcher = DirChangeWatcher::start(&roots, tx)?;
        let active_roots = watcher.active_roots().to_vec();
        let err_opt = if watcher.errors().is_empty() {
            None
        } else {
            Some(watcher.errors().join("; "))
        };
        let backend_str = if active_roots.is_empty() {
            String::from("ReadDirectoryChangesW (none)")
        } else {
            format!("ReadDirectoryChangesW ({} roots)", active_roots.len())
        };

        let stop_flag = Arc::new(AtomicBool::new(false));
        let paused_flag = Arc::new(AtomicBool::new(false));
        let reset_live_keys_flag = Arc::new(AtomicBool::new(false));
        let busy_override = Arc::new(RwLock::new(None));
        let rebuild_scanned = Arc::new(AtomicU64::new(0));
        let recent_changes = Arc::new(Mutex::new((Vec::new(), false)));
        let init_snap = SyncSnapshot {
            phase: SyncPhase::Live,
            backend: backend_str.clone(),
            watched_roots: active_roots.clone(),
            last_error: err_opt.clone(),
            ..Default::default()
        };
        let snapshot = Arc::new(RwLock::new(init_snap));

        let stop_bg = Arc::clone(&stop_flag);
        let pause_bg = Arc::clone(&paused_flag);
        let reset_keys_bg = Arc::clone(&reset_live_keys_flag);
        let busy_bg = Arc::clone(&busy_override);
        let scanned_bg = Arc::clone(&rebuild_scanned);
        let snap_bg = Arc::clone(&snapshot);
        let changes_bg = Arc::clone(&recent_changes);

        let jh = thread::spawn(move || {
            run_coordinator_loop(
                watcher_box(watcher),
                rx,
                stop_bg,
                pause_bg,
                reset_keys_bg,
                busy_bg,
                scanned_bg,
                snap_bg,
                changes_bg,
                ignore_dir,
                engine,
                overlay,
                wal,
                filter,
                policy,
                priority_gate,
                on_change,
            );
        });

        Ok(Self {
            stop_flag,
            paused_flag,
            reset_live_keys_flag,
            busy_override,
            rebuild_scanned,
            snapshot,
            recent_changes,
            thread: Some(jh),
        })
    }

    pub fn drain_recent_changes(&self) -> (Vec<ChangedItem>, bool) {
        let mut g = self.recent_changes.lock().unwrap();
        let items = std::mem::take(&mut g.0);
        let overflow = g.1;
        g.1 = false;
        (items, overflow)
    }

    pub fn pause(&self) {
        self.paused_flag.store(true, Ordering::SeqCst);
    }

    pub fn resume(&self) {
        self.paused_flag.store(false, Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        self.paused_flag.load(Ordering::Relaxed)
    }

    /// Signals the background sync coordinator to clear its live key cache and
    /// compact any high-water pending hash tables after a base index hot-swap.
    pub fn notify_base_swapped(&self) {
        self.reset_live_keys_flag.store(true, Ordering::Release);
    }

    pub fn set_busy_phase(&self, phase: Option<SyncPhase>) {
        if phase.is_none() {
            self.rebuild_scanned.store(0, Ordering::Relaxed);
        }
        *self.busy_override.write().unwrap() = phase;
    }

    pub fn rebuild_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.rebuild_scanned)
    }

    pub fn snapshot(&self) -> SyncSnapshot {
        self.snapshot.read().unwrap().clone()
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(j) = self.thread.take() {
            let _ = j.join();
        }
    }
}

impl Drop for LiveSyncHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn watcher_box(w: DirChangeWatcher) -> DirChangeWatcher {
    w
}

#[allow(clippy::too_many_arguments)]
fn run_coordinator_loop(
    mut watcher: DirChangeWatcher,
    rx: Receiver<FsChangeEvent>,
    stop_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    reset_live_keys_flag: Arc<AtomicBool>,
    busy_override: Arc<RwLock<Option<SyncPhase>>>,
    rebuild_scanned: Arc<AtomicU64>,
    snapshot: Arc<RwLock<SyncSnapshot>>,
    recent_changes: Arc<Mutex<(Vec<ChangedItem>, bool)>>,
    ignore_dir: Option<PathBuf>,
    engine: Arc<RwLock<HybridEngine>>,
    overlay: Arc<SharedOverlay>,
    wal: Arc<Mutex<IndexWal>>,
    filter: CompiledExclude,
    policy: SyncThrottlePolicy,
    priority_gate: Option<Arc<SearchPriorityGate>>,
    on_change: Arc<dyn Fn() + Send + Sync>,
) {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), -1);
    }
    let start_now = Instant::now();
    let mut core = SyncCoordinatorCore::new(policy, ignore_dir.as_deref(), filter.clone(), start_now);
    let mut cpu_sampler = CpuSampler::new();
    let mut last_cpu_tick = start_now;
    let mut cpu_pct = 0u8;
    let mut last_display_phase = SyncPhase::Live;
    let mut last_pending = (0usize, 0usize);
    let mut last_rebuild_scanned = 0u64;
    let mut first_pub = true;

    while !stop_flag.load(Ordering::Relaxed) {
        if reset_live_keys_flag.swap(false, Ordering::AcqRel) {
            core.reset_after_base_swap();
            lighthing_core::trim_process_heap();
        }
        let had_events = match rx.recv_timeout(Duration::from_millis(80)) {
            Ok(first) => {
                let now = Instant::now();
                core.ingest(first, now);
                while let Ok(more) = rx.try_recv() {
                    core.ingest(more, now);
                }
                true
            }
            Err(mpsc::RecvTimeoutError::Timeout) => false,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };

        let now = Instant::now();
        let cpu_updated = if now.duration_since(last_cpu_tick) >= Duration::from_secs(1) {
            cpu_pct = cpu_sampler.sample_pct();
            last_cpu_tick = now;
            true
        } else {
            false
        };

        let paused = paused_flag.load(Ordering::Relaxed);
        let override_phase = *busy_override.read().unwrap();
        let effective_pause = paused || override_phase.is_some();
        let defer_flush = priority_gate
            .as_ref()
            .is_some_and(|g| g.is_search_prioritized(350));
        let (calc_phase, ops) =
            core.evaluate_phase_and_flush(now, cpu_pct, effective_pause, defer_flush);
        let display_phase = override_phase.unwrap_or(calc_phase);

        let mut changed_items = Vec::new();
        if !ops.is_empty() {
            let use_bg_prio = calc_phase == SyncPhase::Throttled;
            changed_items = apply_flushed_ops(&ops, &engine, &overlay, &wal, &filter, use_bg_prio);
        }

        let cur_pending = (core.struct_pending.len(), core.modify_pending.len());
        let rb_scanned = rebuild_scanned.load(Ordering::Relaxed);
        let need_pub = first_pub
            || had_events
            || !ops.is_empty()
            || cpu_updated
            || display_phase != last_display_phase
            || cur_pending != last_pending
            || (display_phase == SyncPhase::Rebuilding && rb_scanned != last_rebuild_scanned);

        if need_pub {
            first_pub = false;
            last_display_phase = display_phase;
            last_pending = cur_pending;
            last_rebuild_scanned = rb_scanned;

            let ov_snap = overlay.snapshot();
            let (ov_added, ov_deleted) = (ov_snap.live_added_count(), ov_snap.deleted_count());
            let (wal_frames, wal_bytes) = {
                let w = wal.lock().unwrap();
                (w.frames_written(), w.file_bytes())
            };

            let mut sn = snapshot.write().unwrap();
            sn.phase = display_phase;
            sn.events_processed = core.events_processed;
            sn.coalesced_saved = core.coalesced_saved;
            sn.overflow_count = core.overflow_count;
            sn.ops_per_sec = core.struct_rate_window.len() as u32;
            sn.modify_ops_per_sec = core.modify_rate_window.len() as u32;
            sn.pending_struct = cur_pending.0;
            sn.pending_modify = cur_pending.1;
            sn.cpu_pct = cpu_pct;
            sn.overlay_added = ov_added;
            sn.overlay_deleted = ov_deleted;
            sn.wal_frames = wal_frames;
            sn.wal_bytes = wal_bytes;
            sn.rebuild_scanned = rb_scanned;
        }

        if !changed_items.is_empty() {
            {
                let mut rc = recent_changes.lock().unwrap();
                if rc.0.len() + changed_items.len() > 2048 {
                    rc.0.clear();
                    rc.1 = true;
                } else if !rc.1 {
                    rc.0.extend(changed_items);
                }
            }
            on_change();
        }
    }

    watcher.stop();
}

enum PreparedOp {
    Upsert {
        full_path: String,
        is_dir: bool,
        size: Option<u64>,
        mtime_sec: u32,
    },
    Remove {
        full_path: String,
    },
}

enum WalOp {
    Upsert {
        full_path: String,
        is_dir: bool,
        size: Option<u64>,
        mtime_sec: u32,
    },
    Delete {
        full_path: String,
    },
}

fn apply_flushed_ops(
    ops: &[FlushedOp],
    engine: &RwLock<HybridEngine>,
    overlay: &SharedOverlay,
    wal: &Mutex<IndexWal>,
    filter: &CompiledExclude,
    bg_io_prio: bool,
) -> Vec<ChangedItem> {
    struct BgPrioGuard(bool);
    impl Drop for BgPrioGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe {
                    SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END);
                }
            }
        }
    }

    // Phase 1 (ZERO locks held): run all blocking metadata & Walkdir disk I/O offline.
    let mut prepared = Vec::with_capacity(ops.len());
    {
        if bg_io_prio {
            unsafe {
                SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
            }
        }
        let _bg_guard = BgPrioGuard(bg_io_prio);
        for op in ops {
            if op.is_remove {
                prepared.push(PreparedOp::Remove {
                    full_path: op.full_path.clone(),
                });
                continue;
            }
            let path = Path::new(&op.full_path);
            match fs::symlink_metadata(path) {
                Ok(meta) => {
                    let is_dir = meta.is_dir();
                    let (_, name) = split_parent_and_name(&op.full_path);
                    let hidden_sys = win_hidden_or_system(&meta);
                    if !filter.allows_entry(&op.full_path, &name, is_dir, hidden_sys) {
                        continue;
                    }
                    let size = if is_dir { None } else { Some(meta.len()) };
                    let mtime_sec = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map_or(0, |d| d.as_secs().min(u32::MAX as u64) as u32);
                    prepared.push(PreparedOp::Upsert {
                        full_path: op.full_path.clone(),
                        is_dir,
                        size,
                        mtime_sec,
                    });
                    if is_dir && op.is_renamed_new {
                        if let Ok(mut children) =
                            WalkdirSource::new(path).enumerate_with_filter(filter, None, None)
                        {
                            for child in children.drain(..).take(RENAMED_DIR_CHILD_WALK_CAP) {
                                prepared.push(PreparedOp::Upsert {
                                    full_path: child.full_path,
                                    is_dir: child.is_dir,
                                    size: child.size,
                                    mtime_sec: child.mtime_sec,
                                });
                            }
                        }
                    }
                }
                Err(_) => {
                    prepared.push(PreparedOp::Remove {
                        full_path: op.full_path.clone(),
                    });
                }
            }
        }
    }

    if prepared.is_empty() {
        return Vec::new();
    }

    let lookup_paths: Vec<&str> = prepared
        .iter()
        .map(|p| match p {
            PreparedOp::Upsert { full_path, .. } | PreparedOp::Remove { full_path } => {
                full_path.as_str()
            }
        })
        .collect();

    let resolve_phase2 = |eng: &HybridEngine| -> (u64, Vec<(Vec<u32>, bool, u16)>) {
        let base_sig = eng.snapshot_signature();
        let mut all_base_ids = eng.find_all_entry_ids_by_paths_batch(&lookup_paths);
        let mut meta_rows = Vec::with_capacity(prepared.len());
        for (i, p) in prepared.iter().enumerate() {
            match p {
                PreparedOp::Remove { full_path } => {
                    let ids = &mut all_base_ids[i];
                    let entry_is_dir = ids.iter().any(|&gid| eng.is_entry_dir(gid as usize));
                    let has_base_dir = entry_is_dir
                        || (ids.is_empty() && eng.find_dir_id_by_path(full_path).is_some());
                    if has_base_dir {
                        ids.extend(eng.collect_dir_descendant_ids(full_path));
                        if ids.len() > 1 {
                            ids.sort_unstable();
                            ids.dedup();
                        }
                    }
                    meta_rows.push((std::mem::take(ids), has_base_dir, 0u16));
                }
                PreparedOp::Upsert {
                    full_path,
                    is_dir: false,
                    ..
                } => {
                    let (_, name) = split_parent_and_name(full_path);
                    let ext_id = eng.find_ext_id(&name);
                    meta_rows.push((std::mem::take(&mut all_base_ids[i]), false, ext_id));
                }
                PreparedOp::Upsert { is_dir: true, .. } => {
                    meta_rows.push((std::mem::take(&mut all_base_ids[i]), true, 0u16));
                }
            }
        }
        (base_sig, meta_rows)
    };

    // Phase 2 & 3 with base-signature check so concurrent hot-swap cannot apply stale base_ids.
    let mut wal_ops = Vec::new();
    let mut changed = Vec::new();
    for attempt in 0..2 {
        let (base_sig, meta_rows) = {
            let eng = engine.read().unwrap();
            resolve_phase2(&eng)
        };
        let mut stale = false;
        overlay.mutate(|ov| {
            let ov_sig = ov.base_signature();
            if ov_sig != 0 && ov_sig != base_sig {
                stale = true;
                return;
            }
            for (p, (base_ids, rem_is_dir, ext_id)) in prepared.iter().zip(meta_rows.iter()) {
                match p {
                    PreparedOp::Upsert {
                        full_path,
                        is_dir,
                        size,
                        mtime_sec,
                    } => {
                        if ov.apply_upsert_prepared(
                            full_path,
                            *is_dir,
                            *size,
                            *mtime_sec,
                            *ext_id,
                            base_ids,
                        ) {
                            wal_ops.push(WalOp::Upsert {
                                full_path: full_path.clone(),
                                is_dir: *is_dir,
                                size: *size,
                                mtime_sec: *mtime_sec,
                            });
                            changed.push(ChangedItem {
                                full_path: full_path.clone(),
                                is_dir: *is_dir,
                                size: *size,
                                mtime_sec: *mtime_sec,
                                is_remove: false,
                            });
                        }
                    }
                    PreparedOp::Remove { full_path } => {
                        if ov.apply_remove_prepared(full_path, base_ids) {
                            wal_ops.push(WalOp::Delete {
                                full_path: full_path.clone(),
                            });
                            changed.push(ChangedItem {
                                full_path: full_path.clone(),
                                is_dir: *rem_is_dir,
                                size: None,
                                mtime_sec: 0,
                                is_remove: true,
                            });
                        }
                    }
                }
            }
        });
        if !stale || attempt == 1 {
            break;
        }
        wal_ops.clear();
        changed.clear();
    }

    // Phase 4 (wal.lock() only — no engine or overlay lock held during disk write/flush):
    if !wal_ops.is_empty() {
        let mut w = wal.lock().unwrap();
        let mut wal_dirty = false;
        for wo in wal_ops {
            match wo {
                WalOp::Upsert {
                    full_path,
                    is_dir,
                    size,
                    mtime_sec,
                } => {
                    if w.append_upsert(&full_path, is_dir, size, mtime_sec).is_ok() {
                        wal_dirty = true;
                    }
                }
                WalOp::Delete { full_path } => {
                    if w.append_delete(&full_path).is_ok() {
                        wal_dirty = true;
                    }
                }
            }
        }
        if wal_dirty {
            let _ = w.flush();
        }
    }

    changed
}

struct RescanResolved {
    full_path: String,
    is_dir: bool,
    size: Option<u64>,
    mtime_sec: u32,
    ext_id: u16,
    base_ids: Vec<u32>,
}

pub fn rescan_folder_into_overlay(
    root: &Path,
    engine: &RwLock<HybridEngine>,
    overlay: &SharedOverlay,
    wal: &Mutex<IndexWal>,
    filter: &CompiledExclude,
) -> io::Result<usize> {
    let entries = WalkdirSource::new(root).enumerate_with_filter(filter, None, None)?;
    let count = entries.len();
    let mut applied = false;
    for attempt in 0..2 {
        let (base_sig, resolved): (u64, Vec<RescanResolved>) = {
            let eng = engine.read().unwrap();
            let sig = eng.snapshot_signature();
            let rows = entries
                .iter()
                .map(|ent| {
                    let (_, name) = split_parent_and_name(&ent.full_path);
                    let ext_id = if ent.is_dir { 0 } else { eng.find_ext_id(&name) };
                    let base_ids = eng.find_all_entry_ids_by_path(&ent.full_path);
                    RescanResolved {
                        full_path: ent.full_path.clone(),
                        is_dir: ent.is_dir,
                        size: ent.size,
                        mtime_sec: ent.mtime_sec,
                        ext_id,
                        base_ids,
                    }
                })
                .collect();
            (sig, rows)
        };

        let mut stale = false;
        overlay.mutate(|ov| {
            let ov_sig = ov.base_signature();
            if ov_sig != 0 && ov_sig != base_sig {
                stale = true;
                return;
            }
            for r in &resolved {
                ov.apply_upsert_prepared(
                    &r.full_path,
                    r.is_dir,
                    r.size,
                    r.mtime_sec,
                    r.ext_id,
                    &r.base_ids,
                );
            }
            applied = true;
        });

        if !stale || attempt == 1 {
            if applied && !resolved.is_empty() {
                let mut w = wal.lock().unwrap();
                for r in &resolved {
                    let _ = w.append_upsert(&r.full_path, r.is_dir, r.size, r.mtime_sec);
                }
                let _ = w.flush();
            }
            break;
        }
    }
    Ok(if applied { count } else { 0 })
}

fn win_hidden_or_system(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    (meta.file_attributes() & (0x0000_0002 | 0x0000_0004)) != 0
}

struct CpuSampler {
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    initialized: bool,
}

impl CpuSampler {
    fn new() -> Self {
        let mut s = Self {
            prev_idle: 0,
            prev_kernel: 0,
            prev_user: 0,
            initialized: false,
        };
        let _ = s.sample_pct();
        s
    }

    fn sample_pct(&mut self) -> u8 {
        let mut idle: FILETIME = unsafe { std::mem::zeroed() };
        let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
        let mut user: FILETIME = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
        if ok == 0 {
            return 0;
        }
        let ft_u64 = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | (f.dwLowDateTime as u64);
        let i = ft_u64(idle);
        let k = ft_u64(kernel);
        let u = ft_u64(user);
        if !self.initialized {
            self.prev_idle = i;
            self.prev_kernel = k;
            self.prev_user = u;
            self.initialized = true;
            return 0;
        }
        let di = i.saturating_sub(self.prev_idle);
        let dk = k.saturating_sub(self.prev_kernel);
        let du = u.saturating_sub(self.prev_user);
        self.prev_idle = i;
        self.prev_kernel = k;
        self.prev_user = u;
        let total = dk.saturating_add(du);
        if total == 0 {
            return 0;
        }
        let busy = total.saturating_sub(di);
        ((busy * 100) / total).min(100) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lighthing_core::{DeltaOverlay, ExcludeConfig, IndexBuilder, SearchOptions, StorageMode};

    #[test]
    fn burst_cooldown_coalescing_and_modify_debounce() {
        let t0 = Instant::now();
        let policy = SyncThrottlePolicy {
            enable_burst_cooldown: true,
            burst_ops_per_sec_threshold: 50,
            burst_settle_secs: 4,
            burst_max_wait_secs: 30,
            track_size_updates: true,
            modify_debounce_ms: 2000,
            enable_frn_coalescing: true,
            cpu_throttle_pct: 40,
            cpu_defer_pct: 75,
            idle_compact_secs: 30,
        };
        let mut core = SyncCoordinatorCore::new(policy, None, CompiledExclude::default(), t0);

        // 1. Storm of 60 temp files: Added -> Modified -> Removed coalesced cleanly in RAM!
        for i in 0..60 {
            let p = format!(r"D:\build\tmp_{i}.o");
            core.ingest(
                FsChangeEvent {
                    full_path: p.clone(),
                    kind: FsChangeKind::Added,
                },
                t0,
            );
            core.ingest(
                FsChangeEvent {
                    full_path: p.clone(),
                    kind: FsChangeKind::Modified,
                },
                t0,
            );
            core.ingest(
                FsChangeEvent {
                    full_path: p,
                    kind: FsChangeKind::Removed,
                },
                t0,
            );
        }
        let (phase, ops) =
            core.evaluate_phase_and_flush(t0 + Duration::from_millis(500), 10, false, false);
        assert_eq!(phase, SyncPhase::BurstCooldown);
        assert!(ops.is_empty());
        assert_eq!(core.struct_pending.len(), 0);
        assert!(core.coalesced_saved >= 120);

        // 2. While in cooldown, wait past burst_settle_secs (4s) after rate drops -> back to Live
        core.ingest(
            FsChangeEvent {
                full_path: r"D:\build\final.bin".into(),
                kind: FsChangeKind::Added,
            },
            t0 + Duration::from_secs(2),
        );
        // If search is prioritized (defer_flush=true), flush waits without switching to Paused.
        let (p_def, ops_def) =
            core.evaluate_phase_and_flush(t0 + Duration::from_secs(7), 10, false, true);
        assert_eq!(p_def, SyncPhase::Live);
        assert!(ops_def.is_empty());

        let (p2, ops2) =
            core.evaluate_phase_and_flush(t0 + Duration::from_secs(7), 10, false, false);
        assert_eq!(p2, SyncPhase::Live);
        assert_eq!(ops2.len(), 1);
        assert_eq!(ops2[0].full_path, r"D:\build\final.bin");

        // 3. Modify debounce waits 2000ms after last write event before flushing
        let t_mod = t0 + Duration::from_secs(10);
        core.ingest(
            FsChangeEvent {
                full_path: r"D:\build\huge.iso".into(),
                kind: FsChangeKind::Modified,
            },
            t_mod,
        );
        core.ingest(
            FsChangeEvent {
                full_path: r"D:\build\huge.iso".into(),
                kind: FsChangeKind::Modified,
            },
            t_mod + Duration::from_millis(1200),
        );
        let (_, early) = core.evaluate_phase_and_flush(
            t_mod + Duration::from_millis(2500),
            10,
            false,
            false,
        );
        assert!(early.is_empty(), "must wait 2000ms after last write");
        let (_, settled) = core.evaluate_phase_and_flush(
            t_mod + Duration::from_millis(3300),
            10,
            false,
            false,
        );
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0].full_path, r"D:\build\huge.iso");
    }

    #[test]
    fn recurring_lock_dir_coalescing_preserves_remove() {
        let t0 = Instant::now();
        let policy = SyncThrottlePolicy {
            enable_burst_cooldown: false,
            enable_frn_coalescing: true,
            ..Default::default()
        };
        let mut core = SyncCoordinatorCore::new(policy, None, CompiledExclude::default(), t0);

        // 1. Remove -> Added -> Removed within 250ms must NOT swallow the final Remove
        let lock_a = r"G:\ClaudeDesktop\OfficialCodeConfig\plugins\store\foo.json.lock";
        core.ingest(FsChangeEvent { full_path: lock_a.into(), kind: FsChangeKind::Removed }, t0);
        core.ingest(FsChangeEvent { full_path: lock_a.into(), kind: FsChangeKind::Added }, t0);
        core.ingest(FsChangeEvent { full_path: lock_a.into(), kind: FsChangeKind::Removed }, t0);
        let (_, ops1) = core.evaluate_phase_and_flush(t0 + Duration::from_millis(300), 10, false, false);
        assert_eq!(ops1.len(), 1);
        assert!(ops1[0].is_remove, "Remove -> Added -> Removed must flush Remove");

        // 2. Added (flushed live) -> later Added -> Removed must NOT swallow the Remove
        let lock_b = r"G:\ClaudeDesktop\OfficialCodeConfig\plugins\store\bar.json.lock";
        let t1 = t0 + Duration::from_secs(1);
        core.ingest(FsChangeEvent { full_path: lock_b.into(), kind: FsChangeKind::Added }, t1);
        let (_, ops2) = core.evaluate_phase_and_flush(t1 + Duration::from_millis(300), 10, false, false);
        assert_eq!(ops2.len(), 1);
        assert!(!ops2[0].is_remove);

        let t2 = t1 + Duration::from_secs(1);
        core.ingest(FsChangeEvent { full_path: lock_b.into(), kind: FsChangeKind::Added }, t2);
        core.ingest(FsChangeEvent { full_path: lock_b.into(), kind: FsChangeKind::Removed }, t2);
        let (_, ops3) = core.evaluate_phase_and_flush(t2 + Duration::from_millis(300), 10, false, false);
        assert_eq!(ops3.len(), 1);
        assert!(ops3[0].is_remove, "Already-flushed path Added -> Removed must flush Remove");
    }

    #[test]
    fn search_priority_gate_behavior() {
        let gate = SearchPriorityGate::new();
        assert!(!gate.is_search_prioritized(350));
        gate.set_search_in_flight(true);
        assert!(gate.is_search_prioritized(350));
        gate.set_search_in_flight(false);
        assert!(!gate.is_search_prioritized(350));
        gate.note_user_input();
        assert!(gate.is_search_prioritized(350));
    }

    #[test]
    fn live_watcher_pinyin_rename_delete_and_wal_replay() {
        let dir = std::env::temp_dir().join(format!("lighthing_live_sync_test_{}", std::process::id()));
        let watch_root = dir.join("watched");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&watch_root).unwrap();

        let init_file = watch_root.join("baseline.txt");
        fs::write(&init_file, b"base").unwrap();

        let filter = CompiledExclude::from_config(&ExcludeConfig::default());
        let entries = WalkdirSource::new(&watch_root)
            .enumerate_with_filter(&filter, None, None)
            .unwrap();
        let idx_path = dir.join("index.lthg");
        IndexBuilder::build_with_filter(entries, &idx_path, Some(&filter)).unwrap();

        let eng = Arc::new(RwLock::new(
            HybridEngine::open(&idx_path, StorageMode::SsdMmap).unwrap(),
        ));
        let mut init_ov = DeltaOverlay::new(eng.read().unwrap().total_entries());
        let wal_path = IndexWal::default_wal_path_for(&idx_path);
        let (wal_inst, _) = {
            let e = eng.read().unwrap();
            IndexWal::open_and_replay(&wal_path, &e, &mut init_ov, &filter).unwrap()
        };
        let ov = Arc::new(SharedOverlay::new(init_ov));
        let wal = Arc::new(Mutex::new(wal_inst));

        let notify_cnt = Arc::new(AtomicU64::new(0));
        let nc = Arc::clone(&notify_cnt);
        let mut sync = LiveSyncHandle::start(
            vec![watch_root.clone()],
            None,
            Arc::clone(&eng),
            Arc::clone(&ov),
            Arc::clone(&wal),
            filter.clone(),
            SyncThrottlePolicy::default(),
            Arc::new(move || {
                nc.fetch_add(1, Ordering::Relaxed);
            }),
        )
        .unwrap();

        // Create Chinese folder + file + excluded *.lnk
        let cn_dir = watch_root.join("小县城223");
        fs::create_dir_all(&cn_dir).unwrap();
        let probe_file = cn_dir.join("测试文档_probe.txt");
        fs::write(&probe_file, b"hello").unwrap();
        fs::write(watch_root.join("ignore_me.lnk"), b"lnk").unwrap();

        let mut found_cn = false;
        for _ in 0..30 {
            thread::sleep(Duration::from_millis(100));
            let e = eng.read().unwrap();
            let o = ov.snapshot();
            let st = e.search(
                &SearchOptions {
                    query: "folder: xiaoxiancheng223".into(),
                    pinyin: true,
                    limit: 10,
                    ..Default::default()
                },
                Some(&o),
            );
            if st.total_hits == 1 && st.hits[0].name == "小县城223" {
                found_cn = true;
                break;
            }
        }
        assert!(
            found_cn,
            "newly created Chinese folder should be found via Pinyin; snap={:?}",
            sync.snapshot()
        );

        // Excluded *.lnk must NOT be indexed
        {
            let e = eng.read().unwrap();
            let o = ov.snapshot();
            let st_lnk = e.search(
                &SearchOptions {
                    query: "ignore_me.lnk".into(),
                    limit: 10,
                    ..Default::default()
                },
                Some(&o),
            );
            assert_eq!(st_lnk.total_hits, 0);
        }

        // Rename file inside new Chinese folder
        let renamed_file = cn_dir.join("改名文档_probe2.txt");
        fs::rename(&probe_file, &renamed_file).unwrap();
        let mut found_renamed = false;
        for _ in 0..30 {
            thread::sleep(Duration::from_millis(100));
            let e = eng.read().unwrap();
            let o = ov.snapshot();
            let old_s = e.search(
                &SearchOptions {
                    query: "测试文档_probe".into(),
                    limit: 10,
                    ..Default::default()
                },
                Some(&o),
            );
            let new_s = e.search(
                &SearchOptions {
                    query: "改名文档_probe2".into(),
                    limit: 10,
                    ..Default::default()
                },
                Some(&o),
            );
            if old_s.total_hits == 0 && new_s.total_hits == 1 {
                found_renamed = true;
                break;
            }
        }
        assert!(found_renamed, "renamed file should update in live index");

        // Delete Chinese folder recursively -> must disappear completely
        fs::remove_dir_all(&cn_dir).unwrap();
        let mut disappeared = false;
        for _ in 0..30 {
            thread::sleep(Duration::from_millis(100));
            let e = eng.read().unwrap();
            let o = ov.snapshot();
            let dir_s = e.search(
                &SearchOptions {
                    query: "xiaoxiancheng223".into(),
                    pinyin: true,
                    limit: 10,
                    ..Default::default()
                },
                Some(&o),
            );
            let file_s = e.search(
                &SearchOptions {
                    query: "probe2".into(),
                    limit: 10,
                    ..Default::default()
                },
                Some(&o),
            );
            if dir_s.total_hits == 0 && file_s.total_hits == 0 {
                disappeared = true;
                break;
            }
        }
        assert!(disappeared, "deleted folder & nested file must disappear from search");

        sync.stop();
        drop(wal);
        drop(ov);
        drop(eng);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reset_after_base_swap_and_git_subdir_ingest_filter() {
        let t0 = Instant::now();
        let policy = SyncThrottlePolicy::default();
        let filter = CompiledExclude::from_config(&ExcludeConfig::default());
        let mut core = SyncCoordinatorCore::new(policy, None, filter, t0);

        // High-churn Git internal temp/objects bursts must be dropped at ingest
        for i in 0..300 {
            core.ingest(
                FsChangeEvent {
                    full_path: format!(r"D:\repo\.git\lfs\tmp\blob_{i}.tmp"),
                    kind: FsChangeKind::Added,
                },
                t0,
            );
            core.ingest(
                FsChangeEvent {
                    full_path: format!(r"D:\repo\.git\objects\ab\obj_{i}"),
                    kind: FsChangeKind::Modified,
                },
                t0,
            );
        }
        assert_eq!(core.struct_pending.len(), 0);
        assert_eq!(core.modify_pending.len(), 0);

        // User files/folders directly under .git MUST still be ingested
        core.ingest(
            FsChangeEvent {
                full_path: r"D:\repo\.git\my_notes.txt".into(),
                kind: FsChangeKind::Added,
            },
            t0,
        );
        core.ingest(
            FsChangeEvent {
                full_path: r"D:\repo\.git\custom\foo.txt".into(),
                kind: FsChangeKind::Added,
            },
            t0,
        );
        let (phase, ops) =
            core.evaluate_phase_and_flush(t0 + Duration::from_millis(300), 10, false, false);
        assert_eq!(phase, SyncPhase::Live);
        assert_eq!(ops.len(), 2);
        assert_eq!(core.flushed_live_keys.len(), 2);

        // Verify pending maps shrink after high-water burst & reset_after_base_swap clears keys
        let t1 = t0 + Duration::from_secs(1);
        for i in 0..2000 {
            core.ingest(
                FsChangeEvent {
                    full_path: format!(r"D:\work\f_{i}.txt"),
                    kind: FsChangeKind::Added,
                },
                t1,
            );
        }
        assert!(core.struct_pending.capacity() > 1024);
        let (_, ops2) =
            core.evaluate_phase_and_flush(t1 + Duration::from_secs(40), 10, false, false);
        assert_eq!(ops2.len(), 2000);
        assert!(core.struct_pending.is_empty());
        assert!(core.struct_pending.capacity() <= 1024);
        assert!(!core.flushed_live_keys.is_empty());

        core.reset_after_base_swap();
        assert!(core.flushed_live_keys.is_empty());
        assert_eq!(core.flushed_live_keys.capacity(), 0);
    }
}
