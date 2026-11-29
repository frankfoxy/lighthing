use std::ops::Deref;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

use hashbrown::HashMap;

use crate::engine::HybridEngine;

#[derive(Clone, Debug)]
pub struct DeltaEntry {
    pub name: String,
    pub parent_path: String,
    pub full_path: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub mtime_sec: u32,
    pub ext_id: u16,
    pub deleted: bool,
}

pub fn normalize_win_path(raw: &str) -> String {
    // Preserve literal leading/trailing spaces in NTFS names (e.g. POSIX/WSL " " or "foo ").
    let stripped = raw.trim_matches(['\r', '\n', '\0']);
    let no_verb = stripped.strip_prefix(r"\\?\").unwrap_or(stripped);
    let slashed = no_verb.replace('/', "\\");
    let clean = if slashed.len() > 2 && slashed.ends_with('\\') {
        slashed.trim_end_matches('\\')
    } else {
        slashed.as_str()
    };
    clean.to_string()
}

pub fn split_parent_and_name(clean_path: &str) -> (String, String) {
    match clean_path.rfind('\\') {
        Some(pos) => (
            clean_path[..pos].to_string(),
            clean_path[pos + 1..].to_string(),
        ),
        None => (String::new(), clean_path.to_string()),
    }
}

/// Immutable RCU snapshot of incremental filesystem mutations.
/// Readers (`SearchWorker`, UI `VirtualSnapshot`, `IpcServer`) hold an `Arc<DeltaSnapshot>`
/// with zero locks while background writers mutate privately and publish a fresh snapshot.
#[derive(Clone, Debug)]
pub struct DeltaSnapshot {
    pub tombstones: Arc<Vec<u64>>,
    pub added: Arc<Vec<DeltaEntry>>,
    live_added_count: usize,
    deleted_count: usize,
    mutation_seq: u64,
}

impl DeltaSnapshot {
    pub fn new(base_entries: usize) -> Self {
        Self {
            tombstones: Arc::new(vec![0u64; base_entries.div_ceil(64)]),
            added: Arc::new(Vec::new()),
            live_added_count: 0,
            deleted_count: 0,
            mutation_seq: 0,
        }
    }

    #[inline]
    pub fn is_deleted(&self, base_id: usize) -> bool {
        let w = base_id >> 6;
        w < self.tombstones.len() && ((self.tombstones[w] >> (base_id & 63)) & 1) != 0
    }

    #[inline]
    pub fn is_entry_id_deleted(&self, eid: u32) -> bool {
        if (eid & crate::engine::DELTA_BIT) != 0 {
            let idx = (eid & !crate::engine::DELTA_BIT) as usize;
            self.added.get(idx).is_none_or(|e| e.deleted)
        } else {
            self.is_deleted(eid as usize)
        }
    }

    #[inline]
    pub fn has_live_added(&self) -> bool {
        self.live_added_count > 0
    }

    #[inline]
    pub fn live_added_count(&self) -> usize {
        self.live_added_count
    }

    #[inline]
    pub fn deleted_count(&self) -> usize {
        self.deleted_count
    }

    #[inline]
    pub fn mutation_seq(&self) -> u64 {
        self.mutation_seq
    }

    #[inline]
    pub fn has_changes(&self) -> bool {
        self.live_added_count > 0 || self.deleted_count > 0
    }

    pub fn memory_bytes(&self) -> usize {
        self.tombstones.len() * 8
            + self.added.len() * std::mem::size_of::<DeltaEntry>()
            + self
                .added
                .iter()
                .map(|e| e.name.capacity() + e.parent_path.capacity() + e.full_path.capacity())
                .sum::<usize>()
    }
}

/// Mutable writer state backing `SharedOverlay` (Copy-on-Write over `DeltaSnapshot`).
pub struct DeltaOverlay {
    snap: DeltaSnapshot,
    added_by_path: HashMap<String, usize>,
    added_ancestor_counts: HashMap<String, usize>,
}

impl Deref for DeltaOverlay {
    type Target = DeltaSnapshot;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.snap
    }
}

impl DeltaOverlay {
    pub fn new(base_entries: usize) -> Self {
        Self {
            snap: DeltaSnapshot::new(base_entries),
            added_by_path: HashMap::new(),
            added_ancestor_counts: HashMap::new(),
        }
    }

    pub fn snapshot(&self) -> DeltaSnapshot {
        self.snap.clone()
    }

    pub fn reset_for_base(&mut self, base_entries: usize) {
        self.snap.tombstones = Arc::new(vec![0u64; base_entries.div_ceil(64)]);
        self.snap.added = Arc::new(Vec::new());
        self.added_by_path.clear();
        self.added_ancestor_counts.clear();
        self.snap.live_added_count = 0;
        self.snap.deleted_count = 0;
        self.snap.mutation_seq = self.snap.mutation_seq.wrapping_add(1);
    }

    fn inc_ancestors(&mut self, key: &str) {
        let bytes = key.as_bytes();
        for (pos, &b) in bytes.iter().enumerate() {
            if b == b'\\' && pos > 0 {
                let anc = &key[..pos];
                if let Some(cnt) = self.added_ancestor_counts.get_mut(anc) {
                    *cnt += 1;
                } else {
                    self.added_ancestor_counts.insert(anc.to_string(), 1);
                }
            }
        }
    }

    fn dec_ancestors(&mut self, key: &str) {
        let bytes = key.as_bytes();
        for (pos, &b) in bytes.iter().enumerate() {
            if b == b'\\' && pos > 0 {
                let anc = &key[..pos];
                if let Some(cnt) = self.added_ancestor_counts.get_mut(anc) {
                    if *cnt <= 1 {
                        self.added_ancestor_counts.remove(anc);
                    } else {
                        *cnt -= 1;
                    }
                }
            }
        }
    }

    pub fn apply_delete(&mut self, base_id: usize) -> bool {
        let w = base_id >> 6;
        let tb = Arc::make_mut(&mut self.snap.tombstones);
        if w < tb.len() {
            let bit = 1u64 << (base_id & 63);
            if (tb[w] & bit) == 0 {
                tb[w] |= bit;
                self.snap.deleted_count += 1;
                self.snap.mutation_seq = self.snap.mutation_seq.wrapping_add(1);
                return true;
            }
        }
        false
    }

    pub fn apply_upsert(
        &mut self,
        engine: &HybridEngine,
        full_path: &str,
        is_dir: bool,
        size: Option<u64>,
        mtime_sec: u32,
    ) -> bool {
        let clean = normalize_win_path(full_path);
        if clean.is_empty() {
            return false;
        }
        let (_, name) = split_parent_and_name(&clean);
        let ext_id = if is_dir { 0 } else { engine.find_ext_id(&name) };
        let base_ids = engine.find_all_entry_ids_by_path(&clean);
        self.apply_upsert_prepared(&clean, is_dir, size, mtime_sec, ext_id, &base_ids)
    }

    pub fn apply_upsert_prepared(
        &mut self,
        full_path: &str,
        is_dir: bool,
        size: Option<u64>,
        mtime_sec: u32,
        ext_id: u16,
        base_ids: &[u32],
    ) -> bool {
        let clean = normalize_win_path(full_path);
        if clean.is_empty() {
            return false;
        }
        let key = clean.to_lowercase();
        let (parent_path, name) = split_parent_and_name(&clean);
        let norm_size = if is_dir { None } else { size };

        if let Some(&idx) = self.added_by_path.get(&key) {
            if let Some(prev) = self.snap.added.get(idx) {
                if !prev.deleted
                    && prev.is_dir == is_dir
                    && prev.size == norm_size
                    && prev.mtime_sec == mtime_sec
                    && prev.full_path == clean
                {
                    return false;
                }
            }
            let added = Arc::make_mut(&mut self.snap.added);
            let resurrected = if let Some(ent) = added.get_mut(idx) {
                let was_deleted = ent.deleted;
                ent.name = name;
                ent.parent_path = parent_path;
                ent.full_path = clean;
                ent.is_dir = is_dir;
                ent.size = norm_size;
                ent.mtime_sec = mtime_sec;
                ent.ext_id = ext_id;
                ent.deleted = false;
                if was_deleted {
                    self.snap.live_added_count += 1;
                }
                self.snap.mutation_seq = self.snap.mutation_seq.wrapping_add(1);
                was_deleted
            } else {
                false
            };
            if resurrected {
                self.inc_ancestors(&key);
            }
            return true;
        }

        for &base_id in base_ids {
            self.apply_delete(base_id as usize);
        }

        let added = Arc::make_mut(&mut self.snap.added);
        let idx = added.len();
        added.push(DeltaEntry {
            name,
            parent_path,
            full_path: clean,
            is_dir,
            size: norm_size,
            mtime_sec,
            ext_id,
            deleted: false,
        });
        self.added_by_path.insert(key.clone(), idx);
        self.inc_ancestors(&key);
        self.snap.live_added_count += 1;
        self.snap.mutation_seq = self.snap.mutation_seq.wrapping_add(1);
        true
    }

    pub fn apply_remove(&mut self, engine: &HybridEngine, full_path: &str) -> bool {
        let clean = normalize_win_path(full_path);
        if clean.is_empty() {
            return false;
        }
        let (base_ids, _) = engine.resolve_remove_base_ids(&clean, false);
        self.apply_remove_prepared(&clean, &base_ids)
    }

    pub fn apply_remove_prepared(&mut self, full_path: &str, base_ids: &[u32]) -> bool {
        let clean = normalize_win_path(full_path);
        if clean.is_empty() {
            return false;
        }
        let key = clean.to_lowercase();
        let mut changed = false;
        let mut removed_live = false;

        if let Some(idx) = self.added_by_path.remove(&key) {
            let added = Arc::make_mut(&mut self.snap.added);
            if let Some(ent) = added.get_mut(idx) {
                if !ent.deleted {
                    ent.deleted = true;
                    self.snap.live_added_count = self.snap.live_added_count.saturating_sub(1);
                    changed = true;
                    removed_live = true;
                }
            }
        }
        if removed_live {
            self.dec_ancestors(&key);
        }

        // Cascade deletion to any live added descendants under "<dir>\\" only if any exist.
        if self.added_ancestor_counts.contains_key(&key) {
            let child_prefix = format!("{key}\\");
            let child_keys: Vec<String> = self
                .added_by_path
                .keys()
                .filter(|k| k.starts_with(&child_prefix))
                .cloned()
                .collect();
            if !child_keys.is_empty() {
                let mut removed_children = Vec::with_capacity(child_keys.len());
                {
                    let added = Arc::make_mut(&mut self.snap.added);
                    for ck in child_keys {
                        if let Some(cidx) = self.added_by_path.remove(&ck) {
                            if let Some(cent) = added.get_mut(cidx) {
                                if !cent.deleted {
                                    cent.deleted = true;
                                    self.snap.live_added_count =
                                        self.snap.live_added_count.saturating_sub(1);
                                    changed = true;
                                    removed_children.push(ck);
                                }
                            }
                        }
                    }
                }
                for ck in removed_children {
                    self.dec_ancestors(&ck);
                }
            }
        }

        for &base_id in base_ids {
            if self.apply_delete(base_id as usize) {
                changed = true;
            }
        }

        if changed {
            self.snap.mutation_seq = self.snap.mutation_seq.wrapping_add(1);
        }
        changed
    }

    pub fn contains_live_path(&self, engine: &HybridEngine, full_path: &Path) -> bool {
        let s = full_path.to_string_lossy();
        let clean = normalize_win_path(&s);
        let key = clean.to_lowercase();
        if let Some(&idx) = self.added_by_path.get(&key) {
            return self.snap.added.get(idx).is_some_and(|e| !e.deleted);
        }
        if let Some(base_id) = engine.find_entry_id_by_path(&clean) {
            return !self.snap.is_deleted(base_id as usize);
        }
        false
    }
}

/// RCU publisher for `DeltaOverlay`:
/// - Readers (`snapshot()`) clone an `Arc<DeltaSnapshot>` in ~20ns and hold ZERO locks during search/paint.
/// - Writers (`mutate()`) update under a private writer mutex and atomically swap the published `Arc`.
pub struct SharedOverlay {
    writer: Mutex<DeltaOverlay>,
    published: RwLock<Arc<DeltaSnapshot>>,
}

impl SharedOverlay {
    pub fn new(overlay: DeltaOverlay) -> Self {
        let snap = Arc::new(overlay.snapshot());
        Self {
            writer: Mutex::new(overlay),
            published: RwLock::new(snap),
        }
    }

    #[inline]
    pub fn snapshot(&self) -> Arc<DeltaSnapshot> {
        Arc::clone(&self.published.read().unwrap())
    }

    pub fn mutate<R>(&self, f: impl FnOnce(&mut DeltaOverlay) -> R) -> R {
        let mut g = self.writer.lock().unwrap();
        let res = f(&mut g);
        let new_snap = Arc::new(g.snapshot());
        *self.published.write().unwrap() = new_snap;
        res
    }

    pub fn reset_for_base(&self, base_entries: usize) {
        self.mutate(|ov| ov.reset_for_base(base_entries));
    }
}
