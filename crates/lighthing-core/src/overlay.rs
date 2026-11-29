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

const TOMB_CHUNK_WORDS: usize = 1024; // 65,536 base entries = 8 KiB per active chunk
const TOMB_CHUNK_SHIFT: usize = 16;
const TOMB_CHUNK_MASK: usize = (1 << TOMB_CHUNK_SHIFT) - 1;

const ADDED_CHUNK_LEN: usize = 256;
const ADDED_CHUNK_SHIFT: usize = 8;
const ADDED_CHUNK_MASK: usize = ADDED_CHUNK_LEN - 1;

/// Immutable chunked RCU snapshot of incremental filesystem mutations.
/// Readers (`SearchWorker`, UI `VirtualSnapshot`, `IpcServer`) hold an `Arc<DeltaSnapshot>`
/// with zero locks while background writers mutate only the touched chunk (8 KiB tombstones or
/// 256-slot `Arc<DeltaEntry>` pointers) and publish a fresh snapshot without cloning untouched strings.
#[derive(Clone, Debug)]
pub struct DeltaSnapshot {
    tombstone_chunks: Arc<Vec<Option<Arc<Vec<u64>>>>>,
    base_entries: usize,
    added_chunks: Arc<Vec<Arc<Vec<Arc<DeltaEntry>>>>>,
    added_len: usize,
    live_added_count: usize,
    deleted_count: usize,
    mutation_seq: u64,
}

impl DeltaSnapshot {
    pub fn new(base_entries: usize) -> Self {
        let num_tomb_chunks = base_entries.div_ceil(1 << TOMB_CHUNK_SHIFT);
        Self {
            tombstone_chunks: Arc::new(vec![None; num_tomb_chunks]),
            base_entries,
            added_chunks: Arc::new(Vec::new()),
            added_len: 0,
            live_added_count: 0,
            deleted_count: 0,
            mutation_seq: 0,
        }
    }

    #[inline]
    pub fn is_deleted(&self, base_id: usize) -> bool {
        if base_id >= self.base_entries {
            return false;
        }
        let cidx = base_id >> TOMB_CHUNK_SHIFT;
        let Some(Some(chunk)) = self.tombstone_chunks.get(cidx) else {
            return false;
        };
        let local = base_id & TOMB_CHUNK_MASK;
        let w = local >> 6;
        w < chunk.len() && ((chunk[w] >> (local & 63)) & 1) != 0
    }

    #[inline]
    pub fn is_entry_id_deleted(&self, eid: u32) -> bool {
        if (eid & crate::engine::DELTA_BIT) != 0 {
            let idx = (eid & !crate::engine::DELTA_BIT) as usize;
            self.added_get(idx).is_none_or(|e| e.deleted)
        } else {
            self.is_deleted(eid as usize)
        }
    }

    #[inline]
    pub fn added_len(&self) -> usize {
        self.added_len
    }

    #[inline]
    pub fn added_get(&self, idx: usize) -> Option<&DeltaEntry> {
        let cidx = idx >> ADDED_CHUNK_SHIFT;
        let slot = idx & ADDED_CHUNK_MASK;
        self.added_chunks
            .get(cidx)?
            .get(slot)
            .map(Arc::as_ref)
    }

    pub fn iter_added(&self) -> impl Iterator<Item = &DeltaEntry> {
        self.added_chunks
            .iter()
            .flat_map(|chunk| chunk.iter().map(Arc::as_ref))
    }

    pub fn iter_added_enumerated(&self) -> impl Iterator<Item = (usize, &DeltaEntry)> {
        self.iter_added().enumerate()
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
        let tomb_outer = self.tombstone_chunks.len() * std::mem::size_of::<Option<Arc<Vec<u64>>>>();
        let tomb_chunks: usize = self
            .tombstone_chunks
            .iter()
            .filter_map(|c| c.as_ref().map(|v| v.len() * 8))
            .sum();
        let added_outer =
            self.added_chunks.len() * std::mem::size_of::<Arc<Vec<Arc<DeltaEntry>>>>();
        let added_inner: usize = self
            .added_chunks
            .iter()
            .map(|c| c.len() * std::mem::size_of::<Arc<DeltaEntry>>())
            .sum();
        let added_entries: usize = self
            .iter_added()
            .map(|e| {
                std::mem::size_of::<DeltaEntry>()
                    + e.name.capacity()
                    + e.parent_path.capacity()
                    + e.full_path.capacity()
            })
            .sum();
        tomb_outer + tomb_chunks + added_outer + added_inner + added_entries
    }
}

/// Mutable writer state backing `SharedOverlay` (Chunked Copy-on-Write over `DeltaSnapshot`).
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
        let num_tomb_chunks = base_entries.div_ceil(1 << TOMB_CHUNK_SHIFT);
        self.snap.tombstone_chunks = Arc::new(vec![None; num_tomb_chunks]);
        self.snap.base_entries = base_entries;
        self.snap.added_chunks = Arc::new(Vec::new());
        self.snap.added_len = 0;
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

    fn push_added_entry(&mut self, entry: DeltaEntry) -> usize {
        let idx = self.snap.added_len;
        let chunks = Arc::make_mut(&mut self.snap.added_chunks);
        if chunks.last().is_none_or(|c| c.len() >= ADDED_CHUNK_LEN) {
            chunks.push(Arc::new(Vec::with_capacity(ADDED_CHUNK_LEN)));
        }
        let last_chunk = Arc::make_mut(chunks.last_mut().unwrap());
        last_chunk.push(Arc::new(entry));
        self.snap.added_len += 1;
        idx
    }

    fn set_added_entry(&mut self, idx: usize, entry: DeltaEntry) {
        let cidx = idx >> ADDED_CHUNK_SHIFT;
        let slot = idx & ADDED_CHUNK_MASK;
        let chunks = Arc::make_mut(&mut self.snap.added_chunks);
        let chunk = Arc::make_mut(&mut chunks[cidx]);
        chunk[slot] = Arc::new(entry);
    }

    fn mark_added_deleted(&mut self, idx: usize) -> bool {
        let Some(prev) = self.snap.added_get(idx) else {
            return false;
        };
        if prev.deleted {
            return false;
        }
        let mut updated = prev.clone();
        updated.deleted = true;
        self.set_added_entry(idx, updated);
        self.snap.live_added_count = self.snap.live_added_count.saturating_sub(1);
        true
    }

    pub fn apply_delete(&mut self, base_id: usize) -> bool {
        if base_id >= self.snap.base_entries || self.snap.is_deleted(base_id) {
            return false;
        }
        let cidx = base_id >> TOMB_CHUNK_SHIFT;
        let local = base_id & TOMB_CHUNK_MASK;
        let w = local >> 6;
        let bit = 1u64 << (local & 63);
        let chunks = Arc::make_mut(&mut self.snap.tombstone_chunks);
        let slot = chunks[cidx].get_or_insert_with(|| Arc::new(vec![0u64; TOMB_CHUNK_WORDS]));
        let words = Arc::make_mut(slot);
        if (words[w] & bit) == 0 {
            words[w] |= bit;
            self.snap.deleted_count += 1;
            self.snap.mutation_seq = self.snap.mutation_seq.wrapping_add(1);
            return true;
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
            if let Some(prev) = self.snap.added_get(idx) {
                if !prev.deleted
                    && prev.is_dir == is_dir
                    && prev.size == norm_size
                    && prev.mtime_sec == mtime_sec
                    && prev.full_path == clean
                {
                    return false;
                }
                let was_deleted = prev.deleted;
                self.set_added_entry(
                    idx,
                    DeltaEntry {
                        name,
                        parent_path,
                        full_path: clean,
                        is_dir,
                        size: norm_size,
                        mtime_sec,
                        ext_id,
                        deleted: false,
                    },
                );
                if was_deleted {
                    self.snap.live_added_count += 1;
                    self.inc_ancestors(&key);
                }
                self.snap.mutation_seq = self.snap.mutation_seq.wrapping_add(1);
                return true;
            }
            return false;
        }

        for &base_id in base_ids {
            self.apply_delete(base_id as usize);
        }

        let idx = self.push_added_entry(DeltaEntry {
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
            if self.mark_added_deleted(idx) {
                changed = true;
                removed_live = true;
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
                for ck in child_keys {
                    if let Some(cidx) = self.added_by_path.remove(&ck) {
                        if self.mark_added_deleted(cidx) {
                            changed = true;
                            self.dec_ancestors(&ck);
                        }
                    }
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
            return self.snap.added_get(idx).is_some_and(|e| !e.deleted);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_cow_preserves_untouched_chunks_and_semantics() {
        let mut ov = DeltaOverlay::new(200_000);
        for i in 0..600usize {
            let path = format!("C:\\test\\dir{}\\file_{i:04}.txt", i / 100);
            assert!(ov.apply_upsert_prepared(&path, false, Some(i as u64 + 10), 1000, 1, &[]));
        }
        assert_eq!(ov.added_len(), 600);
        assert_eq!(ov.live_added_count(), 600);

        let snap1 = ov.snapshot();
        // Mutate chunk 0 (index 5) and delete base entry in chunk 2 (index 140_000)
        assert!(ov.apply_upsert_prepared(
            "C:\\test\\dir0\\file_0005.txt",
            false,
            Some(999),
            2000,
            1,
            &[],
        ));
        assert!(ov.apply_delete(140_000));
        assert!(!ov.apply_delete(140_000)); // idempotent
        assert!(ov.is_deleted(140_000));
        assert!(!snap1.is_deleted(140_000));

        // Chunk 1 & Chunk 2 of `added` were untouched -> Arc pointers remain shared!
        assert!(Arc::ptr_eq(&snap1.added_chunks[1], &ov.snap.added_chunks[1]));
        assert!(Arc::ptr_eq(&snap1.added_chunks[2], &ov.snap.added_chunks[2]));
        // Only chunk 0 was cloned
        assert!(!Arc::ptr_eq(&snap1.added_chunks[0], &ov.snap.added_chunks[0]));
        assert_eq!(ov.added_get(5).unwrap().size, Some(999));
        assert_eq!(snap1.added_get(5).unwrap().size, Some(15));

        // Remove live directory cascades to children in chunk 1
        assert!(ov.apply_remove_prepared("C:\\test\\dir1", &[]));
        assert_eq!(ov.live_added_count(), 500);
        assert!(ov.added_get(100).unwrap().deleted);
        assert!(!ov.added_get(200).unwrap().deleted);

        // Resurrect removed item (allocates a new live delta slot after remove cleared added_by_path)
        assert!(ov.apply_upsert_prepared("C:\\test\\dir1\\file_0100.txt", false, Some(77), 3000, 1, &[]));
        assert_eq!(ov.live_added_count(), 501);
        assert!(ov.added_get(100).unwrap().deleted);
        assert!(!ov.added_get(ov.added_len() - 1).unwrap().deleted);

        ov.reset_for_base(100);
        assert_eq!(ov.added_len(), 0);
        assert_eq!(ov.live_added_count(), 0);
        assert_eq!(ov.deleted_count(), 0);
    }
}
