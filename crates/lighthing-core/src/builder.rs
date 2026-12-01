use std::fs;
use std::io;
use std::path::Path;

use hashbrown::HashMap;
use rayon::prelude::*;

use crate::engine::HybridEngine;
use crate::filter::CompiledExclude;
use crate::format::{
    cmp_ascii_ci, encode_delta_u16, pack_trigram, AlignedWriter, FileHeader, BLOCK_SIZE,
    FLAG_IS_DIR, FLAG_NON_ASCII, FLAG_SIZE_OVERFLOW, FLAG_SIZE_UNKNOWN, FORMAT_VERSION,
    LTHG_MAGIC, PARENT_MASK,
};

#[derive(Clone, Debug)]
pub struct RawInputEntry {
    pub full_path: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub mtime_sec: u32,
}

#[derive(Clone, Debug)]
pub struct BuildSummary {
    pub total_entries: usize,
    pub num_dirs: usize,
    pub num_files: usize,
    pub num_exts: usize,
    pub num_blocks: usize,
    pub num_trigrams: usize,
    pub raw_names_bytes: u64,
    pub zstd_names_bytes: u64,
    pub file_size_bytes: u64,
}

struct PackedMeta {
    name_off: u32,
    name_len: u16,
    parent_and_flags: u32,
    ext_id: u16,
    size_compact: u32,
    mtime_sec: u32,
}

struct DirBuilder {
    map: HashMap<Box<[u8]>, u32>,
    dir_parent: Vec<u32>,
    dir_name_offsets: Vec<u32>,
    dir_name_bytes: Vec<u8>,
    dir_sizes: Vec<u64>,
    has_explicit_size: Vec<bool>,
}

impl DirBuilder {
    fn new(expected_dirs: usize) -> Self {
        let mut dir_name_offsets = Vec::with_capacity(expected_dirs + 1);
        dir_name_offsets.push(0);
        Self {
            map: HashMap::with_capacity(expected_dirs),
            dir_parent: Vec::with_capacity(expected_dirs),
            dir_name_offsets,
            dir_name_bytes: Vec::with_capacity(expected_dirs * 16),
            dir_sizes: Vec::with_capacity(expected_dirs),
            has_explicit_size: Vec::with_capacity(expected_dirs),
        }
    }

    fn intern(&mut self, full_path: &[u8], size_opt: Option<u64>) -> u32 {
        if let Some(&id) = self.map.get(full_path) {
            if let Some(sz) = size_opt {
                self.dir_sizes[id as usize] = sz;
                self.has_explicit_size[id as usize] = true;
            }
            return id;
        }
        let (parent_id, base) = match full_path.iter().rposition(|&b| b == b'\\') {
            Some(pos) => {
                let p_id = self.intern(&full_path[..pos], None);
                (p_id, &full_path[pos + 1..])
            }
            None => (u32::MAX, full_path),
        };
        let id = self.dir_parent.len() as u32;
        self.dir_parent.push(parent_id);
        self.dir_name_bytes.extend_from_slice(base);
        self.dir_name_offsets.push(self.dir_name_bytes.len() as u32);
        self.dir_sizes.push(size_opt.unwrap_or(0));
        self.has_explicit_size.push(size_opt.is_some());
        self.map.insert(full_path.to_vec().into_boxed_slice(), id);
        id
    }

    /// Propagate accumulated child directory sizes upwards when directory sizes
    /// were not pre-supplied by the source.
    fn propagate_sizes(&mut self) {
        let m = self.dir_parent.len();
        let mut indegree = vec![0u32; m];
        for &p in &self.dir_parent {
            if (p as usize) < m {
                indegree[p as usize] += 1;
            }
        }
        let mut queue: Vec<u32> = (0..m as u32)
            .filter(|&d| indegree[d as usize] == 0)
            .collect();
        let mut head = 0usize;
        while head < queue.len() {
            let d = queue[head];
            head += 1;
            let p = self.dir_parent[d as usize];
            if (p as usize) < m {
                if !self.has_explicit_size[p as usize] {
                    self.dir_sizes[p as usize] =
                        self.dir_sizes[p as usize].saturating_add(self.dir_sizes[d as usize]);
                }
                indegree[p as usize] -= 1;
                if indegree[p as usize] == 0 {
                    queue.push(p);
                }
            }
        }
    }
}

fn normalize_path_bytes(raw: &str) -> &[u8] {
    let b = raw.as_bytes();
    if b.len() > 2 && b.ends_with(b"\\") && !(b.len() == 3 && b[1] == b':') {
        &b[..b.len() - 1]
    } else if b.len() == 3 && b[1] == b':' && b[2] == b'\\' {
        &b[..2]
    } else {
        b
    }
}

pub struct IndexBuilder;

impl IndexBuilder {
    pub fn build(inputs: Vec<RawInputEntry>, out_path: &Path) -> io::Result<BuildSummary> {
        Self::build_with_filter(inputs, out_path, None)
    }

    pub fn build_atomic(
        inputs: Vec<RawInputEntry>,
        out_path: &Path,
        filter: Option<&CompiledExclude>,
    ) -> io::Result<BuildSummary> {
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp_path = out_path.with_extension("lthg.tmp");
        let bak_path = out_path.with_extension("lthg.bak");
        let summary = Self::build_with_filter(inputs, &tmp_path, filter)?;
        HybridEngine::validate_file(&tmp_path)?;

        let had_orig = out_path.exists();
        if had_orig {
            let _ = fs::remove_file(&bak_path);
            fs::rename(out_path, &bak_path)?;
        }
        if let Err(e) = fs::rename(&tmp_path, out_path) {
            if had_orig && bak_path.exists() {
                let _ = fs::rename(&bak_path, out_path);
            }
            return Err(e);
        }
        Ok(summary)
    }

    pub fn build_with_filter(
        inputs: Vec<RawInputEntry>,
        out_path: &Path,
        filter: Option<&CompiledExclude>,
    ) -> io::Result<BuildSummary> {
        let filtered: Vec<RawInputEntry> = match filter {
            Some(flt) if flt.is_active() => inputs
                .into_iter()
                .filter(|item| {
                    let p = item.full_path.trim_end_matches('\\');
                    let name = p.rsplit('\\').next().unwrap_or(p);
                    flt.allows_entry(p, name, item.is_dir, false)
                })
                .collect(),
            _ => inputs,
        };
        Self::build_inner(filtered, out_path)
    }

    fn build_inner(inputs: Vec<RawInputEntry>, out_path: &Path) -> io::Result<BuildSummary> {
        let est_dirs = inputs.iter().filter(|e| e.is_dir).count().max(64);
        let mut dirs = DirBuilder::new(est_dirs);
        let mut packed: Vec<PackedMeta> = Vec::with_capacity(inputs.len());
        let mut raw_name_arena: Vec<u8> = Vec::with_capacity(inputs.len() * 20);
        let mut size_overflow: Vec<u64> = Vec::new();

        let mut ext_map: HashMap<Box<[u8]>, u16> = HashMap::with_capacity(4096);
        let mut ext_offsets: Vec<u32> = vec![0, 0];
        let mut ext_bytes: Vec<u8> = Vec::new();
        let mut ext_lower_buf: Vec<u8> = Vec::with_capacity(32);

        let mut dir_entry_indices: Vec<(usize, u32)> = Vec::new();
        let mut num_dirs_seen = 0usize;
        let mut num_files_seen = 0usize;

        for item in inputs {
            let pbytes = normalize_path_bytes(&item.full_path);
            if pbytes.is_empty() {
                continue;
            }
            if item.is_dir {
                num_dirs_seen += 1;
                let dir_id = dirs.intern(pbytes, item.size);
                let parent_id = dirs.dir_parent[dir_id as usize];
                let parent_stored = if parent_id == u32::MAX {
                    PARENT_MASK
                } else {
                    parent_id & PARENT_MASK
                };
                let base = match pbytes.iter().rposition(|&b| b == b'\\') {
                    Some(pos) => &pbytes[pos + 1..],
                    None => pbytes,
                };
                let name_off = raw_name_arena.len() as u32;
                let name_len = base.len().min(u16::MAX as usize) as u16;
                raw_name_arena.extend_from_slice(&base[..name_len as usize]);

                let mut flags = FLAG_IS_DIR | parent_stored;
                if !base[..name_len as usize].is_ascii() {
                    flags |= FLAG_NON_ASCII;
                }
                let size_compact = match item.size {
                    None => 0,
                    Some(sz) if sz <= u32::MAX as u64 => sz as u32,
                    Some(sz) => {
                        flags |= FLAG_SIZE_OVERFLOW;
                        let idx = size_overflow.len() as u32;
                        size_overflow.push(sz);
                        idx
                    }
                };
                let ent_idx = packed.len();
                packed.push(PackedMeta {
                    name_off,
                    name_len,
                    parent_and_flags: flags,
                    ext_id: 0,
                    size_compact,
                    mtime_sec: item.mtime_sec,
                });
                if item.size.is_none() {
                    dir_entry_indices.push((ent_idx, dir_id));
                }
            } else {
                let Some(slash) = pbytes.iter().rposition(|&b| b == b'\\') else {
                    continue;
                };
                let parent_path = &pbytes[..slash];
                let base = &pbytes[slash + 1..];
                if base.is_empty() {
                    continue;
                }
                num_files_seen += 1;
                let parent_id = dirs.intern(parent_path, None);
                if let Some(sz) = item.size {
                    if !dirs.has_explicit_size[parent_id as usize] {
                        dirs.dir_sizes[parent_id as usize] =
                            dirs.dir_sizes[parent_id as usize].saturating_add(sz);
                    }
                }

                let name_off = raw_name_arena.len() as u32;
                let name_len = base.len().min(u16::MAX as usize) as u16;
                raw_name_arena.extend_from_slice(&base[..name_len as usize]);

                let mut flags = parent_id & PARENT_MASK;
                if !base[..name_len as usize].is_ascii() {
                    flags |= FLAG_NON_ASCII;
                }
                let size_compact = match item.size {
                    None => {
                        flags |= FLAG_SIZE_UNKNOWN;
                        0
                    }
                    Some(sz) if sz <= u32::MAX as u64 => sz as u32,
                    Some(sz) => {
                        flags |= FLAG_SIZE_OVERFLOW;
                        let idx = size_overflow.len() as u32;
                        size_overflow.push(sz);
                        idx
                    }
                };

                let ext_id = match base.iter().rposition(|&b| b == b'.') {
                    Some(dot) if dot > 0 && dot + 1 < base.len() && base.len() - dot - 1 <= 24 => {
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

                packed.push(PackedMeta {
                    name_off,
                    name_len,
                    parent_and_flags: flags,
                    ext_id,
                    size_compact,
                    mtime_sec: item.mtime_sec,
                });
            }
        }

        drop(ext_map);
        dirs.map.clear();
        dirs.map.shrink_to_fit();
        dirs.propagate_sizes();

        // Fill aggregated directory sizes into directory entries whose sizes weren't pre-supplied
        for (ent_idx, dir_id) in dir_entry_indices {
            let sz = dirs.dir_sizes[dir_id as usize];
            if sz <= u32::MAX as u64 {
                packed[ent_idx].size_compact = sz as u32;
            } else {
                packed[ent_idx].parent_and_flags |= FLAG_SIZE_OVERFLOW;
                packed[ent_idx].size_compact = size_overflow.len() as u32;
                size_overflow.push(sz);
            }
        }

        let n = packed.len();
        let mut order: Vec<u32> = (0..n as u32).collect();
        order.par_sort_unstable_by(|&a, &b| {
            let ea = &packed[a as usize];
            let eb = &packed[b as usize];
            let na = &raw_name_arena[ea.name_off as usize..ea.name_off as usize + ea.name_len as usize];
            let nb = &raw_name_arena[eb.name_off as usize..eb.name_off as usize + eb.name_len as usize];
            cmp_ascii_ci(na, nb)
        });

        let num_blocks = n.div_ceil(BLOCK_SIZE);
        if num_blocks > u16::MAX as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "index exceeds maximum 65535 blocks",
            ));
        }

        let mut parent_and_flags = Vec::with_capacity(n);
        let mut ext_id_col = Vec::with_capacity(n);
        let mut size_compact_col = Vec::with_capacity(n);
        let mut mtime_sec_col = Vec::with_capacity(n);
        for &idx in &order {
            let e = &packed[idx as usize];
            parent_and_flags.push(e.parent_and_flags);
            ext_id_col.push(e.ext_id);
            size_compact_col.push(e.size_compact);
            mtime_sec_col.push(e.mtime_sec);
        }

        let raw_blocks: Vec<Vec<u8>> = (0..num_blocks)
            .into_par_iter()
            .map(|b| {
                let s = b * BLOCK_SIZE;
                let e = (s + BLOCK_SIZE).min(n);
                let mut blk = Vec::with_capacity((e - s) * 20);
                for &idx in &order[s..e] {
                    let ent = &packed[idx as usize];
                    let ns = ent.name_off as usize;
                    let nl = ent.name_len as usize;
                    for &ch in &raw_name_arena[ns..ns + nl] {
                        if ch != 0 {
                            blk.push(ch);
                        }
                    }
                    blk.push(0);
                }
                blk
            })
            .collect();

        drop(order);
        drop(packed);
        drop(raw_name_arena);

        let mut raw_total = 0u64;
        let mut raw_block_lens = Vec::with_capacity(num_blocks);
        for blk in &raw_blocks {
            raw_total += blk.len() as u64;
            raw_block_lens.push(blk.len() as u32);
        }

        let zstd_blocks: Vec<Vec<u8>> = raw_blocks
            .par_iter()
            .map(|blk| zstd::bulk::compress(blk, 3).expect("zstd compress failed"))
            .collect();
        let mut zstd_offsets = Vec::with_capacity(num_blocks + 1);
        let mut zstd_total = 0u64;
        zstd_offsets.push(0);
        for zb in &zstd_blocks {
            zstd_total += zb.len() as u64;
            zstd_offsets.push(zstd_total);
        }

        let num_exts = ext_offsets.len() - 1;
        let inv = build_inverted_indexes(&raw_blocks, &ext_id_col, num_exts);
        drop(raw_blocks);

        let mut w = AlignedWriter::create(out_path)?;
        let mut h = FileHeader::default();
        h.raw[0] = LTHG_MAGIC;
        h.raw[1] = FORMAT_VERSION;
        h.raw[2] = n as u64;
        h.raw[3] = dirs.dir_parent.len() as u64;
        h.raw[4] = num_exts as u64;
        h.raw[5] = num_blocks as u64;
        h.raw[6] = size_overflow.len() as u64;
        h.raw[7] = inv.trig_keys.len() as u64;
        h.raw[8] = raw_total;

        w.write_bytes(&[0u8; 4096])?;
        h.raw[9] = w.write_u32_slice(&ext_offsets)?;
        h.raw[10] = w.write_bytes(&ext_bytes)?;
        h.raw[11] = ext_bytes.len() as u64;

        h.raw[12] = w.write_u32_slice(&dirs.dir_parent)?;
        h.raw[13] = w.write_u32_slice(&dirs.dir_name_offsets)?;
        h.raw[14] = w.write_bytes(&dirs.dir_name_bytes)?;
        h.raw[15] = dirs.dir_name_bytes.len() as u64;
        h.raw[16] = w.write_u64_slice(&dirs.dir_sizes)?;

        h.raw[17] = w.write_u32_slice(&parent_and_flags)?;
        h.raw[18] = w.write_u16_slice(&ext_id_col)?;
        h.raw[19] = w.write_u32_slice(&size_compact_col)?;
        h.raw[20] = w.write_u64_slice(&size_overflow)?;
        h.raw[21] = w.write_u32_slice(&mtime_sec_col)?;

        h.raw[22] = w.write_u64_slice(&zstd_offsets)?;
        h.raw[23] = w.write_u32_slice(&raw_block_lens)?;
        let blob_start = w.align()?;
        h.raw[24] = blob_start;
        h.raw[25] = zstd_total;
        for zb in &zstd_blocks {
            w.append_raw(zb)?;
        }

        h.raw[26] = w.write_u32_slice(&inv.trig_keys)?;
        h.raw[27] = w.write_u64_slice(&inv.trig_spans)?;
        h.raw[28] = w.write_bytes(&inv.trig_blob)?;
        h.raw[29] = inv.trig_blob.len() as u64;
        h.raw[30] = w.write_u64_slice(&inv.ext_post_spans)?;
        h.raw[31] = w.write_bytes(&inv.ext_post_blob)?;
        h.raw[32] = inv.ext_post_blob.len() as u64;
        let file_size_bytes = w.finish(&h)?;

        Ok(BuildSummary {
            total_entries: n,
            num_dirs: num_dirs_seen,
            num_files: num_files_seen,
            num_exts,
            num_blocks,
            num_trigrams: inv.trig_keys.len(),
            raw_names_bytes: raw_total,
            zstd_names_bytes: zstd_total,
            file_size_bytes,
        })
    }
}

pub(crate) struct InvertedIndexes {
    pub(crate) trig_keys: Vec<u32>,
    pub(crate) trig_spans: Vec<u64>,
    pub(crate) trig_blob: Vec<u8>,
    pub(crate) ext_post_spans: Vec<u64>,
    pub(crate) ext_post_blob: Vec<u8>,
}

pub(crate) fn encode_inverted_from_pairs(
    mut trig_pairs: Vec<u64>,
    mut ext_pairs: Vec<u64>,
    num_exts: usize,
) -> InvertedIndexes {
    trig_pairs.par_sort_unstable();

    let mut trig_keys = Vec::new();
    let mut trig_spans = Vec::new();
    let mut trig_blob = Vec::new();
    let mut block_ids_buf: Vec<u16> = Vec::with_capacity(1024);

    let mut i = 0usize;
    while i < trig_pairs.len() {
        let t = (trig_pairs[i] >> 16) as u32;
        block_ids_buf.clear();
        while i < trig_pairs.len() && ((trig_pairs[i] >> 16) as u32) == t {
            block_ids_buf.push((trig_pairs[i] & 0xFFFF) as u16);
            i += 1;
        }
        let off = trig_blob.len();
        encode_delta_u16(&block_ids_buf, &mut trig_blob);
        let len = trig_blob.len() - off;
        trig_keys.push(t);
        trig_spans.push((off as u64) | ((len as u64) << 32));
    }
    drop(trig_pairs);

    ext_pairs.par_sort_unstable();

    let mut ext_post_spans = vec![0u64; num_exts + 1];
    let mut ext_post_blob = Vec::new();
    let mut j = 0usize;
    while j < ext_pairs.len() {
        let eid = (ext_pairs[j] >> 16) as usize;
        block_ids_buf.clear();
        while j < ext_pairs.len() && ((ext_pairs[j] >> 16) as usize) == eid {
            block_ids_buf.push((ext_pairs[j] & 0xFFFF) as u16);
            j += 1;
        }
        if eid < ext_post_spans.len() {
            let off = ext_post_blob.len();
            encode_delta_u16(&block_ids_buf, &mut ext_post_blob);
            let len = ext_post_blob.len() - off;
            ext_post_spans[eid] = (off as u64) | ((len as u64) << 32);
        }
    }

    InvertedIndexes {
        trig_keys,
        trig_spans,
        trig_blob,
        ext_post_spans,
        ext_post_blob,
    }
}

fn build_inverted_indexes(
    raw_blocks: &[Vec<u8>],
    ext_id_col: &[u16],
    num_exts: usize,
) -> InvertedIndexes {
    let per_block_trigs: Vec<Vec<u64>> = raw_blocks
        .par_iter()
        .enumerate()
        .map(|(b_idx, blk)| {
            let b_u64 = b_idx as u64;
            let mut local = Vec::with_capacity(blk.len() / 3);
            let mut start = 0usize;
            for (pos, &byte) in blk.iter().enumerate() {
                if byte == 0 {
                    let name = &blk[start..pos];
                    if name.len() >= 3 {
                        for w in name.windows(3) {
                            let t = pack_trigram(
                                w[0].to_ascii_lowercase(),
                                w[1].to_ascii_lowercase(),
                                w[2].to_ascii_lowercase(),
                            );
                            local.push(((t as u64) << 16) | b_u64);
                        }
                    }
                    start = pos + 1;
                }
            }
            local.sort_unstable();
            local.dedup();
            local
        })
        .collect();

    let total_pairs: usize = per_block_trigs.iter().map(|v| v.len()).sum();
    let mut all_pairs = Vec::with_capacity(total_pairs);
    for v in per_block_trigs {
        all_pairs.extend_from_slice(&v);
    }

    let per_block_exts: Vec<Vec<u64>> = (0..raw_blocks.len())
        .into_par_iter()
        .map(|b_idx| {
            let s = b_idx * BLOCK_SIZE;
            let e = (s + BLOCK_SIZE).min(ext_id_col.len());
            let mut local: Vec<u64> = ext_id_col[s..e]
                .iter()
                .copied()
                .filter(|&eid| eid != 0)
                .map(|eid| ((eid as u64) << 16) | (b_idx as u64))
                .collect();
            local.sort_unstable();
            local.dedup();
            local
        })
        .collect();

    let ext_total_pairs: usize = per_block_exts.iter().map(|v| v.len()).sum();
    let mut ext_pairs = Vec::with_capacity(ext_total_pairs);
    for v in per_block_exts {
        ext_pairs.extend_from_slice(&v);
    }

    encode_inverted_from_pairs(all_pairs, ext_pairs, num_exts)
}
