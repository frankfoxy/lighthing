use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrd};
use std::time::Instant;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::format::{
    cmp_ascii_ci, decode_delta_u16, intersect_sorted_u16, read_u16_slice_copy,
    read_u32_slice_copy, read_u64_slice_copy, union_sorted_u16, AlignedBuf, DirTable, DirectHandle,
    ExtTable, FileHeader, MmapFile, BLOCK_SIZE, FLAG_IS_DIR, FLAG_NON_ASCII, FLAG_SIZE_OVERFLOW,
    FLAG_SIZE_UNKNOWN, LTHG_MAGIC, PARENT_MASK,
};
use crate::overlay::DeltaOverlay;
use crate::query::{
    as_single_ext_query, as_single_text_query, build_trigram_plan, compile_expr_with_opts,
    eval_entry_with_dir, expr_needs_dir_table, parse_query_with_opts, scan_block_substr,
    CompiledExpr, SearchOptions, SortKey, TrigramPlan,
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
            Self::SsdMmap => "Hybrid: SSD-mmap",
            Self::InMemory => "Hybrid: In-Memory",
            Self::SsdDirectCold => "Hybrid: SSD-Cold",
        }
    }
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

const DELTA_BIT: u32 = 1 << 31;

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
}

impl HybridEngine {
    pub fn open(path: &Path, mode: StorageMode) -> io::Result<Self> {
        let mmap = MmapFile::open(path)?;
        let header = FileHeader::from_bytes(mmap.as_bytes())?;
        if header.magic() != LTHG_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid .lthg magic header",
            ));
        }
        let e = header.num_exts();
        let b = header.num_blocks();
        let nt = header.num_trigrams();

        let exts = ExtTable {
            offsets: read_u32_slice_copy(mmap.slice_bytes(header.ext_offsets_off(), (e + 2) * 4)),
            bytes: mmap
                .slice_bytes(header.ext_bytes_off(), header.ext_bytes_len())
                .to_vec(),
        };
        let block_offsets =
            read_u64_slice_copy(mmap.slice_bytes(header.block_offsets_off(), (b + 1) * 8));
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
        })
    }

    pub fn switch_mode(&mut self, new_mode: StorageMode) -> io::Result<()> {
        if self.mode == new_mode {
            return Ok(());
        }
        match new_mode {
            StorageMode::InMemory => {
                if self.ram.is_none() {
                    self.ram = Some(InRamData::load(&self.mmap, &self.header));
                }
            }
            StorageMode::SsdMmap | StorageMode::SsdDirectCold => {
                self.ram = None;
            }
        }
        self.mode = new_mode;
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

    pub fn private_heap_estimate_bytes(&self) -> usize {
        let base = self.exts.memory_bytes()
            + self.block_offsets.len() * 8
            + self.raw_block_lens.len() * 4
            + self.trigram_keys.len() * 4
            + self.trigram_spans.len() * 8
            + self.ext_post_spans.len() * 8;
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
        let f = self.paf_slice()[idx];
        if (f & FLAG_SIZE_UNKNOWN) != 0 {
            return None;
        }
        let sc = self.size_compact_slice()[idx];
        if (f & FLAG_SIZE_OVERFLOW) != 0 {
            Some(self.size_overflow_slice()[sc as usize])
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
            let s = dno[d] as usize;
            let e = dno[d + 1] as usize;
            out.push_str(unsafe { std::str::from_utf8_unchecked(&dnb[s..e]) });
        }
    }

    fn decompress_block(&self, b_idx: usize) -> Vec<u8> {
        let s = self.block_offsets[b_idx] as usize;
        let e = self.block_offsets[b_idx + 1] as usize;
        let src = &self.names_blob_slice()[s..e];
        let mut out = vec![0u8; self.raw_block_lens[b_idx] as usize];
        let got = zstd::bulk::Decompressor::new()
            .unwrap()
            .decompress_to_buffer(src, &mut out)
            .expect("zstd decompress failed");
        out.truncate(got);
        out
    }

    fn fetch_name(&self, gid: usize) -> Vec<u8> {
        let b = gid / BLOCK_SIZE;
        let local = gid % BLOCK_SIZE;
        let blk = self.decompress_block(b);
        entry_name_from_block(&blk, local).to_vec()
    }

    pub fn materialize_entry(&self, entry_id: u32, overlay: Option<&DeltaOverlay>) -> SearchHit {
        if (entry_id & DELTA_BIT) != 0 {
            let de = &overlay.unwrap().added[(entry_id & !DELTA_BIT) as usize];
            let mut path = String::with_capacity(260);
            self.reconstruct_dir_path(de.parent_dir, &mut path);
            return SearchHit {
                name: de.name.clone(),
                path,
                size: de.size,
                mtime_sec: de.mtime_sec,
                is_dir: de.is_dir,
            };
        }
        let gid = entry_id as usize;
        let paf = self.paf_slice();
        let mtimes = self.mtime_sec_slice();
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
                        let (bytes, r) = dh.read_unbuffered(blob_base + off, len, buf).unwrap();
                        *ssd_bytes += r;
                        decode_delta_u16(bytes, &mut tmp_dec);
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
                        let (bytes, r) = dh.read_unbuffered(blob_base + off, len, buf).unwrap();
                        *ssd_bytes += r;
                        decode_delta_u16(bytes, &mut tmp_dec);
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

    pub fn search(&self, opts: &SearchOptions, overlay: Option<&DeltaOverlay>) -> SearchStats {
        let t0 = Instant::now();
        let cold_ssd = self.mode == StorageMode::SsdDirectCold;
        let compiled = self.compile_for_opts(opts);
        let nb = self.header.num_blocks();

        if matches!(compiled, CompiledExpr::All) {
            let (total_hits, total_size_bytes, hits, ssd_bytes_read) =
                self.empty_query_fast_path(opts, overlay, cold_ssd);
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
        let (total_hits, total_size_bytes, keys, blocks_scanned, ssd_bytes_read) =
            self.run_compiled_query(&compiled, opts, keep_limit, overlay, cold_ssd);

        let paged: Vec<HitKey> = if opts.limit == 0 || opts.offset >= keys.len() {
            Vec::new()
        } else {
            let end = (opts.offset + opts.limit).min(keys.len());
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
        overlay: Option<&DeltaOverlay>,
    ) -> VirtualSearchResult {
        let t0 = Instant::now();
        let nb = self.header.num_blocks();
        let n = self.header.num_entries();
        let compiled = self.compile_for_opts(opts);

        if matches!(compiled, CompiledExpr::All)
            && opts.sort == SortKey::Name
            && !opts.folders_first
            && overlay.is_none_or(|o| o.added.is_empty() && o.deleted_count() == 0)
        {
            return VirtualSearchResult {
                backing: VirtualBacking::AllById {
                    total: n,
                    ascending: opts.ascending,
                },
                total_hits: n,
                elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                blocks_scanned: 0,
                blocks_total: nb,
                ssd_bytes_read: 0,
            };
        }

        let mut virtual_opts = opts.clone();
        virtual_opts.offset = 0;
        virtual_opts.limit = max_id_cap;
        virtual_opts.compute_total_size = false;

        if matches!(compiled, CompiledExpr::All) {
            let (total_hits, _, keys, ssd_bytes_read) =
                self.empty_query_keys_fast(&virtual_opts, overlay, false);
            let ids = keys.into_iter().map(|k| k.id).collect();
            return VirtualSearchResult {
                backing: VirtualBacking::HitIds(ids),
                total_hits,
                elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                blocks_scanned: 0,
                blocks_total: nb,
                ssd_bytes_read,
            };
        }

        let (total_hits, _, keys, blocks_scanned, ssd_bytes_read) =
            self.run_compiled_query(&compiled, &virtual_opts, max_id_cap, overlay, false);
        let ids = keys.into_iter().map(|k| k.id).collect();
        VirtualSearchResult {
            backing: VirtualBacking::HitIds(ids),
            total_hits,
            elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
            blocks_scanned,
            blocks_total: nb,
            ssd_bytes_read,
        }
    }

    fn run_compiled_query(
        &self,
        compiled: &CompiledExpr,
        opts: &SearchOptions,
        keep_limit: usize,
        overlay: Option<&DeltaOverlay>,
        cold_ssd: bool,
    ) -> (usize, u64, Vec<HitKey>, usize, u64) {
        let nb = self.header.num_blocks();
        let plan = build_trigram_plan(compiled);
        let mut plan_ssd_bytes = 0u64;
        let cand_blocks_opt = if cold_ssd {
            let dh = DirectHandle::open(&self.path).unwrap();
            let mut buf = AlignedBuf::new(256 * 1024);
            let mut wrap = Some((&dh, &mut buf));
            self.eval_plan(&plan, &mut wrap, &mut plan_ssd_bytes)
        } else {
            let mut wrap = None;
            self.eval_plan(&plan, &mut wrap, &mut plan_ssd_bytes)
        };

        if let Some(ref cands) = cand_blocks_opt {
            if cands.is_empty() {
                let (total_hits, total_size, keys) =
                    if overlay.is_some_and(|ov| !ov.added.is_empty()) {
                        self.finalize_keys(Vec::new(), compiled, overlay, opts, keep_limit)
                    } else {
                        (0, 0, Vec::new())
                    };
                return (total_hits, total_size, keys, 0, plan_ssd_bytes);
            }
        }

        let single_text =
            as_single_text_query(compiled).filter(|(s, asc)| is_byte_scan_safe(s, *asc));
        let single_ext = as_single_ext_query(compiled);

        let ssd_bytes = AtomicU64::new(plan_ssd_bytes);
        let blob_base = self.header.names_blob_off();

        let (blocks_scanned, accs) = match cand_blocks_opt {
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
                    let accs = groups
                        .into_par_iter()
                        .map_init(
                            || {
                                (
                                    DirectHandle::open(&self.path).unwrap(),
                                    AlignedBuf::new(2 * 1024 * 1024 + 65536),
                                    zstd::bulk::Decompressor::new().unwrap(),
                                    Vec::with_capacity(32 * 1024),
                                )
                            },
                            |(dh, io_buf, decomp, raw_buf), (bs, be)| {
                                let mut acc = ChunkAcc::new(opts, keep_limit);
                                let mut local_ids = Vec::with_capacity(64);
                                let mut path_buf = String::with_capacity(260);
                                let off_s = self.block_offsets[bs];
                                let off_e = self.block_offsets[be];
                                let (chunk_bytes, read_bytes) = dh
                                    .read_unbuffered(
                                        blob_base + off_s,
                                        (off_e - off_s) as usize,
                                        io_buf,
                                    )
                                    .unwrap();
                                ssd_bytes.fetch_add(read_bytes, AtomicOrd::Relaxed);
                                for b_idx in bs..be {
                                    let rel_s = (self.block_offsets[b_idx] - off_s) as usize;
                                    let rel_e = (self.block_offsets[b_idx + 1] - off_s) as usize;
                                    let rlen = self.raw_block_lens[b_idx] as usize;
                                    raw_buf.resize(rlen, 0);
                                    let got = decomp
                                        .decompress_to_buffer(&chunk_bytes[rel_s..rel_e], raw_buf)
                                        .expect("zstd decompress failed");
                                    let raw = &raw_buf[..got];
                                    self.eval_block_dispatch(
                                        b_idx,
                                        raw,
                                        single_text,
                                        compiled,
                                        overlay,
                                        opts,
                                        &mut local_ids,
                                        &mut acc,
                                        &mut path_buf,
                                    );
                                }
                                acc
                            },
                        )
                        .collect();
                    (nb, accs)
                } else {
                    let chunk_blocks = 128usize;
                    let num_chunks = nb.div_ceil(chunk_blocks);
                    let blob = self.names_blob_slice();
                    let accs = (0..num_chunks)
                        .into_par_iter()
                        .map(|c| {
                            let bs = c * chunk_blocks;
                            let be = (bs + chunk_blocks).min(nb);
                            let mut acc = ChunkAcc::new(opts, keep_limit);
                            let mut decomp = zstd::bulk::Decompressor::new().unwrap();
                            let mut raw_buf = Vec::with_capacity(32 * 1024);
                            let mut local_ids = Vec::with_capacity(64);
                            let mut path_buf = String::with_capacity(260);
                            for b_idx in bs..be {
                                if let Some(eids) = single_ext {
                                    self.eval_ext_only_block(
                                        b_idx,
                                        eids,
                                        overlay,
                                        opts,
                                        &mut acc,
                                        &mut path_buf,
                                    );
                                    continue;
                                }
                                let s = self.block_offsets[b_idx] as usize;
                                let e = self.block_offsets[b_idx + 1] as usize;
                                let rlen = self.raw_block_lens[b_idx] as usize;
                                raw_buf.resize(rlen, 0);
                                let got = decomp
                                    .decompress_to_buffer(&blob[s..e], &mut raw_buf)
                                    .expect("zstd decompress failed");
                                let raw = &raw_buf[..got];
                                self.eval_block_dispatch(
                                    b_idx,
                                    raw,
                                    single_text,
                                    compiled,
                                    overlay,
                                    opts,
                                    &mut local_ids,
                                    &mut acc,
                                    &mut path_buf,
                                );
                            }
                            acc
                        })
                        .collect();
                    (if single_ext.is_some() { 0 } else { nb }, accs)
                }
            }
            Some(cands) => {
                let scanned = if single_ext.is_some() { 0 } else { cands.len() };
                if cold_ssd {
                    let mut spans = Vec::with_capacity(cands.len());
                    let mut i = 0usize;
                    while i < cands.len() {
                        let start_off = self.block_offsets[cands[i] as usize];
                        let mut j = i + 1;
                        while j < cands.len() {
                            let prev_end = self.block_offsets[cands[j - 1] as usize + 1];
                            let cur_start = self.block_offsets[cands[j] as usize];
                            let cur_end = self.block_offsets[cands[j] as usize + 1];
                            if cur_start - prev_end <= 64 * 1024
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
                    let accs = spans
                        .into_par_iter()
                        .map_init(
                            || {
                                (
                                    DirectHandle::open(&self.path).unwrap(),
                                    AlignedBuf::new(1024 * 1024 + 65536),
                                    zstd::bulk::Decompressor::new().unwrap(),
                                    Vec::with_capacity(32 * 1024),
                                )
                            },
                            |(dh, io_buf, decomp, raw_buf), (si, sj)| {
                                let mut acc = ChunkAcc::new(opts, keep_limit);
                                let mut local_ids = Vec::with_capacity(64);
                                let mut path_buf = String::with_capacity(260);
                                let first_b = cands[si] as usize;
                                let last_b = cands[sj - 1] as usize;
                                let off_s = self.block_offsets[first_b];
                                let off_e = self.block_offsets[last_b + 1];
                                let (bytes, r) = dh
                                    .read_unbuffered(
                                        blob_base + off_s,
                                        (off_e - off_s) as usize,
                                        io_buf,
                                    )
                                    .unwrap();
                                ssd_bytes.fetch_add(r, AtomicOrd::Relaxed);
                                for &b_u16 in &cands[si..sj] {
                                    let b_idx = b_u16 as usize;
                                    if let Some(eids) = single_ext {
                                        self.eval_ext_only_block(
                                            b_idx,
                                            eids,
                                            overlay,
                                            opts,
                                            &mut acc,
                                            &mut path_buf,
                                        );
                                        continue;
                                    }
                                    let rel_s = (self.block_offsets[b_idx] - off_s) as usize;
                                    let rel_e = (self.block_offsets[b_idx + 1] - off_s) as usize;
                                    let rlen = self.raw_block_lens[b_idx] as usize;
                                    raw_buf.resize(rlen, 0);
                                    let got = decomp
                                        .decompress_to_buffer(&bytes[rel_s..rel_e], raw_buf)
                                        .expect("zstd decompress failed");
                                    let raw = &raw_buf[..got];
                                    self.eval_block_dispatch(
                                        b_idx,
                                        raw,
                                        single_text,
                                        compiled,
                                        overlay,
                                        opts,
                                        &mut local_ids,
                                        &mut acc,
                                        &mut path_buf,
                                    );
                                }
                                acc
                            },
                        )
                        .collect();
                    (scanned, accs)
                } else {
                    let blob = self.names_blob_slice();
                    let accs = cands
                        .par_chunks(32)
                        .map(|grp| {
                            let mut acc = ChunkAcc::new(opts, keep_limit);
                            let mut decomp = zstd::bulk::Decompressor::new().unwrap();
                            let mut raw_buf = Vec::with_capacity(32 * 1024);
                            let mut local_ids = Vec::with_capacity(64);
                            let mut path_buf = String::with_capacity(260);
                            for &b_u16 in grp {
                                let b_idx = b_u16 as usize;
                                if let Some(eids) = single_ext {
                                    self.eval_ext_only_block(
                                        b_idx,
                                        eids,
                                        overlay,
                                        opts,
                                        &mut acc,
                                        &mut path_buf,
                                    );
                                    continue;
                                }
                                let s = self.block_offsets[b_idx] as usize;
                                let e = self.block_offsets[b_idx + 1] as usize;
                                let rlen = self.raw_block_lens[b_idx] as usize;
                                raw_buf.resize(rlen, 0);
                                let got = decomp
                                    .decompress_to_buffer(&blob[s..e], &mut raw_buf)
                                    .expect("zstd decompress failed");
                                let raw = &raw_buf[..got];
                                self.eval_block_dispatch(
                                    b_idx,
                                    raw,
                                    single_text,
                                    compiled,
                                    overlay,
                                    opts,
                                    &mut local_ids,
                                    &mut acc,
                                    &mut path_buf,
                                );
                            }
                            acc
                        })
                        .collect();
                    (scanned, accs)
                }
            }
        };

        let (total_hits, total_size, keys) =
            self.finalize_keys(accs, compiled, overlay, opts, keep_limit);
        (
            total_hits,
            total_size,
            keys,
            blocks_scanned,
            ssd_bytes.load(AtomicOrd::Relaxed),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_block_dispatch(
        &self,
        b_idx: usize,
        raw: &[u8],
        single_text: Option<(&str, bool)>,
        compiled: &CompiledExpr,
        overlay: Option<&DeltaOverlay>,
        opts: &SearchOptions,
        local_ids: &mut Vec<u16>,
        acc: &mut ChunkAcc,
        path_buf: &mut String,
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
                let f = paf[gid];
                let sz = self.entry_size(gid);
                let mt = mtimes[gid];
                let tie_name = if opts.sort == SortKey::Name && !acc.use_fast_order {
                    Some(entry_name_from_block(raw, lid as usize).to_vec())
                } else {
                    None
                };
                let tie_path = if opts.sort == SortKey::Path {
                    let name = entry_name_from_block(raw, lid as usize);
                    self.reconstruct_dir_path(f & PARENT_MASK, path_buf);
                    let mut v = Vec::with_capacity(path_buf.len() + 1 + name.len());
                    v.extend_from_slice(path_buf.as_bytes());
                    v.push(b'\\');
                    v.extend_from_slice(name);
                    Some(v)
                } else {
                    None
                };
                acc.push_hit(
                    HitKey {
                        id: gid as u32,
                        size: sz.unwrap_or(0),
                        mtime: mt,
                        is_dir: (f & FLAG_IS_DIR) != 0,
                    },
                    sz,
                    tie_name,
                    tie_path,
                );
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
                        let f = paf[gid];
                        let sz = self.entry_size(gid);
                        let mt = mtimes[gid];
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
                            let tie_name = if opts.sort == SortKey::Name && !acc.use_fast_order {
                                Some(name.to_vec())
                            } else {
                                None
                            };
                            let tie_path = if opts.sort == SortKey::Path {
                                self.reconstruct_dir_path(f & PARENT_MASK, path_buf);
                                let mut v = Vec::with_capacity(path_buf.len() + 1 + name.len());
                                v.extend_from_slice(path_buf.as_bytes());
                                v.push(b'\\');
                                v.extend_from_slice(name);
                                Some(v)
                            } else {
                                None
                            };
                            acc.push_hit(
                                HitKey {
                                    id: gid as u32,
                                    size: sz.unwrap_or(0),
                                    mtime: mt,
                                    is_dir: (f & FLAG_IS_DIR) != 0,
                                },
                                sz,
                                tie_name,
                                tie_path,
                            );
                        }
                    }
                    local += 1;
                    start = pos + 1;
                }
            }
        }
    }

    fn eval_ext_only_block(
        &self,
        b_idx: usize,
        ext_ids: &[u16],
        overlay: Option<&DeltaOverlay>,
        opts: &SearchOptions,
        acc: &mut ChunkAcc,
        path_buf: &mut String,
    ) {
        let base_idx = b_idx * BLOCK_SIZE;
        let end = (base_idx + BLOCK_SIZE).min(self.header.num_entries());
        let exts = self.ext_id_slice();
        let paf = self.paf_slice();
        let mtimes = self.mtime_sec_slice();

        let mut any = false;
        for (off, &eid) in exts[base_idx..end].iter().enumerate() {
            let gid = base_idx + off;
            if eid != 0 && ext_ids.contains(&eid) && !overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                any = true;
                break;
            }
        }
        if !any {
            return;
        }

        let need_name_tie = opts.sort == SortKey::Name && !acc.use_fast_order;
        let need_path_tie = opts.sort == SortKey::Path;
        let block_opt = if need_name_tie || need_path_tie {
            Some(self.decompress_block(b_idx))
        } else {
            None
        };

        for (local, &eid) in exts[base_idx..end].iter().enumerate() {
            let gid = base_idx + local;
            if eid != 0 && ext_ids.contains(&eid) && !overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                let f = paf[gid];
                let sz = self.entry_size(gid);
                let mt = mtimes[gid];
                let tie_name = if need_name_tie {
                    Some(entry_name_from_block(block_opt.as_ref().unwrap(), local).to_vec())
                } else {
                    None
                };
                let tie_path = if need_path_tie {
                    let name = entry_name_from_block(block_opt.as_ref().unwrap(), local);
                    self.reconstruct_dir_path(f & PARENT_MASK, path_buf);
                    let mut v = Vec::with_capacity(path_buf.len() + 1 + name.len());
                    v.extend_from_slice(path_buf.as_bytes());
                    v.push(b'\\');
                    v.extend_from_slice(name);
                    Some(v)
                } else {
                    None
                };
                acc.push_hit(
                    HitKey {
                        id: gid as u32,
                        size: sz.unwrap_or(0),
                        mtime: mt,
                        is_dir: (f & FLAG_IS_DIR) != 0,
                    },
                    sz,
                    tie_name,
                    tie_path,
                );
            }
        }
    }

    fn empty_query_fast_path(
        &self,
        opts: &SearchOptions,
        overlay: Option<&DeltaOverlay>,
        cold_ssd: bool,
    ) -> (usize, u64, Vec<SearchHit>, u64) {
        let keep_limit = opts.offset.saturating_add(opts.limit);
        let mut copy_opts = opts.clone();
        copy_opts.limit = keep_limit;
        let (total_hits, total_size, keys, ssd_bytes) =
            self.empty_query_keys_fast(&copy_opts, overlay, cold_ssd);
        let paged: Vec<HitKey> = if opts.limit == 0 || opts.offset >= keys.len() {
            Vec::new()
        } else {
            let end = (opts.offset + opts.limit).min(keys.len());
            keys[opts.offset..end].to_vec()
        };
        let hits = self.materialize_hits(&paged, overlay);
        (total_hits, total_size, hits, ssd_bytes)
    }

    fn empty_query_keys_fast(
        &self,
        opts: &SearchOptions,
        overlay: Option<&DeltaOverlay>,
        cold_ssd: bool,
    ) -> (usize, u64, Vec<HitKey>, u64) {
        let n = self.header.num_entries();
        let paf = self.paf_slice();
        let mtimes = self.mtime_sec_slice();
        let keep_limit = opts.limit;

        if opts.sort == SortKey::Name && overlay.is_none_or(|ov| ov.added.is_empty()) {
            let mut dir_keys = Vec::with_capacity(keep_limit.min(4096));
            let mut file_keys = Vec::with_capacity(if opts.folders_first {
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
            for gid in iter {
                if overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                    continue;
                }
                let f = paf[gid];
                let is_dir = (f & FLAG_IS_DIR) != 0;
                let sz_opt = self.entry_size(gid);
                if opts.compute_total_size && !is_dir {
                    total_size = total_size.saturating_add(sz_opt.unwrap_or(0));
                }
                let key = HitKey {
                    id: gid as u32,
                    size: sz_opt.unwrap_or(0),
                    mtime: mtimes[gid],
                    is_dir,
                };
                if !opts.folders_first || is_dir {
                    if dir_keys.len() < keep_limit {
                        dir_keys.push(key);
                    }
                    if !opts.compute_total_size && dir_keys.len() >= keep_limit {
                        break;
                    }
                } else if dir_keys.len() + file_keys.len() < keep_limit {
                    file_keys.push(key);
                }
            }
            if opts.folders_first && dir_keys.len() < keep_limit {
                let need = keep_limit - dir_keys.len();
                dir_keys.extend(file_keys.into_iter().take(need));
            }
            let total = n.saturating_sub(overlay.map_or(0, DeltaOverlay::deleted_count));
            return (total, total_size, dir_keys, 0);
        }

        if cold_ssd && matches!(opts.sort, SortKey::Size | SortKey::Modified) {
            let chunk = 524_288usize;
            let num_chunks = n.div_ceil(chunk);
            let paf_off = self.header.parent_and_flags_off();
            let sc_off = self.header.size_compact_off();
            let mt_off = self.header.mtime_sec_off();
            let ov_slice = self.size_overflow_slice();
            let ssd_bytes = AtomicU64::new(0);
            let accs: Vec<ChunkAcc> = (0..num_chunks)
                .into_par_iter()
                .map_init(
                    || {
                        (
                            DirectHandle::open(&self.path).unwrap(),
                            AlignedBuf::new(2 * 1024 * 1024),
                            AlignedBuf::new(2 * 1024 * 1024),
                            AlignedBuf::new(2 * 1024 * 1024),
                        )
                    },
                    |(dh, b_paf, b_sc, b_mt), c| {
                        let s = c * chunk;
                        let e = (s + chunk).min(n);
                        let cnt = e - s;
                        let (p_bytes, r1) = dh
                            .read_unbuffered(paf_off + (s * 4) as u64, cnt * 4, b_paf)
                            .unwrap();
                        let (s_bytes, r2) = dh
                            .read_unbuffered(sc_off + (s * 4) as u64, cnt * 4, b_sc)
                            .unwrap();
                        let (m_bytes, r3) = dh
                            .read_unbuffered(mt_off + (s * 4) as u64, cnt * 4, b_mt)
                            .unwrap();
                        ssd_bytes.fetch_add(r1 + r2 + r3, AtomicOrd::Relaxed);
                        let cpaf = unsafe {
                            std::slice::from_raw_parts(p_bytes.as_ptr() as *const u32, cnt)
                        };
                        let csc = unsafe {
                            std::slice::from_raw_parts(s_bytes.as_ptr() as *const u32, cnt)
                        };
                        let cmt = unsafe {
                            std::slice::from_raw_parts(m_bytes.as_ptr() as *const u32, cnt)
                        };
                        let mut acc = ChunkAcc::new(opts, keep_limit);
                        for local in 0..cnt {
                            let gid = s + local;
                            if overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                                continue;
                            }
                            let f = cpaf[local];
                            let sz_opt = if (f & FLAG_SIZE_UNKNOWN) != 0 {
                                None
                            } else if (f & FLAG_SIZE_OVERFLOW) != 0 {
                                Some(ov_slice[csc[local] as usize])
                            } else {
                                Some(csc[local] as u64)
                            };
                            acc.push_hit(
                                HitKey {
                                    id: gid as u32,
                                    size: sz_opt.unwrap_or(0),
                                    mtime: cmt[local],
                                    is_dir: (f & FLAG_IS_DIR) != 0,
                                },
                                sz_opt,
                                None,
                                None,
                            );
                        }
                        acc
                    },
                )
                .collect();
            let (total, total_size, keys) =
                self.finalize_keys(accs, &CompiledExpr::All, overlay, opts, keep_limit);
            return (total, total_size, keys, ssd_bytes.load(AtomicOrd::Relaxed));
        }

        let chunk = 65_536usize;
        let num_chunks = n.div_ceil(chunk);
        let accs: Vec<ChunkAcc> = (0..num_chunks)
            .into_par_iter()
            .map(|c| {
                let s = c * chunk;
                let e = (s + chunk).min(n);
                let mut acc = ChunkAcc::new(opts, keep_limit);
                let mut dir_buf = String::with_capacity(260);
                for gid in s..e {
                    if overlay.is_some_and(|ov| ov.is_deleted(gid)) {
                        continue;
                    }
                    let f = paf[gid];
                    let sz_opt = self.entry_size(gid);
                    let tie_name = if opts.sort == SortKey::Name {
                        Some(self.fetch_name(gid))
                    } else {
                        None
                    };
                    let tie_path = if opts.sort == SortKey::Path {
                        self.reconstruct_dir_path(f & PARENT_MASK, &mut dir_buf);
                        let nm = self.fetch_name(gid);
                        let mut v = Vec::with_capacity(dir_buf.len() + 1 + nm.len());
                        v.extend_from_slice(dir_buf.as_bytes());
                        v.push(b'\\');
                        v.extend_from_slice(&nm);
                        Some(v)
                    } else {
                        None
                    };
                    acc.push_hit(
                        HitKey {
                            id: gid as u32,
                            size: sz_opt.unwrap_or(0),
                            mtime: mtimes[gid],
                            is_dir: (f & FLAG_IS_DIR) != 0,
                        },
                        sz_opt,
                        tie_name,
                        tie_path,
                    );
                }
                acc
            })
            .collect();
        let (total, total_size, keys) =
            self.finalize_keys(accs, &CompiledExpr::All, overlay, opts, keep_limit);
        (total, total_size, keys, 0)
    }

    fn finalize_keys(
        &self,
        accs: Vec<ChunkAcc>,
        compiled: &CompiledExpr,
        overlay: Option<&DeltaOverlay>,
        opts: &SearchOptions,
        keep_limit: usize,
    ) -> (usize, u64, Vec<HitKey>) {
        let mut total_hits: usize = accs.iter().map(|a| a.count).sum();
        let mut total_size: u64 = accs.iter().fold(0u64, |s, a| s.saturating_add(a.total_size));
        let use_fast = opts.sort == SortKey::Name && opts.ascending && !opts.folders_first;
        let mut keys: Vec<HitKey> = Vec::with_capacity(keep_limit.min(4096) + 64);

        if use_fast {
            for a in accs {
                for k in a.fast_ids {
                    if keys.len() < keep_limit {
                        keys.push(k);
                    } else {
                        break;
                    }
                }
                if keys.len() >= keep_limit && overlay.is_none_or(|ov| ov.added.is_empty()) {
                    break;
                }
            }
        } else {
            let mut merged = BinaryHeap::with_capacity(keep_limit.min(4096) + 1);
            for a in accs {
                for item in a.heap {
                    if merged.len() < keep_limit {
                        merged.push(item);
                    } else if let Some(top) = merged.peek() {
                        if item < *top {
                            merged.pop();
                            merged.push(item);
                        }
                    }
                }
            }
            let mut items: Vec<HeapItem> = merged.into_vec();
            items.sort();
            keys.extend(items.into_iter().map(|it| it.key));
        }

        if let Some(ov) = overlay {
            for (idx, de) in ov.added.iter().enumerate() {
                let mut flags = de.parent_dir & PARENT_MASK;
                if de.is_dir {
                    flags |= FLAG_IS_DIR;
                }
                if !de.name.is_ascii() {
                    flags |= FLAG_NON_ASCII;
                }
                if eval_entry_with_dir(
                    compiled,
                    de.name.as_bytes(),
                    flags,
                    de.ext_id,
                    de.size,
                    de.mtime_sec,
                    &mut |pid, out| self.reconstruct_dir_path(pid, out),
                ) {
                    total_hits += 1;
                    if opts.compute_total_size && !de.is_dir {
                        total_size = total_size.saturating_add(de.size.unwrap_or(0));
                    }
                    keys.push(HitKey {
                        id: (idx as u32) | DELTA_BIT,
                        size: de.size.unwrap_or(0),
                        mtime: de.mtime_sec,
                        is_dir: de.is_dir,
                    });
                }
            }
            if !ov.added.is_empty() && keys.len() > 1 {
                let paf = self.paf_slice();
                let mut pa = String::with_capacity(128);
                let mut pb = String::with_capacity(128);
                keys.sort_by(|a, b| {
                    if opts.folders_first && a.is_dir != b.is_dir {
                        return b.is_dir.cmp(&a.is_dir);
                    }
                    let ord = match opts.sort {
                        SortKey::Name => {
                            if (a.id & DELTA_BIT) == 0 && (b.id & DELTA_BIT) == 0 {
                                a.id.cmp(&b.id)
                            } else {
                                let na = self.name_for_key(a.id, ov);
                                let nb = self.name_for_key(b.id, ov);
                                cmp_ascii_ci(&na, &nb)
                            }
                        }
                        SortKey::Size => a.size.cmp(&b.size).then_with(|| a.id.cmp(&b.id)),
                        SortKey::Modified => a.mtime.cmp(&b.mtime).then_with(|| a.id.cmp(&b.id)),
                        SortKey::Path => {
                            let da = if (a.id & DELTA_BIT) != 0 {
                                ov.added[(a.id & !DELTA_BIT) as usize].parent_dir
                            } else {
                                paf[a.id as usize] & PARENT_MASK
                            };
                            let db = if (b.id & DELTA_BIT) != 0 {
                                ov.added[(b.id & !DELTA_BIT) as usize].parent_dir
                            } else {
                                paf[b.id as usize] & PARENT_MASK
                            };
                            self.reconstruct_dir_path(da, &mut pa);
                            self.reconstruct_dir_path(db, &mut pb);
                            cmp_ascii_ci(pa.as_bytes(), pb.as_bytes()).then_with(|| {
                                cmp_ascii_ci(
                                    &self.name_for_key(a.id, ov),
                                    &self.name_for_key(b.id, ov),
                                )
                            })
                        }
                    };
                    if opts.ascending { ord } else { ord.reverse() }
                });
                keys.truncate(keep_limit);
            }
        }

        (total_hits, total_size, keys)
    }

    fn name_for_key(&self, id: u32, ov: &DeltaOverlay) -> Vec<u8> {
        if (id & DELTA_BIT) != 0 {
            ov.added[(id & !DELTA_BIT) as usize].name.as_bytes().to_vec()
        } else {
            self.fetch_name(id as usize)
        }
    }

    fn materialize_hits(&self, keys: &[HitKey], overlay: Option<&DeltaOverlay>) -> Vec<SearchHit> {
        keys.iter()
            .map(|k| self.materialize_entry(k.id, overlay))
            .collect()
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

struct HeapItem {
    key: HitKey,
    sort: SortKey,
    ascending: bool,
    folders_first: bool,
    tie_name: Option<Vec<u8>>,
    tie_path: Option<Vec<u8>>,
}

impl PartialEq for HeapItem {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for HeapItem {}
impl PartialOrd for HeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for HeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        if self.folders_first && self.key.is_dir != other.key.is_dir {
            return self.key.is_dir.cmp(&other.key.is_dir);
        }
        let ord = match self.sort {
            SortKey::Name => {
                if let (Some(na), Some(nb)) = (&self.tie_name, &other.tie_name) {
                    cmp_ascii_ci(na, nb)
                } else {
                    self.key.id.cmp(&other.key.id)
                }
            }
            SortKey::Size => self
                .key
                .size
                .cmp(&other.key.size)
                .then_with(|| self.key.id.cmp(&other.key.id)),
            SortKey::Modified => self
                .key
                .mtime
                .cmp(&other.key.mtime)
                .then_with(|| self.key.id.cmp(&other.key.id)),
            SortKey::Path => {
                let pa = self.tie_path.as_deref().unwrap_or(&[]);
                let pb = other.tie_path.as_deref().unwrap_or(&[]);
                cmp_ascii_ci(pa, pb).then_with(|| self.key.id.cmp(&other.key.id))
            }
        };
        if self.ascending { ord } else { ord.reverse() }
    }
}

struct ChunkAcc {
    count: usize,
    total_size: u64,
    track_size: bool,
    fast_ids: Vec<HitKey>,
    heap: BinaryHeap<HeapItem>,
    limit: usize,
    use_fast_order: bool,
    sort: SortKey,
    ascending: bool,
    folders_first: bool,
}

impl ChunkAcc {
    fn new(opts: &SearchOptions, keep_limit: usize) -> Self {
        let use_fast_order = opts.sort == SortKey::Name && opts.ascending && !opts.folders_first;
        Self {
            count: 0,
            total_size: 0,
            track_size: opts.compute_total_size,
            fast_ids: if use_fast_order {
                Vec::with_capacity(keep_limit.min(256))
            } else {
                Vec::new()
            },
            heap: BinaryHeap::with_capacity(if use_fast_order {
                0
            } else {
                keep_limit.min(4096) + 1
            }),
            limit: keep_limit,
            use_fast_order,
            sort: opts.sort,
            ascending: opts.ascending,
            folders_first: opts.folders_first,
        }
    }

    #[inline]
    fn push_hit(
        &mut self,
        key: HitKey,
        raw_size: Option<u64>,
        tie_name: Option<Vec<u8>>,
        tie_path: Option<Vec<u8>>,
    ) {
        self.count += 1;
        if self.track_size && !key.is_dir {
            self.total_size = self.total_size.saturating_add(raw_size.unwrap_or(0));
        }
        if self.limit == 0 {
            return;
        }
        if self.use_fast_order {
            if self.fast_ids.len() < self.limit {
                self.fast_ids.push(key);
            }
            return;
        }
        let item = HeapItem {
            key,
            sort: self.sort,
            ascending: self.ascending,
            folders_first: self.folders_first,
            tie_name,
            tie_path,
        };
        if self.heap.len() < self.limit {
            self.heap.push(item);
        } else if let Some(top) = self.heap.peek() {
            if item < *top {
                self.heap.pop();
                self.heap.push(item);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::{IndexBuilder, RawInputEntry};
    use crate::format::{decode_delta_u16, encode_delta_u16, intersect_sorted_u16, DirectHandle};
    use crate::overlay::DeltaEntry;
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
        assert_eq!(summary.total_entries, 8);

        let mut eng = HybridEngine::open(&idx_path, StorageMode::SsdMmap).unwrap();

        let queries = [
            ("", SortKey::Name, true, true, 8),
            ("kernel32", SortKey::Name, true, false, 1),
            ("ext:pdf !draft", SortKey::Size, false, false, 2),
            ("ext:pdf size:>10mb", SortKey::Name, true, false, 2),
            ("path:docs ext:pdf", SortKey::Name, true, false, 3),
            ("中文", SortKey::Name, true, false, 1),
            ("fp", SortKey::Name, true, false, 2),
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
            assert_eq!(paged.total_hits, 3);
            assert_eq!(paged.hits.len(), 1);
            assert_eq!(paged.hits[0].name, "manual.pdf");
            assert_eq!(paged.total_size_bytes, 5_000_000_000 + 25_000_000 + 1024);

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
            assert_eq!(ww.total_hits, 0); // "fpga_top" has '_' so whole word "fpga" doesn't match
        }

        // Virtual search + materialize
        eng.switch_mode(StorageMode::SsdMmap).unwrap();
        let virt = eng.search_virtual(&SearchOptions::default(), 1000, None);
        assert_eq!(virt.visible_count(), 8);
        let row0 = eng.materialize_entry(virt.entry_id_at(0).unwrap(), None);
        assert!(!row0.name.is_empty());

        // DeltaOverlay
        let mut ov = DeltaOverlay::new(eng.total_entries());
        ov.apply_create(DeltaEntry {
            name: "new_fpga_module.v".into(),
            parent_dir: 1,
            is_dir: false,
            size: Some(888),
            mtime_sec: 999,
            ext_id: 0,
        });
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

        drop(eng);
        let _ = fs::remove_dir_all(&dir);
    }
}
