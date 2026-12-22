use std::collections::BinaryHeap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrd};
use std::sync::{OnceLock, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use hashbrown::HashMap;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::builder::{encode_inverted_from_pairs, BuildSummary, RawInputEntry};
use crate::format::{
    cmp_ascii_ci, cmp_ascii_ci_only, crc32c, decode_delta_u16, intersect_sorted_u16, pack_trigram,
    read_u16_slice_copy, read_u32_slice_copy, read_u64_slice_copy, AlignedBuf, AlignedWriter,
    DirTable, DirectHandle, ExtTable, FileHeader, MmapFile, BLOCK_SIZE, FLAG_IS_DIR,
    FLAG_NON_ASCII, FLAG_SIZE_OVERFLOW, FLAG_SIZE_UNKNOWN, FORMAT_VERSION, LTHG_MAGIC,
    PARENT_MASK, union_sorted_u16,
};
use crate::overlay::{normalize_win_path, path_hash128_step, DeltaSnapshot, PATH_HASH128_INIT};
use crate::pinyin::{letter_mask_of_name, PinyinIndex};
use crate::query::{
    as_single_ext_query, as_single_text_query, build_trigram_plan, compile_expr_with_opts,
    eval_entry_with_dir, expr_needs_dir_table, expr_needs_name_bytes, expr_required_mtime_bounds,
    expr_required_pinyin_mask, expr_uses_pinyin, parse_query_with_opts, scan_block_substr,
    CompiledExpr, CompiledPathMatcher, CompiledPred, FutureMtimeMode, SearchOptions, SortKey,
    TrigramPlan,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StorageMode {
    SsdMmap,
    InMemory,
    SsdDirectCold,
}

impl StorageMode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::SsdMmap => "Hybrid",
            Self::InMemory => "In-RAM",
            Self::SsdDirectCold => "Direct-Disk",
        }
    }
}

#[derive(Clone, Debug)]
pub struct DirectChildInfo {
    pub base_gid: u32,
    pub name: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub mtime_sec: u32,
}

pub struct DriveDirBaseSummary {
    /// Maps 128-bit case-insensitive dir path hash -> (dir_id, direct_child_count, max_child_mtime_sec).
    pub dirs: HashMap<(u64, u64), (u32, u32, u32)>,
    pub base_sig: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchHit {
    pub name: String,
    pub path: String,
    pub size: Option<u64>,
    pub mtime_sec: u32,
    pub is_dir: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchStats {
    pub total_hits: usize,
    pub total_size_bytes: u64,
    pub hits: Vec<SearchHit>,
    pub elapsed_ms: f64,
    pub blocks_scanned: usize,
    pub blocks_total: usize,
    pub ssd_bytes_read: u64,
}

#[derive(Clone, Debug)]
pub enum VirtualBacking {
    AllById { total: usize, ascending: bool },
    HitIds(Vec<u32>),
}

#[derive(Clone, Debug)]
pub struct VirtualSearchResult {
    pub backing: VirtualBacking,
    pub total_hits: usize,
    pub elapsed_ms: f64,
    pub blocks_scanned: usize,
    pub blocks_total: usize,
    pub ssd_bytes_read: u64,
}

impl VirtualSearchResult {
    pub fn visible_count(&self) -> usize {
        match &self.backing {
            VirtualBacking::AllById { total, .. } => *total,
            VirtualBacking::HitIds(ids) => ids.len(),
        }
    }

    pub fn entry_id_at(&self, row: usize) -> Option<u32> {
        match &self.backing {
            VirtualBacking::AllById { total, ascending } => {
                if row >= *total {
                    None
                } else if *ascending {
                    Some(row as u32)
                } else {
                    Some((*total - 1 - row) as u32)
                }
            }
            VirtualBacking::HitIds(ids) => ids.get(row).copied(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct HitKey {
    id: u32,
    size: u64,
    mtime: u32,
    is_dir: bool,
}

pub const DELTA_BIT: u32 = 1 << 31;
const FUTURE_MTIME_SKEW_SECS: u32 = 300;

#[inline]
fn effective_max_valid_mtime(opts: &SearchOptions) -> u32 {
    let base = opts.now_unix_sec.unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(u32::MAX, |d| d.as_secs().min(u32::MAX as u64) as u32)
    });
    base.saturating_add(FUTURE_MTIME_SKEW_SECS)
}

#[inline(always)]
fn is_excluded_future_mtime(mt: u32, opts: &SearchOptions, max_valid: u32) -> bool {
    opts.sort == SortKey::Modified
        && opts.future_mtime_mode == FutureMtimeMode::Exclude
        && mt > max_valid
}

#[inline(always)]
fn modified_rank_val(mt: u32, mode: FutureMtimeMode, max_valid: u32, ascending: bool) -> u64 {
    let base = if ascending {
        mt as u64
    } else {
        (u32::MAX - mt) as u64
    };
    if mode == FutureMtimeMode::PushToEnd && mt > max_valid {
        (1u64 << 32) | base
    } else {
        base
    }
}

#[inline(always)]
fn is_cancelled(cancel: Option<(&AtomicU64, u64)>) -> bool {
    cancel.is_some_and(|(atom, expected)| atom.load(AtomicOrd::Relaxed) != expected)
}

pub struct PreparedInRam {
    token: (u64, u32, u32),
    data: InRamData,
}

struct InRamData {
    dirs: DirTable,
    parent_and_flags: Vec<u32>,
    ext_id: Vec<u16>,
    size_compact: Vec<u32>,
    size_overflow: Vec<u64>,
    mtime_sec: Vec<u32>,
    names_zstd_blob: Vec<u8>,
    trigram_postings: Vec<u8>,
    ext_post_blob: Vec<u8>,
}

impl InRamData {
    fn load(mmap: &MmapFile, h: &FileHeader) -> Self {
        let n = h.num_entries();
        let m = h.num_dirs();
        let dirs = DirTable {
            dir_parent: read_u32_slice_copy(mmap.slice_bytes(h.dir_parent_off(), m * 4)),
            dir_name_offsets: read_u32_slice_copy(
                mmap.slice_bytes(h.dir_name_offsets_off(), (m + 1) * 4),
            ),
            dir_name_bytes: mmap
                .slice_bytes(h.dir_name_bytes_off(), h.dir_name_bytes_len())
                .to_vec(),
            dir_sizes: read_u64_slice_copy(mmap.slice_bytes(h.dir_sizes_off(), m * 8)),
        };
        Self {
            dirs,
            parent_and_flags: read_u32_slice_copy(
                mmap.slice_bytes(h.parent_and_flags_off(), n * 4),
            ),
            ext_id: read_u16_slice_copy(mmap.slice_bytes(h.ext_id_off(), n * 2)),
            size_compact: read_u32_slice_copy(mmap.slice_bytes(h.size_compact_off(), n * 4)),
            size_overflow: read_u64_slice_copy(
                mmap.slice_bytes(h.size_overflow_off(), h.num_overflow_sizes() * 8),
            ),
            mtime_sec: read_u32_slice_copy(mmap.slice_bytes(h.mtime_sec_off(), n * 4)),
            names_zstd_blob: mmap
                .slice_bytes(h.names_blob_off(), h.names_blob_len() as usize)
                .to_vec(),
            trigram_postings: mmap
                .slice_bytes(h.trigram_postings_off(), h.trigram_postings_len() as usize)
                .to_vec(),
            ext_post_blob: mmap
                .slice_bytes(h.ext_post_blob_off(), h.ext_post_blob_len() as usize)
                .to_vec(),
        }
    }

    fn heap_bytes(&self) -> usize {
        self.dirs.memory_bytes()
            + self.parent_and_flags.len() * 4
            + self.ext_id.len() * 2
            + self.size_compact.len() * 4
            + self.size_overflow.len() * 8
            + self.mtime_sec.len() * 4
            + self.names_zstd_blob.len()
            + self.trigram_postings.len()
            + self.ext_post_blob.len()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryFilter {
    All,
    FilesOnly,
    FoldersOnly,
}

impl EntryFilter {
    #[inline(always)]
    fn matches(self, is_dir: bool) -> bool {
        match self {
            Self::All => true,
            Self::FilesOnly => !is_dir,
            Self::FoldersOnly => is_dir,
        }
    }
}

fn as_entry_filter(c: &CompiledExpr) -> Option<EntryFilter> {
    match c {
        CompiledExpr::All => Some(EntryFilter::All),
        CompiledExpr::Pred(CompiledPred::FileOnly) => Some(EntryFilter::FilesOnly),
        CompiledExpr::Pred(CompiledPred::FolderOnly) => Some(EntryFilter::FoldersOnly),
        _ => None,
    }
}

const DIR_BLOOM_WORDS: usize = 262_144; // 2^24 bits = 2 MiB
const DIR_BLOOM_MASK: u64 = (1 << 24) - 1;
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

#[inline(always)]
fn fnv_byte(h: u64, b: u8) -> u64 {
    (h ^ (b as u64)).wrapping_mul(FNV_PRIME)
}

#[inline]
fn fnv_str_lower(mut h: u64, bytes: &[u8]) -> u64 {
    if bytes.is_ascii() {
        for &b in bytes {
            h = fnv_byte(h, b.to_ascii_lowercase());
        }
        h
    } else {
        let low = String::from_utf8_lossy(bytes).to_lowercase();
        for &b in low.as_bytes() {
            h = fnv_byte(h, b);
        }
        h
    }
}

struct DirPathFilter {
    bits: Vec<u64>,
}

impl DirPathFilter {
    fn build(dirs: (&[u32], &[u32], &[u8])) -> Option<Self> {
        if dirs.0.len() < 4096 {
            return None;
        }
        Some(Self::build_unconditional(dirs))
    }

    fn build_unconditional(dirs: (&[u32], &[u32], &[u8])) -> Self {
        let (dp, dno, dnb) = dirs;
        let m = dp.len();
        let mut hashes = vec![0u64; m];
        let mut done = vec![0u8; m];
        let mut chain = Vec::with_capacity(32);

        for d in 0..m {
            if done[d] != 0 {
                continue;
            }
            chain.clear();
            let mut cur = d as u32;
            let mut base_hash = loop {
                let ci = cur as usize;
                if ci >= m {
                    break None;
                }
                if done[ci] != 0 {
                    break Some(hashes[ci]);
                }
                if chain.contains(&cur) {
                    break None;
                }
                chain.push(cur);
                let p = dp[ci];
                if p == u32::MAX || p == cur {
                    break None;
                }
                cur = p;
            };
            for &node in chain.iter().rev() {
                let ni = node as usize;
                let s = dno[ni] as usize;
                let e = dno[ni + 1] as usize;
                let seed = match base_hash {
                    Some(ph) => fnv_byte(ph, b'\\'),
                    None => FNV_OFFSET,
                };
                let h = fnv_str_lower(seed, &dnb[s..e]);
                hashes[ni] = h;
                done[ni] = 1;
                base_hash = Some(h);
            }
        }

        let mut bits = vec![0u64; DIR_BLOOM_WORDS];
        for &h in &hashes {
            let h2 = h.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_right(29);
            for pos in [
                (h & DIR_BLOOM_MASK) as usize,
                ((h >> 24) & DIR_BLOOM_MASK) as usize,
                (h2 & DIR_BLOOM_MASK) as usize,
                ((h2 >> 24) & DIR_BLOOM_MASK) as usize,
            ] {
                bits[pos >> 6] |= 1u64 << (pos & 63);
            }
        }
        Self { bits }
    }

    #[inline]
    fn may_contain(&self, clean_trimmed: &str) -> bool {
        let h = fnv_str_lower(FNV_OFFSET, clean_trimmed.as_bytes());
        let h2 = h.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_right(29);
        for pos in [
            (h & DIR_BLOOM_MASK) as usize,
            ((h >> 24) & DIR_BLOOM_MASK) as usize,
            (h2 & DIR_BLOOM_MASK) as usize,
            ((h2 >> 24) & DIR_BLOOM_MASK) as usize,
        ] {
            if (self.bits[pos >> 6] & (1u64 << (pos & 63))) == 0 {
                return false;
            }
        }
        true
    }
}

pub struct HybridEngine {
    path: PathBuf,
    mode: StorageMode,
    header: FileHeader,
    mmap: MmapFile,
    exts: ExtTable,
    block_offsets: Vec<u64>,
    raw_block_lens: Vec<u32>,
    trigram_keys: Vec<u32>,
    trigram_spans: Vec<u64>,
    ext_post_spans: Vec<u64>,
    ram: Option<InRamData>,
    dir_rank: OnceLock<Vec<u32>>,
    dir_path_filter: OnceLock<Option<DirPathFilter>>,
    pinyin_index: OnceLock<PinyinIndex>,
}

impl HybridEngine {
    pub fn validate_file(path: &Path) -> io::Result<FileHeader> {
        let mmap = MmapFile::open(path)?;
        let header = FileHeader::from_bytes(mmap.as_bytes())?;
        header.validate(mmap.file_len())?;
        Ok(header)
    }

    pub fn open_with_fallback(path: &Path, mode: StorageMode) -> io::Result<(Self, bool)> {
        match Self::open(path, mode) {
            Ok(eng) => Ok((eng, false)),
            Err(primary_err) => {
                let bak = path.with_extension("lthg.bak");
                if bak.is_file() && Self::open(&bak, mode).is_ok() {
                    let _ = fs::copy(&bak, path);
                    return Self::open(path, mode).map(|e| (e, true));
                }
                Err(primary_err)
            }
        }
    }

    pub fn open(path: &Path, mode: StorageMode) -> io::Result<Self> {
        let mmap = MmapFile::open(path)?;
        let header = FileHeader::from_bytes(mmap.as_bytes())?;
        header.validate(mmap.file_len())?;
        let e = header.num_exts();
        let b = header.num_blocks();
        let nt = header.num_trigrams();

        let exts = ExtTable {
            offsets: read_u32_slice_copy(mmap.slice_bytes(header.ext_offsets_off(), (e + 1) * 4)),
            bytes: mmap
                .slice_bytes(header.ext_bytes_off(), header.ext_bytes_len())
                .to_vec(),
        };
        let block_offsets =
            read_u64_slice_copy(mmap.slice_bytes(header.block_offsets_off(), (b + 1) * 8));
        if block_offsets.windows(2).any(|w| w[0] > w[1])
            || block_offsets
                .last()
                .is_some_and(|&end| end > header.names_blob_len())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid .lthg block_offsets table",
            ));
        }
        let raw_block_lens =
            read_u32_slice_copy(mmap.slice_bytes(header.raw_block_lens_off(), b * 4));
        let trigram_keys =
            read_u32_slice_copy(mmap.slice_bytes(header.trigram_keys_off(), nt * 4));
        let trigram_spans =
            read_u64_slice_copy(mmap.slice_bytes(header.trigram_spans_off(), nt * 8));
        let ext_post_spans = read_u64_slice_copy(
            mmap.slice_bytes(header.ext_post_spans_off(), (e + 1) * 8),
        );

        let ram = if mode == StorageMode::InMemory {
            Some(InRamData::load(&mmap, &header))
        } else {
            None
        };

        Ok(Self {
            path: path.to_path_buf(),
            mode,
            header,
            mmap,
            exts,
            block_offsets,
            raw_block_lens,
            trigram_keys,
            trigram_spans,
            ext_post_spans,
            ram,
            dir_rank: OnceLock::new(),
            dir_path_filter: OnceLock::new(),
            pinyin_index: OnceLock::new(),
        })
    }

    fn ram_token(&self) -> (u64, u32, u32) {
        let names = self.names_blob_slice();
        let n_crc = crc32c(&names[..names.len().min(4096)]);
        let (_, _, dnb) = self.dir_slices();
        let d_crc = crc32c(&dnb[..dnb.len().min(4096)]);
        (self.snapshot_signature(), n_crc, d_crc)
    }

    pub fn prepare_in_ram(&self) -> Option<PreparedInRam> {
        if self.ram.is_some() {
            None
        } else {
            Some(PreparedInRam {
                token: self.ram_token(),
                data: InRamData::load(&self.mmap, &self.header),
            })
        }
    }

    pub fn apply_mode_switch(&mut self, new_mode: StorageMode, prepared: Option<PreparedInRam>) {
        match new_mode {
            StorageMode::InMemory => {
                if self.ram.is_none() {
                    let cur_tok = self.ram_token();
                    let matching = prepared.and_then(|p| {
                        if p.token == cur_tok {
                            Some(p.data)
                        } else {
                            None
                        }
                    });
                    self.ram = Some(
                        matching.unwrap_or_else(|| InRamData::load(&self.mmap, &self.header)),
                    );
                }
            }
            StorageMode::SsdMmap | StorageMode::SsdDirectCold => {
                self.ram = None;
            }
        }
        self.mode = new_mode;
    }

    pub fn switch_mode(&mut self, new_mode: StorageMode) -> io::Result<()> {
        if self.mode == new_mode {
            return Ok(());
        }
        let prep = if new_mode == StorageMode::InMemory {
            self.prepare_in_ram()
        } else {
            None
        };
        self.apply_mode_switch(new_mode, prep);
        Ok(())
    }

    pub fn mode(&self) -> StorageMode {
        self.mode
    }

    pub fn header(&self) -> &FileHeader {
        &self.header
    }

    pub fn file_len(&self) -> usize {
        self.mmap.file_len()
    }

    pub fn total_entries(&self) -> usize {
        self.header.num_entries()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn snapshot_signature(&self) -> u64 {
        if self.header.header_crc32c() != 0 {
            self.header.build_unix_sec()
                ^ ((self.header.header_crc32c() as u64) << 32)
                ^ (self.header.num_entries() as u64)
        } else {
            let bytes = self.mmap.as_bytes();
            let prefix = &bytes[..bytes.len().min(320)];
            ((crc32c(prefix) as u64) << 32) ^ (self.header.num_entries() as u64)
        }
    }

    pub fn find_ext_id(&self, name: &str) -> u16 {
        let b = name.as_bytes();
        let Some(dot) = b.iter().rposition(|&c| c == b'.') else {
            return 0;
        };
        if dot == 0 || dot + 1 >= b.len() || b.len() - dot - 1 > 24 {
            return 0;
        }
        let ext = name[dot + 1..].to_ascii_lowercase();
        self.exts.find_id(&ext).unwrap_or(0)
    }

    /// Streams all non-deleted base entries plus live `DeltaSnapshot` entries into `RawInputEntry`
    /// records for zero-admin background snapshot compaction.
    pub fn export_merged_entries(&self, overlay: Option<&DeltaSnapshot>) -> Vec<RawInputEntry> {
        let n = self.header.num_entries();
        let nb = self.header.num_blocks();
        let paf = self.paf_slice();
        let mtimes = self.mtime_sec_slice();
        let (dp, dno, dnb) = self.dir_slices();

        let dir_paths: Vec<String> = (0..dp.len())
            .into_par_iter()
            .map(|d| {
                let mut s = String::with_capacity(128);
                let mut stack = [0u32; 256];
                let mut depth = 0usize;
                let mut cur = d as u32;
                while (cur as usize) < dp.len() && depth < stack.len() {
                    stack[depth] = cur;
                    depth += 1;
                    let p = dp[cur as usize];
                    if p == u32::MAX || p == cur {
                        break;
                    }
                    cur = p;
                }
                for idx in (0..depth).rev() {
                    if !s.is_empty() {
                        s.push('\\');
                    }
                    let di = stack[idx] as usize;
                    let a = dno[di] as usize;
                    let b = dno[di + 1] as usize;
                    s.push_str(&String::from_utf8_lossy(&dnb[a..b]));
                }
                s
            })
            .collect();

        let per_block: Vec<Vec<RawInputEntry>> = (0..nb)
            .into_par_iter()
            .map(|b_idx| {
                let raw = self.decompress_block(b_idx);
                let base_idx = b_idx * BLOCK_SIZE;
                let mut out = Vec::with_capacity(BLOCK_SIZE);
                let mut local = 0usize;
                let mut start = 0usize;
                for (pos, &byte) in raw.iter().enumerate() {
                    if byte == 0 {
                        let gid = base_idx + local;
                        if gid >= n {
                            break;
                        }
                        if !overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                            let f = paf[gid];
                            let is_dir = (f & FLAG_IS_DIR) != 0;
                            let pid = f & PARENT_MASK;
                            let name = String::from_utf8_lossy(&raw[start..pos]);
                            let full_path = if pid != PARENT_MASK && (pid as usize) < dir_paths.len() {
                                format!("{}\\{name}", dir_paths[pid as usize])
                            } else {
                                name.into_owned()
                            };
                            out.push(RawInputEntry {
                                full_path,
                                is_dir,
                                size: self.entry_size(gid),
                                mtime_sec: mtimes[gid],
                            });
                        }
                        local += 1;
                        start = pos + 1;
                    }
                }
                out
            })
            .collect();

        let live_added = overlay.map_or(0, DeltaSnapshot::live_added_count);
        let mut merged = Vec::with_capacity(n + live_added);
        for mut v in per_block {
            merged.append(&mut v);
        }
        if let Some(ov) = overlay {
            for de in ov.iter_added() {
                if !de.deleted {
                    merged.push(RawInputEntry {
                        full_path: de.full_path().to_string(),
                        is_dir: de.is_dir,
                        size: de.size,
                        mtime_sec: de.mtime_sec,
                    });
                }
            }
        }
        merged
    }

    /// Streams compacted `.lthg` v1 output directly from the base mmap/RAM snapshot +
    /// `DeltaSnapshot` via a zero-string 2-way merge of already-sorted blocks, avoiding the
    /// multi-gigabyte `export_merged_entries` + full-re-sort heap spike.
    pub fn compact_with_overlay(
        &self,
        overlay: Option<&DeltaSnapshot>,
        out_path: &Path,
    ) -> io::Result<BuildSummary> {
        let base_n = self.header.num_entries();
        let (base_dp, base_dno, base_dnb) = self.dir_slices();
        let base_dsz = self.dir_sizes_slice();

        let mut dir_parent = base_dp.to_vec();
        let mut dir_name_offsets = base_dno.to_vec();
        let mut dir_name_bytes = base_dnb.to_vec();
        let mut dir_sizes = base_dsz.to_vec();

        let mut ext_offsets = self.exts.offsets.clone();
        let mut ext_bytes = self.exts.bytes.clone();
        let mut ext_map: HashMap<Box<[u8]>, u16> = HashMap::new();

        struct CompactDeltaItem {
            name: Vec<u8>,
            parent_and_flags: u32,
            ext_id: u16,
            size: Option<u64>,
            dir_id_for_size: Option<u32>,
            mtime_sec: u32,
        }

        let live_deltas: Vec<&crate::overlay::DeltaEntry> = overlay
            .map(|ov| ov.iter_added().filter(|de| !de.deleted).collect())
            .unwrap_or_default();

        let mut delta_items: Vec<CompactDeltaItem> = Vec::with_capacity(live_deltas.len());
        let mut num_dirs_out = 0usize;
        let mut num_files_out = 0usize;

        if !live_deltas.is_empty() {
            for eid in 1..ext_offsets.len().saturating_sub(1) {
                let s = ext_offsets[eid] as usize;
                let e = ext_offsets[eid + 1] as usize;
                if s <= e && e <= ext_bytes.len() {
                    ext_map.insert(ext_bytes[s..e].to_vec().into_boxed_slice(), eid as u16);
                }
            }
            let mut ext_lower_buf: Vec<u8> = Vec::with_capacity(32);

            let base_m = dir_parent.len();
            let mut base_dir_lookup: Vec<(u32, u64, u32)> = Vec::with_capacity(base_m);
            for (d, &p) in dir_parent.iter().enumerate() {
                let s = dir_name_offsets[d] as usize;
                let e = dir_name_offsets[d + 1] as usize;
                let seg = &dir_name_bytes[s..e];
                base_dir_lookup.push((p, fnv_str_lower(FNV_OFFSET, seg), d as u32));
            }
            base_dir_lookup.par_sort_unstable_by_key(|&(p, h, d)| (p, h, d));

            struct DirInternCtx {
                dir_parent: Vec<u32>,
                dir_name_offsets: Vec<u32>,
                dir_name_bytes: Vec<u8>,
                dir_sizes: Vec<u64>,
                base_dir_lookup: Vec<(u32, u64, u32)>,
                new_dir_map: HashMap<(u32, Box<[u8]>), u32>,
                dir_path_cache: HashMap<Box<[u8]>, u32>,
            }

            impl DirInternCtx {
                #[inline]
                fn seg_eq_ci(stored: &[u8], seg: &[u8]) -> bool {
                    if stored.is_ascii() && seg.is_ascii() {
                        stored.eq_ignore_ascii_case(seg)
                    } else {
                        String::from_utf8_lossy(stored).to_lowercase()
                            == String::from_utf8_lossy(seg).to_lowercase()
                    }
                }

                fn intern(&mut self, full_path_bytes: &[u8], explicit_size: Option<u64>) -> u32 {
                    if let Some(&cached) = self.dir_path_cache.get(full_path_bytes) {
                        if let Some(sz) = explicit_size {
                            if (cached as usize) < self.dir_sizes.len() {
                                self.dir_sizes[cached as usize] = sz;
                            }
                        }
                        return cached;
                    }
                    let mut parent = u32::MAX;
                    let mut cur_id = u32::MAX;
                    let mut pos = 0usize;
                    let mut in_base = true;
                    while pos <= full_path_bytes.len() {
                        let rel = full_path_bytes[pos..].iter().position(|&b| b == b'\\');
                        let end = match rel {
                            Some(r) => pos + r,
                            None => full_path_bytes.len(),
                        };
                        let seg = &full_path_bytes[pos..end];
                        let found_base = if in_base {
                            let h = fnv_str_lower(FNV_OFFSET, seg);
                            let start_idx = self
                                .base_dir_lookup
                                .partition_point(|&(p, bh, _)| (p, bh) < (parent, h));
                            let mut matched = None;
                            for &(p, bh, did) in &self.base_dir_lookup[start_idx..] {
                                if p != parent || bh != h {
                                    break;
                                }
                                let ds = self.dir_name_offsets[did as usize] as usize;
                                let de = self.dir_name_offsets[did as usize + 1] as usize;
                                if Self::seg_eq_ci(&self.dir_name_bytes[ds..de], seg) {
                                    matched = Some(did);
                                    break;
                                }
                            }
                            matched
                        } else {
                            None
                        };

                        cur_id = if let Some(did) = found_base {
                            did
                        } else {
                            in_base = false;
                            let key_seg: Box<[u8]> = if seg.is_ascii() {
                                seg.iter()
                                    .map(|b| b.to_ascii_lowercase())
                                    .collect::<Vec<u8>>()
                                    .into_boxed_slice()
                            } else {
                                String::from_utf8_lossy(seg)
                                    .to_lowercase()
                                    .into_bytes()
                                    .into_boxed_slice()
                            };
                            if let Some(&nid) = self.new_dir_map.get(&(parent, key_seg.clone())) {
                                nid
                            } else {
                                let nid = self.dir_parent.len() as u32;
                                self.dir_parent.push(parent);
                                self.dir_name_bytes.extend_from_slice(seg);
                                self.dir_name_offsets.push(self.dir_name_bytes.len() as u32);
                                self.dir_sizes.push(0);
                                self.new_dir_map.insert((parent, key_seg), nid);
                                nid
                            }
                        };
                        parent = cur_id;
                        if rel.is_none() {
                            break;
                        }
                        pos = end + 1;
                    }
                    if cur_id != u32::MAX {
                        if let Some(sz) = explicit_size {
                            if (cur_id as usize) < self.dir_sizes.len() {
                                self.dir_sizes[cur_id as usize] = sz;
                            }
                        }
                        self.dir_path_cache
                            .insert(full_path_bytes.to_vec().into_boxed_slice(), cur_id);
                    }
                    cur_id
                }
            }

            let mut touched_new_dir_sizes: Vec<(u32, u64)> = Vec::new();
            let normalize_bytes = |raw: &str| -> String {
                let clean = normalize_win_path(raw);
                let b = clean.as_bytes();
                if b.len() == 3 && b[1] == b':' && b[2] == b'\\' {
                    clean[..2].to_string()
                } else {
                    clean
                }
            };

            let mut dctx = DirInternCtx {
                dir_parent: std::mem::take(&mut dir_parent),
                dir_name_offsets: std::mem::take(&mut dir_name_offsets),
                dir_name_bytes: std::mem::take(&mut dir_name_bytes),
                dir_sizes: std::mem::take(&mut dir_sizes),
                base_dir_lookup,
                new_dir_map: HashMap::new(),
                dir_path_cache: HashMap::new(),
            };

            for de in live_deltas {
                let norm = normalize_bytes(de.full_path());
                let pbytes = norm.as_bytes();
                if pbytes.is_empty() {
                    continue;
                }
                if de.is_dir {
                    let dir_id = dctx.intern(pbytes, de.size);
                    if dir_id == u32::MAX {
                        continue;
                    }
                    let pid = dctx.dir_parent[dir_id as usize];
                    let parent_stored = if pid == u32::MAX {
                        PARENT_MASK
                    } else {
                        pid & PARENT_MASK
                    };
                    let base = match pbytes.iter().rposition(|&b| b == b'\\') {
                        Some(p) => &pbytes[p + 1..],
                        None => pbytes,
                    };
                    let name_len = base.len().min(u16::MAX as usize);
                    let mut flags = FLAG_IS_DIR | parent_stored;
                    if !base[..name_len].is_ascii() {
                        flags |= FLAG_NON_ASCII;
                    }
                    let sz_opt = de.size;
                    delta_items.push(CompactDeltaItem {
                        name: base[..name_len].to_vec(),
                        parent_and_flags: flags,
                        ext_id: 0,
                        size: sz_opt,
                        dir_id_for_size: if de.size.is_none() { Some(dir_id) } else { None },
                        mtime_sec: de.mtime_sec,
                    });
                } else {
                    let Some(slash) = pbytes.iter().rposition(|&b| b == b'\\') else {
                        continue;
                    };
                    let parent_path = &pbytes[..slash];
                    let base = &pbytes[slash + 1..];
                    if base.is_empty() {
                        continue;
                    }
                    let parent_id = dctx.intern(parent_path, None);
                    if parent_id == u32::MAX {
                        continue;
                    }
                    if let Some(sz) = de.size {
                        if (parent_id as usize) >= base_m {
                            touched_new_dir_sizes.push((parent_id, sz));
                        }
                    }
                    let name_len = base.len().min(u16::MAX as usize);
                    let mut flags = parent_id & PARENT_MASK;
                    if !base[..name_len].is_ascii() {
                        flags |= FLAG_NON_ASCII;
                    }
                    if de.size.is_none() {
                        flags |= FLAG_SIZE_UNKNOWN;
                    }
                    let ext_id = match base.iter().rposition(|&b| b == b'.') {
                        Some(dot)
                            if dot > 0 && dot + 1 < base.len() && base.len() - dot - 1 <= 24 =>
                        {
                            ext_lower_buf.clear();
                            for &b in &base[dot + 1..] {
                                ext_lower_buf.push(b.to_ascii_lowercase());
                            }
                            if let Some(&id) = ext_map.get(ext_lower_buf.as_slice()) {
                                id
                            } else if ext_offsets.len() - 1 < u16::MAX as usize {
                                let id = (ext_offsets.len() - 1) as u16;
                                ext_bytes.extend_from_slice(&ext_lower_buf);
                                ext_offsets.push(ext_bytes.len() as u32);
                                ext_map.insert(ext_lower_buf.clone().into_boxed_slice(), id);
                                id
                            } else {
                                0
                            }
                        }
                        _ => 0,
                    };
                    delta_items.push(CompactDeltaItem {
                        name: base[..name_len].to_vec(),
                        parent_and_flags: flags,
                        ext_id,
                        size: de.size,
                        dir_id_for_size: None,
                        mtime_sec: de.mtime_sec,
                    });
                }
            }

            dir_parent = dctx.dir_parent;
            dir_name_offsets = dctx.dir_name_offsets;
            dir_name_bytes = dctx.dir_name_bytes;
            dir_sizes = dctx.dir_sizes;

            // Propagate newly added file sizes through newly added dirs (stopping before base dirs).
            for (mut did, sz) in touched_new_dir_sizes {
                while (did as usize) >= base_m && (did as usize) < dir_parent.len() {
                    dir_sizes[did as usize] = dir_sizes[did as usize].saturating_add(sz);
                    let p = dir_parent[did as usize];
                    if p == u32::MAX || p == did {
                        break;
                    }
                    did = p;
                }
            }
            for item in &mut delta_items {
                if item.size.is_none() {
                    if let Some(did) = item.dir_id_for_size {
                        if let Some(&sz) = dir_sizes.get(did as usize) {
                            item.size = Some(sz);
                        }
                    }
                }
            }

            delta_items.sort_unstable_by(|a, b| cmp_ascii_ci(&a.name, &b.name));
        }
        drop(ext_map);

        let est_live_base = base_n.saturating_sub(overlay.map_or(0, DeltaSnapshot::deleted_count));
        let est_total = est_live_base + delta_items.len();

        let mut out_paf: Vec<u32> = Vec::with_capacity(est_total);
        let mut out_ext_id: Vec<u16> = Vec::with_capacity(est_total);
        let mut out_size_compact: Vec<u32> = Vec::with_capacity(est_total);
        let mut out_size_overflow: Vec<u64> = Vec::new();
        let mut out_mtime_sec: Vec<u32> = Vec::with_capacity(est_total);

        let est_blocks = est_total.div_ceil(BLOCK_SIZE);
        let mut zstd_offsets: Vec<u64> = Vec::with_capacity(est_blocks + 1);
        zstd_offsets.push(0);
        let mut raw_block_lens: Vec<u32> = Vec::with_capacity(est_blocks);
        let mut zstd_blob: Vec<u8> = Vec::with_capacity(self.header.names_blob_len() as usize + 4096);
        let mut trig_pairs: Vec<u64> = Vec::with_capacity(est_total * 2);
        let mut ext_pairs: Vec<u64> = Vec::with_capacity(est_total.min(500_000));

        let mut cur_raw_block: Vec<u8> = Vec::with_capacity(BLOCK_SIZE * 24);
        let mut cur_block_trigs: Vec<u64> = Vec::with_capacity(4096);
        let mut cur_block_exts: Vec<u64> = Vec::with_capacity(BLOCK_SIZE);
        let mut in_block_cnt = 0usize;
        let mut cur_block_idx = 0u64;
        let mut raw_total = 0u64;
        let mut compressor = zstd::bulk::Compressor::new(3)?;

        let mut flush_block = |raw_blk: &mut Vec<u8>,
                               blk_trigs: &mut Vec<u64>,
                               blk_exts: &mut Vec<u64>,
                               blk_idx: &mut u64|
         -> io::Result<()> {
            if raw_blk.is_empty() {
                return Ok(());
            }
            blk_trigs.sort_unstable();
            blk_trigs.dedup();
            trig_pairs.extend_from_slice(blk_trigs);
            blk_trigs.clear();

            blk_exts.sort_unstable();
            blk_exts.dedup();
            ext_pairs.extend_from_slice(blk_exts);
            blk_exts.clear();

            let zb = compressor.compress(raw_blk)?;
            zstd_blob.extend_from_slice(&zb);
            zstd_offsets.push(zstd_blob.len() as u64);
            raw_block_lens.push(raw_blk.len() as u32);
            raw_blk.clear();
            *blk_idx += 1;
            Ok(())
        };

        let mut push_emitted = |name: &[u8],
                                mut paf: u32,
                                ext_id: u16,
                                sc_or_full: (bool, u64, u32),
                                mtime_sec: u32|
         -> io::Result<()> {
            if (paf & FLAG_IS_DIR) != 0 {
                num_dirs_out += 1;
            } else {
                num_files_out += 1;
            }
            let size_compact = if (paf & FLAG_SIZE_UNKNOWN) != 0 {
                0
            } else if sc_or_full.0 {
                let sz = sc_or_full.1;
                if sz <= u32::MAX as u64 {
                    paf &= !FLAG_SIZE_OVERFLOW;
                    sz as u32
                } else {
                    paf |= FLAG_SIZE_OVERFLOW;
                    let idx = out_size_overflow.len() as u32;
                    out_size_overflow.push(sz);
                    idx
                }
            } else {
                sc_or_full.2
            };

            out_paf.push(paf);
            out_ext_id.push(ext_id);
            out_size_compact.push(size_compact);
            out_mtime_sec.push(mtime_sec);

            let prev_len = cur_raw_block.len();
            for &ch in name {
                if ch != 0 {
                    cur_raw_block.push(ch);
                }
            }
            cur_raw_block.push(0);
            raw_total += (cur_raw_block.len() - prev_len) as u64;

            let stored_name = &cur_raw_block[prev_len..cur_raw_block.len() - 1];
            if cur_block_idx > u16::MAX as u64 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "index exceeds maximum 65535 blocks",
                ));
            }
            if stored_name.len() >= 3 {
                for w in stored_name.windows(3) {
                    let t = pack_trigram(
                        w[0].to_ascii_lowercase(),
                        w[1].to_ascii_lowercase(),
                        w[2].to_ascii_lowercase(),
                    );
                    cur_block_trigs.push(((t as u64) << 16) | cur_block_idx);
                }
            }
            if ext_id != 0 {
                cur_block_exts.push(((ext_id as u64) << 16) | cur_block_idx);
            }

            in_block_cnt += 1;
            if in_block_cnt == BLOCK_SIZE {
                in_block_cnt = 0;
                flush_block(
                    &mut cur_raw_block,
                    &mut cur_block_trigs,
                    &mut cur_block_exts,
                    &mut cur_block_idx,
                )?;
            }
            Ok(())
        };

        struct BaseCursor<'a> {
            eng: &'a HybridEngine,
            overlay: Option<&'a DeltaSnapshot>,
            nb: usize,
            base_n: usize,
            b_idx: usize,
            pos: usize,
            local: usize,
            raw_buf: Vec<u8>,
            decomp: zstd::bulk::Decompressor<'a>,
            cur: Option<(usize, usize, usize)>,
        }

        impl<'a> BaseCursor<'a> {
            fn new(eng: &'a HybridEngine, overlay: Option<&'a DeltaSnapshot>) -> io::Result<Self> {
                let mut me = Self {
                    eng,
                    overlay,
                    nb: eng.header.num_blocks(),
                    base_n: eng.header.num_entries(),
                    b_idx: 0,
                    pos: 0,
                    local: 0,
                    raw_buf: Vec::with_capacity(32 * 1024),
                    decomp: zstd::bulk::Decompressor::new()?,
                    cur: None,
                };
                if me.nb > 0 && me.base_n > 0 {
                    me.eng.decompress_block_into(0, &mut me.decomp, &mut me.raw_buf);
                    me.advance();
                }
                Ok(me)
            }

            fn advance(&mut self) {
                self.cur = None;
                loop {
                    while self.pos < self.raw_buf.len() {
                        let start = self.pos;
                        let end = match memchr::memchr(0, &self.raw_buf[start..]) {
                            Some(rel) => start + rel,
                            None => self.raw_buf.len(),
                        };
                        self.pos = (end + 1).min(self.raw_buf.len());
                        let gid = self.b_idx * BLOCK_SIZE + self.local;
                        self.local += 1;
                        if gid >= self.base_n {
                            return;
                        }
                        if self.overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                            continue;
                        }
                        self.cur = Some((gid, start, end));
                        return;
                    }
                    self.b_idx += 1;
                    if self.b_idx >= self.nb {
                        return;
                    }
                    self.eng
                        .decompress_block_into(self.b_idx, &mut self.decomp, &mut self.raw_buf);
                    self.pos = 0;
                    self.local = 0;
                }
            }

            #[inline]
            fn current(&self) -> Option<(usize, &[u8])> {
                self.cur.map(|(gid, s, e)| (gid, &self.raw_buf[s..e]))
            }
        }

        let base_paf = self.paf_slice();
        let base_ext = self.ext_id_slice();
        let base_sc = self.size_compact_slice();
        let base_ov = self.size_overflow_slice();
        let base_mtimes = self.mtime_sec_slice();

        let mut base_cursor = BaseCursor::new(self, overlay)?;
        let mut di = 0usize;

        while base_cursor.current().is_some() || di < delta_items.len() {
            let take_base = match (base_cursor.current(), delta_items.get(di)) {
                (Some((_, bname)), Some(ditem)) => {
                    cmp_ascii_ci(bname, &ditem.name) != std::cmp::Ordering::Greater
                }
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };

            if take_base {
                let (gid, bname) = base_cursor.current().unwrap();
                let f = base_paf[gid];
                let sc_info = if (f & FLAG_SIZE_OVERFLOW) != 0 {
                    let ov_val = base_ov.get(base_sc[gid] as usize).copied().unwrap_or(0);
                    (true, ov_val, 0)
                } else {
                    (false, 0, base_sc[gid])
                };
                push_emitted(bname, f, base_ext[gid], sc_info, base_mtimes[gid])?;
                base_cursor.advance();
            } else {
                let d = &delta_items[di];
                let (is_full, full_sz) = match d.size {
                    Some(sz) => (true, sz),
                    None => (false, 0),
                };
                push_emitted(
                    &d.name,
                    d.parent_and_flags,
                    d.ext_id,
                    (is_full, full_sz, 0),
                    d.mtime_sec,
                )?;
                di += 1;
            }
        }
        drop(base_cursor);
        drop(delta_items);

        if in_block_cnt > 0 {
            flush_block(
                &mut cur_raw_block,
                &mut cur_block_trigs,
                &mut cur_block_exts,
                &mut cur_block_idx,
            )?;
        }

        let out_n = out_paf.len();
        let num_blocks = out_n.div_ceil(BLOCK_SIZE);
        if num_blocks > u16::MAX as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "index exceeds maximum 65535 blocks",
            ));
        }
        let num_exts = ext_offsets.len() - 1;
        let inv = encode_inverted_from_pairs(trig_pairs, ext_pairs, num_exts);

        let mut w = AlignedWriter::create(out_path)?;
        let mut h = FileHeader::default();
        h.raw[0] = LTHG_MAGIC;
        h.raw[1] = FORMAT_VERSION;
        h.raw[2] = out_n as u64;
        h.raw[3] = dir_parent.len() as u64;
        h.raw[4] = num_exts as u64;
        h.raw[5] = num_blocks as u64;
        h.raw[6] = out_size_overflow.len() as u64;
        h.raw[7] = inv.trig_keys.len() as u64;
        h.raw[8] = raw_total;

        w.write_bytes(&[0u8; 4096])?;
        h.raw[9] = w.write_u32_slice(&ext_offsets)?;
        h.raw[10] = w.write_bytes(&ext_bytes)?;
        h.raw[11] = ext_bytes.len() as u64;

        h.raw[12] = w.write_u32_slice(&dir_parent)?;
        h.raw[13] = w.write_u32_slice(&dir_name_offsets)?;
        h.raw[14] = w.write_bytes(&dir_name_bytes)?;
        h.raw[15] = dir_name_bytes.len() as u64;
        h.raw[16] = w.write_u64_slice(&dir_sizes)?;

        h.raw[17] = w.write_u32_slice(&out_paf)?;
        h.raw[18] = w.write_u16_slice(&out_ext_id)?;
        h.raw[19] = w.write_u32_slice(&out_size_compact)?;
        h.raw[20] = w.write_u64_slice(&out_size_overflow)?;
        h.raw[21] = w.write_u32_slice(&out_mtime_sec)?;

        let zstd_total = zstd_blob.len() as u64;
        h.raw[22] = w.write_u64_slice(&zstd_offsets)?;
        h.raw[23] = w.write_u32_slice(&raw_block_lens)?;
        let blob_start = w.align()?;
        h.raw[24] = blob_start;
        h.raw[25] = zstd_total;
        w.append_raw(&zstd_blob)?;

        h.raw[26] = w.write_u32_slice(&inv.trig_keys)?;
        h.raw[27] = w.write_u64_slice(&inv.trig_spans)?;
        h.raw[28] = w.write_bytes(&inv.trig_blob)?;
        h.raw[29] = inv.trig_blob.len() as u64;
        h.raw[30] = w.write_u64_slice(&inv.ext_post_spans)?;
        h.raw[31] = w.write_bytes(&inv.ext_post_blob)?;
        h.raw[32] = inv.ext_post_blob.len() as u64;
        let file_size_bytes = w.finish(&h)?;

        Ok(BuildSummary {
            total_entries: out_n,
            num_dirs: num_dirs_out,
            num_files: num_files_out,
            num_exts,
            num_blocks,
            num_trigrams: inv.trig_keys.len(),
            raw_names_bytes: raw_total,
            zstd_names_bytes: zstd_total,
            file_size_bytes,
        })
    }

    fn reset_to_empty(&mut self) {
        self.header = FileHeader::default();
        self.ram = None;
        self.mmap.close_handles();
        self.exts = ExtTable {
            offsets: vec![0],
            bytes: Vec::new(),
        };
        self.block_offsets = vec![0];
        self.raw_block_lens = Vec::new();
        self.trigram_keys = Vec::new();
        self.trigram_spans = Vec::new();
        self.ext_post_spans = vec![0];
        self.dir_rank = OnceLock::new();
        self.dir_path_filter = OnceLock::new();
        self.pinyin_index = OnceLock::new();
    }

    /// Drops optional lazily-built auxiliary caches (`dir_rank`, `pinyin_index`) when unused.
    /// Returns `true` if any cache was actually freed.
    pub fn evict_optional_caches(&mut self, keep_dir_rank: bool, keep_pinyin: bool) -> bool {
        let mut freed = false;
        if !keep_dir_rank && self.dir_rank.get().is_some() {
            self.dir_rank = OnceLock::new();
            freed = true;
        }
        if !keep_pinyin && self.pinyin_index.get().is_some() {
            self.pinyin_index = OnceLock::new();
            freed = true;
        }
        freed
    }

    /// Atomically replaces `target_path` from validated `tmp_path` and hot-swaps the active
    /// `HybridEngine` (keeping write lock duration sub-millisecond even in `InMemory` mode by
    /// preparing the RAM block cache unlocked ahead of acquiring the write lock).
    pub fn hot_swap_from_tmp(
        slot: &RwLock<Self>,
        tmp_path: &Path,
        target_path: &Path,
    ) -> io::Result<()> {
        Self::validate_file(tmp_path)?;
        let target_mode = slot.read().unwrap().mode;
        let prebuilt_ram = if target_mode == StorageMode::InMemory {
            Self::open(tmp_path, StorageMode::SsdMmap)
                .ok()
                .and_then(|e| e.prepare_in_ram())
        } else {
            None
        };

        let bak_path = target_path.with_extension("lthg.bak");
        let mut eng = slot.write().unwrap();
        let mode = eng.mode;
        eng.ram = None;
        eng.mmap.close_handles();

        let had_orig = target_path.exists();
        if had_orig {
            let _ = fs::remove_file(&bak_path);
            if let Err(e) = fs::rename(target_path, &bak_path) {
                match Self::open(target_path, mode) {
                    Ok(reopened) => *eng = reopened,
                    Err(_) => eng.reset_to_empty(),
                }
                return Err(e);
            }
        }
        if let Err(e) = fs::rename(tmp_path, target_path) {
            if had_orig && bak_path.exists() {
                let _ = fs::rename(&bak_path, target_path);
                match Self::open(target_path, mode) {
                    Ok(reopened) => *eng = reopened,
                    Err(_) => eng.reset_to_empty(),
                }
            } else {
                eng.reset_to_empty();
            }
            return Err(e);
        }
        let open_res = if mode == StorageMode::InMemory && prebuilt_ram.is_some() {
            Self::open(target_path, StorageMode::SsdMmap).map(|mut new_eng| {
                new_eng.apply_mode_switch(mode, prebuilt_ram);
                new_eng
            })
        } else {
            Self::open(target_path, mode)
        };
        match open_res {
            Ok(new_eng) => {
                *eng = new_eng;
                Ok(())
            }
            Err(e) => {
                let _ = fs::remove_file(target_path);
                if had_orig && bak_path.exists() {
                    let _ = fs::rename(&bak_path, target_path);
                    match Self::open(target_path, mode) {
                        Ok(reopened) => *eng = reopened,
                        Err(_) => eng.reset_to_empty(),
                    }
                } else {
                    eng.reset_to_empty();
                }
                Err(e)
            }
        }
    }

    pub fn pinyin_indexed_entries(&self) -> Option<usize> {
        self.pinyin_index.get().map(PinyinIndex::len)
    }

    pub fn pinyin_memory_bytes(&self) -> usize {
        self.pinyin_index.get().map_or(0, PinyinIndex::memory_bytes)
    }

    fn get_pinyin_index(&self) -> &PinyinIndex {
        self.pinyin_index.get_or_init(|| self.build_pinyin_index())
    }

    fn build_pinyin_index(&self) -> PinyinIndex {
        let nb = self.header.num_blocks();
        let n = self.header.num_entries();
        let paf = self.paf_slice();
        let blob = self.names_blob_slice();

        let mut total_non_ascii = 0usize;
        let mut cand_blocks = Vec::new();
        for b_idx in 0..nb {
            let s = b_idx * BLOCK_SIZE;
            let e = (s + BLOCK_SIZE).min(n);
            let mut block_cnt = 0usize;
            for &f in &paf[s..e] {
                if (f & FLAG_NON_ASCII) != 0 {
                    block_cnt += 1;
                }
            }
            if block_cnt > 0 {
                total_non_ascii += block_cnt;
                cand_blocks.push(b_idx);
            }
        }

        let mut entry_ids = Vec::with_capacity(total_non_ascii);
        let mut name_offsets = Vec::with_capacity(total_non_ascii + 1);
        let mut name_bytes = Vec::with_capacity(total_non_ascii.saturating_mul(24));
        let mut letter_masks = Vec::with_capacity(total_non_ascii);
        name_offsets.push(0);

        let mut decomp = zstd::bulk::Decompressor::new().unwrap();
        let mut raw_buf = Vec::with_capacity(32 * 1024);

        for b_idx in cand_blocks {
            let s = self.block_offsets[b_idx] as usize;
            let e = self.block_offsets[b_idx + 1] as usize;
            let rlen = self.raw_block_lens[b_idx] as usize;
            raw_buf.resize(rlen, 0);
            let Ok(got) = decomp.decompress_to_buffer(&blob[s..e], &mut raw_buf) else {
                raw_buf.clear();
                continue;
            };
            let raw = &raw_buf[..got];
            let base_idx = b_idx * BLOCK_SIZE;
            let mut local = 0usize;
            let mut start = 0usize;
            for (pos, &byte) in raw.iter().enumerate() {
                if byte == 0 {
                    let gid = base_idx + local;
                    if gid < n && (paf[gid] & FLAG_NON_ASCII) != 0 {
                        let nb_slice = &raw[start..pos];
                        let s_cow = String::from_utf8_lossy(nb_slice);
                        let mask = letter_mask_of_name(&s_cow);
                        entry_ids.push(gid as u32);
                        name_bytes.extend_from_slice(nb_slice);
                        name_offsets.push(name_bytes.len() as u32);
                        letter_masks.push(mask);
                    }
                    local += 1;
                    start = pos + 1;
                }
            }
        }
        name_bytes.shrink_to_fit();

        PinyinIndex {
            entry_ids,
            name_offsets,
            name_bytes,
            letter_masks,
        }
    }

    #[inline]
    pub fn is_entry_dir(&self, gid: usize) -> bool {
        let paf = self.paf_slice();
        gid < paf.len() && (paf[gid] & FLAG_IS_DIR) != 0
    }

    /// Locates the first index entry ID matching an exact full Windows path.
    pub fn find_entry_id_by_path(&self, full_path: &str) -> Option<u32> {
        self.find_all_entry_ids_by_path(full_path).into_iter().next()
    }

    /// Locates all base-index entry IDs matching an exact full Windows path
    /// (preserving leading/trailing whitespace in NTFS names).
    pub fn find_all_entry_ids_by_path(&self, full_path: &str) -> Vec<u32> {
        let mut decomp = zstd::bulk::Decompressor::new().unwrap();
        let mut raw = Vec::with_capacity(32 * 1024);
        let mut dir_buf = String::with_capacity(260);
        self.find_all_entry_ids_by_path_with_decomp(full_path, &mut decomp, &mut raw, &mut dir_buf)
    }

    fn find_all_entry_ids_by_path_with_decomp(
        &self,
        full_path: &str,
        decomp: &mut zstd::bulk::Decompressor<'_>,
        raw: &mut Vec<u8>,
        dir_buf: &mut String,
    ) -> Vec<u32> {
        let mut cached_block = None;
        self.find_all_entry_ids_by_path_cached(full_path, decomp, raw, &mut cached_block, dir_buf)
    }

    fn decompress_block_cached(
        &self,
        b_idx: usize,
        decomp: &mut zstd::bulk::Decompressor<'_>,
        raw: &mut Vec<u8>,
        cached_block: &mut Option<usize>,
    ) {
        if *cached_block == Some(b_idx) {
            return;
        }
        self.decompress_block_into(b_idx, decomp, raw);
        *cached_block = Some(b_idx);
    }

    fn find_all_entry_ids_by_path_cached(
        &self,
        full_path: &str,
        decomp: &mut zstd::bulk::Decompressor<'_>,
        raw: &mut Vec<u8>,
        cached_block: &mut Option<usize>,
        dir_buf: &mut String,
    ) -> Vec<u32> {
        let norm_buf = crate::overlay::normalize_win_path(full_path);
        let trimmed = if norm_buf.len() == 3
            && norm_buf.as_bytes()[1] == b':'
            && norm_buf.ends_with('\\')
        {
            &norm_buf[..2]
        } else {
            norm_buf.as_str()
        };
        if trimmed.is_empty() {
            return Vec::new();
        }
        let (dir_str, name_str) = match trimmed.rfind('\\') {
            Some(pos) => (&trimmed[..pos], &trimmed[pos + 1..]),
            None => ("", trimmed),
        };
        if name_str.is_empty() {
            return Vec::new();
        }
        let nb = self.header.num_blocks();
        if nb == 0 {
            return Vec::new();
        }
        let n = self.header.num_entries();
        let paf = self.paf_slice();
        let name_target = name_str.as_bytes();
        let dir_lower = if dir_str.is_ascii() {
            None
        } else {
            Some(dir_str.to_lowercase())
        };

        let mut lo = 0usize;
        let mut hi = nb;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            self.decompress_block_cached(mid, decomp, raw, cached_block);
            let first = entry_name_from_block(raw, 0);
            if cmp_ascii_ci_only(first, name_target) == std::cmp::Ordering::Less {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let start_b = lo.saturating_sub(1);
        let mut matches = Vec::new();

        for b_idx in start_b..nb {
            self.decompress_block_cached(b_idx, decomp, raw, cached_block);
            let base_idx = b_idx * BLOCK_SIZE;
            let mut start = 0usize;
            for (local, pos) in memchr::memchr_iter(0, raw).enumerate() {
                let gid = base_idx + local;
                if gid >= n {
                    break;
                }
                let ename = &raw[start..pos];
                match cmp_ascii_ci_only(ename, name_target) {
                    std::cmp::Ordering::Less => {}
                    std::cmp::Ordering::Greater => return matches,
                    std::cmp::Ordering::Equal => {
                        let pid = paf[gid] & PARENT_MASK;
                        if pid == PARENT_MASK {
                            if dir_str.is_empty() {
                                matches.push(gid as u32);
                            }
                        } else {
                            self.reconstruct_dir_path(pid, dir_buf);
                            let dir_ok = match &dir_lower {
                                None => dir_buf.eq_ignore_ascii_case(dir_str),
                                Some(dl) => dir_buf.to_lowercase() == *dl,
                            };
                            if dir_ok {
                                matches.push(gid as u32);
                            }
                        }
                    }
                }
                start = pos + 1;
            }
        }
        matches
    }

    pub fn find_all_entry_ids_by_paths_batch(&self, clean_paths: &[&str]) -> Vec<Vec<u32>> {
        if clean_paths.is_empty() || self.header.num_blocks() == 0 {
            return vec![Vec::new(); clean_paths.len()];
        }
        if clean_paths.len() <= 2048 {
            let mut sorted_idx: Vec<(usize, &str)> = clean_paths
                .iter()
                .enumerate()
                .map(|(i, &p)| {
                    let fname = p.rsplit('\\').next().unwrap_or(p);
                    (i, fname)
                })
                .collect();
            sorted_idx.sort_unstable_by(|a, b| cmp_ascii_ci_only(a.1.as_bytes(), b.1.as_bytes()));
            let mut decomp = zstd::bulk::Decompressor::new().unwrap();
            let mut raw = Vec::with_capacity(32 * 1024);
            let mut cached_block = None;
            let mut dir_buf = String::with_capacity(260);
            let mut out = vec![Vec::new(); clean_paths.len()];
            for (orig_i, _) in sorted_idx {
                out[orig_i] = self.find_all_entry_ids_by_path_cached(
                    clean_paths[orig_i],
                    &mut decomp,
                    &mut raw,
                    &mut cached_block,
                    &mut dir_buf,
                );
            }
            return out;
        }

        struct BatchPathQuery {
            orig_idx: usize,
            trimmed: String,
            split_pos: Option<usize>,
            dir_lower: Option<String>,
        }
        impl BatchPathQuery {
            #[inline]
            fn dir_str(&self) -> &str {
                match self.split_pos {
                    Some(p) => &self.trimmed[..p],
                    None => "",
                }
            }
            #[inline]
            fn name_bytes(&self) -> &[u8] {
                match self.split_pos {
                    Some(p) => &self.trimmed.as_bytes()[p + 1..],
                    None => self.trimmed.as_bytes(),
                }
            }
        }

        let mut queries = Vec::with_capacity(clean_paths.len());
        for (orig_idx, raw_p) in clean_paths.iter().enumerate() {
            let mut trimmed = crate::overlay::normalize_win_path(raw_p);
            if trimmed.len() == 3 && trimmed.as_bytes()[1] == b':' && trimmed.ends_with('\\') {
                trimmed.pop();
            }
            if trimmed.is_empty() {
                continue;
            }
            let split_pos = trimmed.rfind('\\');
            let (dir_str, name_str) = match split_pos {
                Some(p) => (&trimmed[..p], &trimmed[p + 1..]),
                None => ("", trimmed.as_str()),
            };
            if name_str.is_empty() {
                continue;
            }
            let dir_lower = if dir_str.is_ascii() {
                None
            } else {
                Some(dir_str.to_lowercase())
            };
            queries.push(BatchPathQuery {
                orig_idx,
                trimmed,
                split_pos,
                dir_lower,
            });
        }
        let mut out = vec![Vec::new(); clean_paths.len()];
        if queries.is_empty() {
            return out;
        }
        queries.sort_unstable_by(|a, b| cmp_ascii_ci_only(a.name_bytes(), b.name_bytes()));

        let nb = self.header.num_blocks();
        let n = self.header.num_entries();
        let paf = self.paf_slice();

        let per_block_hits: Vec<Vec<(usize, u32)>> = (0..nb)
            .into_par_iter()
            .map_init(
                || {
                    (
                        zstd::bulk::Decompressor::new().unwrap(),
                        Vec::<u8>::with_capacity(32 * 1024),
                        String::with_capacity(260),
                    )
                },
                |(decomp, raw_buf, dir_buf), b_idx| {
                    let base_idx = b_idx * BLOCK_SIZE;
                    if base_idx >= n {
                        return Vec::new();
                    }
                    self.decompress_block_into(b_idx, decomp, raw_buf);
                    if raw_buf.is_empty() {
                        return Vec::new();
                    }
                    let first_end = memchr::memchr(0, raw_buf).unwrap_or(raw_buf.len());
                    let first_name = &raw_buf[..first_end];
                    let lo = queries.partition_point(|q| {
                        cmp_ascii_ci_only(q.name_bytes(), first_name) == std::cmp::Ordering::Less
                    });
                    if lo >= queries.len() {
                        return Vec::new();
                    }
                    if b_idx + 1 < nb && raw_buf.last() == Some(&0) {
                        let before_last = &raw_buf[..raw_buf.len() - 1];
                        let last_start = memchr::memrchr(0, before_last).map_or(0, |p| p + 1);
                        let last_name = &before_last[last_start..];
                        if cmp_ascii_ci_only(queries[lo].name_bytes(), last_name)
                            == std::cmp::Ordering::Greater
                        {
                            return Vec::new();
                        }
                    }

                    let mut local_hits = Vec::new();
                    let mut qi = lo;
                    let mut start = 0usize;
                    for (local, pos) in memchr::memchr_iter(0, raw_buf).enumerate() {
                        let gid = base_idx + local;
                        if gid >= n {
                            break;
                        }
                        let ename = &raw_buf[start..pos];
                        while qi < queries.len()
                            && cmp_ascii_ci_only(queries[qi].name_bytes(), ename)
                                == std::cmp::Ordering::Less
                        {
                            qi += 1;
                        }
                        if qi >= queries.len() {
                            break;
                        }
                        if cmp_ascii_ci_only(queries[qi].name_bytes(), ename)
                            == std::cmp::Ordering::Equal
                        {
                            let mut q_end = qi + 1;
                            while q_end < queries.len()
                                && cmp_ascii_ci_only(queries[q_end].name_bytes(), ename)
                                    == std::cmp::Ordering::Equal
                            {
                                q_end += 1;
                            }
                            let pid = paf[gid] & PARENT_MASK;
                            if pid == PARENT_MASK {
                                for q in &queries[qi..q_end] {
                                    if q.dir_str().is_empty() {
                                        local_hits.push((q.orig_idx, gid as u32));
                                    }
                                }
                            } else {
                                self.reconstruct_dir_path(pid, dir_buf);
                                let mut dir_buf_lower: Option<String> = None;
                                for q in &queries[qi..q_end] {
                                    let dir_ok = match &q.dir_lower {
                                        None => dir_buf.eq_ignore_ascii_case(q.dir_str()),
                                        Some(dl) => {
                                            let dbl = dir_buf_lower
                                                .get_or_insert_with(|| dir_buf.to_lowercase());
                                            dbl == dl
                                        }
                                    };
                                    if dir_ok {
                                        local_hits.push((q.orig_idx, gid as u32));
                                    }
                                }
                            }
                        }
                        start = pos + 1;
                    }
                    local_hits
                },
            )
            .collect();

        for hits in per_block_hits {
            for (orig_idx, gid) in hits {
                out[orig_idx].push(gid);
            }
        }
        out
    }

    #[inline]
    fn dir_path_may_exist(&self, clean_trimmed: &str) -> bool {
        self.dir_path_filter
            .get_or_init(|| DirPathFilter::build(self.dir_slices()))
            .as_ref()
            .is_none_or(|f| f.may_contain(clean_trimmed))
    }

    pub fn find_dir_id_by_path(&self, full_dir_path: &str) -> Option<u32> {
        let norm_buf = crate::overlay::normalize_win_path(full_dir_path);
        let clean = if norm_buf.len() == 3
            && norm_buf.as_bytes()[1] == b':'
            && norm_buf.ends_with('\\')
        {
            &norm_buf[..2]
        } else {
            norm_buf.as_str()
        };
        if clean.is_empty() || !self.dir_path_may_exist(clean) {
            return None;
        }
        let leaf = clean.rsplit('\\').next().unwrap_or(clean);
        if leaf.is_empty() {
            return None;
        }
        let leaf_bytes = leaf.as_bytes();
        let clean_lower = if clean.is_ascii() {
            None
        } else {
            Some(clean.to_lowercase())
        };
        let (dp, dno, dnb) = self.dir_slices();
        let m = dp.len();
        let mut dir_buf = String::with_capacity(260);
        for d in 0..m {
            let s = dno[d] as usize;
            let e = dno[d + 1] as usize;
            if (e - s) == leaf_bytes.len() && dnb[s..e].eq_ignore_ascii_case(leaf_bytes) {
                self.reconstruct_dir_path(d as u32, &mut dir_buf);
                let eq = match &clean_lower {
                    None => dir_buf.eq_ignore_ascii_case(clean),
                    Some(cl) => dir_buf.to_lowercase() == *cl,
                };
                if eq {
                    return Some(d as u32);
                }
            }
        }
        None
    }

    fn collect_dir_descendant_ids_from_roots(&self, root_dids: &[u32]) -> Vec<u32> {
        let (dp, _, _) = self.dir_slices();
        let m = dp.len();
        if m == 0 || root_dids.is_empty() {
            return Vec::new();
        }
        let mut state = vec![0u8; m];
        let mut any_valid = false;
        for &root_did in root_dids {
            if (root_did as usize) < m {
                state[root_did as usize] = 2;
                any_valid = true;
            }
        }
        if !any_valid {
            return Vec::new();
        }
        let mut chain = Vec::with_capacity(32);
        for d in 0..m {
            if state[d] != 0 {
                continue;
            }
            chain.clear();
            let mut cur = d as u32;
            let resolved = loop {
                let ci = cur as usize;
                if ci >= m {
                    break 1u8;
                }
                if state[ci] != 0 {
                    break state[ci];
                }
                if chain.contains(&cur) {
                    break 1u8;
                }
                chain.push(cur);
                let p = dp[ci];
                if p == u32::MAX || p == cur {
                    break 1u8;
                }
                cur = p;
            };
            for &node in &chain {
                state[node as usize] = resolved;
            }
        }

        let paf = self.paf_slice();
        let n = self.header.num_entries();
        if n >= 200_000 {
            let chunk = 262_144usize;
            let num_chunks = n.div_ceil(chunk);
            let parts: Vec<Vec<u32>> = (0..num_chunks)
                .into_par_iter()
                .map(|c| {
                    let s = c * chunk;
                    let e = (s + chunk).min(n);
                    let mut out = Vec::new();
                    for (off, &f) in paf[s..e].iter().enumerate() {
                        let pid = f & PARENT_MASK;
                        if pid != PARENT_MASK && (pid as usize) < m && state[pid as usize] == 2 {
                            out.push((s + off) as u32);
                        }
                    }
                    out
                })
                .collect();
            let total_len: usize = parts.iter().map(Vec::len).sum();
            let mut merged = Vec::with_capacity(total_len);
            for mut p in parts {
                merged.append(&mut p);
            }
            merged
        } else {
            let mut out = Vec::new();
            for (gid, &f) in paf[..n].iter().enumerate() {
                let pid = f & PARENT_MASK;
                if pid != PARENT_MASK && (pid as usize) < m && state[pid as usize] == 2 {
                    out.push(gid as u32);
                }
            }
            out
        }
    }

    pub fn collect_dir_descendant_ids(&self, full_dir_path: &str) -> Vec<u32> {
        let Some(root_did) = self.find_dir_id_by_path(full_dir_path) else {
            return Vec::new();
        };
        self.collect_dir_descendant_ids_from_roots(&[root_did])
    }

    fn resolve_dir_ids_batch(&self, clean_dir_candidates: &[&str]) -> Vec<(u32, usize)> {
        self.resolve_dir_ids_batch_inner(clean_dir_candidates, true)
    }

    fn resolve_dir_ids_batch_inner(
        &self,
        clean_dir_candidates: &[&str],
        parallel: bool,
    ) -> Vec<(u32, usize)> {
        if clean_dir_candidates.is_empty() {
            return Vec::new();
        }
        let (dp, dno, dnb) = self.dir_slices();
        let m = dp.len();
        if m == 0 {
            return Vec::new();
        }

        struct DirCand {
            orig_idx: usize,
            clean: String,
            clean_lower: Option<String>,
        }
        let mut cands = Vec::with_capacity(clean_dir_candidates.len());
        let mut leaf_map: HashMap<Vec<u8>, Vec<usize>> = HashMap::new();
        let mut min_leaf_len = usize::MAX;
        let mut max_leaf_len = 0usize;

        for (orig_idx, raw) in clean_dir_candidates.iter().enumerate() {
            let mut clean = crate::overlay::normalize_win_path(raw);
            if clean.len() == 3 && clean.as_bytes()[1] == b':' && clean.ends_with('\\') {
                clean.pop();
            }
            if clean.is_empty() || !self.dir_path_may_exist(&clean) {
                continue;
            }
            let leaf = clean.rsplit('\\').next().unwrap_or(&clean);
            if leaf.is_empty() {
                continue;
            }
            let leaf_bytes_lower: Vec<u8> = leaf.as_bytes().iter().map(u8::to_ascii_lowercase).collect();
            min_leaf_len = min_leaf_len.min(leaf_bytes_lower.len());
            max_leaf_len = max_leaf_len.max(leaf_bytes_lower.len());
            let clean_lower = if clean.is_ascii() {
                None
            } else {
                Some(clean.to_lowercase())
            };
            let idx = cands.len();
            cands.push(DirCand {
                orig_idx,
                clean,
                clean_lower,
            });
            leaf_map.entry(leaf_bytes_lower).or_default().push(idx);
        }

        if leaf_map.is_empty() {
            return Vec::new();
        }

        let scan_dir_range = |start: usize, end: usize| -> Vec<(u32, usize)> {
            let mut hits = Vec::new();
            let mut leaf_buf = Vec::with_capacity(max_leaf_len.min(260));
            let mut dir_buf = String::with_capacity(260);
            for d in start..end {
                let s = dno[d] as usize;
                let e = dno[d + 1] as usize;
                let len = e - s;
                if len < min_leaf_len || len > max_leaf_len {
                    continue;
                }
                leaf_buf.clear();
                leaf_buf.extend(dnb[s..e].iter().map(u8::to_ascii_lowercase));
                if let Some(bucket) = leaf_map.get(leaf_buf.as_slice()) {
                    self.reconstruct_dir_path(d as u32, &mut dir_buf);
                    let mut dir_buf_lower: Option<String> = None;
                    for &ci in bucket {
                        let cand = &cands[ci];
                        let eq = match &cand.clean_lower {
                            None => dir_buf.eq_ignore_ascii_case(&cand.clean),
                            Some(cl) => {
                                let dbl =
                                    dir_buf_lower.get_or_insert_with(|| dir_buf.to_lowercase());
                                dbl == cl
                            }
                        };
                        if eq {
                            hits.push((d as u32, cand.orig_idx));
                        }
                    }
                }
            }
            hits
        };

        if parallel && m >= 65_536 {
            let chunk = 65_536usize;
            let num_chunks = m.div_ceil(chunk);
            (0..num_chunks)
                .into_par_iter()
                .flat_map_iter(|c| {
                    let s = c * chunk;
                    let e = (s + chunk).min(m);
                    scan_dir_range(s, e)
                })
                .collect()
        } else {
            scan_dir_range(0, m)
        }
    }

    pub fn collect_dir_descendant_ids_batch(&self, clean_dir_candidates: &[&str]) -> Vec<u32> {
        let mut matched_root_dids: Vec<u32> = self
            .resolve_dir_ids_batch(clean_dir_candidates)
            .into_iter()
            .map(|(did, _)| did)
            .collect();
        if matched_root_dids.is_empty() {
            return Vec::new();
        }
        matched_root_dids.sort_unstable();
        matched_root_dids.dedup();
        self.collect_dir_descendant_ids_from_roots(&matched_root_dids)
    }

    /// Returns direct child base entry IDs for each directory in `clean_dirs`
    /// in a single parallel pass over `paf`.
    pub fn collect_direct_children_batch(&self, clean_dirs: &[&str]) -> Vec<Vec<u32>> {
        let mut out = vec![Vec::new(); clean_dirs.len()];
        if clean_dirs.is_empty() {
            return out;
        }
        let matches = self.resolve_dir_ids_batch(clean_dirs);
        if matches.is_empty() {
            return out;
        }
        let (dp, _, _) = self.dir_slices();
        let m = dp.len();
        let mut did_bits = vec![0u8; m.div_ceil(8)];
        let mut did_to_slots: HashMap<u32, Vec<usize>> = HashMap::with_capacity(matches.len());
        for (did, slot) in matches {
            let di = did as usize;
            if di < m {
                did_bits[di >> 3] |= 1u8 << (di & 7);
                did_to_slots.entry(did).or_default().push(slot);
            }
        }

        let paf = self.paf_slice();
        let n = self.header.num_entries();
        let pairs: Vec<(u32, u32)> = if n >= 200_000 {
            let chunk = 262_144usize;
            let num_chunks = n.div_ceil(chunk);
            (0..num_chunks)
                .into_par_iter()
                .flat_map_iter(|c| {
                    let s = c * chunk;
                    let e = (s + chunk).min(n);
                    let mut local = Vec::new();
                    for (off, &f) in paf[s..e].iter().enumerate() {
                        let pid = f & PARENT_MASK;
                        let pi = pid as usize;
                        if pi < m && (did_bits[pi >> 3] & (1u8 << (pi & 7))) != 0 {
                            local.push((pid, (s + off) as u32));
                        }
                    }
                    local
                })
                .collect()
        } else {
            let mut local = Vec::new();
            for (gid, &f) in paf[..n].iter().enumerate() {
                let pid = f & PARENT_MASK;
                let pi = pid as usize;
                if pi < m && (did_bits[pi >> 3] & (1u8 << (pi & 7))) != 0 {
                    local.push((pid, gid as u32));
                }
            }
            local
        };

        for (pid, gid) in pairs {
            if let Some(slots) = did_to_slots.get(&pid) {
                for &slot in slots {
                    out[slot].push(gid);
                }
            }
        }
        out
    }

    /// Collects non-deleted direct child metadata & decoded names for `clean_dirs` using a single
    /// sequential scan over `paf` and decompressing each touched name block at most once.
    pub fn collect_direct_children_info_batch(
        &self,
        clean_dirs: &[&str],
        is_deleted: impl Fn(usize) -> bool + Sync,
    ) -> Vec<Vec<DirectChildInfo>> {
        let mut out = vec![Vec::new(); clean_dirs.len()];
        if clean_dirs.is_empty() {
            return out;
        }
        let matches = self.resolve_dir_ids_batch(clean_dirs);
        if matches.is_empty() {
            return out;
        }
        let (dp, _, _) = self.dir_slices();
        let m = dp.len();
        let mut did_bits = vec![0u8; m.div_ceil(8)];
        let mut did_to_slots: HashMap<u32, Vec<usize>> = HashMap::with_capacity(matches.len());
        for (did, slot) in matches {
            let di = did as usize;
            if di < m {
                did_bits[di >> 3] |= 1u8 << (di & 7);
                did_to_slots.entry(did).or_default().push(slot);
            }
        }

        let paf = self.paf_slice();
        let mtimes = self.mtime_sec_slice();
        let n = self.header.num_entries().min(paf.len()).min(mtimes.len());
        let items: Vec<(u32, u32)> = if n >= 200_000 {
            let chunk = 262_144usize;
            let num_chunks = n.div_ceil(chunk);
            let parts: Vec<Vec<(u32, u32)>> = (0..num_chunks)
                .into_par_iter()
                .map(|c| {
                    let s = c * chunk;
                    let e = (s + chunk).min(n);
                    let mut local = Vec::new();
                    for (off, &f) in paf[s..e].iter().enumerate() {
                        let pid = f & PARENT_MASK;
                        let pi = pid as usize;
                        let gid = s + off;
                        if pi < m
                            && (did_bits[pi >> 3] & (1u8 << (pi & 7))) != 0
                            && !is_deleted(gid)
                        {
                            local.push((gid as u32, pid));
                        }
                    }
                    local
                })
                .collect();
            let total_len: usize = parts.iter().map(Vec::len).sum();
            let mut merged = Vec::with_capacity(total_len);
            for mut p in parts {
                merged.append(&mut p);
            }
            merged
        } else {
            let mut local = Vec::new();
            for (gid, &f) in paf[..n].iter().enumerate() {
                let pid = f & PARENT_MASK;
                let pi = pid as usize;
                if pi < m && (did_bits[pi >> 3] & (1u8 << (pi & 7))) != 0 && !is_deleted(gid) {
                    local.push((gid as u32, pid));
                }
            }
            local
        };
        if items.is_empty() {
            return out;
        }

        // Already ordered by ascending `gid` from sequential scan above.
        let mut decomp = zstd::bulk::Decompressor::new().unwrap();
        let mut raw = Vec::with_capacity(32 * 1024);
        let mut cur_block = usize::MAX;
        let mut cur_local = 0usize;
        let mut cur_pos = 0usize;

        for (gid, pid) in items {
            let gi = gid as usize;
            let b_idx = gi / BLOCK_SIZE;
            let target_local = gi % BLOCK_SIZE;
            if b_idx != cur_block {
                self.decompress_block_into(b_idx, &mut decomp, &mut raw);
                cur_block = b_idx;
                cur_local = 0;
                cur_pos = 0;
            }
            while cur_local < target_local {
                if let Some(rel) = memchr::memchr(0, &raw[cur_pos..]) {
                    cur_pos += rel + 1;
                    cur_local += 1;
                } else {
                    cur_pos = raw.len();
                    break;
                }
            }
            let name = if cur_local == target_local && cur_pos < raw.len() {
                let end = memchr::memchr(0, &raw[cur_pos..])
                    .map_or(raw.len(), |rel| cur_pos + rel);
                let s = String::from_utf8_lossy(&raw[cur_pos..end]).into_owned();
                cur_pos = (end + 1).min(raw.len());
                cur_local += 1;
                s
            } else {
                String::new()
            };
            if name.is_empty() {
                continue;
            }
            let info = DirectChildInfo {
                base_gid: gid,
                name,
                is_dir: (paf[gi] & FLAG_IS_DIR) != 0,
                size: self.entry_size(gi),
                mtime_sec: mtimes[gi],
            };
            if let Some(slots) = did_to_slots.get(&pid) {
                if slots.len() == 1 {
                    out[slots[0]].push(info);
                } else {
                    for &slot in slots {
                        out[slot].push(info.clone());
                    }
                }
            }
        }
        out
    }

    #[inline]
    pub fn dir_parent_id(&self, dir_id: u32) -> Option<u32> {
        let (dp, _, _) = self.dir_slices();
        let p = *dp.get(dir_id as usize)?;
        if p == u32::MAX || p == dir_id {
            None
        } else {
            Some(p)
        }
    }

    pub fn reconstruct_dir_paths_by_ids(&self, dir_ids: &[u32]) -> Vec<String> {
        let mut out = Vec::with_capacity(dir_ids.len());
        let mut buf = String::with_capacity(260);
        for &did in dir_ids {
            self.reconstruct_dir_path(did, &mut buf);
            if !buf.is_empty() {
                out.push(buf.clone());
            }
        }
        out
    }

    /// Computes compact per-directory base summaries for one or more drive letters (`C`..`Z`)
    /// in a single sequential pass over `paf` and the directory table.
    pub fn collect_drives_dir_summaries(
        &self,
        drives: &[char],
        now_unix_sec: u32,
        is_deleted: impl Fn(usize) -> bool,
    ) -> HashMap<char, DriveDirBaseSummary> {
        let base_sig = self.snapshot_signature();
        let mut target_drives: Vec<char> = Vec::with_capacity(drives.len());
        let mut slot_table = [u8::MAX; 26];
        for &ch in drives {
            let up = ch.to_ascii_uppercase();
            if up.is_ascii_alphabetic() {
                let idx = (up as u8 - b'A') as usize;
                if slot_table[idx] == u8::MAX && target_drives.len() < 26 {
                    slot_table[idx] = target_drives.len() as u8;
                    target_drives.push(up);
                }
            }
        }
        let mut out: HashMap<char, DriveDirBaseSummary> =
            HashMap::with_capacity(target_drives.len());
        if target_drives.is_empty() {
            return out;
        }
        let (dp, dno, dnb) = self.dir_slices();
        let m = dp.len();
        if m == 0 {
            for &drv in &target_drives {
                out.insert(
                    drv,
                    DriveDirBaseSummary {
                        dirs: HashMap::new(),
                        base_sig,
                    },
                );
            }
            return out;
        }

        const UNVISITED: u8 = 254;
        const VISITING: u8 = 253;
        const OTHER: u8 = u8::MAX;
        let num_targets = target_drives.len() as u8;
        let mut drive_slot = vec![UNVISITED; m];
        let mut hashes = vec![(0u64, 0u64); m];
        let mut chain: Vec<u32> = Vec::with_capacity(64);

        for d in 0..m {
            let st = drive_slot[d];
            if st < num_targets || st == OTHER {
                continue;
            }
            chain.clear();
            let mut cur = d as u32;
            let (matched_slot, mut cur_hash) = loop {
                let ci = cur as usize;
                if ci >= m {
                    break (OTHER, (0, 0));
                }
                let cst = drive_slot[ci];
                if cst < num_targets {
                    break (cst, hashes[ci]);
                }
                if cst == OTHER || cst == VISITING {
                    break (OTHER, (0, 0));
                }
                drive_slot[ci] = VISITING;
                chain.push(cur);
                let p = dp[ci];
                if p == u32::MAX || p == cur {
                    let s = dno[ci] as usize;
                    let e = dno[ci + 1] as usize;
                    let leaf = if s <= e && e <= dnb.len() {
                        &dnb[s..e]
                    } else {
                        b""
                    };
                    if leaf.len() == 2 && leaf[1] == b':' && leaf[0].is_ascii_alphabetic() {
                        let slot = slot_table[(leaf[0].to_ascii_uppercase() - b'A') as usize];
                        if slot < num_targets {
                            break (slot, PATH_HASH128_INIT);
                        }
                    }
                    break (OTHER, (0, 0));
                }
                cur = p;
            };

            if matched_slot == OTHER {
                for &node in &chain {
                    drive_slot[node as usize] = OTHER;
                }
            } else {
                for &node in chain.iter().rev() {
                    let ni = node as usize;
                    let s = dno[ni] as usize;
                    let e = dno[ni + 1] as usize;
                    let leaf_str = if s <= e && e <= dnb.len() {
                        std::str::from_utf8(&dnb[s..e]).unwrap_or("")
                    } else {
                        ""
                    };
                    cur_hash = path_hash128_step(cur_hash, leaf_str);
                    hashes[ni] = cur_hash;
                    drive_slot[ni] = matched_slot;
                }
            }
        }

        let mut counts = vec![0u32; m];
        let mut max_mtime = vec![0u32; m];
        let paf = self.paf_slice();
        let mtimes = self.mtime_sec_slice();
        let n = self.header.num_entries().min(paf.len()).min(mtimes.len());
        let valid_upper = if now_unix_sec > 0 {
            now_unix_sec.saturating_add(300)
        } else {
            u32::MAX
        };

        for gid in 0..n {
            let pid = paf[gid] & PARENT_MASK;
            let pi = pid as usize;
            if pi < m && drive_slot[pi] < num_targets && !is_deleted(gid) {
                counts[pi] = counts[pi].saturating_add(1);
                let mt = mtimes[gid];
                if mt <= valid_upper && mt > max_mtime[pi] {
                    max_mtime[pi] = mt;
                }
            }
        }

        let mut per_drive_caps = vec![0usize; target_drives.len()];
        for &sl in &drive_slot {
            if sl < num_targets {
                per_drive_caps[sl as usize] += 1;
            }
        }
        type DirSummaryMap = HashMap<(u64, u64), (u32, u32, u32)>;
        let mut maps: Vec<DirSummaryMap> = per_drive_caps
            .into_iter()
            .map(HashMap::with_capacity)
            .collect();
        for d in 0..m {
            let sl = drive_slot[d];
            if sl < num_targets {
                maps[sl as usize].insert(hashes[d], (d as u32, counts[d], max_mtime[d]));
            }
        }
        for (drv, dirs) in target_drives.into_iter().zip(maps) {
            out.insert(drv, DriveDirBaseSummary { dirs, base_sig });
        }
        out
    }

    /// Computes a compact per-directory base summary for a drive letter (`C`..`Z`):
    /// maps 128-bit case-insensitive dir path hash -> `(dir_id, direct_child_count, max_child_mtime_sec)`.
    pub fn collect_drive_dir_summary(
        &self,
        drive: char,
        now_unix_sec: u32,
        is_deleted: impl Fn(usize) -> bool,
    ) -> DriveDirBaseSummary {
        let up = drive.to_ascii_uppercase();
        let base_sig = self.snapshot_signature();
        self.collect_drives_dir_summaries(&[up], now_unix_sec, is_deleted)
            .remove(&up)
            .unwrap_or(DriveDirBaseSummary {
                dirs: HashMap::new(),
                base_sig,
            })
    }

    pub fn resolve_remove_base_ids(&self, clean_path: &str, hint_is_dir: bool) -> (Vec<u32>, bool) {
        let mut ids = self.find_all_entry_ids_by_path(clean_path);
        if !hint_is_dir && !ids.is_empty() && !ids.iter().any(|&gid| self.is_entry_dir(gid as usize)) {
            return (ids, false);
        }
        let root_did = self.find_dir_id_by_path(clean_path);
        let is_base_dir = hint_is_dir
            || root_did.is_some()
            || ids.iter().any(|&gid| self.is_entry_dir(gid as usize));
        if let Some(did) = root_did {
            ids.extend(self.collect_dir_descendant_ids_from_roots(&[did]));
        }
        if ids.len() > 1 {
            ids.sort_unstable();
            ids.dedup();
        }
        (ids, is_base_dir)
    }

    pub fn private_heap_estimate_bytes(&self) -> usize {
        let bloom_bytes = self
            .dir_path_filter
            .get()
            .and_then(Option::as_ref)
            .map_or(0, |f| f.bits.len() * 8);
        let base = self.exts.memory_bytes()
            + self.block_offsets.len() * 8
            + self.raw_block_lens.len() * 4
            + self.trigram_keys.len() * 4
            + self.trigram_spans.len() * 8
            + self.ext_post_spans.len() * 8
            + bloom_bytes;
        base + self.ram.as_ref().map_or(0, InRamData::heap_bytes)
    }

    #[inline]
    fn paf_slice(&self) -> &[u32] {
        match &self.ram {
            Some(r) => &r.parent_and_flags,
            None => self
                .mmap
                .slice_u32(self.header.parent_and_flags_off(), self.header.num_entries()),
        }
    }

    #[inline]
    fn ext_id_slice(&self) -> &[u16] {
        match &self.ram {
            Some(r) => &r.ext_id,
            None => self
                .mmap
                .slice_u16(self.header.ext_id_off(), self.header.num_entries()),
        }
    }

    #[inline]
    fn size_compact_slice(&self) -> &[u32] {
        match &self.ram {
            Some(r) => &r.size_compact,
            None => self
                .mmap
                .slice_u32(self.header.size_compact_off(), self.header.num_entries()),
        }
    }

    #[inline]
    fn size_overflow_slice(&self) -> &[u64] {
        match &self.ram {
            Some(r) => &r.size_overflow,
            None => self.mmap.slice_u64(
                self.header.size_overflow_off(),
                self.header.num_overflow_sizes(),
            ),
        }
    }

    #[inline]
    fn mtime_sec_slice(&self) -> &[u32] {
        match &self.ram {
            Some(r) => &r.mtime_sec,
            None => self
                .mmap
                .slice_u32(self.header.mtime_sec_off(), self.header.num_entries()),
        }
    }

    #[inline]
    fn names_blob_slice(&self) -> &[u8] {
        match &self.ram {
            Some(r) => &r.names_zstd_blob,
            None => self.mmap.slice_bytes(
                self.header.names_blob_off(),
                self.header.names_blob_len() as usize,
            ),
        }
    }

    #[inline]
    fn entry_size(&self, idx: usize) -> Option<u64> {
        let paf = self.paf_slice();
        if idx >= paf.len() {
            return None;
        }
        let f = paf[idx];
        if (f & FLAG_SIZE_UNKNOWN) != 0 {
            return None;
        }
        let sc = *self.size_compact_slice().get(idx)?;
        if (f & FLAG_SIZE_OVERFLOW) != 0 {
            self.size_overflow_slice().get(sc as usize).copied()
        } else {
            Some(sc as u64)
        }
    }

    fn dir_slices(&self) -> (&[u32], &[u32], &[u8]) {
        match &self.ram {
            Some(r) => (
                &r.dirs.dir_parent,
                &r.dirs.dir_name_offsets,
                &r.dirs.dir_name_bytes,
            ),
            None => {
                let m = self.header.num_dirs();
                (
                    self.mmap.slice_u32(self.header.dir_parent_off(), m),
                    self.mmap.slice_u32(self.header.dir_name_offsets_off(), m + 1),
                    self.mmap
                        .slice_bytes(self.header.dir_name_bytes_off(), self.header.dir_name_bytes_len()),
                )
            }
        }
    }

    fn dir_sizes_slice(&self) -> &[u64] {
        match &self.ram {
            Some(r) => &r.dirs.dir_sizes,
            None => self
                .mmap
                .slice_u64(self.header.dir_sizes_off(), self.header.num_dirs()),
        }
    }

    fn reconstruct_dir_path(&self, dir_id: u32, out: &mut String) {
        out.clear();
        let (dp, dno, dnb) = self.dir_slices();
        if dir_id as usize >= dp.len() {
            return;
        }
        let mut stack = [0u32; 256];
        let mut depth = 0usize;
        let mut cur = dir_id;
        while (cur as usize) < dp.len() && depth < stack.len() {
            stack[depth] = cur;
            depth += 1;
            let p = dp[cur as usize];
            if p == u32::MAX || p == cur {
                break;
            }
            cur = p;
        }
        for idx in (0..depth).rev() {
            if !out.is_empty() {
                out.push('\\');
            }
            let d = stack[idx] as usize;
            if d + 1 >= dno.len() {
                continue;
            }
            let s = dno[d] as usize;
            let e = dno[d + 1] as usize;
            if s <= e && e <= dnb.len() {
                out.push_str(std::str::from_utf8(&dnb[s..e]).unwrap_or(""));
            }
        }
    }

    fn decompress_block_into(
        &self,
        b_idx: usize,
        decomp: &mut zstd::bulk::Decompressor<'_>,
        out: &mut Vec<u8>,
    ) {
        if b_idx + 1 >= self.block_offsets.len() || b_idx >= self.raw_block_lens.len() {
            out.clear();
            return;
        }
        let s = self.block_offsets[b_idx] as usize;
        let e = self.block_offsets[b_idx + 1] as usize;
        let blob = self.names_blob_slice();
        if s > e || e > blob.len() {
            out.clear();
            return;
        }
        let src = &blob[s..e];
        out.resize(self.raw_block_lens[b_idx] as usize, 0);
        match decomp.decompress_to_buffer(src, out) {
            Ok(got) => out.truncate(got),
            Err(_) => out.clear(),
        }
    }

    fn decompress_block(&self, b_idx: usize) -> Vec<u8> {
        thread_local! {
            static TL_DECOMP: std::cell::RefCell<Option<zstd::bulk::Decompressor<'static>>> =
                const { std::cell::RefCell::new(None) };
        }
        let mut out = Vec::new();
        let handled = TL_DECOMP.with(|cell| {
            let Ok(mut slot) = cell.try_borrow_mut() else {
                return false;
            };
            let decomp = slot.get_or_insert_with(|| zstd::bulk::Decompressor::new().unwrap());
            self.decompress_block_into(b_idx, decomp, &mut out);
            true
        });
        if !handled {
            let mut decomp = zstd::bulk::Decompressor::new().unwrap();
            self.decompress_block_into(b_idx, &mut decomp, &mut out);
        }
        out
    }

    pub fn entry_size_and_is_dir(
        &self,
        entry_id: u32,
        overlay: Option<&DeltaSnapshot>,
    ) -> Option<(Option<u64>, bool)> {
        if (entry_id & DELTA_BIT) != 0 {
            let idx = (entry_id & !DELTA_BIT) as usize;
            let de = overlay?.added_get(idx)?;
            return Some((de.size, de.is_dir));
        }
        let gid = entry_id as usize;
        let paf = self.paf_slice();
        let f = *paf.get(gid)?;
        let is_dir = (f & FLAG_IS_DIR) != 0;
        let size = self.entry_size(gid);
        Some((size, is_dir))
    }

    fn fetch_name(&self, gid: usize) -> Vec<u8> {
        let b = gid / BLOCK_SIZE;
        let local = gid % BLOCK_SIZE;
        let blk = self.decompress_block(b);
        entry_name_from_block(&blk, local).to_vec()
    }

    pub fn materialize_entry(&self, entry_id: u32, overlay: Option<&DeltaSnapshot>) -> SearchHit {
        if (entry_id & DELTA_BIT) != 0 {
            let idx = (entry_id & !DELTA_BIT) as usize;
            if let Some(de) = overlay.and_then(|ov| ov.added_get(idx)) {
                return SearchHit {
                    name: de.name().to_string(),
                    path: de.parent_path().to_string(),
                    size: de.size,
                    mtime_sec: de.mtime_sec,
                    is_dir: de.is_dir,
                };
            }
            return SearchHit {
                name: String::new(),
                path: String::new(),
                size: None,
                mtime_sec: 0,
                is_dir: false,
            };
        }
        let gid = entry_id as usize;
        let paf = self.paf_slice();
        let mtimes = self.mtime_sec_slice();
        if gid >= paf.len() || gid >= mtimes.len() {
            return SearchHit {
                name: String::new(),
                path: String::new(),
                size: None,
                mtime_sec: 0,
                is_dir: false,
            };
        }
        let f = paf[gid];
        let pid = f & PARENT_MASK;
        let mut path = String::with_capacity(260);
        if pid != PARENT_MASK {
            self.reconstruct_dir_path(pid, &mut path);
        }
        let name = String::from_utf8_lossy(&self.fetch_name(gid)).into_owned();
        SearchHit {
            name,
            path,
            size: self.entry_size(gid),
            mtime_sec: mtimes[gid],
            is_dir: (f & FLAG_IS_DIR) != 0,
        }
    }

    fn compile_for_opts(&self, opts: &SearchOptions) -> CompiledExpr {
        let expr = parse_query_with_opts(&opts.query, opts);
        if let Some(ram) = &self.ram {
            compile_expr_with_opts(&expr, &ram.dirs, &self.exts, opts)
        } else if expr_needs_dir_table(&expr, opts) {
            let (dp, dno, dnb) = self.dir_slices();
            let tmp_dirs = DirTable {
                dir_parent: dp.to_vec(),
                dir_name_offsets: dno.to_vec(),
                dir_name_bytes: dnb.to_vec(),
                dir_sizes: Vec::new(),
            };
            compile_expr_with_opts(&expr, &tmp_dirs, &self.exts, opts)
        } else {
            let empty_dirs = DirTable {
                dir_parent: Vec::new(),
                dir_name_offsets: Vec::new(),
                dir_name_bytes: Vec::new(),
                dir_sizes: Vec::new(),
            };
            compile_expr_with_opts(&expr, &empty_dirs, &self.exts, opts)
        }
    }

    fn lookup_trigram_span(&self, t: u32) -> Option<(u64, usize)> {
        let idx = self.trigram_keys.binary_search(&t).ok()?;
        let span = self.trigram_spans[idx];
        let off = span & 0xFFFF_FFFF;
        let len = (span >> 32) as usize;
        Some((off, len))
    }

    fn eval_plan(
        &self,
        plan: &TrigramPlan,
        dh_opt: &mut Option<(&DirectHandle, &mut AlignedBuf)>,
        ssd_bytes: &mut u64,
    ) -> Option<Vec<u16>> {
        match plan {
            TrigramPlan::FullScan => None,
            TrigramPlan::Empty => Some(Vec::new()),
            TrigramPlan::ExtIds(ids) => {
                let blob_base = self.header.ext_post_blob_off();
                let mut acc: Vec<u16> = Vec::new();
                let mut tmp_dec = Vec::new();
                let mut tmp_u = Vec::new();
                for &eid in ids {
                    let idx = eid as usize;
                    if idx >= self.ext_post_spans.len() {
                        continue;
                    }
                    let span = self.ext_post_spans[idx];
                    let off = span & 0xFFFF_FFFF;
                    let len = (span >> 32) as usize;
                    if len == 0 {
                        continue;
                    }
                    if let Some((dh, buf)) = dh_opt.as_mut() {
                        if let Ok((bytes, r)) = dh.read_unbuffered(blob_base + off, len, buf) {
                            *ssd_bytes += r;
                            decode_delta_u16(bytes, &mut tmp_dec);
                        } else {
                            let bytes = self.mmap.slice_bytes(blob_base + off, len);
                            decode_delta_u16(bytes, &mut tmp_dec);
                        }
                    } else if let Some(ram) = &self.ram {
                        let bytes = &ram.ext_post_blob[off as usize..off as usize + len];
                        decode_delta_u16(bytes, &mut tmp_dec);
                    } else {
                        let bytes = self.mmap.slice_bytes(blob_base + off, len);
                        decode_delta_u16(bytes, &mut tmp_dec);
                    }
                    if acc.is_empty() {
                        std::mem::swap(&mut acc, &mut tmp_dec);
                    } else {
                        union_sorted_u16(&acc, &tmp_dec, &mut tmp_u);
                        std::mem::swap(&mut acc, &mut tmp_u);
                    }
                }
                Some(acc)
            }
            TrigramPlan::Trigrams(trigs) => {
                if trigs.is_empty() {
                    return None;
                }
                let mut spans = Vec::with_capacity(trigs.len());
                for &t in trigs {
                    match self.lookup_trigram_span(t) {
                        Some(sp) => spans.push(sp),
                        None => return Some(Vec::new()),
                    }
                }
                spans.sort_unstable_by_key(|&(_, len)| len);
                let blob_base = self.header.trigram_postings_off();
                let mut acc = Vec::new();
                let mut tmp_dec = Vec::new();
                let mut tmp_i = Vec::new();
                for (idx, (off, len)) in spans.into_iter().enumerate() {
                    if let Some((dh, buf)) = dh_opt.as_mut() {
                        if let Ok((bytes, r)) = dh.read_unbuffered(blob_base + off, len, buf) {
                            *ssd_bytes += r;
                            decode_delta_u16(bytes, &mut tmp_dec);
                        } else {
                            let bytes = self.mmap.slice_bytes(blob_base + off, len);
                            decode_delta_u16(bytes, &mut tmp_dec);
                        }
                    } else if let Some(ram) = &self.ram {
                        let bytes = &ram.trigram_postings[off as usize..off as usize + len];
                        decode_delta_u16(bytes, &mut tmp_dec);
                    } else {
                        let bytes = self.mmap.slice_bytes(blob_base + off, len);
                        decode_delta_u16(bytes, &mut tmp_dec);
                    }
                    if idx == 0 {
                        std::mem::swap(&mut acc, &mut tmp_dec);
                    } else {
                        intersect_sorted_u16(&acc, &tmp_dec, &mut tmp_i);
                        std::mem::swap(&mut acc, &mut tmp_i);
                    }
                    if acc.is_empty() {
                        return Some(Vec::new());
                    }
                }
                Some(acc)
            }
            TrigramPlan::And(parts) => {
                let mut cur: Option<Vec<u16>> = None;
                let mut tmp_i = Vec::new();
                for p in parts {
                    if let Some(list) = self.eval_plan(p, dh_opt, ssd_bytes) {
                        if list.is_empty() {
                            return Some(Vec::new());
                        }
                        match &mut cur {
                            None => cur = Some(list),
                            Some(prev) => {
                                intersect_sorted_u16(prev, &list, &mut tmp_i);
                                std::mem::swap(prev, &mut tmp_i);
                                if prev.is_empty() {
                                    return Some(Vec::new());
                                }
                            }
                        }
                    }
                }
                cur
            }
            TrigramPlan::Or(parts) => {
                let mut acc = Vec::new();
                let mut tmp_u = Vec::new();
                for p in parts {
                    match self.eval_plan(p, dh_opt, ssd_bytes) {
                        None => return None,
                        Some(list) => {
                            if acc.is_empty() {
                                acc = list;
                            } else if !list.is_empty() {
                                union_sorted_u16(&acc, &list, &mut tmp_u);
                                std::mem::swap(&mut acc, &mut tmp_u);
                            }
                        }
                    }
                }
                Some(acc)
            }
        }
    }

    pub fn search(&self, opts: &SearchOptions, overlay: Option<&DeltaSnapshot>) -> SearchStats {
        let t0 = Instant::now();
        let cold_ssd = self.mode == StorageMode::SsdDirectCold;
        let compiled = self.compile_for_opts(opts);
        let nb = self.header.num_blocks();

        if let Some(ef) = as_entry_filter(&compiled) {
            let (total_hits, total_size_bytes, hits, ssd_bytes_read) =
                self.empty_query_fast_path(opts, ef, overlay, cold_ssd);
            return SearchStats {
                total_hits,
                total_size_bytes,
                hits,
                elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                blocks_scanned: 0,
                blocks_total: nb,
                ssd_bytes_read,
            };
        }

        let keep_limit = opts.offset.saturating_add(opts.limit);
        let (total_hits, total_size_bytes, keys, blocks_scanned, ssd_bytes_read) = self
            .run_compiled_query(&compiled, opts, keep_limit, overlay, cold_ssd, None)
            .unwrap_or((0, 0, Vec::new(), 0, 0));

        let paged: Vec<HitKey> = if opts.limit == 0 || opts.offset >= keys.len() {
            Vec::new()
        } else {
            let end = opts.offset.saturating_add(opts.limit).min(keys.len());
            keys[opts.offset..end].to_vec()
        };
        let hits = self.materialize_hits(&paged, overlay);
        SearchStats {
            total_hits,
            total_size_bytes,
            hits,
            elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
            blocks_scanned,
            blocks_total: nb,
            ssd_bytes_read,
        }
    }

    /// Virtual-scrolling search for GUI: returns `AllById` (0 allocation) for
    /// empty `Name ASC/DESC` queries without `folders_first`, or up to `max_id_cap`
    /// sorted entry IDs so the virtual ListView can scroll through large result sets.
    pub fn search_virtual(
        &self,
        opts: &SearchOptions,
        max_id_cap: usize,
        overlay: Option<&DeltaSnapshot>,
    ) -> VirtualSearchResult {
        self.search_virtual_cancellable(opts, max_id_cap, overlay, None)
            .expect("non-cancellable search cannot cancel")
    }

    pub fn search_virtual_cancellable(
        &self,
        opts: &SearchOptions,
        max_id_cap: usize,
        overlay: Option<&DeltaSnapshot>,
        cancel: Option<(&AtomicU64, u64)>,
    ) -> Option<VirtualSearchResult> {
        if is_cancelled(cancel) {
            return None;
        }
        let t0 = Instant::now();
        let nb = self.header.num_blocks();
        let n = self.header.num_entries();
        let compiled = self.compile_for_opts(opts);
        if is_cancelled(cancel) {
            return None;
        }

        let ef_opt = as_entry_filter(&compiled);
        if ef_opt == Some(EntryFilter::All)
            && opts.sort == SortKey::Name
            && !opts.folders_first
            && overlay.is_none_or(|o| !o.has_live_added() && o.deleted_count() == 0)
        {
            return Some(VirtualSearchResult {
                backing: VirtualBacking::AllById {
                    total: n,
                    ascending: opts.ascending,
                },
                total_hits: n,
                elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                blocks_scanned: 0,
                blocks_total: nb,
                ssd_bytes_read: 0,
            });
        }

        let mut virtual_opts = opts.clone();
        virtual_opts.offset = 0;
        virtual_opts.limit = max_id_cap;
        virtual_opts.compute_total_size = false;

        if let Some(ef) = ef_opt {
            let (total_hits, _, keys, ssd_bytes_read) =
                self.empty_query_keys_fast(&virtual_opts, ef, overlay, false, cancel)?;
            if is_cancelled(cancel) {
                return None;
            }
            let ids = keys.into_iter().map(|k| k.id).collect();
            return Some(VirtualSearchResult {
                backing: VirtualBacking::HitIds(ids),
                total_hits,
                elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                blocks_scanned: 0,
                blocks_total: nb,
                ssd_bytes_read,
            });
        }

        let (total_hits, _, keys, blocks_scanned, ssd_bytes_read) =
            self.run_compiled_query(&compiled, &virtual_opts, max_id_cap, overlay, false, cancel)?;
        if is_cancelled(cancel) {
            return None;
        }
        let ids = keys.into_iter().map(|k| k.id).collect();
        Some(VirtualSearchResult {
            backing: VirtualBacking::HitIds(ids),
            total_hits,
            elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
            blocks_scanned,
            blocks_total: nb,
            ssd_bytes_read,
        })
    }

    fn get_dir_ranks(&self) -> &[u32] {
        self.dir_rank.get_or_init(|| self.build_dir_ranks())
    }

    fn build_dir_ranks(&self) -> Vec<u32> {
        let (dp, dno, dnb) = self.dir_slices();
        let m = dp.len();
        if m == 0 {
            return Vec::new();
        }
        let mut roots = Vec::new();
        let mut counts = vec![0u32; m];
        for (d, &p) in dp.iter().enumerate() {
            if (p as usize) >= m || p == d as u32 {
                roots.push(d as u32);
            } else {
                counts[p as usize] += 1;
            }
        }
        let mut offsets = Vec::with_capacity(m + 1);
        let mut sum = 0u32;
        offsets.push(0);
        for &c in &counts {
            sum += c;
            offsets.push(sum);
        }
        let mut cursor = offsets[..m].to_vec();
        let mut children = vec![0u32; sum as usize];
        for (d, &p) in dp.iter().enumerate() {
            if (p as usize) < m && p != d as u32 {
                let pos = cursor[p as usize] as usize;
                children[pos] = d as u32;
                cursor[p as usize] += 1;
            }
        }
        roots.par_sort_unstable_by(|&a, &b| {
            let sa = &dnb[dno[a as usize] as usize..dno[a as usize + 1] as usize];
            let sb = &dnb[dno[b as usize] as usize..dno[b as usize + 1] as usize];
            cmp_ascii_ci(sa, sb).then_with(|| a.cmp(&b))
        });

        let mut slices: Vec<&mut [u32]> = Vec::new();
        let mut rest = children.as_mut_slice();
        let mut prev_end = 0usize;
        for p in 0..m {
            let s = offsets[p] as usize;
            let e = offsets[p + 1] as usize;
            if e - s > 1 {
                let skip = s - prev_end;
                let (_, tail) = rest.split_at_mut(skip);
                let (chunk, after) = tail.split_at_mut(e - s);
                slices.push(chunk);
                rest = after;
                prev_end = e;
            }
        }
        slices.into_par_iter().for_each(|slice| {
            slice.sort_unstable_by(|&a, &b| {
                let sa = &dnb[dno[a as usize] as usize..dno[a as usize + 1] as usize];
                let sb = &dnb[dno[b as usize] as usize..dno[b as usize + 1] as usize];
                cmp_ascii_ci(sa, sb).then_with(|| a.cmp(&b))
            });
        });

        let mut ranks = vec![0u32; m];
        let mut stack: Vec<u32> = Vec::with_capacity(roots.len() + 64);
        for &r in roots.iter().rev() {
            stack.push(r);
        }
        let mut next_rank = 1u32;
        while let Some(d) = stack.pop() {
            let di = d as usize;
            if ranks[di] != 0 {
                continue;
            }
            ranks[di] = next_rank;
            next_rank += 1;
            let s = offsets[di] as usize;
            let e = offsets[di + 1] as usize;
            for &ch in children[s..e].iter().rev() {
                if ranks[ch as usize] == 0 {
                    stack.push(ch);
                }
            }
        }
        for r in &mut ranks {
            if *r == 0 {
                *r = next_rank;
                next_rank += 1;
            }
        }
        ranks
    }

    fn run_compiled_query(
        &self,
        compiled: &CompiledExpr,
        opts: &SearchOptions,
        keep_limit: usize,
        overlay: Option<&DeltaSnapshot>,
        cold_ssd: bool,
        cancel: Option<(&AtomicU64, u64)>,
    ) -> Option<(usize, u64, Vec<HitKey>, usize, u64)> {
        if is_cancelled(cancel) {
            return None;
        }
        let max_valid = effective_max_valid_mtime(opts);
        let nb = self.header.num_blocks();
        let pinyin_active = opts.pinyin && expr_uses_pinyin(compiled);
        let plan = build_trigram_plan(compiled);
        let mut plan_ssd_bytes = 0u64;
        let mut cand_blocks_opt = if cold_ssd {
            if let Ok(dh) = DirectHandle::open(&self.path) {
                let mut buf = AlignedBuf::new(256 * 1024);
                let mut wrap = Some((&dh, &mut buf));
                self.eval_plan(&plan, &mut wrap, &mut plan_ssd_bytes)
            } else {
                let mut wrap = None;
                self.eval_plan(&plan, &mut wrap, &mut plan_ssd_bytes)
            }
        } else {
            let mut wrap = None;
            self.eval_plan(&plan, &mut wrap, &mut plan_ssd_bytes)
        };
        if is_cancelled(cancel) {
            return None;
        }

        let single_text =
            as_single_text_query(compiled).filter(|(s, asc)| is_byte_scan_safe(s, *asc));
        let single_ext = as_single_ext_query(compiled);
        let meta_only = !expr_needs_name_bytes(compiled);

        // Pre-prune 512-entry blocks via flat mtimes slice whenever a date filter constrains mtime.
        if !meta_only {
            if let Some((min_mt, max_mt)) = expr_required_mtime_bounds(compiled) {
                if min_mt.is_some() || max_mt.is_some() {
                    let mtimes = self.mtime_sec_slice();
                    let block_matches = |b: usize| -> bool {
                        let start = b * BLOCK_SIZE;
                        let end = (start + BLOCK_SIZE).min(mtimes.len());
                        mtimes[start..end].iter().any(|&mt| {
                            mt != 0
                                && !is_excluded_future_mtime(mt, opts, max_valid)
                                && min_mt.is_none_or(|lo| mt >= lo)
                                && max_mt.is_none_or(|hi| mt <= hi)
                        })
                    };
                    match &mut cand_blocks_opt {
                        Some(blocks) => blocks.retain(|&b| block_matches(b as usize)),
                        None if nb <= u16::MAX as usize => {
                            let filtered: Vec<u16> = (0..nb)
                                .into_par_iter()
                                .filter(|&b| block_matches(b))
                                .map(|b| b as u16)
                                .collect();
                            cand_blocks_opt = Some(filtered);
                        }
                        None => {}
                    }
                }
            }
        }

        let skip_pass1 = cand_blocks_opt.as_ref().is_some_and(Vec::is_empty);
        if skip_pass1 && !pinyin_active {
            let (total_hits, total_size, keys) =
                if overlay.is_some_and(DeltaSnapshot::has_live_added) {
                    self.finalize_acc(
                        ChunkAcc::new(opts, keep_limit),
                        compiled,
                        overlay,
                        opts,
                        keep_limit,
                        None,
                        max_valid,
                    )
                } else {
                    (0, 0, Vec::new())
                };
            return Some((total_hits, total_size, keys, 0, plan_ssd_bytes));
        }
        let dir_ranks = if opts.sort == SortKey::Path {
            Some(self.get_dir_ranks())
        } else {
            None
        };

        let ssd_bytes = AtomicU64::new(plan_ssd_bytes);
        let blob_base = self.header.names_blob_off();

        let (blocks_scanned, mut merged_acc) = match cand_blocks_opt {
            None => {
                if cold_ssd {
                    let mut groups = Vec::with_capacity(128);
                    let mut g_start = 0usize;
                    while g_start < nb {
                        let start_off = self.block_offsets[g_start];
                        let mut g_end = g_start + 1;
                        while g_end < nb
                            && (self.block_offsets[g_end + 1] - start_off) < 2 * 1024 * 1024
                        {
                            g_end += 1;
                        }
                        groups.push((g_start, g_end));
                        g_start = g_end;
                    }
                    let acc = groups
                        .into_par_iter()
                        .fold(
                            || {
                                (
                                    DirectHandle::open(&self.path).ok(),
                                    AlignedBuf::new(2 * 1024 * 1024 + 65536),
                                    None::<zstd::bulk::Decompressor<'_>>,
                                    Vec::<u8>::new(),
                                    ChunkAcc::new(opts, keep_limit),
                                    Vec::with_capacity(64),
                                )
                            },
                            |(dh_opt, mut io_buf, mut decomp_opt, mut raw_buf, mut acc, mut local_ids),
                             (bs, be)| {
                                if is_cancelled(cancel) {
                                    return (dh_opt, io_buf, decomp_opt, raw_buf, acc, local_ids);
                                }
                                let off_s = self.block_offsets[bs];
                                let off_e = self.block_offsets[be];
                                let need_len = (off_e.saturating_sub(off_s)) as usize;
                                let chunk_bytes: &[u8] = if let Some(ref dh) = dh_opt {
                                    match dh.read_unbuffered(blob_base + off_s, need_len, &mut io_buf)
                                    {
                                        Ok((bytes, read_bytes)) => {
                                            ssd_bytes.fetch_add(read_bytes, AtomicOrd::Relaxed);
                                            bytes
                                        }
                                        Err(_) => self.mmap.slice_bytes(blob_base + off_s, need_len),
                                    }
                                } else {
                                    self.mmap.slice_bytes(blob_base + off_s, need_len)
                                };
                                for b_idx in bs..be {
                                    if is_cancelled(cancel) {
                                        break;
                                    }
                                    let rel_s = (self.block_offsets[b_idx] - off_s) as usize;
                                    let rel_e = (self.block_offsets[b_idx + 1] - off_s) as usize;
                                    if rel_s > rel_e || rel_e > chunk_bytes.len() {
                                        continue;
                                    }
                                    let rlen = self.raw_block_lens[b_idx] as usize;
                                    let target_cap = rlen.max(32 * 1024);
                                    if raw_buf.capacity() < target_cap {
                                        raw_buf.reserve(target_cap - raw_buf.len());
                                    }
                                    raw_buf.resize(rlen, 0);
                                    let decomp = decomp_opt.get_or_insert_with(|| {
                                        zstd::bulk::Decompressor::new().unwrap()
                                    });
                                    let Ok(got) = decomp
                                        .decompress_to_buffer(&chunk_bytes[rel_s..rel_e], &mut raw_buf)
                                    else {
                                        raw_buf.clear();
                                        continue;
                                    };
                                    let raw = &raw_buf[..got];
                                    self.eval_block_dispatch(
                                        b_idx,
                                        raw,
                                        single_text,
                                        compiled,
                                        overlay,
                                        opts,
                                        dir_ranks,
                                        pinyin_active,
                                        max_valid,
                                        &mut local_ids,
                                        &mut acc,
                                    );
                                }
                                (dh_opt, io_buf, decomp_opt, raw_buf, acc, local_ids)
                            },
                        )
                        .map(|(_, _, _, _, acc, _)| acc)
                        .reduce(|| ChunkAcc::new(opts, keep_limit), |mut a, b| {
                            a.merge_from(b);
                            a
                        });
                    (nb, acc)
                } else {
                    let chunk_blocks = 128usize;
                    let num_chunks = nb.div_ceil(chunk_blocks);
                    let blob = self.names_blob_slice();
                    let acc = (0..num_chunks)
                        .into_par_iter()
                        .fold(
                            || {
                                (
                                    None::<zstd::bulk::Decompressor<'_>>,
                                    Vec::<u8>::new(),
                                    Vec::with_capacity(64),
                                    ChunkAcc::new(opts, keep_limit),
                                )
                            },
                            |(mut decomp_opt, mut raw_buf, mut local_ids, mut acc), c| {
                                if is_cancelled(cancel) {
                                    return (decomp_opt, raw_buf, local_ids, acc);
                                }
                                let bs = c * chunk_blocks;
                                let be = (bs + chunk_blocks).min(nb);
                                for b_idx in bs..be {
                                    if is_cancelled(cancel) {
                                        break;
                                    }
                                    if let Some(eids) = single_ext {
                                        self.eval_ext_only_block(
                                            b_idx,
                                            eids,
                                            overlay,
                                            opts,
                                            dir_ranks,
                                            max_valid,
                                            &mut acc,
                                        );
                                        continue;
                                    }
                                    if meta_only {
                                        self.eval_meta_only_block(
                                            b_idx,
                                            compiled,
                                            overlay,
                                            opts,
                                            dir_ranks,
                                            max_valid,
                                            &mut acc,
                                        );
                                        continue;
                                    }
                                    let s = self.block_offsets[b_idx] as usize;
                                    let e = self.block_offsets[b_idx + 1] as usize;
                                    let rlen = self.raw_block_lens[b_idx] as usize;
                                    let target_cap = rlen.max(32 * 1024);
                                    if raw_buf.capacity() < target_cap {
                                        raw_buf.reserve(target_cap - raw_buf.len());
                                    }
                                    raw_buf.resize(rlen, 0);
                                    let decomp = decomp_opt.get_or_insert_with(|| {
                                        zstd::bulk::Decompressor::new().unwrap()
                                    });
                                    let Ok(got) = decomp
                                        .decompress_to_buffer(&blob[s..e], &mut raw_buf)
                                    else {
                                        raw_buf.clear();
                                        continue;
                                    };
                                    let raw = &raw_buf[..got];
                                    self.eval_block_dispatch(
                                        b_idx,
                                        raw,
                                        single_text,
                                        compiled,
                                        overlay,
                                        opts,
                                        dir_ranks,
                                        pinyin_active,
                                        max_valid,
                                        &mut local_ids,
                                        &mut acc,
                                    );
                                }
                                (decomp_opt, raw_buf, local_ids, acc)
                            },
                        )
                        .map(|(_, _, _, acc)| acc)
                        .reduce(|| ChunkAcc::new(opts, keep_limit), |mut a, b| {
                            a.merge_from(b);
                            a
                        });
                    (if meta_only { 0 } else { nb }, acc)
                }
            }
            Some(cands) if cands.is_empty() => (0, ChunkAcc::new(opts, keep_limit)),
            Some(cands) => {
                let scanned = if meta_only { 0 } else { cands.len() };
                if cold_ssd {
                    let mut spans = Vec::with_capacity(cands.len());
                    let mut i = 0usize;
                    while i < cands.len() {
                        if (cands[i] as usize) >= nb {
                            i += 1;
                            continue;
                        }
                        let start_off = self.block_offsets[cands[i] as usize];
                        let mut j = i + 1;
                        while j < cands.len() {
                            let cur_b = cands[j] as usize;
                            if cur_b >= nb {
                                break;
                            }
                            let prev_end = self.block_offsets[cands[j - 1] as usize + 1];
                            let cur_start = self.block_offsets[cur_b];
                            let cur_end = self.block_offsets[cur_b + 1];
                            if cur_start >= prev_end
                                && cur_start - prev_end <= 64 * 1024
                                && cur_end >= start_off
                                && cur_end - start_off <= 1024 * 1024
                            {
                                j += 1;
                            } else {
                                break;
                            }
                        }
                        spans.push((i, j));
                        i = j;
                    }
                    let acc = spans
                        .into_par_iter()
                        .fold(
                            || {
                                (
                                    None::<Option<DirectHandle>>,
                                    None::<AlignedBuf>,
                                    None::<zstd::bulk::Decompressor<'_>>,
                                    Vec::<u8>::new(),
                                    Vec::with_capacity(64),
                                    ChunkAcc::new(opts, keep_limit),
                                )
                            },
                            |(mut dh_opt, mut io_buf_opt, mut decomp_opt, mut raw_buf, mut local_ids, mut acc),
                             (si, sj)| {
                                if is_cancelled(cancel) {
                                    return (dh_opt, io_buf_opt, decomp_opt, raw_buf, local_ids, acc);
                                }
                                let first_b = cands[si] as usize;
                                let last_b = cands[sj - 1] as usize;
                                let off_s = self.block_offsets[first_b];
                                let off_e = self.block_offsets[last_b + 1];
                                let need_len = (off_e.saturating_sub(off_s)) as usize;
                                let need_name_bytes = !meta_only && single_ext.is_none();
                                let bytes: &[u8] = if need_name_bytes {
                                    let dh_slot = dh_opt
                                        .get_or_insert_with(|| DirectHandle::open(&self.path).ok());
                                    if let Some(ref dh) = dh_slot {
                                        let io_buf = io_buf_opt.get_or_insert_with(|| {
                                            AlignedBuf::new(1024 * 1024 + 65536)
                                        });
                                        match dh.read_unbuffered(blob_base + off_s, need_len, io_buf)
                                        {
                                            Ok((b, r)) => {
                                                ssd_bytes.fetch_add(r, AtomicOrd::Relaxed);
                                                b
                                            }
                                            Err(_) => {
                                                self.mmap.slice_bytes(blob_base + off_s, need_len)
                                            }
                                        }
                                    } else {
                                        self.mmap.slice_bytes(blob_base + off_s, need_len)
                                    }
                                } else {
                                    &[]
                                };
                                for &b_u16 in &cands[si..sj] {
                                    if is_cancelled(cancel) {
                                        break;
                                    }
                                    let b_idx = b_u16 as usize;
                                    if b_idx >= nb {
                                        continue;
                                    }
                                    if let Some(eids) = single_ext {
                                        self.eval_ext_only_block(
                                            b_idx,
                                            eids,
                                            overlay,
                                            opts,
                                            dir_ranks,
                                            max_valid,
                                            &mut acc,
                                        );
                                        continue;
                                    }
                                    if meta_only {
                                        self.eval_meta_only_block(
                                            b_idx,
                                            compiled,
                                            overlay,
                                            opts,
                                            dir_ranks,
                                            max_valid,
                                            &mut acc,
                                        );
                                        continue;
                                    }
                                    let rel_s = (self.block_offsets[b_idx] - off_s) as usize;
                                    let rel_e = (self.block_offsets[b_idx + 1] - off_s) as usize;
                                    if rel_s > rel_e || rel_e > bytes.len() {
                                        continue;
                                    }
                                    let rlen = self.raw_block_lens[b_idx] as usize;
                                    let target_cap = rlen.max(32 * 1024);
                                    if raw_buf.capacity() < target_cap {
                                        raw_buf.reserve(target_cap - raw_buf.len());
                                    }
                                    raw_buf.resize(rlen, 0);
                                    let decomp = decomp_opt.get_or_insert_with(|| {
                                        zstd::bulk::Decompressor::new().unwrap()
                                    });
                                    let Ok(got) =
                                        decomp.decompress_to_buffer(&bytes[rel_s..rel_e], &mut raw_buf)
                                    else {
                                        raw_buf.clear();
                                        continue;
                                    };
                                    let raw = &raw_buf[..got];
                                    self.eval_block_dispatch(
                                        b_idx,
                                        raw,
                                        single_text,
                                        compiled,
                                        overlay,
                                        opts,
                                        dir_ranks,
                                        pinyin_active,
                                        max_valid,
                                        &mut local_ids,
                                        &mut acc,
                                    );
                                }
                                (dh_opt, io_buf_opt, decomp_opt, raw_buf, local_ids, acc)
                            },
                        )
                        .map(|(_, _, _, _, _, acc)| acc)
                        .reduce(|| ChunkAcc::new(opts, keep_limit), |mut a, b| {
                            a.merge_from(b);
                            a
                        });
                    (scanned, acc)
                } else {
                    let blob = self.names_blob_slice();
                    let acc = cands
                        .par_chunks(32)
                        .fold(
                            || {
                                (
                                    None::<zstd::bulk::Decompressor<'_>>,
                                    Vec::<u8>::new(),
                                    Vec::with_capacity(64),
                                    ChunkAcc::new(opts, keep_limit),
                                )
                            },
                            |(mut decomp_opt, mut raw_buf, mut local_ids, mut acc), grp| {
                                if is_cancelled(cancel) {
                                    return (decomp_opt, raw_buf, local_ids, acc);
                                }
                                for &b_u16 in grp {
                                    if is_cancelled(cancel) {
                                        break;
                                    }
                                    let b_idx = b_u16 as usize;
                                    if b_idx >= nb {
                                        continue;
                                    }
                                    if let Some(eids) = single_ext {
                                        self.eval_ext_only_block(
                                            b_idx,
                                            eids,
                                            overlay,
                                            opts,
                                            dir_ranks,
                                            max_valid,
                                            &mut acc,
                                        );
                                        continue;
                                    }
                                    if meta_only {
                                        self.eval_meta_only_block(
                                            b_idx,
                                            compiled,
                                            overlay,
                                            opts,
                                            dir_ranks,
                                            max_valid,
                                            &mut acc,
                                        );
                                        continue;
                                    }
                                    let s = self.block_offsets[b_idx] as usize;
                                    let e = self.block_offsets[b_idx + 1] as usize;
                                    let rlen = self.raw_block_lens[b_idx] as usize;
                                    let target_cap = rlen.max(32 * 1024);
                                    if raw_buf.capacity() < target_cap {
                                        raw_buf.reserve(target_cap - raw_buf.len());
                                    }
                                    raw_buf.resize(rlen, 0);
                                    let decomp = decomp_opt.get_or_insert_with(|| {
                                        zstd::bulk::Decompressor::new().unwrap()
                                    });
                                    let Ok(got) = decomp
                                        .decompress_to_buffer(&blob[s..e], &mut raw_buf)
                                    else {
                                        raw_buf.clear();
                                        continue;
                                    };
                                    let raw = &raw_buf[..got];
                                    self.eval_block_dispatch(
                                        b_idx,
                                        raw,
                                        single_text,
                                        compiled,
                                        overlay,
                                        opts,
                                        dir_ranks,
                                        pinyin_active,
                                        max_valid,
                                        &mut local_ids,
                                        &mut acc,
                                    );
                                }
                                (decomp_opt, raw_buf, local_ids, acc)
                            },
                        )
                        .map(|(_, _, _, acc)| acc)
                        .reduce(|| ChunkAcc::new(opts, keep_limit), |mut a, b| {
                            a.merge_from(b);
                            a
                        });
                    (scanned, acc)
                }
            }
        };

        if is_cancelled(cancel) {
            return None;
        }

        if pinyin_active {
            let pidx = self.get_pinyin_index();
            if !pidx.is_empty() {
                let req_mask = expr_required_pinyin_mask(compiled);
                let paf = self.paf_slice();
                let exts = self.ext_id_slice();
                let mtimes = self.mtime_sec_slice();
                let chunk_sz = 1024usize;
                let num_chunks = pidx.len().div_ceil(chunk_sz);
                let pinyin_acc = (0..num_chunks)
                    .into_par_iter()
                    .fold(
                        || ChunkAcc::new(opts, keep_limit),
                        |mut acc, c| {
                            if is_cancelled(cancel) {
                                return acc;
                            }
                            let s = c * chunk_sz;
                            let e = (s + chunk_sz).min(pidx.len());
                            for i in s..e {
                                if (pidx.letter_masks[i] & req_mask) != req_mask {
                                    continue;
                                }
                                let gid = pidx.entry_ids[i] as usize;
                                if overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                                    continue;
                                }
                                let mt = mtimes[gid];
                                if is_excluded_future_mtime(mt, opts, max_valid) {
                                    continue;
                                }
                                let f = paf[gid];
                                let sz = self.entry_size(gid);
                                if eval_entry_with_dir(
                                    compiled,
                                    pidx.name_at(i),
                                    f,
                                    exts[gid],
                                    sz,
                                    mt,
                                    &mut |pid, out| self.reconstruct_dir_path(pid, out),
                                ) {
                                    self.push_entry_into_acc(
                                        gid,
                                        f,
                                        sz,
                                        mtimes,
                                        opts,
                                        dir_ranks,
                                        max_valid,
                                        &mut acc,
                                    );
                                }
                            }
                            acc
                        },
                    )
                    .reduce(|| ChunkAcc::new(opts, keep_limit), |mut a, b| {
                        a.merge_from(b);
                        a
                    });
                merged_acc.merge_disjoint_sorted(pinyin_acc);
            }
        }

        if is_cancelled(cancel) {
            return None;
        }

        let (total_hits, total_size, keys) = self.finalize_acc(
            merged_acc,
            compiled,
            overlay,
            opts,
            keep_limit,
            dir_ranks,
            max_valid,
        );
        Some((
            total_hits,
            total_size,
            keys,
            blocks_scanned,
            ssd_bytes.load(AtomicOrd::Relaxed),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn make_rank_entry(
        &self,
        gid: usize,
        f: u32,
        sz_opt: Option<u64>,
        mtimes: &[u32],
        dir_ranks: Option<&[u32]>,
        opts: &SearchOptions,
        max_valid: u32,
    ) -> RankEntry {
        let is_dir = (f & FLAG_IS_DIR) != 0;
        if opts.sort == SortKey::Modified {
            let ordered = modified_rank_val(
                mtimes[gid],
                opts.future_mtime_mode,
                max_valid,
                opts.ascending,
            );
            return RankEntry::new_preordered(
                gid as u32,
                is_dir,
                ordered,
                opts.ascending,
                opts.folders_first,
            );
        }
        let raw_primary = match opts.sort {
            SortKey::Name => gid as u64,
            SortKey::Size => sz_opt.unwrap_or(0),
            SortKey::Modified => unreachable!(),
            SortKey::Path => dir_rank_of(dir_ranks.unwrap_or(&[]), f & PARENT_MASK) as u64,
        };
        RankEntry::new(
            gid as u32,
            is_dir,
            raw_primary,
            opts.ascending,
            opts.folders_first,
        )
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn push_entry_into_acc(
        &self,
        gid: usize,
        f: u32,
        sz_opt: Option<u64>,
        mtimes: &[u32],
        opts: &SearchOptions,
        dir_ranks: Option<&[u32]>,
        max_valid: u32,
        acc: &mut ChunkAcc,
    ) {
        let is_dir = (f & FLAG_IS_DIR) != 0;
        if opts.sort == SortKey::Name {
            acc.push_fast_name(gid as u32, is_dir, sz_opt);
        } else {
            acc.push_rank(
                self.make_rank_entry(gid, f, sz_opt, mtimes, dir_ranks, opts, max_valid),
                is_dir,
                sz_opt,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_block_dispatch(
        &self,
        b_idx: usize,
        raw: &[u8],
        single_text: Option<(&str, bool)>,
        compiled: &CompiledExpr,
        overlay: Option<&DeltaSnapshot>,
        opts: &SearchOptions,
        dir_ranks: Option<&[u32]>,
        skip_non_ascii: bool,
        max_valid: u32,
        local_ids: &mut Vec<u16>,
        acc: &mut ChunkAcc,
    ) {
        if let Some((needle, is_ascii)) = single_text {
            scan_block_substr(raw, needle, is_ascii, local_ids);
            if local_ids.is_empty() {
                return;
            }
            let base_idx = b_idx * BLOCK_SIZE;
            let paf = self.paf_slice();
            let mtimes = self.mtime_sec_slice();
            for &lid in local_ids.iter() {
                let gid = base_idx + lid as usize;
                if gid >= paf.len() || overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                    continue;
                }
                if is_excluded_future_mtime(mtimes[gid], opts, max_valid) {
                    continue;
                }
                let f = paf[gid];
                if skip_non_ascii && (f & FLAG_NON_ASCII) != 0 {
                    continue;
                }
                let sz = self.entry_size(gid);
                self.push_entry_into_acc(gid, f, sz, mtimes, opts, dir_ranks, max_valid, acc);
            }
        } else {
            let base_idx = b_idx * BLOCK_SIZE;
            let paf = self.paf_slice();
            let exts = self.ext_id_slice();
            let mtimes = self.mtime_sec_slice();
            let mut local = 0usize;
            let mut start = 0usize;
            for (pos, &byte) in raw.iter().enumerate() {
                if byte == 0 {
                    let gid = base_idx + local;
                    if gid < paf.len() && !overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                        let mt = mtimes[gid];
                        if !is_excluded_future_mtime(mt, opts, max_valid) {
                            let f = paf[gid];
                            if !(skip_non_ascii && (f & FLAG_NON_ASCII) != 0) {
                                let sz = self.entry_size(gid);
                                let name = &raw[start..pos];
                                if eval_entry_with_dir(
                                    compiled,
                                    name,
                                    f,
                                    exts[gid],
                                    sz,
                                    mt,
                                    &mut |pid, out| self.reconstruct_dir_path(pid, out),
                                ) {
                                    self.push_entry_into_acc(
                                        gid, f, sz, mtimes, opts, dir_ranks, max_valid, acc,
                                    );
                                }
                            }
                        }
                    }
                    local += 1;
                    start = pos + 1;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_ext_only_block(
        &self,
        b_idx: usize,
        ext_ids: &[u16],
        overlay: Option<&DeltaSnapshot>,
        opts: &SearchOptions,
        dir_ranks: Option<&[u32]>,
        max_valid: u32,
        acc: &mut ChunkAcc,
    ) {
        let base_idx = b_idx * BLOCK_SIZE;
        let end = (base_idx + BLOCK_SIZE).min(self.header.num_entries());
        let exts = self.ext_id_slice();
        let paf = self.paf_slice();
        let mtimes = self.mtime_sec_slice();
        let need_sz = opts.sort == SortKey::Size || opts.compute_total_size;

        for (local, &eid) in exts[base_idx..end].iter().enumerate() {
            if eid != 0 && ext_ids.contains(&eid) {
                let gid = base_idx + local;
                if overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                    continue;
                }
                if is_excluded_future_mtime(mtimes[gid], opts, max_valid) {
                    continue;
                }
                let f = paf[gid];
                let sz = if need_sz { self.entry_size(gid) } else { None };
                self.push_entry_into_acc(gid, f, sz, mtimes, opts, dir_ranks, max_valid, acc);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_meta_only_block(
        &self,
        b_idx: usize,
        compiled: &CompiledExpr,
        overlay: Option<&DeltaSnapshot>,
        opts: &SearchOptions,
        dir_ranks: Option<&[u32]>,
        max_valid: u32,
        acc: &mut ChunkAcc,
    ) {
        let base_idx = b_idx * BLOCK_SIZE;
        let end = (base_idx + BLOCK_SIZE).min(self.header.num_entries());
        let paf = self.paf_slice();
        let exts = self.ext_id_slice();
        let mtimes = self.mtime_sec_slice();
        for gid in base_idx..end {
            if overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                continue;
            }
            let mt = mtimes[gid];
            if is_excluded_future_mtime(mt, opts, max_valid) {
                continue;
            }
            let f = paf[gid];
            let sz = self.entry_size(gid);
            if eval_entry_with_dir(
                compiled,
                b"",
                f,
                exts[gid],
                sz,
                mt,
                &mut |pid, out| self.reconstruct_dir_path(pid, out),
            ) {
                self.push_entry_into_acc(gid, f, sz, mtimes, opts, dir_ranks, max_valid, acc);
            }
        }
    }

    fn empty_query_fast_path(
        &self,
        opts: &SearchOptions,
        ef: EntryFilter,
        overlay: Option<&DeltaSnapshot>,
        cold_ssd: bool,
    ) -> (usize, u64, Vec<SearchHit>, u64) {
        let keep_limit = opts.offset.saturating_add(opts.limit);
        let mut copy_opts = opts.clone();
        copy_opts.limit = keep_limit;
        let (total_hits, total_size, keys, ssd_bytes) = self
            .empty_query_keys_fast(&copy_opts, ef, overlay, cold_ssd, None)
            .unwrap_or((0, 0, Vec::new(), 0));
        let paged: Vec<HitKey> = if opts.limit == 0 || opts.offset >= keys.len() {
            Vec::new()
        } else {
            let end = opts.offset.saturating_add(opts.limit).min(keys.len());
            keys[opts.offset..end].to_vec()
        };
        let hits = self.materialize_hits(&paged, overlay);
        (total_hits, total_size, hits, ssd_bytes)
    }

    fn count_filtered_entries(&self, ef: EntryFilter, overlay: Option<&DeltaSnapshot>) -> usize {
        let n = self.header.num_entries();
        if ef == EntryFilter::All {
            return n.saturating_sub(overlay.map_or(0, DeltaSnapshot::deleted_count));
        }
        let paf = self.paf_slice();
        let chunk = 262_144usize;
        let num_chunks = n.div_ceil(chunk);
        (0..num_chunks)
            .into_par_iter()
            .map(|c| {
                let s = c * chunk;
                let e = (s + chunk).min(n);
                let mut cnt = 0usize;
                for (off, &f) in paf[s..e].iter().enumerate() {
                    let gid = s + off;
                    if overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                        continue;
                    }
                    if ef.matches((f & FLAG_IS_DIR) != 0) {
                        cnt += 1;
                    }
                }
                cnt
            })
            .sum()
    }

    fn empty_query_keys_fast(
        &self,
        opts: &SearchOptions,
        ef: EntryFilter,
        overlay: Option<&DeltaSnapshot>,
        cold_ssd: bool,
        cancel: Option<(&AtomicU64, u64)>,
    ) -> Option<(usize, u64, Vec<HitKey>, u64)> {
        if is_cancelled(cancel) {
            return None;
        }
        let max_valid = effective_max_valid_mtime(opts);
        let n = self.header.num_entries();
        let paf = self.paf_slice();
        let mtimes = self.mtime_sec_slice();
        let keep_limit = opts.limit;
        let compiled_filter = match ef {
            EntryFilter::All => CompiledExpr::All,
            EntryFilter::FilesOnly => CompiledExpr::Pred(CompiledPred::FileOnly),
            EntryFilter::FoldersOnly => CompiledExpr::Pred(CompiledPred::FolderOnly),
        };

        if opts.sort == SortKey::Name {
            let mut dir_keys = Vec::with_capacity(keep_limit.min(4096));
            let mut file_keys = Vec::with_capacity(if opts.folders_first && ef == EntryFilter::All {
                keep_limit.min(4096)
            } else {
                0
            });
            let mut total_size = 0u64;
            let iter: Box<dyn Iterator<Item = usize>> = if opts.ascending {
                Box::new(0..n)
            } else {
                Box::new((0..n).rev())
            };
            let need_early_stop = !opts.compute_total_size && ef == EntryFilter::All;
            for (step_idx, gid) in iter.enumerate() {
                if (step_idx & 0x3FFF) == 0 && is_cancelled(cancel) {
                    return None;
                }
                if overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                    continue;
                }
                let f = paf[gid];
                let is_dir = (f & FLAG_IS_DIR) != 0;
                if !ef.matches(is_dir) {
                    continue;
                }
                if opts.compute_total_size && !is_dir {
                    total_size = total_size.saturating_add(self.entry_size(gid).unwrap_or(0));
                }
                if keep_limit > 0 {
                    let key = HitKey {
                        id: gid as u32,
                        size: 0,
                        mtime: 0,
                        is_dir,
                    };
                    if !opts.folders_first || is_dir {
                        if dir_keys.len() < keep_limit {
                            dir_keys.push(key);
                        }
                        if need_early_stop && dir_keys.len() >= keep_limit {
                            break;
                        }
                    } else if dir_keys.len() + file_keys.len() < keep_limit {
                        file_keys.push(key);
                    }
                }
                if !opts.compute_total_size && ef != EntryFilter::All && !opts.folders_first && dir_keys.len() >= keep_limit {
                    break;
                }
                if !opts.compute_total_size && ef == EntryFilter::FoldersOnly && dir_keys.len() >= keep_limit {
                    break;
                }
                if !opts.compute_total_size && ef == EntryFilter::FilesOnly && file_keys.len() >= keep_limit {
                    break;
                }
            }
            if is_cancelled(cancel) {
                return None;
            }
            if opts.folders_first && ef != EntryFilter::FoldersOnly && dir_keys.len() < keep_limit {
                let need = keep_limit - dir_keys.len();
                dir_keys.extend(file_keys.into_iter().take(need));
            }
            let total = self.count_filtered_entries(ef, overlay);
            let (total, total_size) = self.merge_overlay_added(
                &mut dir_keys,
                total,
                total_size,
                &compiled_filter,
                overlay,
                opts,
                keep_limit,
                None,
                max_valid,
            );
            return Some((total, total_size, dir_keys, 0));
        }

        if cold_ssd && matches!(opts.sort, SortKey::Size | SortKey::Modified) {
            let chunk = 524_288usize;
            let num_chunks = n.div_ceil(chunk);
            let paf_off = self.header.parent_and_flags_off();
            let sc_off = self.header.size_compact_off();
            let mt_off = self.header.mtime_sec_off();
            let ov_slice = self.size_overflow_slice();
            let ssd_bytes = AtomicU64::new(0);
            let acc = (0..num_chunks)
                .into_par_iter()
                .fold(
                    || {
                        (
                            DirectHandle::open(&self.path).ok(),
                            AlignedBuf::new(2 * 1024 * 1024),
                            AlignedBuf::new(2 * 1024 * 1024),
                            AlignedBuf::new(2 * 1024 * 1024),
                            ChunkAcc::new(opts, keep_limit),
                        )
                    },
                    |(dh_opt, mut b_paf, mut b_sc, mut b_mt, mut acc), c| {
                        if is_cancelled(cancel) {
                            return (dh_opt, b_paf, b_sc, b_mt, acc);
                        }
                        let s = c * chunk;
                        let e = (s + chunk).min(n);
                        let cnt = e - s;
                        let direct_slices = dh_opt.as_ref().and_then(|dh| {
                            let (p_bytes, r1) = dh
                                .read_unbuffered(paf_off + (s * 4) as u64, cnt * 4, &mut b_paf)
                                .ok()?;
                            let (s_bytes, r2) = dh
                                .read_unbuffered(sc_off + (s * 4) as u64, cnt * 4, &mut b_sc)
                                .ok()?;
                            let (m_bytes, r3) = dh
                                .read_unbuffered(mt_off + (s * 4) as u64, cnt * 4, &mut b_mt)
                                .ok()?;
                            if p_bytes.len() == cnt * 4
                                && s_bytes.len() == cnt * 4
                                && m_bytes.len() == cnt * 4
                                && (p_bytes.as_ptr() as usize).is_multiple_of(4)
                                && (s_bytes.as_ptr() as usize).is_multiple_of(4)
                                && (m_bytes.as_ptr() as usize).is_multiple_of(4)
                            {
                                ssd_bytes.fetch_add(r1 + r2 + r3, AtomicOrd::Relaxed);
                                unsafe {
                                    Some((
                                        std::slice::from_raw_parts(p_bytes.as_ptr() as *const u32, cnt),
                                        std::slice::from_raw_parts(s_bytes.as_ptr() as *const u32, cnt),
                                        std::slice::from_raw_parts(m_bytes.as_ptr() as *const u32, cnt),
                                    ))
                                }
                            } else {
                                None
                            }
                        });
                        let sc_full = if direct_slices.is_none() {
                            Some(self.size_compact_slice())
                        } else {
                            None
                        };
                        let (cpaf, csc, cmt) = if let Some(ds) = direct_slices {
                            ds
                        } else {
                            (&paf[s..e], &sc_full.unwrap()[s..e], &mtimes[s..e])
                        };
                        for local in 0..cnt {
                            let gid = s + local;
                            if overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                                continue;
                            }
                            let mt = cmt[local];
                            if is_excluded_future_mtime(mt, opts, max_valid) {
                                continue;
                            }
                            let f = cpaf[local];
                            let is_dir = (f & FLAG_IS_DIR) != 0;
                            if !ef.matches(is_dir) {
                                continue;
                            }
                            let sz_opt = if (f & FLAG_SIZE_UNKNOWN) != 0 {
                                None
                            } else if (f & FLAG_SIZE_OVERFLOW) != 0 {
                                ov_slice.get(csc[local] as usize).copied()
                            } else {
                                Some(csc[local] as u64)
                            };
                            let rank = if opts.sort == SortKey::Size {
                                RankEntry::new(
                                    gid as u32,
                                    is_dir,
                                    sz_opt.unwrap_or(0),
                                    opts.ascending,
                                    opts.folders_first,
                                )
                            } else {
                                RankEntry::new_preordered(
                                    gid as u32,
                                    is_dir,
                                    modified_rank_val(
                                        mt,
                                        opts.future_mtime_mode,
                                        max_valid,
                                        opts.ascending,
                                    ),
                                    opts.ascending,
                                    opts.folders_first,
                                )
                            };
                            acc.push_rank(rank, is_dir, sz_opt);
                        }
                        (dh_opt, b_paf, b_sc, b_mt, acc)
                    },
                )
                .map(|(_, _, _, _, acc)| acc)
                .reduce(|| ChunkAcc::new(opts, keep_limit), |mut a, b| {
                    a.merge_from(b);
                    a
                });
            if is_cancelled(cancel) {
                return None;
            }
            let (total, total_size, keys) =
                self.finalize_acc(acc, &compiled_filter, overlay, opts, keep_limit, None, max_valid);
            return Some((total, total_size, keys, ssd_bytes.load(AtomicOrd::Relaxed)));
        }

        let dir_ranks = if opts.sort == SortKey::Path {
            Some(self.get_dir_ranks())
        } else {
            None
        };
        let need_sz = opts.sort == SortKey::Size || opts.compute_total_size;
        let chunk = 262_144usize;
        let num_chunks = n.div_ceil(chunk);

        if keep_limit <= 4096 {
            let (total, total_size, topk) = (0..num_chunks)
                .into_par_iter()
                .fold(
                    || (0usize, 0u64, CompactTopK::new(keep_limit)),
                    |(mut cnt, mut tsz, mut tk), c| {
                        if is_cancelled(cancel) {
                            return (cnt, tsz, tk);
                        }
                        let s = c * chunk;
                        let e = (s + chunk).min(n);
                        for (off, &f) in paf[s..e].iter().enumerate() {
                            let gid = s + off;
                            if overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                                continue;
                            }
                            if is_excluded_future_mtime(mtimes[gid], opts, max_valid) {
                                continue;
                            }
                            let is_dir = (f & FLAG_IS_DIR) != 0;
                            if !ef.matches(is_dir) {
                                continue;
                            }
                            cnt += 1;
                            let sz_opt = if need_sz { self.entry_size(gid) } else { None };
                            if opts.compute_total_size && !is_dir {
                                tsz = tsz.saturating_add(sz_opt.unwrap_or(0));
                            }
                            if keep_limit > 0 {
                                tk.push(self.make_rank_entry(
                                    gid, f, sz_opt, mtimes, dir_ranks, opts, max_valid,
                                ));
                            }
                        }
                        (cnt, tsz, tk)
                    },
                )
                .reduce(
                    || (0usize, 0u64, CompactTopK::new(keep_limit)),
                    |(c1, s1, mut t1), (c2, s2, t2)| {
                        for item in t2.heap {
                            t1.push(item);
                        }
                        (c1 + c2, s1.saturating_add(s2), t1)
                    },
                );
            if is_cancelled(cancel) {
                return None;
            }
            let mut items = topk.heap.into_vec();
            items.sort_unstable();
            let mut keys: Vec<HitKey> = items
                .into_iter()
                .map(|r| HitKey {
                    id: r.id,
                    size: 0,
                    mtime: 0,
                    is_dir: false,
                })
                .collect();
            let (total, total_size) = self.merge_overlay_added(
                &mut keys,
                total,
                total_size,
                &compiled_filter,
                overlay,
                opts,
                keep_limit,
                dir_ranks,
                max_valid,
            );
            return Some((total, total_size, keys, 0));
        }

        // Large Top-K (GUI Stage 2, e.g. keep_limit = 250,000): Exact Sampled-Pivot Parallel Top-K
        if n <= keep_limit.saturating_mul(2) {
            let (total, total_size, mut collected) = (0..num_chunks)
                .into_par_iter()
                .fold(
                    || (0usize, 0u64, Vec::new()),
                    |(mut cnt, mut tsz, mut v), c| {
                        if is_cancelled(cancel) {
                            return (cnt, tsz, v);
                        }
                        let s = c * chunk;
                        let e = (s + chunk).min(n);
                        for (off, &f) in paf[s..e].iter().enumerate() {
                            let gid = s + off;
                            if overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                                continue;
                            }
                            if is_excluded_future_mtime(mtimes[gid], opts, max_valid) {
                                continue;
                            }
                            let is_dir = (f & FLAG_IS_DIR) != 0;
                            if !ef.matches(is_dir) {
                                continue;
                            }
                            cnt += 1;
                            let sz_opt = if need_sz { self.entry_size(gid) } else { None };
                            if opts.compute_total_size && !is_dir {
                                tsz = tsz.saturating_add(sz_opt.unwrap_or(0));
                            }
                            v.push(self.make_rank_entry(
                                gid, f, sz_opt, mtimes, dir_ranks, opts, max_valid,
                            ));
                        }
                        (cnt, tsz, v)
                    },
                )
                .reduce(
                    || (0usize, 0u64, Vec::new()),
                    |(c1, s1, mut v1), (c2, s2, v2)| {
                        v1.extend_from_slice(&v2);
                        (c1 + c2, s1.saturating_add(s2), v1)
                    },
                );
            if is_cancelled(cancel) {
                return None;
            }
            collected.par_sort_unstable();
            collected.truncate(keep_limit);
            let mut keys: Vec<HitKey> = collected
                .into_iter()
                .map(|r| HitKey {
                    id: r.id,
                    size: 0,
                    mtime: 0,
                    is_dir: false,
                })
                .collect();
            let (total, total_size) = self.merge_overlay_added(
                &mut keys,
                total,
                total_size,
                &compiled_filter,
                overlay,
                opts,
                keep_limit,
                dir_ranks,
                max_valid,
            );
            return Some((total, total_size, keys, 0));
        }

        // Sample up to 16,384 evenly-spaced entries to estimate the K-th rank pivot.
        const SAMPLE_TARGET: usize = 16_384;
        let step = (n / SAMPLE_TARGET).max(1);
        let mut samples = Vec::with_capacity(SAMPLE_TARGET + 16);
        let mut samples_visited = 0usize;
        let mut g = 0usize;
        while g < n {
            if !overlay.is_some_and(|ov| ov.is_deleted(g))
                && !is_excluded_future_mtime(mtimes[g], opts, max_valid)
            {
                samples_visited += 1;
                let f = paf[g];
                let is_dir = (f & FLAG_IS_DIR) != 0;
                if ef.matches(is_dir) {
                    let sz_opt = if opts.sort == SortKey::Size {
                        self.entry_size(g)
                    } else {
                        None
                    };
                    samples.push(self.make_rank_entry(
                        g, f, sz_opt, mtimes, dir_ranks, opts, max_valid,
                    ));
                }
            }
            g += step;
        }
        if is_cancelled(cancel) {
            return None;
        }
        samples.sort_unstable();

        let mut exact_total = 0usize;
        let mut exact_size = 0u64;
        let mut selected: Option<Vec<RankEntry>> = None;

        if !samples.is_empty() && samples_visited > 0 {
            let match_ratio = (samples.len() as f64 / samples_visited as f64).max(0.01);
            let est_total = (n as f64 * match_ratio).max(samples.len() as f64);
            for (pass, mult) in [1.18_f64, 2.0_f64].into_iter().enumerate() {
                if is_cancelled(cancel) {
                    return None;
                }
                let est_idx =
                    ((keep_limit as f64 / est_total) * samples.len() as f64 * mult).ceil() as usize
                        + 64;
                if est_idx >= samples.len() {
                    break;
                }
                let pivot = samples[est_idx];
                let collect_counts = pass == 0;
                let (cnt_pass, tsz_pass, mut vecs) = (0..num_chunks)
                    .into_par_iter()
                    .fold(
                        || (0usize, 0u64, Vec::with_capacity(4096)),
                        |(mut cnt, mut tsz, mut v), c| {
                            if is_cancelled(cancel) {
                                return (cnt, tsz, v);
                            }
                            let s = c * chunk;
                            let e = (s + chunk).min(n);
                            for (off, &f) in paf[s..e].iter().enumerate() {
                                let gid = s + off;
                                if overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                                    continue;
                                }
                                if is_excluded_future_mtime(mtimes[gid], opts, max_valid) {
                                    continue;
                                }
                                let is_dir = (f & FLAG_IS_DIR) != 0;
                                if !ef.matches(is_dir) {
                                    continue;
                                }
                                let sz_opt = if collect_counts && opts.compute_total_size && !is_dir
                                {
                                    let sv = self.entry_size(gid);
                                    tsz = tsz.saturating_add(sv.unwrap_or(0));
                                    sv
                                } else if opts.sort == SortKey::Size {
                                    self.entry_size(gid)
                                } else {
                                    None
                                };
                                if collect_counts {
                                    cnt += 1;
                                }
                                let entry = self.make_rank_entry(
                                    gid, f, sz_opt, mtimes, dir_ranks, opts, max_valid,
                                );
                                if entry <= pivot {
                                    v.push(entry);
                                }
                            }
                            (cnt, tsz, v)
                        },
                    )
                    .reduce(
                        || (0usize, 0u64, Vec::new()),
                        |(c1, s1, mut v1), (c2, s2, v2)| {
                            v1.extend_from_slice(&v2);
                            (c1 + c2, s1.saturating_add(s2), v1)
                        },
                    );
                if is_cancelled(cancel) {
                    return None;
                }
                if collect_counts {
                    exact_total = cnt_pass;
                    exact_size = tsz_pass;
                }
                if vecs.len() >= keep_limit.min(exact_total) {
                    if vecs.len() > keep_limit.saturating_mul(2) {
                        vecs.select_nth_unstable(keep_limit);
                        vecs.truncate(keep_limit);
                    }
                    vecs.par_sort_unstable();
                    vecs.truncate(keep_limit);
                    selected = Some(vecs);
                    break;
                }
            }
        }

        if is_cancelled(cancel) {
            return None;
        }

        let final_entries = match selected {
            Some(v) => v,
            None => {
                // Bounded parallel fallback if sampled pivot wasn't usable (e.g. very few matching folders)
                let (cnt_fb, tsz_fb, mut vecs) = (0..num_chunks)
                    .into_par_iter()
                    .fold(
                        || (0usize, 0u64, Vec::new()),
                        |(mut cnt, mut tsz, mut v), c| {
                            if is_cancelled(cancel) {
                                return (cnt, tsz, v);
                            }
                            let s = c * chunk;
                            let e = (s + chunk).min(n);
                            for (off, &f) in paf[s..e].iter().enumerate() {
                                let gid = s + off;
                                if overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                                    continue;
                                }
                                if is_excluded_future_mtime(mtimes[gid], opts, max_valid) {
                                    continue;
                                }
                                let is_dir = (f & FLAG_IS_DIR) != 0;
                                if !ef.matches(is_dir) {
                                    continue;
                                }
                                cnt += 1;
                                let sz_opt = if need_sz { self.entry_size(gid) } else { None };
                                if opts.compute_total_size && !is_dir {
                                    tsz = tsz.saturating_add(sz_opt.unwrap_or(0));
                                }
                                v.push(self.make_rank_entry(
                                    gid, f, sz_opt, mtimes, dir_ranks, opts, max_valid,
                                ));
                                if v.len() >= keep_limit.saturating_mul(2) {
                                    v.select_nth_unstable(keep_limit);
                                    v.truncate(keep_limit);
                                }
                            }
                            (cnt, tsz, v)
                        },
                    )
                    .reduce(
                        || (0usize, 0u64, Vec::new()),
                        |(c1, s1, mut v1), (c2, s2, v2)| {
                            v1.extend_from_slice(&v2);
                            if v1.len() >= keep_limit.saturating_mul(2) {
                                v1.select_nth_unstable(keep_limit);
                                v1.truncate(keep_limit);
                            }
                            (c1 + c2, s1.saturating_add(s2), v1)
                        },
                    );
                if is_cancelled(cancel) {
                    return None;
                }
                exact_total = cnt_fb;
                exact_size = tsz_fb;
                if vecs.len() > keep_limit {
                    vecs.select_nth_unstable(keep_limit);
                    vecs.truncate(keep_limit);
                }
                vecs.par_sort_unstable();
                vecs
            }
        };

        let mut keys: Vec<HitKey> = final_entries
            .into_iter()
            .map(|r| HitKey {
                id: r.id,
                size: 0,
                mtime: 0,
                is_dir: false,
            })
            .collect();
        let (total, total_size) = self.merge_overlay_added(
            &mut keys,
            exact_total,
            exact_size,
            &compiled_filter,
            overlay,
            opts,
            keep_limit,
            dir_ranks,
            max_valid,
        );
        Some((total, total_size, keys, 0))
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_acc(
        &self,
        mut acc: ChunkAcc,
        compiled: &CompiledExpr,
        overlay: Option<&DeltaSnapshot>,
        opts: &SearchOptions,
        keep_limit: usize,
        dir_ranks: Option<&[u32]>,
        max_valid: u32,
    ) -> (usize, u64, Vec<HitKey>) {
        let total_hits = acc.count;
        let total_size = acc.total_size;
        let mut keys: Vec<HitKey> = Vec::with_capacity(keep_limit.min(4096) + 64);

        if keep_limit > 0 {
            match acc.mode {
                ChunkAccMode::FastName => {
                    if acc.ascending {
                        for id in acc.fast_dirs.into_iter().take(keep_limit) {
                            keys.push(HitKey { id, size: 0, mtime: 0, is_dir: true });
                        }
                        if acc.folders_first && keys.len() < keep_limit {
                            let need = keep_limit - keys.len();
                            for id in acc.fast_files.into_iter().take(need) {
                                keys.push(HitKey { id, size: 0, mtime: 0, is_dir: false });
                            }
                        }
                    } else {
                        for id in acc.fast_dirs.into_iter().rev().take(keep_limit) {
                            keys.push(HitKey { id, size: 0, mtime: 0, is_dir: true });
                        }
                        if acc.folders_first && keys.len() < keep_limit {
                            let need = keep_limit - keys.len();
                            for id in acc.fast_files.into_iter().rev().take(need) {
                                keys.push(HitKey { id, size: 0, mtime: 0, is_dir: false });
                            }
                        }
                    }
                }
                ChunkAccMode::SmallTopK => {
                    let mut items = acc.topk.heap.into_vec();
                    items.sort_unstable();
                    keys.extend(items.into_iter().map(|r| HitKey {
                        id: r.id,
                        size: 0,
                        mtime: 0,
                        is_dir: false,
                    }));
                }
                ChunkAccMode::LargeFlat => {
                    if acc.flat.len() > keep_limit {
                        acc.flat.select_nth_unstable(keep_limit);
                        acc.flat.truncate(keep_limit);
                    }
                    acc.flat.par_sort_unstable();
                    keys.extend(acc.flat.into_iter().map(|r| HitKey {
                        id: r.id,
                        size: 0,
                        mtime: 0,
                        is_dir: false,
                    }));
                }
            }
        }

        let (total_hits, total_size) = self.merge_overlay_added(
            &mut keys,
            total_hits,
            total_size,
            compiled,
            overlay,
            opts,
            keep_limit,
            dir_ranks,
            max_valid,
        );
        (total_hits, total_size, keys)
    }

    #[allow(clippy::too_many_arguments)]
    fn merge_overlay_added(
        &self,
        keys: &mut Vec<HitKey>,
        mut total_hits: usize,
        mut total_size: u64,
        _compiled: &CompiledExpr,
        overlay: Option<&DeltaSnapshot>,
        opts: &SearchOptions,
        keep_limit: usize,
        _dir_ranks: Option<&[u32]>,
        max_valid: u32,
    ) -> (usize, u64) {
        let Some(ov) = overlay else {
            return (total_hits, total_size);
        };
        if !ov.has_live_added() {
            return (total_hits, total_size);
        }

        let matcher = CompiledPathMatcher::from_opts(opts);
        let mut delta_hits: Vec<HitKey> = Vec::new();
        for (idx, de) in ov.iter_added_enumerated() {
            if de.deleted || is_excluded_future_mtime(de.mtime_sec, opts, max_valid) {
                continue;
            }
            if matcher.matches(de.full_path(), de.is_dir, de.size, de.mtime_sec) {
                total_hits += 1;
                if opts.compute_total_size && !de.is_dir {
                    total_size = total_size.saturating_add(de.size.unwrap_or(0));
                }
                delta_hits.push(HitKey {
                    id: (idx as u32) | DELTA_BIT,
                    size: de.size.unwrap_or(0),
                    mtime: de.mtime_sec,
                    is_dir: de.is_dir,
                });
            }
        }

        if delta_hits.is_empty() || keep_limit == 0 {
            return (total_hits, total_size);
        }

        let paf = self.paf_slice();
        let mtimes = self.mtime_sec_slice();
        let mut blk_cache = BlockNameCache::new(self);

        let tie_cmp = |a_id: u32, b_id: u32| {
            if opts.ascending {
                a_id.cmp(&b_id)
            } else {
                b_id.cmp(&a_id)
            }
        };

        let cmp_delta = |a: &HitKey, b: &HitKey| -> std::cmp::Ordering {
            let da = ov.added_get((a.id & !DELTA_BIT) as usize).unwrap();
            let db = ov.added_get((b.id & !DELTA_BIT) as usize).unwrap();
            match opts.sort {
                SortKey::Name => {
                    let ord = cmp_ascii_ci(da.name().as_bytes(), db.name().as_bytes());
                    let ord = if opts.ascending { ord } else { ord.reverse() };
                    ord.then_with(|| tie_cmp(a.id, b.id))
                }
                SortKey::Size => {
                    let ord = a.size.cmp(&b.size);
                    let ord = if opts.ascending { ord } else { ord.reverse() };
                    ord.then_with(|| tie_cmp(a.id, b.id))
                }
                SortKey::Modified => {
                    let ra = modified_rank_val(
                        a.mtime,
                        opts.future_mtime_mode,
                        max_valid,
                        opts.ascending,
                    );
                    let rb = modified_rank_val(
                        b.mtime,
                        opts.future_mtime_mode,
                        max_valid,
                        opts.ascending,
                    );
                    ra.cmp(&rb).then_with(|| tie_cmp(a.id, b.id))
                }
                SortKey::Path => {
                    let ord = cmp_path_ci(da.parent_path(), db.parent_path())
                        .then_with(|| cmp_ascii_ci(da.name().as_bytes(), db.name().as_bytes()));
                    let ord = if opts.ascending { ord } else { ord.reverse() };
                    ord.then_with(|| tie_cmp(a.id, b.id))
                }
            }
        };

        let merge_bucket = |base: &[HitKey],
                            delta: &[HitKey],
                            limit: usize,
                            cache: &mut BlockNameCache<'_>,
                            out: &mut Vec<HitKey>| {
            if limit == 0 {
                return;
            }
            if delta.is_empty() {
                let take = base.len().min(limit);
                out.extend_from_slice(&base[..take]);
                return;
            }
            if base.is_empty() {
                let take = delta.len().min(limit);
                out.extend_from_slice(&delta[..take]);
                return;
            }
            let mut cmp_base_delta = |bk: &HitKey, dk: &HitKey| -> std::cmp::Ordering {
                let de = ov.added_get((dk.id & !DELTA_BIT) as usize).unwrap();
                let ord = match opts.sort {
                    SortKey::Name => {
                        let bn = cache.name_of(bk.id as usize);
                        let c = cmp_ascii_ci(bn, de.name().as_bytes());
                        if opts.ascending { c } else { c.reverse() }
                    }
                    SortKey::Size => {
                        let bs = self.entry_size(bk.id as usize).unwrap_or(0);
                        let c = bs.cmp(&dk.size);
                        if opts.ascending { c } else { c.reverse() }
                    }
                    SortKey::Modified => {
                        let rb = modified_rank_val(
                            mtimes[bk.id as usize],
                            opts.future_mtime_mode,
                            max_valid,
                            opts.ascending,
                        );
                        let rd = modified_rank_val(
                            dk.mtime,
                            opts.future_mtime_mode,
                            max_valid,
                            opts.ascending,
                        );
                        rb.cmp(&rd)
                    }
                    SortKey::Path => {
                        let bp = self.parent_path_for_key(bk.id, ov);
                        let bn = cache.name_of(bk.id as usize);
                        let c = cmp_path_ci(&bp, de.parent_path())
                            .then_with(|| cmp_ascii_ci(bn, de.name().as_bytes()));
                        if opts.ascending { c } else { c.reverse() }
                    }
                };
                ord.then_with(|| tie_cmp(bk.id, dk.id))
            };

            let mut cursor = 0usize;
            for &d in delta {
                if out.len() >= limit {
                    break;
                }
                let rel = base[cursor..].partition_point(|b| {
                    cmp_base_delta(b, &d) != std::cmp::Ordering::Greater
                });
                let abs_pos = cursor + rel;
                let room = limit - out.len();
                let take_base = (abs_pos - cursor).min(room);
                if take_base > 0 {
                    out.extend_from_slice(&base[cursor..cursor + take_base]);
                    cursor += take_base;
                }
                if out.len() < limit {
                    out.push(d);
                }
            }
            if out.len() < limit && cursor < base.len() {
                let take_rem = (limit - out.len()).min(base.len() - cursor);
                out.extend_from_slice(&base[cursor..cursor + take_rem]);
            }
        };

        let mut merged = Vec::with_capacity(keep_limit.min(keys.len() + delta_hits.len()));
        if opts.folders_first {
            let base_dir_end = keys.partition_point(|k| (paf[k.id as usize] & FLAG_IS_DIR) != 0);
            let mut d_dirs: Vec<HitKey> =
                delta_hits.iter().copied().filter(|k| k.is_dir).collect();
            let mut d_files: Vec<HitKey> =
                delta_hits.iter().copied().filter(|k| !k.is_dir).collect();
            d_dirs.sort_by(cmp_delta);
            d_files.sort_by(cmp_delta);

            merge_bucket(
                &keys[..base_dir_end],
                &d_dirs,
                keep_limit,
                &mut blk_cache,
                &mut merged,
            );
            if merged.len() < keep_limit {
                let rem = keep_limit - merged.len();
                merge_bucket(
                    &keys[base_dir_end..],
                    &d_files,
                    rem,
                    &mut blk_cache,
                    &mut merged,
                );
            }
        } else {
            delta_hits.sort_by(cmp_delta);
            merge_bucket(keys, &delta_hits, keep_limit, &mut blk_cache, &mut merged);
        }

        *keys = merged;
        (total_hits, total_size)
    }

    fn parent_path_for_key(&self, id: u32, ov: &DeltaSnapshot) -> String {
        if (id & DELTA_BIT) != 0 {
            ov.added_get((id & !DELTA_BIT) as usize)
                .map_or_else(String::new, |d| d.parent_path().to_string())
        } else {
            let pid = self.paf_slice()[id as usize] & PARENT_MASK;
            let mut s = String::with_capacity(128);
            if pid != PARENT_MASK {
                self.reconstruct_dir_path(pid, &mut s);
            }
            s
        }
    }

    fn materialize_hits(&self, keys: &[HitKey], overlay: Option<&DeltaSnapshot>) -> Vec<SearchHit> {
        keys.iter()
            .map(|k| self.materialize_entry(k.id, overlay))
            .collect()
    }
}

struct BlockNameCache<'a> {
    engine: &'a HybridEngine,
    decomp: zstd::bulk::Decompressor<'a>,
    blocks: HashMap<usize, Vec<u8>>,
}

impl<'a> BlockNameCache<'a> {
    fn new(engine: &'a HybridEngine) -> Self {
        Self {
            engine,
            decomp: zstd::bulk::Decompressor::new().unwrap(),
            blocks: HashMap::with_capacity(32),
        }
    }

    fn name_of(&mut self, gid: usize) -> &[u8] {
        let b = gid / BLOCK_SIZE;
        let local = gid % BLOCK_SIZE;
        if !self.blocks.contains_key(&b) {
            if self.blocks.len() >= 128 {
                self.blocks.clear();
            }
            if b + 1 < self.engine.block_offsets.len() && b < self.engine.raw_block_lens.len() {
                let s = self.engine.block_offsets[b] as usize;
                let e = self.engine.block_offsets[b + 1] as usize;
                let blob = self.engine.names_blob_slice();
                if s <= e && e <= blob.len() {
                    let src = &blob[s..e];
                    let mut out = vec![0u8; self.engine.raw_block_lens[b] as usize];
                    match self.decomp.decompress_to_buffer(src, &mut out) {
                        Ok(got) => out.truncate(got),
                        Err(_) => out.clear(),
                    }
                    self.blocks.insert(b, out);
                } else {
                    self.blocks.insert(b, Vec::new());
                }
            } else {
                self.blocks.insert(b, Vec::new());
            }
        }
        entry_name_from_block(&self.blocks[&b], local)
    }
}

fn cmp_path_ci(pa: &str, pb: &str) -> std::cmp::Ordering {
    let mut ia = pa.split('\\');
    let mut ib = pb.split('\\');
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(a), Some(b)) => {
                let c = cmp_ascii_ci(a.as_bytes(), b.as_bytes());
                if c != std::cmp::Ordering::Equal {
                    return c;
                }
            }
        }
    }
}

#[inline]
fn dir_rank_of(ranks: &[u32], pid: u32) -> u32 {
    if pid == PARENT_MASK || (pid as usize) >= ranks.len() {
        0
    } else {
        ranks[pid as usize]
    }
}

fn entry_name_from_block(block: &[u8], local_idx: usize) -> &[u8] {
    let mut cur = 0usize;
    let mut start = 0usize;
    for (pos, &b) in block.iter().enumerate() {
        if b == 0 {
            if cur == local_idx {
                return &block[start..pos];
            }
            cur += 1;
            start = pos + 1;
        }
    }
    b""
}

#[inline]
fn is_byte_scan_safe(lower: &str, is_ascii: bool) -> bool {
    is_ascii
        || lower
            .chars()
            .filter(|c| !c.is_ascii())
            .all(|c| c.to_uppercase().eq(std::iter::once(c)))
}

const MAX_KEY_63: u64 = (1u64 << 63) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RankEntry {
    sort_key: u64,
    tie: u32,
    id: u32,
}

impl RankEntry {
    #[inline(always)]
    fn new(id: u32, is_dir: bool, raw_primary: u64, ascending: bool, folders_first: bool) -> Self {
        let clamped = raw_primary.min(MAX_KEY_63);
        let val = if ascending {
            clamped
        } else {
            MAX_KEY_63 - clamped
        };
        Self::new_preordered(id, is_dir, val, ascending, folders_first)
    }

    #[inline(always)]
    fn new_preordered(
        id: u32,
        is_dir: bool,
        ordered_val: u64,
        ascending: bool,
        folders_first: bool,
    ) -> Self {
        let clamped = ordered_val.min(MAX_KEY_63);
        let group: u64 = if folders_first && !is_dir {
            1u64 << 63
        } else {
            0
        };
        let tie = if ascending { id } else { u32::MAX - id };
        Self {
            sort_key: group | clamped,
            tie,
            id,
        }
    }
}

impl PartialOrd for RankEntry {
    #[inline(always)]
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RankEntry {
    #[inline(always)]
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.sort_key
            .cmp(&other.sort_key)
            .then_with(|| self.tie.cmp(&other.tie))
    }
}

struct CompactTopK {
    heap: BinaryHeap<RankEntry>,
    limit: usize,
    worst_key: u64,
    worst_tie: u32,
}

impl CompactTopK {
    fn new(limit: usize) -> Self {
        Self {
            heap: BinaryHeap::with_capacity(limit.min(4096) + 1),
            limit,
            worst_key: u64::MAX,
            worst_tie: u32::MAX,
        }
    }

    #[inline(always)]
    fn push(&mut self, e: RankEntry) {
        if self.limit == 0 {
            return;
        }
        if self.heap.len() < self.limit {
            self.heap.push(e);
            if self.heap.len() == self.limit {
                if let Some(top) = self.heap.peek() {
                    self.worst_key = top.sort_key;
                    self.worst_tie = top.tie;
                }
            }
        } else if e.sort_key < self.worst_key
            || (e.sort_key == self.worst_key && e.tie < self.worst_tie)
        {
            self.heap.pop();
            self.heap.push(e);
            if let Some(top) = self.heap.peek() {
                self.worst_key = top.sort_key;
                self.worst_tie = top.tie;
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChunkAccMode {
    FastName,
    SmallTopK,
    LargeFlat,
}

fn merge_sorted_u32_limit(a: &[u32], b: &[u32], limit: usize, ascending: bool) -> Vec<u32> {
    if limit == 0 {
        return Vec::new();
    }
    if a.is_empty() {
        return if b.len() <= limit || ascending {
            b.iter().copied().take(limit).collect()
        } else {
            b[b.len() - limit..].to_vec()
        };
    }
    if b.is_empty() {
        return if a.len() <= limit || ascending {
            a.iter().copied().take(limit).collect()
        } else {
            a[a.len() - limit..].to_vec()
        };
    }
    let cap = limit.min(a.len() + b.len());
    let mut out = Vec::with_capacity(cap);
    if ascending {
        let mut ia = 0usize;
        let mut ib = 0usize;
        while out.len() < limit && ia < a.len() && ib < b.len() {
            if a[ia] <= b[ib] {
                out.push(a[ia]);
                ia += 1;
            } else {
                out.push(b[ib]);
                ib += 1;
            }
        }
        while out.len() < limit && ia < a.len() {
            out.push(a[ia]);
            ia += 1;
        }
        while out.len() < limit && ib < b.len() {
            out.push(b[ib]);
            ib += 1;
        }
    } else {
        let mut ia = a.len();
        let mut ib = b.len();
        while out.len() < limit && ia > 0 && ib > 0 {
            if a[ia - 1] >= b[ib - 1] {
                out.push(a[ia - 1]);
                ia -= 1;
            } else {
                out.push(b[ib - 1]);
                ib -= 1;
            }
        }
        while out.len() < limit && ia > 0 {
            out.push(a[ia - 1]);
            ia -= 1;
        }
        while out.len() < limit && ib > 0 {
            out.push(b[ib - 1]);
            ib -= 1;
        }
        out.reverse();
    }
    out
}

fn merge_tail(dst: &mut Vec<u32>, src: Vec<u32>, limit: usize) {
    if limit == 0 {
        dst.clear();
        return;
    }
    if src.is_empty() {
        if dst.len() > limit {
            let drop_n = dst.len() - limit;
            dst.drain(..drop_n);
        }
        return;
    }
    if src.len() >= limit {
        *dst = src[src.len() - limit..].to_vec();
    } else {
        let keep_dst = (limit - src.len()).min(dst.len());
        let drop_n = dst.len() - keep_dst;
        if drop_n > 0 {
            dst.drain(..drop_n);
        }
        dst.extend_from_slice(&src);
    }
}

struct ChunkAcc {
    count: usize,
    total_size: u64,
    track_size: bool,
    mode: ChunkAccMode,
    ascending: bool,
    folders_first: bool,
    limit: usize,
    fast_dirs: Vec<u32>,
    fast_files: Vec<u32>,
    topk: CompactTopK,
    flat: Vec<RankEntry>,
}

impl ChunkAcc {
    fn new(opts: &SearchOptions, keep_limit: usize) -> Self {
        let mode = if opts.sort == SortKey::Name {
            ChunkAccMode::FastName
        } else if keep_limit <= 4096 {
            ChunkAccMode::SmallTopK
        } else {
            ChunkAccMode::LargeFlat
        };
        Self {
            count: 0,
            total_size: 0,
            track_size: opts.compute_total_size,
            mode,
            ascending: opts.ascending,
            folders_first: opts.folders_first,
            limit: keep_limit,
            fast_dirs: if mode == ChunkAccMode::FastName {
                Vec::with_capacity(keep_limit.min(512))
            } else {
                Vec::new()
            },
            fast_files: Vec::new(),
            topk: CompactTopK::new(if mode == ChunkAccMode::SmallTopK {
                keep_limit
            } else {
                0
            }),
            flat: Vec::new(),
        }
    }

    #[inline(always)]
    fn push_fast_name(&mut self, id: u32, is_dir: bool, raw_size: Option<u64>) {
        self.count += 1;
        if self.track_size && !is_dir {
            self.total_size = self.total_size.saturating_add(raw_size.unwrap_or(0));
        }
        if self.limit == 0 {
            return;
        }
        let target = if !self.folders_first || is_dir {
            &mut self.fast_dirs
        } else {
            &mut self.fast_files
        };
        if self.ascending {
            if target.len() < self.limit {
                target.push(id);
            }
        } else {
            target.push(id);
            let cap = self.limit.saturating_mul(2).max(256);
            if target.len() >= cap {
                let drop_n = target.len() - self.limit;
                target.drain(..drop_n);
            }
        }
    }

    #[inline(always)]
    fn push_rank(&mut self, entry: RankEntry, is_dir: bool, raw_size: Option<u64>) {
        self.count += 1;
        if self.track_size && !is_dir {
            self.total_size = self.total_size.saturating_add(raw_size.unwrap_or(0));
        }
        if self.limit == 0 {
            return;
        }
        match self.mode {
            ChunkAccMode::SmallTopK => self.topk.push(entry),
            ChunkAccMode::LargeFlat => {
                self.flat.push(entry);
                let cap = self
                    .limit
                    .saturating_add((self.limit / 2).min(65_536))
                    .max(self.limit.saturating_add(1));
                if self.flat.len() >= cap {
                    self.flat.select_nth_unstable(self.limit);
                    self.flat.truncate(self.limit);
                }
            }
            ChunkAccMode::FastName => unreachable!(),
        }
    }

    fn merge_disjoint_sorted(&mut self, other: Self) {
        if self.mode != ChunkAccMode::FastName {
            self.merge_from(other);
            return;
        }
        self.count += other.count;
        self.total_size = self.total_size.saturating_add(other.total_size);
        if self.limit == 0 {
            return;
        }
        self.fast_dirs =
            merge_sorted_u32_limit(&self.fast_dirs, &other.fast_dirs, self.limit, self.ascending);
        if self.folders_first {
            self.fast_files = merge_sorted_u32_limit(
                &self.fast_files,
                &other.fast_files,
                self.limit,
                self.ascending,
            );
        }
    }

    fn merge_from(&mut self, mut other: Self) {
        self.count += other.count;
        self.total_size = self.total_size.saturating_add(other.total_size);
        if self.limit == 0 {
            return;
        }
        match self.mode {
            ChunkAccMode::FastName => {
                if self.ascending {
                    if self.fast_dirs.len() < self.limit && !other.fast_dirs.is_empty() {
                        let need = self.limit - self.fast_dirs.len();
                        let take = need.min(other.fast_dirs.len());
                        self.fast_dirs.extend_from_slice(&other.fast_dirs[..take]);
                    }
                    if self.folders_first
                        && self.fast_files.len() < self.limit
                        && !other.fast_files.is_empty()
                    {
                        let need = self.limit - self.fast_files.len();
                        let take = need.min(other.fast_files.len());
                        self.fast_files.extend_from_slice(&other.fast_files[..take]);
                    }
                } else {
                    merge_tail(&mut self.fast_dirs, other.fast_dirs, self.limit);
                    if self.folders_first {
                        merge_tail(&mut self.fast_files, other.fast_files, self.limit);
                    }
                }
            }
            ChunkAccMode::SmallTopK => {
                for item in other.topk.heap {
                    self.topk.push(item);
                }
            }
            ChunkAccMode::LargeFlat => {
                self.flat.append(&mut other.flat);
                let cap = self
                    .limit
                    .saturating_add((self.limit / 2).min(65_536))
                    .max(self.limit.saturating_add(1));
                if self.flat.len() >= cap {
                    self.flat.select_nth_unstable(self.limit);
                    self.flat.truncate(self.limit);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::{IndexBuilder, RawInputEntry};
    use crate::format::{decode_delta_u16, encode_delta_u16, intersect_sorted_u16, DirectHandle};
    use crate::DeltaOverlay;
    use std::fs;
    use std::io::Write;

    fn sample_entries() -> Vec<RawInputEntry> {
        vec![
            RawInputEntry { full_path: "D:\\work".into(), is_dir: true, size: None, mtime_sec: 100 },
            RawInputEntry { full_path: "D:\\work\\docs".into(), is_dir: true, size: None, mtime_sec: 200 },
            RawInputEntry { full_path: "D:\\work\\fpga_top.v".into(), is_dir: false, size: Some(1500), mtime_sec: 300 },
            RawInputEntry { full_path: "D:\\work\\docs\\manual.pdf".into(), is_dir: false, size: Some(25_000_000), mtime_sec: 400 },
            RawInputEntry { full_path: "D:\\work\\docs\\draft_note.pdf".into(), is_dir: false, size: Some(1024), mtime_sec: 500 },
            RawInputEntry { full_path: "D:\\work\\docs\\中文文档.pdf".into(), is_dir: false, size: Some(5_000_000_000), mtime_sec: 600 },
            RawInputEntry { full_path: "D:\\work\\docs\\FPGA设计文档.pdf".into(), is_dir: false, size: Some(2048), mtime_sec: 650 },
            RawInputEntry { full_path: "D:\\work\\kernel32_stub.dll".into(), is_dir: false, size: Some(4096), mtime_sec: 700 },
            RawInputEntry { full_path: "D:\\work\\FpgaTop.V".into(), is_dir: false, size: Some(300), mtime_sec: 800 },
        ]
    }

    #[test]
    fn delta_varint_roundtrip() {
        let a = vec![0u16, 1, 5, 130, 500, 16384, 29214];
        let b = vec![1u16, 2, 130, 999, 29214];
        let mut buf = Vec::new();
        encode_delta_u16(&a, &mut buf);
        let mut dec = Vec::new();
        decode_delta_u16(&buf, &mut dec);
        assert_eq!(a, dec);
        let mut inter = Vec::new();
        intersect_sorted_u16(&a, &b, &mut inter);
        assert_eq!(inter, vec![1, 130, 29214]);
    }

    #[test]
    fn direct_file_unaligned() {
        let dir = std::env::temp_dir().join("lighthing_direct_test");
        let _ = fs::create_dir_all(&dir);
        let p = dir.join("blob.bin");
        let payload: Vec<u8> = (0..10_000usize).map(|i| (i % 251) as u8).collect();
        fs::File::create(&p).unwrap().write_all(&payload).unwrap();
        let dh = DirectHandle::open(&p).unwrap();
        let mut buf = AlignedBuf::new(4096);
        let (slice, read_bytes) = dh.read_unbuffered(4090, 500, &mut buf).unwrap();
        assert_eq!(slice, &payload[4090..4590]);
        assert_eq!(read_bytes, 8192);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn end_to_end_hybrid_modes_and_advanced_opts() {
        let dir = std::env::temp_dir().join("lighthing_e2e_test2");
        let _ = fs::create_dir_all(&dir);
        let idx_path = dir.join("test.lthg");
        let summary = IndexBuilder::build(sample_entries(), &idx_path).unwrap();
        assert_eq!(summary.total_entries, 9);

        let mut eng = HybridEngine::open(&idx_path, StorageMode::SsdMmap).unwrap();

        let queries = [
            ("", SortKey::Name, true, true, 9),
            ("kernel32", SortKey::Name, true, false, 1),
            ("ext:pdf !draft", SortKey::Size, false, false, 3),
            ("ext:pdf size:>10mb", SortKey::Name, true, false, 2),
            ("path:docs ext:pdf", SortKey::Name, true, false, 4),
            ("中文", SortKey::Name, true, false, 1),
            ("fp", SortKey::Name, true, false, 3),
            ("no_such_item_xyz", SortKey::Name, true, false, 0),
        ];

        for mode in [StorageMode::SsdMmap, StorageMode::InMemory, StorageMode::SsdDirectCold] {
            eng.switch_mode(mode).unwrap();
            for (q, sort, asc, ff, expected_hits) in &queries {
                let st = eng.search(
                    &SearchOptions {
                        query: (*q).to_string(),
                        limit: 50,
                        sort: *sort,
                        ascending: *asc,
                        folders_first: *ff,
                        ..Default::default()
                    },
                    None,
                );
                assert_eq!(st.total_hits, *expected_hits, "mode={mode:?} query={q}");
            }

            // Offset + compute_total_size
            let paged = eng.search(
                &SearchOptions {
                    query: "ext:pdf".into(),
                    limit: 1,
                    offset: 1,
                    sort: SortKey::Size,
                    ascending: false,
                    compute_total_size: true,
                    ..Default::default()
                },
                None,
            );
            assert_eq!(paged.total_hits, 4);
            assert_eq!(paged.hits.len(), 1);
            assert_eq!(paged.hits[0].name, "manual.pdf");
            assert_eq!(paged.total_size_bytes, 5_000_000_000 + 25_000_000 + 2048 + 1024);

            // Pinyin + mixed English queries across all 3 modes
            for (pq, p_hits) in [
                ("zw", 1usize),
                ("wd", 2),
                ("wendang", 2),
                ("wend", 2),
                ("fpga wd", 1),
                ("fpgasjwd", 1),
                ("ext:pdf wd", 2),
                ("ext:pdf !fpga wd", 1),
            ] {
                let ps = eng.search(
                    &SearchOptions {
                        query: pq.into(),
                        limit: 50,
                        pinyin: true,
                        ..Default::default()
                    },
                    None,
                );
                assert_eq!(ps.total_hits, p_hits, "pinyin mode={mode:?} query={pq}");
            }

            // Match case + regex + whole word
            let mc = eng.search(
                &SearchOptions {
                    query: "FpgaTop".into(),
                    match_case: true,
                    ..Default::default()
                },
                None,
            );
            assert_eq!(mc.total_hits, 1);

            let rx = eng.search(
                &SearchOptions {
                    query: r"^manual\.(pdf|txt)$".into(),
                    regex: true,
                    ..Default::default()
                },
                None,
            );
            assert_eq!(rx.total_hits, 1);

            let ww = eng.search(
                &SearchOptions {
                    query: "fpga".into(),
                    whole_word: true,
                    ..Default::default()
                },
                None,
            );
            assert_eq!(ww.total_hits, 1); // "FPGA设计文档.pdf" matches; "fpga_top" has '_'

            let ww0 = eng.search(
                &SearchOptions {
                    query: "kernel32".into(),
                    whole_word: true,
                    ..Default::default()
                },
                None,
            );
            assert_eq!(ww0.total_hits, 0); // "kernel32_stub" has '_'
        }

        // Virtual search + materialize + find_entry_id_by_path
        eng.switch_mode(StorageMode::SsdMmap).unwrap();
        let virt = eng.search_virtual(&SearchOptions::default(), 1000, None);
        assert_eq!(virt.visible_count(), 9);
        let row0 = eng.materialize_entry(virt.entry_id_at(0).unwrap(), None);
        assert!(!row0.name.is_empty());
        let fp_eid = eng
            .find_entry_id_by_path(r"D:\work\docs\FPGA设计文档.pdf")
            .unwrap();
        assert_eq!(eng.materialize_entry(fp_eid, None).name, "FPGA设计文档.pdf");
        assert!(eng.find_entry_id_by_path(r"D:\work\docs").is_some());
        assert!(eng.find_entry_id_by_path(r"D:\nonexistent\a.txt").is_none());

        // DeltaOverlay
        let mut ov = DeltaOverlay::new(eng.total_entries());
        assert!(ov.apply_upsert(&eng, r"D:\work\new_fpga_module.v", false, Some(888), 999));
        assert!(ov.apply_upsert(&eng, r"D:\work\小县城223", true, None, 1000));
        assert!(ov.apply_upsert(&eng, r"D:\work\小县城223\笔记.md", false, Some(77), 1001));
        ov.apply_delete(0);

        let st_ov = eng.search(
            &SearchOptions {
                query: "new_fpga_module".into(),
                limit: 10,
                ..Default::default()
            },
            Some(&ov),
        );
        assert_eq!(st_ov.total_hits, 1);

        // Live Chinese folder found by Pinyin + folder: filter
        let st_py = eng.search(
            &SearchOptions {
                query: "folder: xiaoxiancheng".into(),
                limit: 10,
                pinyin: true,
                ..Default::default()
            },
            Some(&ov),
        );
        assert_eq!(st_py.total_hits, 1);
        assert_eq!(st_py.hits[0].name, "小县城223");

        // Deleting live folder cascades to nested live file
        assert!(ov.apply_remove(&eng, r"D:\work\小县城223"));
        let st_gone = eng.search(
            &SearchOptions {
                query: "xiaoxiancheng".into(),
                limit: 10,
                pinyin: true,
                ..Default::default()
            },
            Some(&ov),
        );
        assert_eq!(st_gone.total_hits, 0);
        let st_child_gone = eng.search(
            &SearchOptions {
                query: "笔记.md".into(),
                limit: 10,
                ..Default::default()
            },
            Some(&ov),
        );
        assert_eq!(st_child_gone.total_hits, 0);

        // Export merged + atomic hot_swap compaction
        let merged = eng.export_merged_entries(Some(&ov));
        drop(eng);
        let shared = RwLock::new(HybridEngine::open(&idx_path, StorageMode::SsdMmap).unwrap());
        let tmp_path = idx_path.with_extension("lthg.tmp");
        crate::IndexBuilder::build(merged, &tmp_path).unwrap();
        HybridEngine::hot_swap_from_tmp(&shared, &tmp_path, &idx_path).unwrap();
        assert!(shared.read().unwrap().find_entry_id_by_path(r"D:\work\new_fpga_module.v").is_some());
        assert!(idx_path.with_extension("lthg.bak").is_file());

        drop(shared);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn progressive_topk_matches_full_sort_all_keys() {
        let dir = std::env::temp_dir().join("lighthing_progressive_sort_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let idx_path = dir.join("sort.lthg");

        let mut entries = Vec::with_capacity(12_100);
        let dirs = ["C:\\Alpha", "C:\\Alpha\\Sub1", "C:\\Beta", "D:\\Work", "D:\\Work\\Zed"];
        for d in dirs {
            entries.push(RawInputEntry {
                full_path: d.to_string(),
                is_dir: true,
                size: None,
                mtime_sec: 1_700_000_000,
            });
        }
        for i in 0..12_000u32 {
            let parent = dirs[(i as usize) % dirs.len()];
            let sz = if i % 97 == 0 {
                5_000_000_000u64 + (i as u64) * 1024
            } else {
                ((i as u64 * 7919) % 10_000_000) + 128
            };
            let fname = if i % 40 == 0 {
                format!("{parent}\\设计文档_{:05}.bin", (i * 37) % 12_000)
            } else {
                format!("{parent}\\item_{:05}.bin", (i * 37) % 12_000)
            };
            entries.push(RawInputEntry {
                full_path: fname,
                is_dir: false,
                size: Some(sz),
                mtime_sec: 1_700_000_000 + ((i * 53) % 500_000),
            });
        }

        let summary = IndexBuilder::build(entries, &idx_path).unwrap();
        assert_eq!(summary.total_entries, 12_005);

        let eng = HybridEngine::open(&idx_path, StorageMode::SsdMmap).unwrap();
        let ranks = eng.get_dir_ranks();
        let paf = eng.paf_slice();
        let mtimes = eng.mtime_sec_slice();

        for sort in [SortKey::Name, SortKey::Path, SortKey::Size, SortKey::Modified] {
            for ascending in [true, false] {
                for folders_first in [true, false] {
                    let opts = SearchOptions {
                        query: String::new(),
                        limit: 5000,
                        sort,
                        ascending,
                        folders_first,
                        ..Default::default()
                    };
                    let s1 = eng.search_virtual(&opts, 128, None);
                    let s2 = eng.search_virtual(&opts, 5000, None);
                    assert_eq!(s1.total_hits, 12_005);
                    assert_eq!(s2.total_hits, 12_005);

                    let ids1: Vec<u32> = (0..s1.visible_count())
                        .map(|r| s1.entry_id_at(r).unwrap())
                        .collect();
                    let ids2: Vec<u32> = (0..s2.visible_count())
                        .map(|r| s2.entry_id_at(r).unwrap())
                        .collect();
                    let expect1 = if matches!(s1.backing, VirtualBacking::AllById { .. }) {
                        12_005
                    } else {
                        128
                    };
                    let expect2 = if matches!(s2.backing, VirtualBacking::AllById { .. }) {
                        12_005
                    } else {
                        5000
                    };
                    assert_eq!(ids1.len(), expect1);
                    assert_eq!(ids2.len(), expect2);
                    assert_eq!(
                        &ids1[..128],
                        &ids2[..128],
                        "Stage 1 prefix mismatch for sort={sort:?} asc={ascending} ff={folders_first}"
                    );

                    // Verify monotonic ordering on Stage 2
                    for w in ids2.windows(2) {
                        let ga = w[0] as usize;
                        let gb = w[1] as usize;
                        let da = (paf[ga] & FLAG_IS_DIR) != 0;
                        let db = (paf[gb] & FLAG_IS_DIR) != 0;
                        if folders_first && da != db {
                            assert!(da && !db, "folders_first violated");
                            continue;
                        }
                        let ka = match sort {
                            SortKey::Name => ga as u64,
                            SortKey::Size => eng.entry_size(ga).unwrap_or(0),
                            SortKey::Modified => mtimes[ga] as u64,
                            SortKey::Path => dir_rank_of(ranks, paf[ga] & PARENT_MASK) as u64,
                        };
                        let kb = match sort {
                            SortKey::Name => gb as u64,
                            SortKey::Size => eng.entry_size(gb).unwrap_or(0),
                            SortKey::Modified => mtimes[gb] as u64,
                            SortKey::Path => dir_rank_of(ranks, paf[gb] & PARENT_MASK) as u64,
                        };
                        let ok = if ascending {
                            (ka, ga) <= (kb, gb)
                        } else {
                            (ka, ga) >= (kb, gb)
                        };
                        assert!(
                            ok,
                            "order violated sort={sort:?} asc={ascending} ff={folders_first}: ({ka},{ga}) vs ({kb},{gb})"
                        );
                    }
                }
            }
        }

        // Metadata-only folder: and file: queries bypass Zstd block decompression
        for (q, expected) in [("folder:", 5usize), ("file:", 12_000usize)] {
            let opts = SearchOptions {
                query: q.into(),
                limit: 5000,
                sort: SortKey::Size,
                ascending: false,
                ..Default::default()
            };
            let v1 = eng.search_virtual(&opts, 128, None);
            let v2 = eng.search_virtual(&opts, 5000, None);
            assert_eq!(v1.blocks_scanned, 0);
            assert_eq!(v2.blocks_scanned, 0);
            assert_eq!(v1.total_hits, expected);
            assert_eq!(v2.total_hits, expected);
            let n = expected.min(128);
            let ids1: Vec<u32> = (0..n).map(|r| v1.entry_id_at(r).unwrap()).collect();
            let ids2: Vec<u32> = (0..n).map(|r| v2.entry_id_at(r).unwrap()).collect();
            assert_eq!(ids1, ids2);
        }

        // Verify Stage 1 vs Stage 2 Name ASC/DESC prefix consistency with Pinyin merge_disjoint_sorted
        for ascending in [true, false] {
            let popts = SearchOptions {
                query: "0".into(),
                limit: 5000,
                sort: SortKey::Name,
                ascending,
                pinyin: true,
                folders_first: true,
                ..Default::default()
            };
            let pv1 = eng.search_virtual(&popts, 128, None);
            let pv2 = eng.search_virtual(&popts, 5000, None);
            assert!(pv1.total_hits > 128);
            assert_eq!(pv1.total_hits, pv2.total_hits);
            let pids1: Vec<u32> = (0..128).map(|r| pv1.entry_id_at(r).unwrap()).collect();
            let pids2: Vec<u32> = (0..128).map(|r| pv2.entry_id_at(r).unwrap()).collect();
            assert_eq!(pids1, pids2, "Pinyin Name merge Stage 1/2 mismatch asc={ascending}");
        }

        drop(eng);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn base_dir_cascade_delete_whitespace_path_future_mtime_and_overlay_merge() {
        let dir = std::env::temp_dir().join("lighthing_core_step1_fixes_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let idx_path = dir.join("test.lthg");

        let now = 1_700_000_000u32;
        let future = 2_050_000_000u32;
        let entries = vec![
            RawInputEntry {
                full_path: r"D:\Proj\SubA".into(),
                is_dir: true,
                size: None,
                mtime_sec: now - 200,
            },
            RawInputEntry {
                full_path: r"D:\Proj\SubA\Deep".into(),
                is_dir: true,
                size: None,
                mtime_sec: now - 150,
            },
            RawInputEntry {
                full_path: r"D:\Proj\SubA\alpha.v".into(),
                is_dir: false,
                size: Some(100),
                mtime_sec: now - 10,
            },
            RawInputEntry {
                full_path: r"D:\Proj\SubA\Deep\beta.v".into(),
                is_dir: false,
                size: Some(200),
                mtime_sec: future,
            },
            RawInputEntry {
                full_path: r"D:\Proj\keep.v".into(),
                is_dir: false,
                size: Some(500),
                mtime_sec: now - 50,
            },
            RawInputEntry {
                full_path: "D:\\Proj\\stubborn_ ".into(),
                is_dir: true,
                size: None,
                mtime_sec: now - 30,
            },
        ];
        IndexBuilder::build(entries, &idx_path).unwrap();
        let eng = HybridEngine::open(&idx_path, StorageMode::SsdMmap).unwrap();

        // 1. Literal trailing-space folder lookup (preserved without .trim())
        let sp_ids = eng.find_all_entry_ids_by_path("D:\\Proj\\stubborn_ ");
        assert_eq!(sp_ids.len(), 1);
        assert!(eng.find_dir_id_by_path("D:\\Proj\\stubborn_ ").is_some());

        // 2. Future Date Modified sorting (PushToEnd / Exclude / Normal) with overlay item
        let mut ov = DeltaOverlay::new(eng.total_entries());
        ov.apply_upsert(&eng, r"D:\Proj\live_newer.v", false, Some(300), now - 5);
        ov.apply_upsert(&eng, r"D:\Proj\live_future.v", false, Some(400), future + 100);

        // DESC + PushToEnd: newest valid first (live_newer.v, alpha.v, ...), future items at END!
        let v_push = eng.search_virtual(
            &SearchOptions {
                query: String::new(),
                limit: 100,
                sort: SortKey::Modified,
                ascending: false,
                folders_first: false,
                future_mtime_mode: FutureMtimeMode::PushToEnd,
                now_unix_sec: Some(now),
                ..Default::default()
            },
            100,
            Some(&ov),
        );
        let names_push: Vec<String> = (0..v_push.visible_count())
            .map(|r| eng.materialize_entry(v_push.entry_id_at(r).unwrap(), Some(&ov)).name)
            .collect();
        assert_eq!(names_push.first().unwrap(), "live_newer.v");
        assert!(
            matches!(names_push.last().unwrap().as_str(), "beta.v" | "live_future.v"),
            "future timestamps must be pushed to end: {names_push:?}"
        );
        let n_len = names_push.len();
        assert!(
            names_push[n_len - 2..].contains(&"beta.v".to_string())
                && names_push[n_len - 2..].contains(&"live_future.v".to_string()),
            "both base & overlay future timestamps must be at tail: {names_push:?}"
        );

        // ASC + PushToEnd: oldest valid first, future timestamps still at END!
        let v_push_asc = eng.search_virtual(
            &SearchOptions {
                query: String::new(),
                limit: 100,
                sort: SortKey::Modified,
                ascending: true,
                folders_first: false,
                future_mtime_mode: FutureMtimeMode::PushToEnd,
                now_unix_sec: Some(now),
                ..Default::default()
            },
            100,
            Some(&ov),
        );
        let names_asc: Vec<String> = (0..v_push_asc.visible_count())
            .map(|r| eng.materialize_entry(v_push_asc.entry_id_at(r).unwrap(), Some(&ov)).name)
            .collect();
        assert!(
            names_asc[names_asc.len() - 2..].contains(&"beta.v".to_string())
                && names_asc[names_asc.len() - 2..].contains(&"live_future.v".to_string()),
            "ASC must also push future timestamps to end: {names_asc:?}"
        );

        // Exclude: future timestamps hidden completely
        let v_excl = eng.search_virtual(
            &SearchOptions {
                query: String::new(),
                limit: 100,
                sort: SortKey::Modified,
                ascending: false,
                future_mtime_mode: FutureMtimeMode::Exclude,
                now_unix_sec: Some(now),
                ..Default::default()
            },
            100,
            Some(&ov),
        );
        let names_excl: Vec<String> = (0..v_excl.visible_count())
            .map(|r| eng.materialize_entry(v_excl.entry_id_at(r).unwrap(), Some(&ov)).name)
            .collect();
        assert!(!names_excl.contains(&"beta.v".to_string()));
        assert!(!names_excl.contains(&"live_future.v".to_string()));
        assert_eq!(v_excl.total_hits, 6);

        // Normal: future timestamp sorts at top in DESC
        let v_norm = eng.search_virtual(
            &SearchOptions {
                query: String::new(),
                limit: 100,
                sort: SortKey::Modified,
                ascending: false,
                future_mtime_mode: FutureMtimeMode::Normal,
                now_unix_sec: Some(now),
                ..Default::default()
            },
            100,
            Some(&ov),
        );
        let first_norm = eng.materialize_entry(v_norm.entry_id_at(0).unwrap(), Some(&ov));
        assert_eq!(first_norm.name, "live_future.v");

        // 3. Name + Path + Size sort with DeltaOverlay merge consistency
        for sort in [SortKey::Name, SortKey::Path, SortKey::Size] {
            for asc in [true, false] {
                for ff in [true, false] {
                    let vo = eng.search_virtual(
                        &SearchOptions {
                            query: String::new(),
                            limit: 100,
                            sort,
                            ascending: asc,
                            folders_first: ff,
                            ..Default::default()
                        },
                        100,
                        Some(&ov),
                    );
                    assert_eq!(vo.total_hits, 8);
                    assert_eq!(vo.visible_count(), 8);
                }
            }
        }

        // 4. Deleting base directory SubA cascades to Deep, alpha.v, beta.v
        assert!(ov.apply_remove(&eng, r"D:\Proj\SubA"));
        let after_del = eng.search(
            &SearchOptions {
                query: "ext:v".into(),
                limit: 50,
                ..Default::default()
            },
            Some(&ov),
        );
        let rem_names: Vec<String> = after_del.hits.into_iter().map(|h| h.name).collect();
        assert!(!rem_names.contains(&"alpha.v".to_string()));
        assert!(!rem_names.contains(&"beta.v".to_string()));
        assert!(rem_names.contains(&"keep.v".to_string()));

        // 5. Deleting trailing-space folder works cleanly
        assert!(ov.apply_remove(&eng, "D:\\Proj\\stubborn_ "));

        // 6. Cooperative cancellation returns None when generation mismatches
        let gen_atom = AtomicU64::new(9);
        assert!(eng
            .search_virtual_cancellable(
                &SearchOptions::default(),
                100,
                Some(&ov),
                Some((&gen_atom, 8)),
            )
            .is_none());

        drop(eng);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dir_path_bloom_filter_exact_prefix_match() {
        let dir_parent = vec![u32::MAX, 0, 1, 0];
        let names: [&[u8]; 4] = [b"C:", b"Users", b"Frank", b"\xE5\xB0\x8F\xE5\x8E\xBF\xE5\x9F\x8E"];
        let mut dir_name_offsets = vec![0u32];
        let mut dir_name_bytes = Vec::new();
        for s in names {
            dir_name_bytes.extend_from_slice(s);
            dir_name_offsets.push(dir_name_bytes.len() as u32);
        }
        let bloom = DirPathFilter::build_unconditional((
            &dir_parent,
            &dir_name_offsets,
            &dir_name_bytes,
        ));
        assert!(bloom.may_contain("c:"));
        assert!(bloom.may_contain(r"C:\users"));
        assert!(bloom.may_contain(r"c:\USERS\frank"));
        assert!(bloom.may_contain("C:\\小县城"));
        assert!(!bloom.may_contain(r"C:\Temp\nonexistent_temp_12345.tmp"));
        assert!(!bloom.may_contain(r"D:\Users\Frank"));
    }

    #[test]
    fn compact_with_overlay_matches_full_rebuild() {
        let dir = std::env::temp_dir().join("lighthing_streaming_compact_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let base_path = dir.join("base.lthg");
        let stream_path = dir.join("stream.lthg");
        let full_path = dir.join("full.lthg");

        let mut base_entries = vec![
            RawInputEntry {
                full_path: r"C:\Work".into(),
                is_dir: true,
                size: None,
                mtime_sec: 100,
            },
            RawInputEntry {
                full_path: r"C:\Work\Sub".into(),
                is_dir: true,
                size: None,
                mtime_sec: 101,
            },
            RawInputEntry {
                full_path: r"C:\Work\huge_old.bin".into(),
                is_dir: false,
                size: Some(6_000_000_000),
                mtime_sec: 102,
            },
            RawInputEntry {
                full_path: r"C:\Work\Sub\keep.txt".into(),
                is_dir: false,
                size: Some(1234),
                mtime_sec: 103,
            },
            RawInputEntry {
                full_path: r"C:\Work\unknown_sz.dat".into(),
                is_dir: false,
                size: None,
                mtime_sec: 104,
            },
            RawInputEntry {
                full_path: r"C:\Work\设计文档.md".into(),
                is_dir: false,
                size: Some(555),
                mtime_sec: 105,
            },
        ];
        for i in 0..600u32 {
            base_entries.push(RawInputEntry {
                full_path: format!(r"C:\Work\Sub\f_{i:04}.v"),
                is_dir: false,
                size: Some(100 + i as u64),
                mtime_sec: 200 + i,
            });
        }
        IndexBuilder::build(base_entries, &base_path).unwrap();

        let eng = HybridEngine::open(&base_path, StorageMode::SsdMmap).unwrap();
        let mut ov = DeltaOverlay::new(eng.total_entries());
        assert!(ov.apply_remove(&eng, r"C:\Work\huge_old.bin"));
        assert!(ov.apply_remove(&eng, r"C:\Work\Sub\f_0010.v"));
        assert!(ov.apply_upsert(&eng, r"C:\Work\Sub\keep.txt", false, Some(4321), 500));
        assert!(ov.apply_upsert(&eng, r"C:\NewRoot\Nested", true, None, 600));
        assert!(ov.apply_upsert(&eng, r"C:\NewRoot\Nested\new_big.iso", false, Some(7_500_000_000), 601));
        assert!(ov.apply_upsert(&eng, r"C:\NewRoot\Nested\新文件.sv", false, Some(88), 602));

        let merged = eng.export_merged_entries(Some(&ov));
        let sum_full = IndexBuilder::build(merged, &full_path).unwrap();
        let sum_stream = eng.compact_with_overlay(Some(&ov), &stream_path).unwrap();
        assert_eq!(sum_stream.total_entries, sum_full.total_entries);
        assert_eq!(sum_stream.num_files, sum_full.num_files);
        assert_eq!(sum_stream.num_dirs, sum_full.num_dirs);
        assert_eq!(sum_stream.num_blocks, sum_full.num_blocks);

        let eng_full = HybridEngine::open(&full_path, StorageMode::SsdMmap).unwrap();
        let eng_stream = HybridEngine::open(&stream_path, StorageMode::SsdMmap).unwrap();
        assert_eq!(eng_stream.total_entries(), eng_full.total_entries());

        let all_opts = SearchOptions {
            query: String::new(),
            limit: 5000,
            sort: SortKey::Name,
            ascending: true,
            ..Default::default()
        };
        let r_full = eng_full.search(&all_opts, None);
        let r_stream = eng_stream.search(&all_opts, None);
        assert_eq!(r_stream.total_hits, r_full.total_hits);
        assert_eq!(r_stream.hits.len(), r_full.hits.len());
        for (a, b) in r_stream.hits.iter().zip(r_full.hits.iter()) {
            assert_eq!(a.name, b.name);
            assert_eq!(a.path, b.path);
            assert_eq!(a.size, b.size);
            assert_eq!(a.mtime_sec, b.mtime_sec);
            assert_eq!(a.is_dir, b.is_dir);
        }

        // Verify inverted indexes (trigram, ext, pinyin, removed item absence)
        let q_sv = eng_stream.search(
            &SearchOptions { query: "ext:sv".into(), limit: 10, ..Default::default() },
            None,
        );
        assert_eq!(q_sv.total_hits, 1);
        assert_eq!(q_sv.hits[0].name, "新文件.sv");

        let q_py = eng_stream.search(
            &SearchOptions { query: "xwj".into(), limit: 10, pinyin: true, ..Default::default() },
            None,
        );
        assert_eq!(q_py.total_hits, 1);

        let q_gone = eng_stream.search(
            &SearchOptions { query: "huge_old".into(), limit: 10, ..Default::default() },
            None,
        );
        assert_eq!(q_gone.total_hits, 0);

        drop(eng);
        drop(eng_full);
        drop(eng_stream);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepared_in_ram_rejects_stale_snapshot_after_hot_swap() {
        let dir = std::env::temp_dir().join("lighthing_stale_prepared_inram_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let idx1 = dir.join("v1.lthg");
        let idx2 = dir.join("v2.lthg");

        IndexBuilder::build(
            vec![RawInputEntry {
                full_path: r"C:\only_in_v1.txt".into(),
                is_dir: false,
                size: Some(10),
                mtime_sec: 100,
            }],
            &idx1,
        )
        .unwrap();
        IndexBuilder::build(
            vec![RawInputEntry {
                full_path: r"C:\only_in_v2.txt".into(),
                is_dir: false,
                size: Some(20),
                mtime_sec: 200,
            }],
            &idx2,
        )
        .unwrap();

        let eng1 = HybridEngine::open(&idx1, StorageMode::SsdMmap).unwrap();
        let stale_prep = eng1.prepare_in_ram().unwrap();
        drop(eng1);

        let mut eng2 = HybridEngine::open(&idx2, StorageMode::SsdMmap).unwrap();
        eng2.apply_mode_switch(StorageMode::InMemory, Some(stale_prep));
        let hits = eng2.search(&SearchOptions::default(), None);
        assert_eq!(hits.total_hits, 1);
        assert_eq!(hits.hits[0].name, "only_in_v2.txt");

        drop(eng2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn collect_direct_children_batch_matches_exact_direct_children() {
        let dir = std::env::temp_dir().join("lighthing_direct_children_batch_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let idx = dir.join("test.lthg");

        let entries = vec![
            RawInputEntry { full_path: r"D:".into(), is_dir: true, size: None, mtime_sec: 1 },
            RawInputEntry { full_path: r"D:\top.txt".into(), is_dir: false, size: Some(10), mtime_sec: 2 },
            RawInputEntry { full_path: r"D:\Work".into(), is_dir: true, size: None, mtime_sec: 3 },
            RawInputEntry { full_path: r"D:\Work\项目".into(), is_dir: true, size: None, mtime_sec: 4 },
            RawInputEntry { full_path: r"D:\Work\a.rs".into(), is_dir: false, size: Some(20), mtime_sec: 5 },
            RawInputEntry { full_path: r"D:\Work\项目\deep.exe".into(), is_dir: false, size: Some(99), mtime_sec: 6 },
            RawInputEntry { full_path: r"D:\EmptyDir".into(), is_dir: true, size: None, mtime_sec: 7 },
        ];
        IndexBuilder::build(entries, &idx).unwrap();
        let eng = HybridEngine::open(&idx, StorageMode::SsdMmap).unwrap();

        let batch = eng.collect_direct_children_batch(&[
            r"D:\",
            r"D:\Work",
            r"D:\Work\项目",
            r"D:\EmptyDir",
            r"D:\Missing",
        ]);
        assert_eq!(batch.len(), 5);

        let names = |ids: &[u32]| -> Vec<String> {
            let mut v: Vec<String> = ids
                .iter()
                .map(|&id| eng.materialize_entry(id, None).name)
                .collect();
            v.sort();
            v
        };
        assert_eq!(names(&batch[0]), vec!["EmptyDir", "Work", "top.txt"]);
        assert_eq!(names(&batch[1]), vec!["a.rs", "项目"]);
        assert_eq!(names(&batch[2]), vec!["deep.exe"]);
        assert!(batch[3].is_empty());
        assert!(batch[4].is_empty());

        let infos = eng.collect_direct_children_info_batch(
            &[r"D:\", r"D:\Work", r"D:\Work\项目"],
            |_| false,
        );
        assert_eq!(infos[0].len(), 3);
        let work_a = infos[1].iter().find(|c| c.name == "a.rs").unwrap();
        assert_eq!(work_a.size, Some(20));
        assert_eq!(work_a.mtime_sec, 5);
        assert!(!work_a.is_dir);
        let deep = infos[2].iter().find(|c| c.name == "deep.exe").unwrap();
        assert_eq!(deep.size, Some(99));

        let summary = eng.collect_drive_dir_summary('d', 1000, |_| false);
        assert_eq!(summary.dirs.len(), 4);
        let root_sum = summary.dirs.get(&crate::overlay::path_hash128_full(r"D:\")).unwrap();
        assert_eq!(root_sum.1, 3);
        assert_eq!(root_sum.2, 7);
        let work_sum = summary.dirs.get(&crate::overlay::path_hash128_full(r"D:\work")).unwrap();
        assert_eq!(work_sum.1, 2);
        assert_eq!(work_sum.2, 5);

        drop(eng);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn collect_drives_dir_summaries_matches_single_drive() {
        let dir = std::env::temp_dir().join(format!(
            "lighthing_multi_drive_sum_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let idx = dir.join("index.lthg");
        let entries = vec![
            RawInputEntry { full_path: r"C:\".into(), is_dir: true, size: None, mtime_sec: 1 },
            RawInputEntry { full_path: r"C:\Win".into(), is_dir: true, size: None, mtime_sec: 2 },
            RawInputEntry { full_path: r"C:\Win\a.dll".into(), is_dir: false, size: Some(10), mtime_sec: 11 },
            RawInputEntry { full_path: r"D:\".into(), is_dir: true, size: None, mtime_sec: 3 },
            RawInputEntry { full_path: r"D:\Work".into(), is_dir: true, size: None, mtime_sec: 4 },
            RawInputEntry { full_path: r"D:\Work\b.xlsx".into(), is_dir: false, size: Some(20), mtime_sec: 22 },
            RawInputEntry { full_path: r"E:\Ignore\c.txt".into(), is_dir: false, size: Some(5), mtime_sec: 9 },
        ];
        IndexBuilder::build(entries, &idx).unwrap();
        let eng = HybridEngine::open(&idx, StorageMode::SsdMmap).unwrap();

        let multi = eng.collect_drives_dir_summaries(&['c', 'D', 'd'], 1000, |_| false);
        assert_eq!(multi.len(), 2);
        let sc = eng.collect_drive_dir_summary('C', 1000, |_| false);
        let sd = eng.collect_drive_dir_summary('D', 1000, |_| false);
        assert_eq!(multi.get(&'C').unwrap().base_sig, sc.base_sig);
        assert_eq!(multi.get(&'C').unwrap().dirs, sc.dirs);
        assert_eq!(multi.get(&'D').unwrap().base_sig, sd.base_sig);
        assert_eq!(multi.get(&'D').unwrap().dirs, sd.dirs);

        drop(eng);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_hash128_and_large_batch_lookup_match() {
        assert_eq!(
            crate::overlay::path_hash128_full(r"D:\"),
            crate::overlay::path_hash128_step(PATH_HASH128_INIT, "d:")
        );
        let h_work = crate::overlay::path_hash128_step(
            crate::overlay::path_hash128_step(PATH_HASH128_INIT, "D:"),
            "项目",
        );
        let h_work2 = path_hash128_step(h_work, "SubDir");
        assert_eq!(
            h_work2,
            crate::overlay::path_hash128_full(r"d:\项目\subdir")
        );

        let dir = std::env::temp_dir().join("lighthing_large_batch_lookup_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let idx = dir.join("test.lthg");

        let mut entries = vec![RawInputEntry {
            full_path: r"D:".into(),
            is_dir: true,
            size: None,
            mtime_sec: 1,
        }];
        let mut query_paths = Vec::new();
        for i in 0..120 {
            let p = format!(r"D:\file_{i:03}.txt");
            query_paths.push(p.clone());
            entries.push(RawInputEntry {
                full_path: p,
                is_dir: false,
                size: Some(i as u64 + 1),
                mtime_sec: 100 + i as u32,
            });
        }
        IndexBuilder::build(entries, &idx).unwrap();
        let eng = HybridEngine::open(&idx, StorageMode::SsdMmap).unwrap();
        let refs: Vec<&str> = query_paths.iter().map(String::as_str).collect();
        let res = eng.find_all_entry_ids_by_paths_batch(&refs);
        assert_eq!(res.len(), 120);
        for (i, ids) in res.iter().enumerate() {
            assert_eq!(ids.len(), 1, "missing path index {i}");
        }
        drop(eng);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn evict_optional_caches_clears_and_rebuilds_transparently() {
        let dir = std::env::temp_dir().join("lighthing_evict_optional_caches_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let idx = dir.join("test.lthg");

        let entries = vec![
            RawInputEntry {
                full_path: r"D:\Work".into(),
                is_dir: true,
                size: None,
                mtime_sec: 10,
            },
            RawInputEntry {
                full_path: r"D:\Work\测试文档.txt".into(),
                is_dir: false,
                size: Some(123),
                mtime_sec: 20,
            },
            RawInputEntry {
                full_path: r"D:\Work\alpha.rs".into(),
                is_dir: false,
                size: Some(456),
                mtime_sec: 30,
            },
        ];
        IndexBuilder::build(entries, &idx).unwrap();
        let mut eng = HybridEngine::open(&idx, StorageMode::SsdMmap).unwrap();

        assert!(eng.dir_rank.get().is_none());
        assert!(eng.pinyin_indexed_entries().is_none());
        assert!(!eng.evict_optional_caches(false, false));

        let path_opts = SearchOptions {
            query: String::new(),
            limit: 16,
            sort: SortKey::Path,
            ascending: true,
            ..Default::default()
        };
        let path_res1 = eng.search(&path_opts, None);
        assert!(eng.dir_rank.get().is_some());

        let py_opts = SearchOptions {
            query: "cs".into(),
            limit: 16,
            pinyin: true,
            ..Default::default()
        };
        let py_res1 = eng.search(&py_opts, None);
        assert_eq!(py_res1.hits.len(), 1);
        assert!(eng.pinyin_indexed_entries().is_some());

        // Keeping both returns false.
        assert!(!eng.evict_optional_caches(true, true));
        assert!(eng.dir_rank.get().is_some());
        assert!(eng.pinyin_indexed_entries().is_some());

        // Evict only pinyin, keep dir_rank.
        assert!(eng.evict_optional_caches(true, false));
        assert!(eng.dir_rank.get().is_some());
        assert!(eng.pinyin_indexed_entries().is_none());

        // Evict dir_rank as well.
        assert!(eng.evict_optional_caches(false, false));
        assert!(eng.dir_rank.get().is_none());
        assert!(!eng.evict_optional_caches(false, false));

        // Both rebuild transparently with identical results.
        let path_res2 = eng.search(&path_opts, None);
        let py_res2 = eng.search(&py_opts, None);
        assert_eq!(path_res1.hits.len(), path_res2.hits.len());
        assert_eq!(py_res2.hits.len(), 1);
        assert_eq!(py_res2.hits[0].name, "测试文档.txt");

        drop(eng);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_index_build_open_search_and_hot_swap() {
        let dir = std::env::temp_dir().join("lighthing_empty_index_bootstrap_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let idx = dir.join("index.lthg");
        let tmp = dir.join("index.lthg.tmp");

        let summary = IndexBuilder::build_atomic(Vec::new(), &idx, None).unwrap();
        assert_eq!(summary.total_entries, 0);
        assert!(idx.is_file());

        for mode in [StorageMode::SsdMmap, StorageMode::InMemory] {
            let (eng, recovered) = HybridEngine::open_with_fallback(&idx, mode).unwrap();
            assert!(!recovered);
            assert_eq!(eng.total_entries(), 0);

            for (q, pinyin) in [("", false), ("hello", false), ("cs", true)] {
                let opts = SearchOptions {
                    query: q.into(),
                    limit: 32,
                    pinyin,
                    ..Default::default()
                };
                let res = eng
                    .search_virtual_cancellable(&opts, 64, None, None)
                    .unwrap();
                assert_eq!(res.total_hits, 0);
                assert_eq!(res.visible_count(), 0);
            }
        }

        let shared = std::sync::Arc::new(RwLock::new(
            HybridEngine::open(&idx, StorageMode::SsdMmap).unwrap(),
        ));
        let entries = vec![RawInputEntry {
            full_path: r"D:\Tools\app.exe".into(),
            is_dir: false,
            size: Some(128),
            mtime_sec: 100,
        }];
        IndexBuilder::build(entries, &tmp).unwrap();
        HybridEngine::hot_swap_from_tmp(&shared, &tmp, &idx).unwrap();
        assert_eq!(shared.read().unwrap().total_entries(), 1);

        let opts = SearchOptions {
            query: "app.exe".into(),
            limit: 16,
            ..Default::default()
        };
        let after = shared
            .read()
            .unwrap()
            .search_virtual_cancellable(&opts, 16, None, None)
            .unwrap();
        assert_eq!(after.total_hits, 1);

        drop(shared);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn entry_size_and_is_dir_matches_materialize_base_and_delta() {
        let dir = std::env::temp_dir().join("lighthing_entry_meta_no_zstd_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let idx = dir.join("index.lthg");

        let entries = vec![
            RawInputEntry {
                full_path: r"D:\Work".into(),
                is_dir: true,
                size: None,
                mtime_sec: 100,
            },
            RawInputEntry {
                full_path: r"D:\Work\report.pdf".into(),
                is_dir: false,
                size: Some(4096),
                mtime_sec: 200,
            },
        ];
        IndexBuilder::build_atomic(entries, &idx, None).unwrap();
        let eng = HybridEngine::open(&idx, StorageMode::SsdMmap).unwrap();

        let mut ov = DeltaOverlay::new(eng.total_entries());
        assert!(ov.apply_upsert(&eng, r"D:\Work\live.bin", false, Some(98765), 300));
        let snap = ov.snapshot();

        for gid in 0..eng.total_entries() as u32 {
            let mat = eng.materialize_entry(gid, Some(&snap));
            assert_eq!(
                eng.entry_size_and_is_dir(gid, Some(&snap)),
                Some((mat.size, mat.is_dir))
            );
        }

        let delta_eid = DELTA_BIT;
        let mat_delta = eng.materialize_entry(delta_eid, Some(&snap));
        assert_eq!(
            eng.entry_size_and_is_dir(delta_eid, Some(&snap)),
            Some((mat_delta.size, mat_delta.is_dir))
        );
        assert_eq!(eng.entry_size_and_is_dir(eng.total_entries() as u32 + 10, Some(&snap)), None);

        let _ = fs::remove_dir_all(&dir);
    }
}
