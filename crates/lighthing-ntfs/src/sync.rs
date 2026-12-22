use std::borrow::Cow;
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
use lighthing_core::{trim_process_heap_thorough, DriveDirBaseSummary, HybridEngine, IndexWal};
use rayon::prelude::*;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, GetSystemTimes, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
    THREAD_MODE_BACKGROUND_END,
};

use crate::mft::diff_mft_dirs_against_base;
use crate::usn::{
    extract_drive_root_letter, now_unix_sec, query_volume_usn_journal,
    scan_changed_dirs_mft_since_usn, scan_changed_dirs_unprivileged, UsnCatchupScan,
    UsnCursorStore, UsnVolumeCursor,
};
use crate::volumes::is_ntfs_admin_available;
use crate::walk::{
    list_dir_win32, query_dir_mtime_ctime_win32, walk_subtree_single_thread, WalkdirSource,
    Win32DirItem,
};
use crate::watcher::{DirChangeWatcher, FsChangeEvent, FsChangeKind};

const MAX_PENDING_PATHS: usize = 100_000;
const DIR_CHILD_WALK_CAP: usize = 50_000;
const OVERFLOW_SETTLE_SECS: u64 = 2;
const OVERFLOW_RETRY_SECS: u64 = 15;
const MFT_AUDIT_INTERVAL_SECS: u64 = 24 * 3600;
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
    CatchingUp,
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
pub struct DriveCatchupStatus {
    pub drive: char,
    pub method: String,
    pub dirs_checked: usize,
    pub changes_applied: usize,
    pub cursor_v2_saved: bool,
}

#[derive(Clone, Debug, Default)]
pub struct CatchupSummary {
    pub running: bool,
    pub finished: bool,
    pub elapsed_ms: u64,
    pub total_changes: usize,
    pub drives: Vec<DriveCatchupStatus>,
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
    pub catchup: CatchupSummary,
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
            catchup: CatchupSummary::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StructAction {
    Upsert { walk_children: bool, fresh_create: bool },
    Remove,
}

struct PendingModify {
    full_path: String,
    first_seen: Instant,
    last_seen: Instant,
}

struct PendingOverflowRoot {
    root: PathBuf,
    ready_at: Instant,
    force_mft_diff: bool,
}

fn drive_letter_from_any_path(path: &Path) -> Option<char> {
    if let Some(d) = extract_drive_root_letter(path) {
        return Some(d);
    }
    let s = path.to_string_lossy();
    let clean = s.strip_prefix(r"\\?\").unwrap_or(&s);
    let b = clean.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        Some((b[0] as char).to_ascii_uppercase())
    } else {
        None
    }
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
    overflow_pending_roots: HashMap<String, PendingOverflowRoot>,
    overflow_blocked_drives: HashSet<char>,
    overflow_gen: HashMap<char, u64>,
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
    walk_children: bool,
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
            overflow_pending_roots: HashMap::new(),
            overflow_blocked_drives: HashSet::new(),
            overflow_gen: HashMap::new(),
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
        self.maybe_shrink_rate_windows();
    }

    fn record_overflow_root(
        &mut self,
        root: PathBuf,
        now: Instant,
        force_mft_diff: bool,
        immediate: bool,
    ) {
        let key = normalize_win_path(&root.to_string_lossy()).to_lowercase();
        if key.is_empty() {
            return;
        }
        let stored_root = match extract_drive_root_letter(&root) {
            Some(d) => PathBuf::from(format!("{d}:\\")),
            None => root,
        };
        let ready_at = if immediate {
            now
        } else {
            now + Duration::from_secs(OVERFLOW_SETTLE_SECS)
        };
        if let Some(existing) = self.overflow_pending_roots.get_mut(&key) {
            existing.ready_at = if immediate {
                existing.ready_at.min(ready_at)
            } else {
                existing.ready_at.max(ready_at)
            };
            existing.force_mft_diff |= force_mft_diff;
        } else {
            self.overflow_pending_roots.insert(
                key,
                PendingOverflowRoot {
                    root: stored_root.clone(),
                    ready_at,
                    force_mft_diff,
                },
            );
        }
        if let Some(drive) = drive_letter_from_any_path(&stored_root) {
            self.overflow_blocked_drives.insert(drive);
            let g = self.overflow_gen.entry(drive).or_insert(0);
            *g = g.wrapping_add(1);
        }
    }

    fn has_pending_overflow_for_drive(&self, drive: char) -> bool {
        let up = drive.to_ascii_uppercase();
        self.overflow_pending_roots
            .values()
            .any(|v| drive_letter_from_any_path(&v.root) == Some(up))
    }

    fn take_settled_overflow_roots(&mut self, now: Instant) -> Vec<(PathBuf, bool, Option<char>, u64)> {
        let ready_keys: Vec<String> = self
            .overflow_pending_roots
            .iter()
            .filter(|(_, v)| now >= v.ready_at)
            .map(|(k, _)| k.clone())
            .collect();
        let mut out = Vec::with_capacity(ready_keys.len());
        for k in ready_keys {
            if let Some(item) = self.overflow_pending_roots.remove(&k) {
                let drv = drive_letter_from_any_path(&item.root);
                let g = drv
                    .and_then(|d| self.overflow_gen.get(&d).copied())
                    .unwrap_or(0);
                out.push((item.root, item.force_mft_diff, drv, g));
            }
        }
        out
    }

    fn requeue_failed_overflow_root(
        &mut self,
        root: PathBuf,
        force_mft_diff: bool,
        now: Instant,
    ) {
        let key = normalize_win_path(&root.to_string_lossy()).to_lowercase();
        if key.is_empty() {
            return;
        }
        let ready_at = now + Duration::from_secs(OVERFLOW_RETRY_SECS);
        if let Some(existing) = self.overflow_pending_roots.get_mut(&key) {
            existing.force_mft_diff |= force_mft_diff;
        } else {
            self.overflow_pending_roots.insert(
                key,
                PendingOverflowRoot {
                    root: root.clone(),
                    ready_at,
                    force_mft_diff,
                },
            );
        }
        if let Some(drive) = drive_letter_from_any_path(&root) {
            self.overflow_blocked_drives.insert(drive);
        }
    }

    fn clear_drive_block_if_current(&mut self, drive: char, dispatch_gen: u64) -> bool {
        let up = drive.to_ascii_uppercase();
        let cur_gen = self.overflow_gen.get(&up).copied().unwrap_or(0);
        if cur_gen == dispatch_gen && !self.has_pending_overflow_for_drive(up) {
            self.overflow_blocked_drives.remove(&up);
            true
        } else {
            false
        }
    }

    fn maybe_shrink_pending(&mut self) {
        if self.struct_pending.is_empty() && self.struct_pending.capacity() > 1024 {
            self.struct_pending.shrink_to_fit();
        }
        if self.modify_pending.is_empty() && self.modify_pending.capacity() > 1024 {
            self.modify_pending.shrink_to_fit();
        }
    }

    fn maybe_shrink_rate_windows(&mut self) {
        if self.struct_rate_window.is_empty() && self.struct_rate_window.capacity() > 1024 {
            self.struct_rate_window.shrink_to(512);
        }
        if self.modify_rate_window.is_empty() && self.modify_rate_window.capacity() > 1024 {
            self.modify_rate_window.shrink_to(512);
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
                self.record_overflow_root(PathBuf::from(&clean), now, false, false);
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
                if let Some((_, prev)) = self.struct_pending.get_mut(&key) {
                    let was_fresh = matches!(prev, StructAction::Upsert { fresh_create: true, .. });
                    *prev = StructAction::Upsert {
                        walk_children: true,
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
                                walk_children: true,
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
            Duration::from_millis(600)
        } else {
            Duration::from_millis(80)
        };

        let mut flushed = Vec::new();
        let mut did_flush = false;
        if !self.struct_pending.is_empty()
            && now.duration_since(self.last_struct_flush) >= struct_interval
        {
            did_flush = true;
            for (key, (path, act)) in self.struct_pending.drain() {
                match act {
                    StructAction::Upsert { walk_children, .. } => {
                        if self.flushed_live_keys.len() < 65_536 {
                            self.flushed_live_keys.insert(path_key_hash128(&key));
                        }
                        flushed.push(FlushedOp {
                            full_path: path,
                            is_remove: false,
                            walk_children,
                        });
                    }
                    StructAction::Remove => {
                        self.flushed_live_keys.remove(&path_key_hash128(&key));
                        flushed.push(FlushedOp {
                            full_path: path,
                            is_remove: true,
                            walk_children: false,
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
                    walk_children: false,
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
    reconcile_after_swap_flag: Arc<AtomicBool>,
    busy_override: Arc<RwLock<Option<SyncPhase>>>,
    rebuild_scanned: Arc<AtomicU64>,
    snapshot: Arc<RwLock<SyncSnapshot>>,
    recent_changes: Arc<Mutex<(Vec<ChangedItem>, bool)>>,
    catchup_thread: Option<JoinHandle<()>>,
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
        Self::start_with_catchup(
            roots,
            ignore_dir,
            engine,
            overlay,
            wal,
            filter,
            policy,
            None,
            None,
            0,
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
        Self::start_with_catchup(
            roots,
            ignore_dir,
            engine,
            overlay,
            wal,
            filter,
            policy,
            priority_gate,
            None,
            0,
            on_change,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_with_catchup(
        roots: Vec<PathBuf>,
        ignore_dir: Option<PathBuf>,
        engine: Arc<RwLock<HybridEngine>>,
        overlay: Arc<SharedOverlay>,
        wal: Arc<Mutex<IndexWal>>,
        filter: CompiledExclude,
        policy: SyncThrottlePolicy,
        priority_gate: Option<Arc<SearchPriorityGate>>,
        usn_cursor_path: Option<PathBuf>,
        index_mtime_unix_sec: u64,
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
        let reconcile_after_swap_flag = Arc::new(AtomicBool::new(false));
        let busy_override = Arc::new(RwLock::new(None));
        let rebuild_scanned = Arc::new(AtomicU64::new(0));
        let recent_changes = Arc::new(Mutex::new((Vec::new(), false)));
        let catchup_active = Arc::new(AtomicBool::new(usn_cursor_path.is_some()));
        let caught_up_drives = Arc::new(Mutex::new(HashSet::<char>::new()));
        let overflow_blocked_drives = Arc::new(Mutex::new(HashSet::<char>::new()));
        let overflow_gen_shared = Arc::new(Mutex::new(HashMap::<char, u64>::new()));
        let cursor_file_lock = Arc::new(Mutex::new(()));
        let catchup_summary = Arc::new(Mutex::new(CatchupSummary {
            running: usn_cursor_path.is_some(),
            finished: usn_cursor_path.is_none(),
            elapsed_ms: 0,
            total_changes: 0,
            drives: Vec::new(),
        }));
        let catchup_seq = Arc::new(AtomicU64::new(0));

        let init_snap = SyncSnapshot {
            phase: if usn_cursor_path.is_some() {
                SyncPhase::CatchingUp
            } else {
                SyncPhase::Live
            },
            backend: backend_str.clone(),
            watched_roots: active_roots.clone(),
            last_error: err_opt.clone(),
            catchup: catchup_summary.lock().unwrap().clone(),
            ..Default::default()
        };
        let snapshot = Arc::new(RwLock::new(init_snap));

        let catchup_thread = usn_cursor_path.clone().and_then(|cpath| {
            let roots_bg = active_roots.clone();
            let stop_bg = Arc::clone(&stop_flag);
            let catchup_bg = Arc::clone(&catchup_active);
            let caught_drives_bg = Arc::clone(&caught_up_drives);
            let ov_blocked_bg = Arc::clone(&overflow_blocked_drives);
            let cur_lock_bg = Arc::clone(&cursor_file_lock);
            let summary_bg = Arc::clone(&catchup_summary);
            let cseq_bg = Arc::clone(&catchup_seq);
            let ignore_bg = ignore_dir.clone();
            let eng_bg = Arc::clone(&engine);
            let ov_bg = Arc::clone(&overlay);
            let wal_bg = Arc::clone(&wal);
            let filter_bg = filter.clone();
            let gate_bg = priority_gate.clone();
            let changes_bg = Arc::clone(&recent_changes);
            let on_chg_bg = Arc::clone(&on_change);
            thread::Builder::new()
                .name("startup-usn-catchup".to_string())
                .spawn(move || {
                    run_startup_catchup(
                        &roots_bg,
                        &cpath,
                        index_mtime_unix_sec,
                        ignore_bg.as_deref(),
                        &stop_bg,
                        &catchup_bg,
                        &caught_drives_bg,
                        &ov_blocked_bg,
                        &cur_lock_bg,
                        &summary_bg,
                        &cseq_bg,
                        &eng_bg,
                        &ov_bg,
                        &wal_bg,
                        &filter_bg,
                        gate_bg.as_deref(),
                        &changes_bg,
                        &*on_chg_bg,
                    );
                })
                .ok()
        });

        let stop_bg = Arc::clone(&stop_flag);
        let pause_bg = Arc::clone(&paused_flag);
        let reset_keys_bg = Arc::clone(&reset_live_keys_flag);
        let reconcile_swap_bg = Arc::clone(&reconcile_after_swap_flag);
        let busy_bg = Arc::clone(&busy_override);
        let scanned_bg = Arc::clone(&rebuild_scanned);
        let snap_bg = Arc::clone(&snapshot);
        let changes_bg = Arc::clone(&recent_changes);
        let catchup_bg = Arc::clone(&catchup_active);
        let caught_drives_bg = Arc::clone(&caught_up_drives);
        let ov_blocked_bg = Arc::clone(&overflow_blocked_drives);
        let ov_gen_bg = Arc::clone(&overflow_gen_shared);
        let cur_lock_bg = Arc::clone(&cursor_file_lock);
        let summary_bg = Arc::clone(&catchup_summary);
        let cseq_bg = Arc::clone(&catchup_seq);
        let roots_coord = active_roots;

        let jh = thread::spawn(move || {
            run_coordinator_loop(
                watcher_box(watcher),
                rx,
                roots_coord,
                stop_bg,
                pause_bg,
                reset_keys_bg,
                reconcile_swap_bg,
                busy_bg,
                scanned_bg,
                snap_bg,
                changes_bg,
                catchup_bg,
                caught_drives_bg,
                ov_blocked_bg,
                ov_gen_bg,
                cur_lock_bg,
                summary_bg,
                cseq_bg,
                usn_cursor_path,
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
            reconcile_after_swap_flag,
            busy_override,
            rebuild_scanned,
            snapshot,
            recent_changes,
            catchup_thread,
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
        self.notify_base_swapped_ex(false);
    }

    /// Signals a base index hot-swap. When `reconcile_post_swap` is true, skips
    /// advancing USN cursors over the pre-swap window and reconciles `active_roots`
    /// from the saved pre-swap cursors in the background.
    pub fn notify_base_swapped_ex(&self, reconcile_post_swap: bool) {
        if reconcile_post_swap {
            self.reconcile_after_swap_flag.store(true, Ordering::Release);
        }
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
        if let Some(j) = self.catchup_thread.take() {
            let _ = j.join();
        }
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

#[allow(clippy::type_complexity)]
#[allow(clippy::too_many_arguments)]
fn run_coordinator_loop(
    mut watcher: DirChangeWatcher,
    rx: Receiver<FsChangeEvent>,
    active_roots: Vec<PathBuf>,
    stop_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    reset_live_keys_flag: Arc<AtomicBool>,
    reconcile_after_swap_flag: Arc<AtomicBool>,
    busy_override: Arc<RwLock<Option<SyncPhase>>>,
    rebuild_scanned: Arc<AtomicU64>,
    snapshot: Arc<RwLock<SyncSnapshot>>,
    recent_changes: Arc<Mutex<(Vec<ChangedItem>, bool)>>,
    catchup_active: Arc<AtomicBool>,
    caught_up_drives: Arc<Mutex<HashSet<char>>>,
    shared_overflow_blocked: Arc<Mutex<HashSet<char>>>,
    shared_overflow_gen: Arc<Mutex<HashMap<char, u64>>>,
    cursor_file_lock: Arc<Mutex<()>>,
    catchup_summary: Arc<Mutex<CatchupSummary>>,
    catchup_seq: Arc<AtomicU64>,
    usn_cursor_path: Option<PathBuf>,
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
    let mut last_cursor_save = start_now;
    let mut cursor_dirty = false;
    let mut cpu_pct = 0u8;
    let mut last_display_phase = SyncPhase::Live;
    let mut last_pending = (0usize, 0usize);
    let mut last_rebuild_scanned = 0u64;
    let mut last_catchup_seq = u64::MAX;
    let mut first_pub = true;
    let mut dirty_since_trim = false;
    let mut rayon_dirty = false;
    let mut last_heap_trim = start_now;
    let recovery_in_flight = Arc::new(AtomicBool::new(false));
    let recovery_results: Arc<Mutex<Vec<(PathBuf, bool, Option<char>, u64, bool)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let mut recovery_thread: Option<JoinHandle<()>> = None;

    let sync_shared_overflow = |core_ref: &SyncCoordinatorCore| {
        {
            let mut blk = shared_overflow_blocked.lock().unwrap();
            *blk = core_ref.overflow_blocked_drives.clone();
        }
        {
            let mut gm = shared_overflow_gen.lock().unwrap();
            for (&d, &g) in &core_ref.overflow_gen {
                gm.insert(d, g);
            }
        }
    };

    while !stop_flag.load(Ordering::Relaxed) {
        if !recovery_in_flight.load(Ordering::Acquire) {
            let done_batch: Vec<(PathBuf, bool, Option<char>, u64, bool)> = {
                let mut g = recovery_results.lock().unwrap();
                std::mem::take(&mut *g)
            };
            if !done_batch.is_empty() {
                if let Some(j) = recovery_thread.take() {
                    let _ = j.join();
                }
                let done_now = Instant::now();
                for (root, force_mft, drv_opt, dispatch_gen, succeeded) in done_batch {
                    if let Some(drv) = drv_opt {
                        if succeeded {
                            if core.clear_drive_block_if_current(drv, dispatch_gen) {
                                caught_up_drives.lock().unwrap().insert(drv);
                            }
                        } else if core.overflow_gen.get(&drv).copied().unwrap_or(0) == dispatch_gen
                        {
                            core.requeue_failed_overflow_root(root, force_mft, done_now);
                        }
                    } else if !succeeded {
                        core.requeue_failed_overflow_root(root, force_mft, done_now);
                    }
                }
                sync_shared_overflow(&core);
            }
        }

        if reset_live_keys_flag.swap(false, Ordering::AcqRel) {
            let do_reconcile = reconcile_after_swap_flag.swap(false, Ordering::AcqRel);
            core.reset_after_base_swap();
            lighthing_core::trim_process_heap();
            dirty_since_trim = false;
            rayon_dirty = false;
            last_heap_trim = Instant::now();
            if do_reconcile {
                let now_r = Instant::now();
                for root in &active_roots {
                    core.record_overflow_root(root.clone(), now_r, false, true);
                }
                sync_shared_overflow(&core);
                cursor_dirty = false;
            } else if let Some(ref cpath) = usn_cursor_path {
                checkpoint_usn_cursors(
                    cpath,
                    &caught_up_drives,
                    &shared_overflow_blocked,
                    &cursor_file_lock,
                    &engine,
                );
                last_cursor_save = Instant::now();
                cursor_dirty = false;
            }
        }
        let had_events = match rx.recv_timeout(Duration::from_millis(80)) {
            Ok(first) => {
                let now = Instant::now();
                let prev_ov = core.overflow_count;
                core.ingest(first, now);
                while let Ok(more) = rx.try_recv() {
                    core.ingest(more, now);
                }
                if core.overflow_count != prev_ov {
                    sync_shared_overflow(&core);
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
        let display_phase = override_phase.unwrap_or_else(|| {
            if catchup_active.load(Ordering::Relaxed)
                && ops.is_empty()
                && calc_phase == SyncPhase::Live
            {
                SyncPhase::CatchingUp
            } else {
                calc_phase
            }
        });

        let mut changed_items = Vec::new();
        if !ops.is_empty() {
            let use_bg_prio = calc_phase == SyncPhase::Throttled;
            let (items, used_rayon, truncated_dirs) =
                apply_flushed_ops(&ops, &engine, &overlay, &wal, &filter, use_bg_prio);
            changed_items = items;
            dirty_since_trim = true;
            rayon_dirty |= used_rayon;
            if !changed_items.is_empty() {
                cursor_dirty = true;
            }
            if !truncated_dirs.is_empty() {
                for tdir in truncated_dirs {
                    core.record_overflow_root(tdir, now, true, false);
                }
                sync_shared_overflow(&core);
            }
        }

        if !effective_pause
            && !catchup_active.load(Ordering::Relaxed)
            && !recovery_in_flight.load(Ordering::Acquire)
            && core.struct_pending.is_empty()
            && !core.overflow_pending_roots.is_empty()
        {
            let batch = core.take_settled_overflow_roots(now);
            if !batch.is_empty() {
                if let Some(j) = recovery_thread.take() {
                    let _ = j.join();
                }
                recovery_in_flight.store(true, Ordering::Release);
                let in_flight_bg = Arc::clone(&recovery_in_flight);
                let results_bg = Arc::clone(&recovery_results);
                let stop_bg = Arc::clone(&stop_flag);
                let ov_gen_bg = Arc::clone(&shared_overflow_gen);
                let cur_lock_bg = Arc::clone(&cursor_file_lock);
                let cpath_bg = usn_cursor_path.clone();
                let ignore_bg = ignore_dir.clone();
                let eng_bg = Arc::clone(&engine);
                let ov_bg = Arc::clone(&overlay);
                let wal_bg = Arc::clone(&wal);
                let filter_bg = filter.clone();
                let gate_bg = priority_gate.clone();
                let changes_bg = Arc::clone(&recent_changes);
                let on_chg_bg = Arc::clone(&on_change);
                recovery_thread = thread::Builder::new()
                    .name("live-overflow-reconcile".to_string())
                    .spawn(move || {
                        run_overflow_reconcile(
                            batch,
                            cpath_bg.as_deref(),
                            ignore_bg.as_deref(),
                            &stop_bg,
                            &ov_gen_bg,
                            &cur_lock_bg,
                            &eng_bg,
                            &ov_bg,
                            &wal_bg,
                            &filter_bg,
                            gate_bg.as_deref(),
                            &changes_bg,
                            &*on_chg_bg,
                            &results_bg,
                            &in_flight_bg,
                        );
                    })
                    .ok();
                if recovery_thread.is_none() {
                    recovery_in_flight.store(false, Ordering::Release);
                }
            }
        }

        if dirty_since_trim
            && ops.is_empty()
            && core.struct_pending.is_empty()
            && !defer_flush
            && now.duration_since(last_heap_trim) >= Duration::from_secs(10)
        {
            core.maybe_shrink_pending();
            core.maybe_shrink_rate_windows();
            if rayon_dirty {
                lighthing_core::trim_process_heap_thorough();
            } else {
                lighthing_core::trim_process_heap();
            }
            dirty_since_trim = false;
            rayon_dirty = false;
            last_heap_trim = now;
        }

        if cursor_dirty
            && core.struct_pending.is_empty()
            && now.duration_since(last_cursor_save) >= Duration::from_secs(30)
        {
            if let Some(ref cpath) = usn_cursor_path {
                checkpoint_usn_cursors(
                    cpath,
                    &caught_up_drives,
                    &shared_overflow_blocked,
                    &cursor_file_lock,
                    &engine,
                );
            }
            last_cursor_save = now;
            cursor_dirty = false;
        }

        let cur_pending = (core.struct_pending.len(), core.modify_pending.len());
        let rb_scanned = rebuild_scanned.load(Ordering::Relaxed);
        let cur_cseq = catchup_seq.load(Ordering::Acquire);
        let need_pub = first_pub
            || had_events
            || !ops.is_empty()
            || cpu_updated
            || cur_cseq != last_catchup_seq
            || display_phase != last_display_phase
            || cur_pending != last_pending
            || (display_phase == SyncPhase::Rebuilding && rb_scanned != last_rebuild_scanned);

        if need_pub {
            first_pub = false;
            last_display_phase = display_phase;
            last_pending = cur_pending;
            last_rebuild_scanned = rb_scanned;
            last_catchup_seq = cur_cseq;

            let ov_snap = overlay.snapshot();
            let (ov_added, ov_deleted) = (ov_snap.live_added_count(), ov_snap.deleted_count());
            let (wal_frames, wal_bytes) = {
                let w = wal.lock().unwrap();
                (w.frames_written(), w.file_bytes())
            };
            let cu_snap = catchup_summary.lock().unwrap().clone();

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
            sn.catchup = cu_snap;
        }

        if !changed_items.is_empty() {
            push_recent_changes(&recent_changes, changed_items);
            on_change();
        }
    }

    watcher.stop();
    if let Some(j) = recovery_thread.take() {
        let _ = j.join();
    }
    if let Some(ref cpath) = usn_cursor_path {
        checkpoint_usn_cursors(
            cpath,
            &caught_up_drives,
            &shared_overflow_blocked,
            &cursor_file_lock,
            &engine,
        );
    }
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
) -> (Vec<ChangedItem>, bool, Vec<PathBuf>) {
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
    let prepare_one = |op: &FlushedOp| -> (Vec<PreparedOp>, Vec<PathBuf>) {
        let mut local_ops = Vec::new();
        let mut local_trunc = Vec::new();
        if op.is_remove {
            local_ops.push(PreparedOp::Remove {
                full_path: op.full_path.clone(),
            });
            return (local_ops, local_trunc);
        }
        let path = Path::new(&op.full_path);
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                let is_dir = meta.is_dir();
                let (_, name) = split_parent_and_name(&op.full_path);
                let hidden_sys = win_hidden_or_system(&meta);
                if !filter.allows_entry(&op.full_path, &name, is_dir, hidden_sys) {
                    return (local_ops, local_trunc);
                }
                let size = if is_dir { None } else { Some(meta.len()) };
                let mtime_sec = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs().min(u32::MAX as u64) as u32);
                let op_norm = normalize_win_path(&op.full_path);
                local_ops.push(PreparedOp::Upsert {
                    full_path: op.full_path.clone(),
                    is_dir,
                    size,
                    mtime_sec,
                });
                if is_dir && op.walk_children {
                    // `WalkdirSource` canonicalizes 8.3 short names (e.g. `FRANKF~1` -> `frankfoxy`),
                    // which would mismatch the watched prefix used by subsequent `Remove`/`Rename` events.
                    let canon_prefix = if op_norm.contains('~') {
                        fs::canonicalize(path)
                            .ok()
                            .map(|c| normalize_win_path(&c.to_string_lossy()))
                            .filter(|cp| !cp.is_empty() && !cp.eq_ignore_ascii_case(&op_norm))
                    } else {
                        None
                    };
                    if let Ok(mut children) =
                        WalkdirSource::new(path).enumerate_with_filter(filter, None, None)
                    {
                        if children.len() > DIR_CHILD_WALK_CAP {
                            local_trunc.push(PathBuf::from(&op_norm));
                        }
                        for child in children.drain(..).take(DIR_CHILD_WALK_CAP) {
                            let child_norm = normalize_win_path(&child.full_path);
                            let rebased = if let Some(ref cp) = canon_prefix {
                                if child_norm.eq_ignore_ascii_case(cp) {
                                    op_norm.clone()
                                } else if child_norm.len() > cp.len()
                                    && child_norm.is_char_boundary(cp.len())
                                    && child_norm[..cp.len()].eq_ignore_ascii_case(cp)
                                    && child_norm.as_bytes()[cp.len()] == b'\\'
                                {
                                    format!("{op_norm}{}", &child_norm[cp.len()..])
                                } else {
                                    child.full_path
                                }
                            } else {
                                child.full_path
                            };
                            local_ops.push(PreparedOp::Upsert {
                                full_path: rebased,
                                is_dir: child.is_dir,
                                size: child.size,
                                mtime_sec: child.mtime_sec,
                            });
                        }
                    }
                }
            }
            Err(_) => {
                local_ops.push(PreparedOp::Remove {
                    full_path: op.full_path.clone(),
                });
            }
        }
        (local_ops, local_trunc)
    };

    let mut prepared = Vec::with_capacity(ops.len());
    let mut seen_upserts: HashSet<String> = HashSet::new();
    let mut truncated_dirs: Vec<PathBuf> = Vec::new();
    {
        if bg_io_prio {
            unsafe {
                SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
            }
        }
        let _bg_guard = BgPrioGuard(bg_io_prio);
        let results: Vec<(Vec<PreparedOp>, Vec<PathBuf>)> = if ops.len() >= 16 {
            ops.par_iter().map(prepare_one).collect()
        } else {
            ops.iter().map(prepare_one).collect()
        };
        for (local_ops, local_trunc) in results {
            truncated_dirs.extend(local_trunc);
            for pop in local_ops {
                match pop {
                    PreparedOp::Upsert {
                        full_path,
                        is_dir,
                        size,
                        mtime_sec,
                    } => {
                        let key = normalize_win_path(&full_path).to_lowercase();
                        if seen_upserts.insert(key) {
                            prepared.push(PreparedOp::Upsert {
                                full_path,
                                is_dir,
                                size,
                                mtime_sec,
                            });
                        }
                    }
                    rem => prepared.push(rem),
                }
            }
        }
    }

    let (items, used_rayon) = apply_prepared_ops_ex(prepared, engine, overlay, wal);
    (items, used_rayon, truncated_dirs)
}

fn apply_prepared_ops(
    prepared: Vec<PreparedOp>,
    engine: &RwLock<HybridEngine>,
    overlay: &SharedOverlay,
    wal: &Mutex<IndexWal>,
) -> Vec<ChangedItem> {
    apply_prepared_ops_ex(prepared, engine, overlay, wal).0
}

fn apply_prepared_ops_ex(
    prepared: Vec<PreparedOp>,
    engine: &RwLock<HybridEngine>,
    overlay: &SharedOverlay,
    wal: &Mutex<IndexWal>,
) -> (Vec<ChangedItem>, bool) {
    if prepared.is_empty() {
        return (Vec::new(), false);
    }

    let lookup_paths: Vec<&str> = prepared
        .iter()
        .map(|p| match p {
            PreparedOp::Upsert { full_path, .. } | PreparedOp::Remove { full_path } => {
                full_path.as_str()
            }
        })
        .collect();

    let mut used_rayon = lookup_paths.len() > 2048;

    type Phase2MetaRow = (Vec<u32>, bool, u16);
    let resolve_phase2 = |eng: &HybridEngine| -> (u64, Vec<Phase2MetaRow>, bool) {
        let base_sig = eng.snapshot_signature();
        let total_entries = eng.total_entries();
        let mut phase_rayon = lookup_paths.len() > 2048;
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
                        if total_entries >= 200_000 {
                            phase_rayon = true;
                        }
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
        (base_sig, meta_rows, phase_rayon)
    };

    // Phase 2 & 3 with base-signature check so concurrent hot-swap cannot apply stale base_ids.
    let mut wal_ops = Vec::new();
    let mut changed = Vec::new();
    for attempt in 0..2 {
        let (base_sig, meta_rows, phase_rayon) = {
            let eng = engine.read().unwrap();
            resolve_phase2(&eng)
        };
        used_rayon |= phase_rayon;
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

    (changed, used_rayon)
}

enum KnownPreparedOp {
    Upsert {
        full_path: String,
        is_dir: bool,
        size: Option<u64>,
        mtime_sec: u32,
        known_base_ids: Option<Vec<u32>>,
    },
    Remove {
        full_path: String,
        known_base_ids: Option<Vec<u32>>,
        rem_is_dir_hint: bool,
    },
}

fn known_to_prepared(ops: Vec<KnownPreparedOp>) -> Vec<PreparedOp> {
    ops.into_iter()
        .map(|op| match op {
            KnownPreparedOp::Upsert {
                full_path,
                is_dir,
                size,
                mtime_sec,
                ..
            } => PreparedOp::Upsert {
                full_path,
                is_dir,
                size,
                mtime_sec,
            },
            KnownPreparedOp::Remove { full_path, .. } => PreparedOp::Remove { full_path },
        })
        .collect()
}

fn apply_known_prepared_ops(
    ops: Vec<KnownPreparedOp>,
    expected_base_sig: u64,
    engine: &RwLock<HybridEngine>,
    overlay: &SharedOverlay,
    wal: &Mutex<IndexWal>,
) -> Vec<ChangedItem> {
    if ops.is_empty() {
        return Vec::new();
    }
    if expected_base_sig == 0 || ops.iter().any(|op| match op {
        KnownPreparedOp::Upsert { known_base_ids, .. }
        | KnownPreparedOp::Remove { known_base_ids, .. } => known_base_ids.is_none(),
    }) {
        // Resolve only the unknown paths if mixed, or fall back directly when sig is absent.
        let need_lookup: Vec<(usize, &str)> = ops
            .iter()
            .enumerate()
            .filter_map(|(i, op)| match op {
                KnownPreparedOp::Upsert {
                    full_path,
                    known_base_ids: None,
                    ..
                }
                | KnownPreparedOp::Remove {
                    full_path,
                    known_base_ids: None,
                    ..
                } => Some((i, full_path.as_str())),
                _ => None,
            })
            .collect();

        if expected_base_sig == 0 || need_lookup.len() == ops.len() {
            return apply_prepared_ops(known_to_prepared(ops), engine, overlay, wal);
        }

        let lookup_strs: Vec<&str> = need_lookup.iter().map(|&(_, p)| p).collect();
        let mut resolved_unknown = vec![Vec::new(); ops.len()];
        let actual_sig = {
            let eng = engine.read().unwrap();
            let sig = eng.snapshot_signature();
            if sig != expected_base_sig {
                drop(eng);
                return apply_prepared_ops(known_to_prepared(ops), engine, overlay, wal);
            }
            let found = eng.find_all_entry_ids_by_paths_batch(&lookup_strs);
            for ((orig_i, _), ids) in need_lookup.into_iter().zip(found.into_iter()) {
                resolved_unknown[orig_i] = ids;
            }
            sig
        };
        let patched: Vec<KnownPreparedOp> = ops
            .into_iter()
            .enumerate()
            .map(|(i, op)| match op {
                KnownPreparedOp::Upsert {
                    full_path,
                    is_dir,
                    size,
                    mtime_sec,
                    known_base_ids,
                } => KnownPreparedOp::Upsert {
                    full_path,
                    is_dir,
                    size,
                    mtime_sec,
                    known_base_ids: Some(
                        known_base_ids.unwrap_or_else(|| std::mem::take(&mut resolved_unknown[i])),
                    ),
                },
                KnownPreparedOp::Remove {
                    full_path,
                    known_base_ids,
                    rem_is_dir_hint,
                } => KnownPreparedOp::Remove {
                    full_path,
                    known_base_ids: Some(
                        known_base_ids.unwrap_or_else(|| std::mem::take(&mut resolved_unknown[i])),
                    ),
                    rem_is_dir_hint,
                },
            })
            .collect();
        return apply_known_prepared_ops(patched, actual_sig, engine, overlay, wal);
    }

    let meta_rows: Vec<(Vec<u32>, bool, u16)> = {
        let eng = engine.read().unwrap();
        if eng.snapshot_signature() != expected_base_sig {
            drop(eng);
            return apply_prepared_ops(known_to_prepared(ops), engine, overlay, wal);
        }
        ops.iter()
            .map(|op| match op {
                KnownPreparedOp::Upsert {
                    full_path,
                    is_dir: false,
                    known_base_ids,
                    ..
                } => {
                    let (_, name) = split_parent_and_name(full_path);
                    let ext_id = eng.find_ext_id(&name);
                    (known_base_ids.clone().unwrap_or_default(), false, ext_id)
                }
                KnownPreparedOp::Upsert {
                    is_dir: true,
                    known_base_ids,
                    ..
                } => (known_base_ids.clone().unwrap_or_default(), true, 0u16),
                KnownPreparedOp::Remove {
                    full_path,
                    known_base_ids,
                    rem_is_dir_hint,
                } => {
                    let mut ids = known_base_ids.clone().unwrap_or_default();
                    let entry_is_dir =
                        *rem_is_dir_hint || ids.iter().any(|&gid| eng.is_entry_dir(gid as usize));
                    let has_base_dir = entry_is_dir
                        || (ids.is_empty() && eng.find_dir_id_by_path(full_path).is_some());
                    if has_base_dir {
                        ids.extend(eng.collect_dir_descendant_ids(full_path));
                        if ids.len() > 1 {
                            ids.sort_unstable();
                            ids.dedup();
                        }
                    }
                    (ids, has_base_dir, 0u16)
                }
            })
            .collect()
    };

    let mut wal_ops = Vec::new();
    let mut changed = Vec::new();
    let mut stale = false;
    overlay.mutate(|ov| {
        let ov_sig = ov.base_signature();
        if ov_sig != 0 && ov_sig != expected_base_sig {
            stale = true;
            return;
        }
        for (op, (base_ids, rem_is_dir, ext_id)) in ops.iter().zip(meta_rows.iter()) {
            match op {
                KnownPreparedOp::Upsert {
                    full_path,
                    is_dir,
                    size,
                    mtime_sec,
                    ..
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
                KnownPreparedOp::Remove { full_path, .. } => {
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

    if stale {
        return apply_prepared_ops(known_to_prepared(ops), engine, overlay, wal);
    }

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

fn fs_dir_path(clean_dir: &str) -> Cow<'_, str> {
    let bytes = clean_dir.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        Cow::Owned(format!("{clean_dir}\\"))
    } else {
        Cow::Borrowed(clean_dir)
    }
}

fn is_ignored_clean_path(key_lower: &str, ignore_prefix_lower: Option<&str>) -> bool {
    let Some(pref) = ignore_prefix_lower else {
        return false;
    };
    key_lower == pref
        || (key_lower.len() > pref.len()
            && key_lower.starts_with(pref)
            && key_lower.as_bytes()[pref.len()] == b'\\')
}

fn is_covered_by_walked(clean_low: &str, walked: &HashSet<String>) -> bool {
    if walked.is_empty() {
        return false;
    }
    if walked.contains(clean_low) {
        return true;
    }
    for (idx, b) in clean_low.bytes().enumerate() {
        if b == b'\\' && idx > 0 && walked.contains(&clean_low[..idx]) {
            return true;
        }
    }
    false
}

fn wait_while_search_busy(stop: Option<&AtomicBool>, gate: Option<&SearchPriorityGate>) -> bool {
    while gate.is_some_and(|g| g.is_search_prioritized(350)) {
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            return false;
        }
        thread::sleep(Duration::from_millis(35));
    }
    !stop.is_some_and(|s| s.load(Ordering::Relaxed))
}

fn push_recent_changes(
    recent_changes: &Mutex<(Vec<ChangedItem>, bool)>,
    changed_items: Vec<ChangedItem>,
) {
    if changed_items.is_empty() {
        return;
    }
    let mut rc = recent_changes.lock().unwrap();
    if rc.0.len() + changed_items.len() > 2048 {
        rc.0.clear();
        rc.1 = true;
    } else if !rc.1 {
        rc.0.extend(changed_items);
    }
}

fn update_usn_cursor_and_audit_for_drive(
    cursor_path: &Path,
    lock: &Mutex<()>,
    engine: &RwLock<HybridEngine>,
    cursor: UsnVolumeCursor,
    audited_unix_sec: Option<u64>,
) {
    let _g = lock.lock().unwrap();
    let sig = engine.read().unwrap().snapshot_signature();
    let mut store = UsnCursorStore::load(cursor_path).unwrap_or_default();
    store.base_sig = sig;
    let drv = cursor.drive.to_ascii_uppercase();
    store.cursors.insert(drv, cursor);
    if let Some(ts) = audited_unix_sec {
        store.mark_audited(drv, ts);
    }
    let _ = store.save_atomic(cursor_path);
}

fn checkpoint_usn_cursors(
    cursor_path: &Path,
    caught_up_drives: &Mutex<HashSet<char>>,
    overflow_blocked_drives: &Mutex<HashSet<char>>,
    lock: &Mutex<()>,
    engine: &RwLock<HybridEngine>,
) {
    let drives: Vec<char> = {
        let g = caught_up_drives.lock().unwrap();
        let blk = overflow_blocked_drives.lock().unwrap();
        g.iter()
            .copied()
            .filter(|d| !blk.contains(&d.to_ascii_uppercase()))
            .collect()
    };
    if drives.is_empty() {
        return;
    }
    let _g = lock.lock().unwrap();
    let sig = engine.read().unwrap().snapshot_signature();
    let mut store = UsnCursorStore::load(cursor_path).unwrap_or_default();
    store.base_sig = sig;
    let now_sec = now_unix_sec();
    for drv in drives {
        if let Ok(info) = query_volume_usn_journal(drv) {
            store.cursors.insert(
                drv.to_ascii_uppercase(),
                UsnVolumeCursor {
                    drive: drv.to_ascii_uppercase(),
                    journal_id: info.journal_id,
                    next_usn: info.next_usn,
                    saved_unix_sec: now_sec,
                },
            );
        }
    }
    let _ = store.save_atomic(cursor_path);
}

/// Reconciles `dirs` against `engine + overlay`, applying only genuine creates/updates/deletes.
#[allow(clippy::too_many_arguments)]
pub fn reconcile_changed_dirs(
    dirs: &[String],
    ignore_prefix_lower: Option<&str>,
    engine: &RwLock<HybridEngine>,
    overlay: &SharedOverlay,
    wal: &Mutex<IndexWal>,
    filter: &CompiledExclude,
    stop: Option<&AtomicBool>,
    priority_gate: Option<&SearchPriorityGate>,
) -> Vec<ChangedItem> {
    reconcile_changed_dirs_ex(
        dirs,
        ignore_prefix_lower,
        engine,
        overlay,
        wal,
        filter,
        stop,
        priority_gate,
        0,
        &|_| {},
    )
}

#[allow(clippy::too_many_arguments)]
fn reconcile_changed_dirs_ex(
    dirs: &[String],
    ignore_prefix_lower: Option<&str>,
    engine: &RwLock<HybridEngine>,
    overlay: &SharedOverlay,
    wal: &Mutex<IndexWal>,
    filter: &CompiledExclude,
    stop: Option<&AtomicBool>,
    priority_gate: Option<&SearchPriorityGate>,
    cutoff_unix_sec: u64,
    on_batch: &dyn Fn(Vec<ChangedItem>),
) -> Vec<ChangedItem> {
    if dirs.is_empty() {
        return Vec::new();
    }
    let mut deduped: Vec<String> = Vec::with_capacity(dirs.len());
    let mut seen_dirs: HashSet<String> = HashSet::with_capacity(dirs.len());
    for raw in dirs {
        let mut clean = normalize_win_path(raw);
        if clean.is_empty() {
            continue;
        }
        if clean.contains('~') {
            let fp = fs_dir_path(&clean);
            if let Ok(canon) = fs::canonicalize(fp.as_ref()) {
                let long = normalize_win_path(&canon.to_string_lossy());
                if !long.is_empty() {
                    clean = long;
                }
            }
        }
        let low = clean.to_lowercase();
        if is_ignored_clean_path(&low, ignore_prefix_lower)
            || filter.is_under_excluded_folder(&clean)
        {
            continue;
        }
        if seen_dirs.insert(low) {
            deduped.push(clean);
        }
    }
    // Sort parent directories before children so nested brand-new directories are walked once.
    deduped.sort_unstable_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));

    let mut all_changed = Vec::new();
    let mut walked_new_dirs: HashSet<String> = HashSet::new();

    for raw_chunk in deduped.chunks(4096) {
        if !wait_while_search_busy(stop, priority_gate) {
            break;
        }
        let chunk: Vec<String> = raw_chunk
            .iter()
            .filter(|d| !is_covered_by_walked(&d.to_lowercase(), &walked_new_dirs))
            .cloned()
            .collect();
        if chunk.is_empty() {
            continue;
        }

        // (full_path, is_dir, size, mtime_sec, base_gid_opt)
        type IndexedChildMap = HashMap<String, (String, bool, Option<u64>, u32, Option<u32>)>;
        let mut indexed: Vec<IndexedChildMap> = vec![HashMap::new(); chunk.len()];
        let mut dir_to_slot: HashMap<String, usize> = HashMap::with_capacity(chunk.len());
        for (slot, d) in chunk.iter().enumerate() {
            dir_to_slot.insert(d.to_lowercase(), slot);
        }

        let ov_snap = overlay.snapshot();
        let base_sig = {
            let dir_refs: Vec<&str> = chunk.iter().map(String::as_str).collect();
            let eng = engine.read().unwrap();
            let sig = eng.snapshot_signature();
            let child_lists =
                eng.collect_direct_children_info_batch(&dir_refs, |gid| ov_snap.is_deleted(gid));
            for (slot, infos) in child_lists.into_iter().enumerate() {
                let dir_clean = &chunk[slot];
                let bucket = &mut indexed[slot];
                bucket.reserve(infos.len());
                for info in infos {
                    let full = if dir_clean.is_empty() {
                        info.name.clone()
                    } else {
                        format!("{dir_clean}\\{}", info.name)
                    };
                    bucket.insert(
                        info.name.to_lowercase(),
                        (full, info.is_dir, info.size, info.mtime_sec, Some(info.base_gid)),
                    );
                }
            }
            sig
        };
        for i in 0..ov_snap.added_len() {
            let Some(de) = ov_snap.added_get(i) else {
                continue;
            };
            if de.deleted {
                continue;
            }
            let (parent, name) = split_parent_and_name(de.full_path());
            if let Some(&slot) = dir_to_slot.get(&parent.to_lowercase()) {
                indexed[slot].insert(
                    name.to_lowercase(),
                    (
                        de.full_path().to_string(),
                        de.is_dir,
                        de.size,
                        de.mtime_sec,
                        None,
                    ),
                );
            }
        }

        // Prefetch directory listings in parallel (zero engine/overlay locks held).
        let mut listings: Vec<Option<io::Result<Vec<Win32DirItem>>>> = if chunk.len() >= 8 {
            chunk
                .par_iter()
                .map(|dir_clean| {
                    if stop.is_some_and(|s| s.load(Ordering::Relaxed))
                        || is_covered_by_walked(&dir_clean.to_lowercase(), &walked_new_dirs)
                    {
                        return None;
                    }
                    let fs_path = fs_dir_path(dir_clean);
                    Some(list_dir_win32(fs_path.as_ref()))
                })
                .collect()
        } else {
            chunk
                .iter()
                .map(|dir_clean| {
                    if stop.is_some_and(|s| s.load(Ordering::Relaxed))
                        || is_covered_by_walked(&dir_clean.to_lowercase(), &walked_new_dirs)
                    {
                        return None;
                    }
                    let fs_path = fs_dir_path(dir_clean);
                    Some(list_dir_win32(fs_path.as_ref()))
                })
                .collect()
        };

        let mut prepared: Vec<KnownPreparedOp> = Vec::new();
        for (slot, dir_clean) in chunk.iter().enumerate() {
            if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
                break;
            }
            let dir_low = dir_clean.to_lowercase();
            if is_covered_by_walked(&dir_low, &walked_new_dirs) {
                continue;
            }
            let Some(list_res) = listings[slot].take() else {
                continue;
            };
            let fs_path = fs_dir_path(dir_clean);
            let items = match list_res {
                Ok(list) => list,
                Err(_) => {
                    if !Path::new(fs_path.as_ref()).exists() {
                        prepared.push(KnownPreparedOp::Remove {
                            full_path: dir_clean.clone(),
                            known_base_ids: None,
                            rem_is_dir_hint: true,
                        });
                    }
                    continue;
                }
            };

            let prev_map = &indexed[slot];
            let mut disk_seen: HashSet<String> = HashSet::with_capacity(items.len().max(16));
            for item in items {
                let low_fname = item.name.to_lowercase();
                disk_seen.insert(low_fname.clone());

                let child_clean = format!("{dir_clean}\\{}", item.name);
                if is_ignored_clean_path(&child_clean.to_lowercase(), ignore_prefix_lower) {
                    continue;
                }
                if !filter.allows_entry(&child_clean, &item.name, item.is_dir, item.hidden_sys) {
                    continue;
                }

                let prev_entry = prev_map.get(&low_fname);
                let unchanged = match prev_entry {
                    Some((_, prev_dir, prev_size, prev_mtime, _)) => {
                        let mft_stub_untouched = *prev_dir == item.is_dir
                            && prev_size.is_none()
                            && *prev_mtime == 0
                            && cutoff_unix_sec > 0
                            && (item.mtime_sec as u64) < cutoff_unix_sec
                            && (item.ctime_sec as u64) < cutoff_unix_sec;
                        mft_stub_untouched
                            || (*prev_dir == item.is_dir
                                && (*prev_dir
                                    || (*prev_size == item.size
                                        && prev_mtime.abs_diff(item.mtime_sec) <= 1)))
                    }
                    None => false,
                };
                if unchanged {
                    continue;
                }

                let is_brand_new_dir = item.is_dir && prev_entry.is_none();
                let known_base_ids = match prev_entry {
                    Some((_, _, _, _, Some(gid))) => Some(vec![*gid]),
                    Some((_, _, _, _, None)) => Some(Vec::new()),
                    None => None,
                };
                let child_clean_check = child_clean.clone();
                prepared.push(KnownPreparedOp::Upsert {
                    full_path: child_clean,
                    is_dir: item.is_dir,
                    size: item.size,
                    mtime_sec: item.mtime_sec,
                    known_base_ids,
                });
                if is_brand_new_dir && !item.is_reparse {
                    walked_new_dirs.insert(child_clean_check.to_lowercase());
                    let root_known_absent = engine
                        .read()
                        .unwrap()
                        .find_dir_id_by_path(&child_clean_check)
                        .is_none();
                    let children = walk_subtree_single_thread(
                        Path::new(&child_clean_check),
                        filter,
                        stop,
                    );
                    for child in children {
                        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
                            break;
                        }
                        if !child.full_path.eq_ignore_ascii_case(&child_clean_check) {
                            let child_low = child.full_path.to_lowercase();
                            if is_ignored_clean_path(&child_low, ignore_prefix_lower) {
                                continue;
                            }
                            prepared.push(KnownPreparedOp::Upsert {
                                full_path: child.full_path,
                                is_dir: child.is_dir,
                                size: child.size,
                                mtime_sec: child.mtime_sec,
                                known_base_ids: if root_known_absent {
                                    Some(Vec::new())
                                } else {
                                    None
                                },
                            });
                        }
                    }
                }
            }

            for (low_name, (old_full, prev_dir, _, _, base_gid)) in prev_map {
                if !disk_seen.contains(low_name) {
                    prepared.push(KnownPreparedOp::Remove {
                        full_path: old_full.clone(),
                        known_base_ids: Some(base_gid.iter().copied().collect()),
                        rem_is_dir_hint: *prev_dir,
                    });
                }
            }

            if prepared.len() >= 2048 {
                let batch_ops = std::mem::take(&mut prepared);
                let chg =
                    apply_known_prepared_ops(batch_ops, base_sig, engine, overlay, wal);
                if !chg.is_empty() {
                    on_batch(chg.clone());
                    all_changed.extend(chg);
                }
            }
        }

        if !prepared.is_empty() {
            let chg = apply_known_prepared_ops(prepared, base_sig, engine, overlay, wal);
            if !chg.is_empty() {
                on_batch(chg.clone());
                all_changed.extend(chg);
            }
        }
    }
    all_changed
}

fn reconcile_standalone_files(
    files: &[(String, bool, Option<u64>, u32)],
    engine: &RwLock<HybridEngine>,
    overlay: &SharedOverlay,
    wal: &Mutex<IndexWal>,
) -> Vec<ChangedItem> {
    if files.is_empty() {
        return Vec::new();
    }
    let ov_snap = overlay.snapshot();
    let mut ov_by_path: HashMap<String, (bool, Option<u64>, u32)> = HashMap::new();
    for i in 0..ov_snap.added_len() {
        if let Some(de) = ov_snap.added_get(i) {
            if !de.deleted {
                ov_by_path.insert(
                    de.full_path().to_lowercase(),
                    (de.is_dir, de.size, de.mtime_sec),
                );
            }
        }
    }

    let mut need_engine_idx = Vec::new();
    let mut lookup_paths: Vec<String> = Vec::new();
    for (i, (p, ..)) in files.iter().enumerate() {
        if !ov_by_path.contains_key(&p.to_lowercase()) {
            need_engine_idx.push(i);
            lookup_paths.push(p.clone());
        }
    }

    let mut base_match: Vec<Option<(bool, Option<u64>, u32)>> = vec![None; files.len()];
    if !lookup_paths.is_empty() {
        let eng = engine.read().unwrap();
        let refs: Vec<&str> = lookup_paths.iter().map(String::as_str).collect();
        let id_lists = eng.find_all_entry_ids_by_paths_batch(&refs);
        for (k, ids) in id_lists.into_iter().enumerate() {
            let orig_i = need_engine_idx[k];
            for &gid in &ids {
                if !ov_snap.is_deleted(gid as usize) {
                    let h = eng.materialize_entry(gid, None);
                    base_match[orig_i] = Some((h.is_dir, h.size, h.mtime_sec));
                    break;
                }
            }
        }
    }

    let mut prepared = Vec::new();
    for (i, (full, is_dir, size, mtime_sec)) in files.iter().enumerate() {
        let existing = ov_by_path
            .get(&full.to_lowercase())
            .copied()
            .or(base_match[i]);
        let unchanged = existing.is_some_and(|(pd, ps, pm)| {
            pd == *is_dir && (pd || (ps == *size && pm.abs_diff(*mtime_sec) <= 1))
        });
        if !unchanged {
            prepared.push(PreparedOp::Upsert {
                full_path: full.clone(),
                is_dir: *is_dir,
                size: *size,
                mtime_sec: *mtime_sec,
            });
        }
    }
    apply_prepared_ops(prepared, engine, overlay, wal)
}

#[allow(clippy::too_many_arguments)]
fn reconcile_root_since_timestamp(
    root: &Path,
    cutoff_unix_sec: u64,
    ignore_prefix_lower: Option<&str>,
    engine: &RwLock<HybridEngine>,
    overlay: &SharedOverlay,
    wal: &Mutex<IndexWal>,
    filter: &CompiledExclude,
    stop: &AtomicBool,
    priority_gate: Option<&SearchPriorityGate>,
    on_batch: &dyn Fn(Vec<ChangedItem>),
) -> bool {
    let root_clean = normalize_win_path(&root.to_string_lossy());
    if root_clean.is_empty() {
        return true;
    }
    let mut stack: Vec<String> = vec![root_clean];
    let mut dirty_dirs: Vec<String> = Vec::with_capacity(256);
    let mut dirty_files: Vec<(String, bool, Option<u64>, u32)> = Vec::with_capacity(256);

    while let Some(dir_clean) = stack.pop() {
        if !wait_while_search_busy(Some(stop), priority_gate) {
            return false;
        }
        if is_ignored_clean_path(&dir_clean.to_lowercase(), ignore_prefix_lower)
            || filter.is_under_excluded_folder(&dir_clean)
        {
            continue;
        }

        let dir_meta = query_dir_mtime_ctime_win32(&dir_clean);
        let dir_dirty = cutoff_unix_sec == 0
            || dir_meta.is_some_and(|(mt, ct)| {
                (mt as u64) >= cutoff_unix_sec || (ct as u64) >= cutoff_unix_sec
            });
        if dir_dirty {
            dirty_dirs.push(dir_clean.clone());
        }

        let fs_path = fs_dir_path(&dir_clean);
        if let Ok(items) = list_dir_win32(fs_path.as_ref()) {
            for item in items {
                if stop.load(Ordering::Relaxed) {
                    return false;
                }
                let child_clean = format!("{dir_clean}\\{}", item.name);
                if is_ignored_clean_path(&child_clean.to_lowercase(), ignore_prefix_lower) {
                    continue;
                }
                if !filter.allows_entry(&child_clean, &item.name, item.is_dir, item.hidden_sys) {
                    continue;
                }
                if item.is_dir {
                    if !item.is_reparse {
                        stack.push(child_clean);
                    }
                } else if !dir_dirty
                    && ((item.mtime_sec as u64) >= cutoff_unix_sec
                        || (item.ctime_sec as u64) >= cutoff_unix_sec)
                {
                    dirty_files.push((child_clean, false, item.size, item.mtime_sec));
                }
            }
        }

        if dirty_dirs.len() >= 256 {
            let batch = std::mem::take(&mut dirty_dirs);
            let _ = reconcile_changed_dirs_ex(
                &batch,
                ignore_prefix_lower,
                engine,
                overlay,
                wal,
                filter,
                Some(stop),
                priority_gate,
                cutoff_unix_sec,
                on_batch,
            );
        }
        if dirty_files.len() >= 256 {
            let batch = std::mem::take(&mut dirty_files);
            let chg = reconcile_standalone_files(&batch, engine, overlay, wal);
            if !chg.is_empty() {
                on_batch(chg);
            }
        }
    }

    if !dirty_dirs.is_empty() && !stop.load(Ordering::Relaxed) {
        let _ = reconcile_changed_dirs_ex(
            &dirty_dirs,
            ignore_prefix_lower,
            engine,
            overlay,
            wal,
            filter,
            Some(stop),
            priority_gate,
            cutoff_unix_sec,
            on_batch,
        );
    }
    if !dirty_files.is_empty() && !stop.load(Ordering::Relaxed) {
        let chg = reconcile_standalone_files(&dirty_files, engine, overlay, wal);
        if !chg.is_empty() {
            on_batch(chg);
        }
    }

    !stop.load(Ordering::Relaxed)
}

#[allow(clippy::too_many_arguments)]
fn run_mft_dir_diff_for_drive(
    drive: char,
    cutoff_unix_sec: u64,
    equal_probe_limit: usize,
    precomputed_summary: Option<DriveDirBaseSummary>,
    ignore_lower: Option<&str>,
    stop: &AtomicBool,
    engine: &RwLock<HybridEngine>,
    overlay: &SharedOverlay,
    wal: &Mutex<IndexWal>,
    filter: &CompiledExclude,
    priority_gate: Option<&SearchPriorityGate>,
    on_batch: &dyn Fn(Vec<ChangedItem>),
) -> Option<(usize, usize, UsnVolumeCursor)> {
    let ov_snap = overlay.snapshot();
    let base_summary = match precomputed_summary {
        Some(s) => s,
        None => {
            let now_u32 = now_unix_sec().min(u32::MAX as u64) as u32;
            let eng = engine.read().unwrap();
            eng.collect_drive_dir_summary(drive, now_u32, |gid| ov_snap.is_deleted(gid))
        }
    };
    let diff = diff_mft_dirs_against_base(
        drive,
        base_summary,
        &ov_snap,
        cutoff_unix_sec,
        equal_probe_limit,
        ignore_lower,
        engine,
        filter,
        stop,
    )
    .ok()?;
    let dirs_checked = diff.dirty_dirs.len() + diff.deleted_dirs.len();
    let mut chg_cnt = 0usize;
    if !diff.dirty_dirs.is_empty() && !stop.load(Ordering::Relaxed) {
        chg_cnt += reconcile_changed_dirs_ex(
            &diff.dirty_dirs,
            ignore_lower,
            engine,
            overlay,
            wal,
            filter,
            Some(stop),
            priority_gate,
            cutoff_unix_sec,
            on_batch,
        )
        .len();
    }
    if !diff.deleted_dirs.is_empty() && !stop.load(Ordering::Relaxed) {
        for chunk in diff.deleted_dirs.chunks(512) {
            if !wait_while_search_busy(Some(stop), priority_gate) {
                break;
            }
            let rem_ops: Vec<PreparedOp> = chunk
                .iter()
                .map(|p| PreparedOp::Remove {
                    full_path: p.clone(),
                })
                .collect();
            let chg = apply_prepared_ops(rem_ops, engine, overlay, wal);
            chg_cnt += chg.len();
            if !chg.is_empty() {
                on_batch(chg);
            }
        }
    }
    if stop.load(Ordering::Relaxed) {
        return None;
    }
    Some((
        dirs_checked,
        chg_cnt,
        UsnVolumeCursor {
            drive: drive.to_ascii_uppercase(),
            journal_id: diff.journal_state.journal_id,
            next_usn: diff.journal_state.next_usn,
            saved_unix_sec: now_unix_sec(),
        },
    ))
}

#[allow(clippy::type_complexity)]
#[allow(clippy::too_many_arguments)]
fn run_overflow_reconcile(
    batch: Vec<(PathBuf, bool, Option<char>, u64)>,
    cursor_path: Option<&Path>,
    ignore_dir: Option<&Path>,
    stop: &AtomicBool,
    shared_overflow_gen: &Mutex<HashMap<char, u64>>,
    cursor_file_lock: &Mutex<()>,
    engine: &RwLock<HybridEngine>,
    overlay: &SharedOverlay,
    wal: &Mutex<IndexWal>,
    filter: &CompiledExclude,
    priority_gate: Option<&SearchPriorityGate>,
    recent_changes: &Mutex<(Vec<ChangedItem>, bool)>,
    on_change: &(dyn Fn() + Send + Sync),
    results_out: &Mutex<Vec<(PathBuf, bool, Option<char>, u64, bool)>>,
    in_flight: &AtomicBool,
) {
    struct RecGuard<'a>(&'a AtomicBool);
    impl Drop for RecGuard<'_> {
        fn drop(&mut self) {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), 0);
            }
            trim_process_heap_thorough();
            self.0.store(false, Ordering::Release);
        }
    }
    unsafe {
        // Lower CPU scheduling priority only; keep full NVMe/SSD I/O priority (no IoPriorityVeryLow).
        let _ = SetThreadPriority(GetCurrentThread(), -1);
    }
    let _guard = RecGuard(in_flight);
    let ignore_lower = ignore_dir.map(|p| normalize_win_path(&p.to_string_lossy()).to_lowercase());
    let admin_avail = is_ntfs_admin_available();
    let on_batch = |items: Vec<ChangedItem>| {
        if !items.is_empty() {
            push_recent_changes(recent_changes, items);
            on_change();
        }
    };
    let saved_store = cursor_path.and_then(|cp| {
        let _g = cursor_file_lock.lock().unwrap();
        UsnCursorStore::load(cp)
    });
    let mut mft_diffed_drives: HashSet<char> = HashSet::new();
    let mut outcomes: Vec<(PathBuf, bool, Option<char>, u64, bool)> = Vec::with_capacity(batch.len());

    for (root, force_mft_diff, drv_opt, dispatch_gen) in batch {
        if stop.load(Ordering::Relaxed) {
            outcomes.push((root, force_mft_diff, drv_opt, dispatch_gen, false));
            continue;
        }
        let gen_matches = |drv: char| -> bool {
            shared_overflow_gen
                .lock()
                .unwrap()
                .get(&drv.to_ascii_uppercase())
                .copied()
                .unwrap_or(0)
                == dispatch_gen
        };
        let is_drive_root = extract_drive_root_letter(&root).is_some();
        let Some(drive) = drv_opt else {
            let cutoff = now_unix_sec().saturating_sub(3600);
            let done = reconcile_root_since_timestamp(
                &root,
                cutoff,
                ignore_lower.as_deref(),
                engine,
                overlay,
                wal,
                filter,
                stop,
                priority_gate,
                &on_batch,
            );
            outcomes.push((root, force_mft_diff, None, dispatch_gen, done));
            continue;
        };

        let saved_cursor = saved_store
            .as_ref()
            .and_then(|s| s.cursors.get(&drive).copied());
        let cutoff = saved_cursor
            .map_or_else(|| now_unix_sec().saturating_sub(3600), |c| c.saved_unix_sec.saturating_sub(300));

        if mft_diffed_drives.contains(&drive) {
            outcomes.push((root, force_mft_diff, Some(drive), dispatch_gen, gen_matches(drive)));
            continue;
        }

        if !force_mft_diff {
            if let Ok(UsnCatchupScan::Exact {
                changed_dirs,
                new_cursor,
                ..
            }) = scan_changed_dirs_unprivileged(
                drive,
                saved_cursor,
                cutoff,
                ignore_dir,
                filter,
                Some(stop),
            ) {
                if !changed_dirs.is_empty() {
                    let _ = reconcile_changed_dirs_ex(
                        &changed_dirs,
                        ignore_lower.as_deref(),
                        engine,
                        overlay,
                        wal,
                        filter,
                        Some(stop),
                        priority_gate,
                        cutoff,
                        &on_batch,
                    );
                }
                let ok = !stop.load(Ordering::Relaxed) && gen_matches(drive);
                if ok {
                    if let Some(cp) = cursor_path {
                        update_usn_cursor_and_audit_for_drive(
                            cp,
                            cursor_file_lock,
                            engine,
                            new_cursor,
                            None,
                        );
                    }
                }
                outcomes.push((root, force_mft_diff, Some(drive), dispatch_gen, ok));
                continue;
            }
        }

        if admin_avail {
            let eq_limit = if force_mft_diff { 0 } else { 256 };
            if let Some((_, _, new_cur)) = run_mft_dir_diff_for_drive(
                drive,
                cutoff,
                eq_limit,
                None,
                ignore_lower.as_deref(),
                stop,
                engine,
                overlay,
                wal,
                filter,
                priority_gate,
                &on_batch,
            ) {
                let ok = !stop.load(Ordering::Relaxed) && gen_matches(drive);
                if ok {
                    mft_diffed_drives.insert(drive);
                    if let Some(cp) = cursor_path {
                        update_usn_cursor_and_audit_for_drive(
                            cp,
                            cursor_file_lock,
                            engine,
                            new_cur,
                            Some(now_unix_sec()),
                        );
                    }
                }
                outcomes.push((root, force_mft_diff, Some(drive), dispatch_gen, ok));
                continue;
            }
        }

        let walk_cutoff = if force_mft_diff && !is_drive_root {
            0
        } else {
            cutoff
        };
        let done = reconcile_root_since_timestamp(
            &root,
            walk_cutoff,
            ignore_lower.as_deref(),
            engine,
            overlay,
            wal,
            filter,
            stop,
            priority_gate,
            &on_batch,
        );
        let ok = done && !stop.load(Ordering::Relaxed) && gen_matches(drive);
        if ok && is_drive_root {
            if let (Some(cp), Ok(info)) = (cursor_path, query_volume_usn_journal(drive)) {
                update_usn_cursor_and_audit_for_drive(
                    cp,
                    cursor_file_lock,
                    engine,
                    UsnVolumeCursor {
                        drive,
                        journal_id: info.journal_id,
                        next_usn: info.next_usn,
                        saved_unix_sec: now_unix_sec(),
                    },
                    None,
                );
            }
        }
        outcomes.push((root, force_mft_diff, Some(drive), dispatch_gen, ok));
    }

    if !outcomes.is_empty() {
        results_out.lock().unwrap().extend(outcomes);
    }
}

struct DeferredCatchup {
    root: PathBuf,
    drive: Option<char>,
    saved_low_usn: Option<i64>,
    new_cursor: Option<UsnVolumeCursor>,
    cutoff_unix_sec: u64,
    force_mft_diff: bool,
    equal_probe_limit: usize,
}

fn record_drive_catchup(
    summary: &Mutex<CatchupSummary>,
    seq: &AtomicU64,
    drive: char,
    method: &str,
    dirs_checked: usize,
    changes_applied: usize,
    cursor_v2_saved: bool,
) {
    let mut g = summary.lock().unwrap();
    g.total_changes = g.total_changes.saturating_add(changes_applied);
    let drv = drive.to_ascii_uppercase();
    if let Some(existing) = g.drives.iter_mut().find(|d| d.drive == drv) {
        existing.method = method.to_string();
        existing.dirs_checked = existing.dirs_checked.saturating_add(dirs_checked);
        existing.changes_applied = existing.changes_applied.saturating_add(changes_applied);
        existing.cursor_v2_saved = existing.cursor_v2_saved || cursor_v2_saved;
    } else {
        g.drives.push(DriveCatchupStatus {
            drive: drv,
            method: method.to_string(),
            dirs_checked,
            changes_applied,
            cursor_v2_saved,
        });
        g.drives.sort_by_key(|d| d.drive);
    }
    seq.fetch_add(1, Ordering::Release);
}

#[allow(clippy::too_many_arguments)]
fn run_startup_catchup(
    roots: &[PathBuf],
    cursor_path: &Path,
    index_mtime_unix_sec: u64,
    ignore_dir: Option<&Path>,
    stop: &AtomicBool,
    catchup_active: &AtomicBool,
    caught_up_drives: &Mutex<HashSet<char>>,
    overflow_blocked_drives: &Mutex<HashSet<char>>,
    cursor_file_lock: &Mutex<()>,
    catchup_summary: &Mutex<CatchupSummary>,
    catchup_seq: &AtomicU64,
    engine: &RwLock<HybridEngine>,
    overlay: &SharedOverlay,
    wal: &Mutex<IndexWal>,
    filter: &CompiledExclude,
    priority_gate: Option<&SearchPriorityGate>,
    recent_changes: &Mutex<(Vec<ChangedItem>, bool)>,
    on_change: &(dyn Fn() + Send + Sync),
) {
    struct FinishGuard<'a> {
        active: &'a AtomicBool,
        summary: &'a Mutex<CatchupSummary>,
        seq: &'a AtomicU64,
        started: Instant,
        on_change: &'a (dyn Fn() + Send + Sync),
    }
    impl Drop for FinishGuard<'_> {
        fn drop(&mut self) {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), 0);
            }
            trim_process_heap_thorough();
            {
                let mut g = self.summary.lock().unwrap();
                g.running = false;
                g.finished = true;
                g.elapsed_ms = self.started.elapsed().as_millis() as u64;
            }
            self.seq.fetch_add(1, Ordering::Release);
            self.active.store(false, Ordering::SeqCst);
            (self.on_change)();
        }
    }
    unsafe {
        // Lower CPU scheduling priority only; keep full NVMe/SSD I/O priority (no IoPriorityVeryLow).
        let _ = SetThreadPriority(GetCurrentThread(), -1);
    }
    let started = Instant::now();
    let _finish = FinishGuard {
        active: catchup_active,
        summary: catchup_summary,
        seq: catchup_seq,
        started,
        on_change,
    };
    if engine.read().unwrap().total_entries() == 0 {
        return;
    }
    let ignore_lower = ignore_dir.map(|p| normalize_win_path(&p.to_string_lossy()).to_lowercase());
    let cur_sig = engine.read().unwrap().snapshot_signature();
    let saved_store = {
        let _g = cursor_file_lock.lock().unwrap();
        UsnCursorStore::load(cursor_path)
    }
    .filter(|s| s.base_sig == 0 || cur_sig == 0 || s.base_sig == cur_sig);
    let on_batch = |items: Vec<ChangedItem>| {
        if !items.is_empty() {
            push_recent_changes(recent_changes, items);
            on_change();
        }
    };

    let admin_avail = is_ntfs_admin_available();
    let mut deferred: Vec<DeferredCatchup> = Vec::new();

    // Pass 1: fast unprivileged USN scan across all volumes in parallel so recent edits appear fast.
    let mut drive_roots: Vec<(PathBuf, char, Option<UsnVolumeCursor>)> = Vec::new();
    let mut non_drive_roots: Vec<PathBuf> = Vec::new();
    for root in roots {
        if let Some(drive) = extract_drive_root_letter(root) {
            let saved_cursor = saved_store
                .as_ref()
                .and_then(|s| s.cursors.get(&drive).copied());
            drive_roots.push((root.clone(), drive, saved_cursor));
        } else {
            non_drive_roots.push(root.clone());
        }
    }

    let scan_results: Vec<(PathBuf, char, Option<UsnVolumeCursor>, io::Result<UsnCatchupScan>)> =
        std::thread::scope(|s| {
            let handles: Vec<_> = drive_roots
                .into_iter()
                .map(|(root, drive, saved_cursor)| {
                    s.spawn(move || {
                        unsafe {
                            let _ = SetThreadPriority(GetCurrentThread(), -1);
                        }
                        let res = scan_changed_dirs_unprivileged(
                            drive,
                            saved_cursor,
                            index_mtime_unix_sec,
                            ignore_dir,
                            filter,
                            Some(stop),
                        );
                        (root, drive, saved_cursor, res)
                    })
                })
                .collect();
            handles
                .into_iter()
                .filter_map(|h| h.join().ok())
                .collect()
        });

    for (root, drive, saved_cursor, scan_res) in scan_results {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        match scan_res {
            Ok(UsnCatchupScan::Exact {
                changed_dirs,
                new_cursor,
                ..
            }) => {
                let dirs_checked = changed_dirs.len();
                let chg_cnt = if !changed_dirs.is_empty() {
                    reconcile_changed_dirs_ex(
                        &changed_dirs,
                        ignore_lower.as_deref(),
                        engine,
                        overlay,
                        wal,
                        filter,
                        Some(stop),
                        priority_gate,
                        index_mtime_unix_sec.saturating_sub(300),
                        &on_batch,
                    )
                    .len()
                } else {
                    0
                };
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let last_audit = saved_store
                    .as_ref()
                    .and_then(|s| s.audited_unix_sec.get(&drive).copied())
                    .unwrap_or(0);
                let now_sec = now_unix_sec();
                let needs_mft_audit = admin_avail
                    && (saved_cursor.is_none()
                        || last_audit == 0
                        || now_sec.saturating_sub(last_audit) >= MFT_AUDIT_INTERVAL_SECS);
                let is_blocked = overflow_blocked_drives.lock().unwrap().contains(&drive);
                if is_blocked {
                    record_drive_catchup(
                        catchup_summary,
                        catchup_seq,
                        drive,
                        "Overflow Deferred",
                        dirs_checked,
                        chg_cnt,
                        false,
                    );
                } else if needs_mft_audit {
                    record_drive_catchup(
                        catchup_summary,
                        catchup_seq,
                        drive,
                        "Exact USN",
                        dirs_checked,
                        chg_cnt,
                        false,
                    );
                    // First upgrade without v2 cursor or overdue MFT audit: queue deep MFT
                    // dir-tree diff so historical gaps across prior compactions self-heal.
                    // Pass 1 already reconciled recent USN changes, so skip redundant equal_heap probes.
                    deferred.push(DeferredCatchup {
                        root,
                        drive: Some(drive),
                        saved_low_usn: None,
                        new_cursor: Some(new_cursor),
                        cutoff_unix_sec: index_mtime_unix_sec.saturating_sub(300),
                        force_mft_diff: true,
                        equal_probe_limit: 0,
                    });
                } else {
                    caught_up_drives.lock().unwrap().insert(drive);
                    update_usn_cursor_and_audit_for_drive(
                        cursor_path,
                        cursor_file_lock,
                        engine,
                        new_cursor,
                        None,
                    );
                    record_drive_catchup(
                        catchup_summary,
                        catchup_seq,
                        drive,
                        "Exact USN",
                        dirs_checked,
                        chg_cnt,
                        true,
                    );
                }
            }
            Ok(UsnCatchupScan::Wrapped {
                recent_changed_dirs,
                new_cursor,
                cutoff_unix_sec,
                saved_low_usn,
                ..
            }) => {
                let dirs_checked = recent_changed_dirs.len();
                let chg_cnt = if !recent_changed_dirs.is_empty() {
                    reconcile_changed_dirs_ex(
                        &recent_changed_dirs,
                        ignore_lower.as_deref(),
                        engine,
                        overlay,
                        wal,
                        filter,
                        Some(stop),
                        priority_gate,
                        cutoff_unix_sec,
                        &on_batch,
                    )
                    .len()
                } else {
                    0
                };
                record_drive_catchup(
                    catchup_summary,
                    catchup_seq,
                    drive,
                    "USN Wrapped",
                    dirs_checked,
                    chg_cnt,
                    false,
                );
                deferred.push(DeferredCatchup {
                    root,
                    drive: Some(drive),
                    saved_low_usn,
                    new_cursor: Some(new_cursor),
                    cutoff_unix_sec,
                    force_mft_diff: false,
                    equal_probe_limit: 512,
                });
            }
            Err(_) => {
                deferred.push(DeferredCatchup {
                    root,
                    drive: Some(drive),
                    saved_low_usn: None,
                    new_cursor: None,
                    cutoff_unix_sec: index_mtime_unix_sec.saturating_sub(300),
                    force_mft_diff: false,
                    equal_probe_limit: 512,
                });
            }
        }
    }

    for root in non_drive_roots {
        deferred.push(DeferredCatchup {
            root,
            drive: None,
            saved_low_usn: None,
            new_cursor: None,
            cutoff_unix_sec: index_mtime_unix_sec.saturating_sub(300),
            force_mft_diff: false,
            equal_probe_limit: 0,
        });
    }

    // Pass 2: deep catch-up — user/data volumes FIRST, SystemDrive (C:) LAST.
    let sys_drive = std::env::var("SystemDrive")
        .ok()
        .and_then(|s| s.chars().next())
        .map(|c| c.to_ascii_uppercase())
        .unwrap_or('C');
    deferred.sort_by_key(|item| match item.drive {
        Some(d) if d.to_ascii_uppercase() == sys_drive => 1u8,
        Some(_) => 0u8,
        None => 2u8,
    });

    let mut precomputed_summaries: HashMap<char, DriveDirBaseSummary> = HashMap::new();
    if admin_avail && !stop.load(Ordering::Relaxed) {
        let mft_drives: Vec<char> = deferred
            .iter()
            .filter_map(|item| {
                let d = item.drive?;
                (item.force_mft_diff || item.saved_low_usn.is_none()).then_some(d)
            })
            .collect();
        if !mft_drives.is_empty() {
            let ov_snap = overlay.snapshot();
            let now_u32 = now_unix_sec().min(u32::MAX as u64) as u32;
            let eng = engine.read().unwrap();
            precomputed_summaries =
                eng.collect_drives_dir_summaries(&mft_drives, now_u32, |gid| ov_snap.is_deleted(gid));
        }
    }

    let num_workers = deferred.len().min(3);
    if num_workers == 0 {
        return;
    }
    let work_queue = Mutex::new(VecDeque::from(deferred));
    let summaries_pool = Mutex::new(precomputed_summaries);
    let ignore_ref = ignore_lower.as_deref();

    std::thread::scope(|s| {
        for _ in 0..num_workers {
            let wq = &work_queue;
            let sp = &summaries_pool;
            s.spawn(move || {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), -1);
                }
                loop {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let item = {
                        let mut g = wq.lock().unwrap();
                        g.pop_front()
                    };
                    let Some(item) = item else {
                        break;
                    };
                    if let Some(drive) = item.drive {
                        let pre_sum = sp.lock().unwrap().remove(&drive.to_ascii_uppercase());
                        if admin_avail {
                            if !item.force_mft_diff {
                                if let (Some(low_usn), Some(cur)) =
                                    (item.saved_low_usn, item.new_cursor)
                                {
                                    if let Ok(Some(dirs)) = scan_changed_dirs_mft_since_usn(
                                        drive,
                                        low_usn,
                                        cur.next_usn,
                                        ignore_dir,
                                        filter,
                                        Some(stop),
                                    ) {
                                        let dirs_checked = dirs.len();
                                        let chg_cnt = if !dirs.is_empty() {
                                            reconcile_changed_dirs_ex(
                                                &dirs,
                                                ignore_ref,
                                                engine,
                                                overlay,
                                                wal,
                                                filter,
                                                Some(stop),
                                                priority_gate,
                                                item.cutoff_unix_sec,
                                                &on_batch,
                                            )
                                            .len()
                                        } else {
                                            0
                                        };
                                        if !stop.load(Ordering::Relaxed) {
                                            let is_blocked = overflow_blocked_drives
                                                .lock()
                                                .unwrap()
                                                .contains(&drive);
                                            if !is_blocked {
                                                caught_up_drives.lock().unwrap().insert(drive);
                                                update_usn_cursor_and_audit_for_drive(
                                                    cursor_path,
                                                    cursor_file_lock,
                                                    engine,
                                                    cur,
                                                    None,
                                                );
                                            }
                                            record_drive_catchup(
                                                catchup_summary,
                                                catchup_seq,
                                                drive,
                                                "MFT LowUsn",
                                                dirs_checked,
                                                chg_cnt,
                                                !is_blocked,
                                            );
                                        }
                                        trim_process_heap_thorough();
                                        continue;
                                    }
                                }
                            }

                            // Streaming MFT dir-tree diff (handles no-v2-cursor upgrades, overdue audits, journal wrap/reset, and >25k dirs).
                            if let Some((dirs_checked, chg_cnt, new_cur)) =
                                run_mft_dir_diff_for_drive(
                                    drive,
                                    item.cutoff_unix_sec,
                                    item.equal_probe_limit,
                                    pre_sum,
                                    ignore_ref,
                                    stop,
                                    engine,
                                    overlay,
                                    wal,
                                    filter,
                                    priority_gate,
                                    &on_batch,
                                )
                            {
                                if !stop.load(Ordering::Relaxed) {
                                    let is_blocked =
                                        overflow_blocked_drives.lock().unwrap().contains(&drive);
                                    if !is_blocked {
                                        caught_up_drives.lock().unwrap().insert(drive);
                                        update_usn_cursor_and_audit_for_drive(
                                            cursor_path,
                                            cursor_file_lock,
                                            engine,
                                            new_cur,
                                            Some(now_unix_sec()),
                                        );
                                    }
                                    record_drive_catchup(
                                        catchup_summary,
                                        catchup_seq,
                                        drive,
                                        "MFT DirDiff",
                                        dirs_checked,
                                        chg_cnt,
                                        !is_blocked,
                                    );
                                }
                                trim_process_heap_thorough();
                                continue;
                            }
                        }

                        // Non-admin (or MFT fallback): fast Win32 FindFirstFileExW walk.
                        let walk_changes = Arc::new(AtomicU64::new(0));
                        let wc_ref = Arc::clone(&walk_changes);
                        let on_walk_batch = |items: Vec<ChangedItem>| {
                            if !items.is_empty() {
                                wc_ref.fetch_add(items.len() as u64, Ordering::Relaxed);
                                on_batch(items);
                            }
                        };
                        let done = reconcile_root_since_timestamp(
                            &item.root,
                            item.cutoff_unix_sec,
                            ignore_ref,
                            engine,
                            overlay,
                            wal,
                            filter,
                            stop,
                            priority_gate,
                            &on_walk_batch,
                        );
                        if done && !stop.load(Ordering::Relaxed) {
                            let is_blocked =
                                overflow_blocked_drives.lock().unwrap().contains(&drive);
                            let mut saved = false;
                            if !is_blocked {
                                caught_up_drives.lock().unwrap().insert(drive);
                                if let Some(cur) = item.new_cursor {
                                    update_usn_cursor_and_audit_for_drive(
                                        cursor_path,
                                        cursor_file_lock,
                                        engine,
                                        cur,
                                        None,
                                    );
                                    saved = true;
                                }
                            }
                            record_drive_catchup(
                                catchup_summary,
                                catchup_seq,
                                drive,
                                "Win32 Walk",
                                0,
                                walk_changes.load(Ordering::Relaxed) as usize,
                                saved,
                            );
                        }
                        trim_process_heap_thorough();
                    } else {
                        let _ = reconcile_root_since_timestamp(
                            &item.root,
                            item.cutoff_unix_sec,
                            ignore_ref,
                            engine,
                            overlay,
                            wal,
                            filter,
                            stop,
                            priority_gate,
                            &on_batch,
                        );
                        trim_process_heap_thorough();
                    }
                }
            });
        }
    });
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
    use lighthing_core::{
        DeltaOverlay, ExcludeConfig, IndexBuilder, RawInputEntry, SearchOptions, StorageMode,
    };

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

    #[test]
    fn startup_offline_catchup_detects_created_nested_modified_and_deleted_files() {
        let dir = std::env::temp_dir().join(format!(
            "lighthing_offline_catchup_test_{}",
            std::process::id()
        ));
        let root = dir.join("watched");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(root.join("sub")).unwrap();

        let keep_file = root.join("unchanged.txt");
        let mod_file = root.join("modify_me.txt");
        let del_file = root.join("delete_me.txt");
        fs::write(&keep_file, b"same").unwrap();
        fs::write(&mod_file, b"v1").unwrap();
        fs::write(&del_file, b"gone").unwrap();

        let filter = CompiledExclude::from_config(&ExcludeConfig::default());
        let entries = WalkdirSource::new(&root)
            .enumerate_with_filter(&filter, None, None)
            .unwrap();
        let idx_path = dir.join("index.lthg");
        IndexBuilder::build_with_filter(entries, &idx_path, Some(&filter)).unwrap();
        let base_sig;
        let wal_path = IndexWal::default_wal_path_for(&idx_path);
        let (eng, ov, wal) = {
            let e = HybridEngine::open(&idx_path, StorageMode::SsdMmap).unwrap();
            base_sig = e.snapshot_signature();
            let mut init_ov = DeltaOverlay::new(e.total_entries());
            let (wal_inst, _) =
                IndexWal::open_and_replay(&wal_path, &e, &mut init_ov, &filter).unwrap();
            (
                Arc::new(RwLock::new(e)),
                Arc::new(SharedOverlay::new(init_ov)),
                Arc::new(Mutex::new(wal_inst)),
            )
        };
        let mut init_ov2 = DeltaOverlay::new(eng.read().unwrap().total_entries());
        init_ov2.set_base_signature(base_sig);
        ov.mutate(|o| *o = init_ov2);

        // Simulate offline edits while Lighthing is closed!
        std::thread::sleep(Duration::from_millis(20));
        let new_file = root.join("argus_offline.exe");
        let nested_dir = root.join("sub\\nested_new");
        fs::create_dir_all(&nested_dir).unwrap();
        let nested_file = nested_dir.join("deep.exe");
        fs::write(&new_file, b"exe123").unwrap();
        fs::write(&nested_file, b"deepexe").unwrap();
        fs::write(&mod_file, b"updated_longer_content").unwrap();
        fs::remove_file(&del_file).unwrap();

        let changed = reconcile_changed_dirs(
            &[
                root.to_string_lossy().into_owned(),
                root.join("sub").to_string_lossy().into_owned(),
            ],
            None,
            &eng,
            &ov,
            &wal,
            &filter,
            None,
            None,
        );
        assert!(changed.iter().any(|c| c.full_path.ends_with("argus_offline.exe")));
        assert!(changed.iter().any(|c| c.full_path.ends_with("deep.exe")));
        assert!(changed.iter().any(|c| c.full_path.ends_with("modify_me.txt")));
        assert!(changed.iter().any(|c| c.full_path.ends_with("delete_me.txt") && c.is_remove));
        // Unchanged file must NOT be spuriously re-upserted.
        assert!(!changed.iter().any(|c| c.full_path.ends_with("unchanged.txt")));

        {
            let e = eng.read().unwrap();
            let o = ov.snapshot();
            let q_new = e.search(
                &SearchOptions { query: "argus_offline.exe".into(), limit: 10, ..Default::default() },
                Some(&o),
            );
            assert_eq!(q_new.total_hits, 1);
            let q_nested = e.search(
                &SearchOptions { query: "deep.exe".into(), limit: 10, ..Default::default() },
                Some(&o),
            );
            assert_eq!(q_nested.total_hits, 1);
            let q_del = e.search(
                &SearchOptions { query: "delete_me.txt".into(), limit: 10, ..Default::default() },
                Some(&o),
            );
            assert_eq!(q_del.total_hits, 0);
        }

        // Verify WAL persisted all offline changes cleanly across reload!
        drop(wal);
        let eng_re = HybridEngine::open(&idx_path, StorageMode::SsdMmap).unwrap();
        let mut ov_re = DeltaOverlay::new(eng_re.total_entries());
        let (_wal_re, _stat) =
            IndexWal::open_and_replay(&wal_path, &eng_re, &mut ov_re, &filter).unwrap();
        let snap_re = ov_re.snapshot();
        let q_re = eng_re.search(
            &SearchOptions { query: "argus_offline.exe".into(), limit: 10, ..Default::default() },
            Some(&snap_re),
        );
        assert_eq!(q_re.total_hits, 1);

        drop(eng_re);
        drop(eng);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconcile_deduplicates_nested_new_dirs_and_respects_mft_stubs() {
        let dir = std::env::temp_dir().join(format!(
            "lighthing_mft_stub_dedup_test_{}",
            std::process::id()
        ));
        let root_raw = dir.join("watched");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&root_raw).unwrap();
        let root_canon = fs::canonicalize(&root_raw).unwrap_or(root_raw);
        let root_str = normalize_win_path(&root_canon.to_string_lossy());
        let root = PathBuf::from(&root_str);

        let untouched = root.join("untouched_stub.txt");
        let touched = root.join("touched_stub.txt");
        fs::write(&untouched, b"hello").unwrap();
        fs::write(&touched, b"v1").unwrap();
        let untouched_sec = fs::symlink_metadata(&untouched)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());

        let entries = vec![
            RawInputEntry {
                full_path: normalize_win_path(&root.to_string_lossy()),
                is_dir: true,
                size: None,
                mtime_sec: 0,
            },
            RawInputEntry {
                full_path: normalize_win_path(&untouched.to_string_lossy()),
                is_dir: false,
                size: None,
                mtime_sec: 0,
            },
            RawInputEntry {
                full_path: normalize_win_path(&touched.to_string_lossy()),
                is_dir: false,
                size: None,
                mtime_sec: 0,
            },
        ];
        let filter = CompiledExclude::from_config(&ExcludeConfig::default());
        let idx_path = dir.join("index.lthg");
        IndexBuilder::build_with_filter(entries, &idx_path, Some(&filter)).unwrap();

        let eng = Arc::new(RwLock::new(
            HybridEngine::open(&idx_path, StorageMode::SsdMmap).unwrap(),
        ));
        let sig = eng.read().unwrap().snapshot_signature();
        let mut init_ov = DeltaOverlay::new(eng.read().unwrap().total_entries());
        init_ov.set_base_signature(sig);
        let wal_inst = IndexWal::open_and_replay(
            &IndexWal::default_wal_path_for(&idx_path),
            &eng.read().unwrap(),
            &mut init_ov,
            &filter,
        )
        .unwrap()
        .0;
        let ov = Arc::new(SharedOverlay::new(init_ov));
        let wal = Arc::new(Mutex::new(wal_inst));

        while now_unix_sec() <= untouched_sec {
            std::thread::sleep(Duration::from_millis(50));
        }
        let cutoff_after_untouched = untouched_sec + 1;
        let new_parent = root.join("target");
        let new_child = new_parent.join("debug");
        fs::create_dir_all(&new_child).unwrap();
        let exe_path = new_child.join("argus.exe");
        fs::write(&exe_path, b"MZ...").unwrap();
        fs::write(&touched, b"v2_modified").unwrap();

        let changed = reconcile_changed_dirs_ex(
            &[
                root.to_string_lossy().into_owned(),
                new_parent.to_string_lossy().into_owned(),
                new_child.to_string_lossy().into_owned(),
            ],
            None,
            &eng,
            &ov,
            &wal,
            &filter,
            None,
            None,
            cutoff_after_untouched,
            &|_| {},
        );
        assert!(
            !changed.iter().any(|c| c.full_path.ends_with("untouched_stub.txt")),
            "untouched MFT stub must not flood overlay: {changed:?}"
        );
        assert!(changed.iter().any(|c| c.full_path.ends_with("touched_stub.txt")));
        assert_eq!(
            changed.iter().filter(|c| c.full_path.ends_with("argus.exe")).count(),
            1,
            "nested new dirs in same batch must only emit argus.exe once"
        );

        drop(wal);
        drop(ov);
        drop(eng);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rate_windows_shrink_after_burst_drain() {
        let start = Instant::now();
        let filter = CompiledExclude::from_config(&ExcludeConfig::default());
        let mut core = SyncCoordinatorCore::new(
            SyncThrottlePolicy::default(),
            None,
            filter,
            start,
        );
        for i in 0..4096 {
            core.ingest(
                FsChangeEvent {
                    full_path: format!(r"C:\tmp\f_{i}.txt"),
                    kind: FsChangeKind::Added,
                },
                start,
            );
            core.ingest(
                FsChangeEvent {
                    full_path: format!(r"C:\tmp\m_{i}.txt"),
                    kind: FsChangeKind::Modified,
                },
                start,
            );
        }
        assert!(core.struct_rate_window.capacity() > 1024);
        assert!(core.modify_rate_window.capacity() > 1024);

        core.trim_rate_windows(start + Duration::from_secs(2));
        assert!(core.struct_rate_window.is_empty());
        assert!(core.modify_rate_window.is_empty());

        core.maybe_shrink_rate_windows();
        assert!(core.struct_rate_window.capacity() <= 1024);
        assert!(core.modify_rate_window.capacity() <= 1024);
    }

    #[test]
    fn added_directory_walks_and_dedups_moved_children() {
        let dir = std::env::temp_dir().join(format!(
            "lighthing_added_dir_walk_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let moved_dir = dir.join("UsbTreeView_x64");
        fs::create_dir_all(&moved_dir).unwrap();
        let moved_exe = moved_dir.join("UsbTreeView.exe");
        fs::write(&moved_exe, b"MZ-test").unwrap();

        let filter = CompiledExclude::from_config(&ExcludeConfig::default());
        let start = Instant::now();
        let mut core = SyncCoordinatorCore::new(
            SyncThrottlePolicy::default(),
            None,
            filter.clone(),
            start,
        );
        core.ingest(
            FsChangeEvent {
                full_path: moved_dir.to_string_lossy().into_owned(),
                kind: FsChangeKind::Added,
            },
            start,
        );
        core.ingest(
            FsChangeEvent {
                full_path: moved_exe.to_string_lossy().into_owned(),
                kind: FsChangeKind::Added,
            },
            start,
        );
        let (_, ops) = core.evaluate_phase_and_flush(start + Duration::from_secs(1), 0, false, false);
        assert!(
            ops.iter()
                .any(|op| op.full_path.ends_with("UsbTreeView_x64") && op.walk_children),
            "Added directory must set walk_children=true"
        );

        let idx_path = dir.join("index.lthg");
        IndexBuilder::build_with_filter(Vec::new(), &idx_path, Some(&filter)).unwrap();
        let eng = Arc::new(RwLock::new(
            HybridEngine::open(&idx_path, StorageMode::SsdMmap).unwrap(),
        ));
        let sig = eng.read().unwrap().snapshot_signature();
        let mut init_ov = DeltaOverlay::new(eng.read().unwrap().total_entries());
        init_ov.set_base_signature(sig);
        let wal_inst = IndexWal::open_and_replay(
            &IndexWal::default_wal_path_for(&idx_path),
            &eng.read().unwrap(),
            &mut init_ov,
            &filter,
        )
        .unwrap()
        .0;
        let ov = Arc::new(SharedOverlay::new(init_ov));
        let wal = Arc::new(Mutex::new(wal_inst));

        let (changed, _, _) = apply_flushed_ops(&ops, &eng, &ov, &wal, &filter, false);
        assert_eq!(
            changed
                .iter()
                .filter(|c| c.full_path.ends_with("UsbTreeView.exe"))
                .count(),
            1,
            "moved child exe must be indexed exactly once: {changed:?}"
        );
        let snap = ov.snapshot();
        let hits = eng.read().unwrap().search(
            &lighthing_core::SearchOptions {
                query: "UsbTreeView.exe".into(),
                ..Default::default()
            },
            Some(&snap),
        );
        assert_eq!(hits.hits.len(), 1);

        drop(wal);
        drop(ov);
        drop(eng);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn overflow_event_queues_settled_root_and_blocks_cursor_checkpoint() {
        let start = Instant::now();
        let filter = CompiledExclude::from_config(&ExcludeConfig::default());
        let mut core = SyncCoordinatorCore::new(
            SyncThrottlePolicy::default(),
            None,
            filter,
            start,
        );
        core.ingest(
            FsChangeEvent {
                full_path: r"D:\".to_string(),
                kind: FsChangeKind::Overflow,
            },
            start,
        );
        assert_eq!(core.overflow_count, 1);
        assert!(core.overflow_blocked_drives.contains(&'D'));
        assert!(core
            .take_settled_overflow_roots(start + Duration::from_millis(500))
            .is_empty());
        let settled = core.take_settled_overflow_roots(start + Duration::from_secs(OVERFLOW_SETTLE_SECS));
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0].0, PathBuf::from(r"D:\"));
        assert!(!settled[0].1);
        assert_eq!(settled[0].2, Some('D'));
        let gen1 = settled[0].3;

        // A second overflow before completion bumps the generation and prevents unblocking.
        core.ingest(
            FsChangeEvent {
                full_path: r"D:\".to_string(),
                kind: FsChangeKind::Overflow,
            },
            start + Duration::from_secs(3),
        );
        assert!(!core.clear_drive_block_if_current('D', gen1));
        assert!(core.overflow_blocked_drives.contains(&'D'));

        let settled2 = core.take_settled_overflow_roots(start + Duration::from_secs(3 + OVERFLOW_SETTLE_SECS));
        assert_eq!(settled2.len(), 1);
        assert!(core.clear_drive_block_if_current('D', settled2[0].3));
        assert!(!core.overflow_blocked_drives.contains(&'D'));
    }
}
