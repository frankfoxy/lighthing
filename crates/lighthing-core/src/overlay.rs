#[derive(Clone, Debug)]
pub struct DeltaEntry {
    pub name: String,
    pub parent_dir: u32,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub mtime_sec: u32,
    pub ext_id: u16,
}

/// Live in-memory overlay tracking incremental filesystem mutations
/// (creations, renames, deletions) before periodic background compaction.
pub struct DeltaOverlay {
    pub tombstones: Vec<u64>,
    pub added: Vec<DeltaEntry>,
}

impl DeltaOverlay {
    pub fn new(base_entries: usize) -> Self {
        Self {
            tombstones: vec![0u64; base_entries.div_ceil(64)],
            added: Vec::new(),
        }
    }

    #[inline]
    pub fn is_deleted(&self, base_id: usize) -> bool {
        let w = base_id >> 6;
        w < self.tombstones.len() && ((self.tombstones[w] >> (base_id & 63)) & 1) != 0
    }

    pub fn apply_delete(&mut self, base_id: usize) {
        let w = base_id >> 6;
        if w < self.tombstones.len() {
            self.tombstones[w] |= 1u64 << (base_id & 63);
        }
    }

    pub fn apply_create(&mut self, entry: DeltaEntry) {
        self.added.push(entry);
    }

    pub fn apply_rename(&mut self, old_base_id: usize, new_entry: DeltaEntry) {
        self.apply_delete(old_base_id);
        self.added.push(new_entry);
    }

    pub fn deleted_count(&self) -> usize {
        self.tombstones.iter().map(|w| w.count_ones() as usize).sum()
    }

    pub fn memory_bytes(&self) -> usize {
        self.tombstones.len() * 8
            + self.added.len() * std::mem::size_of::<DeltaEntry>()
            + self.added.iter().map(|e| e.name.capacity()).sum::<usize>()
    }
}
