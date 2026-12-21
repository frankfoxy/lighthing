use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::Path;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::OnceLock;

use rayon::prelude::*;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetFileSizeEx, ReadFile, SetFilePointerEx, FILE_ATTRIBUTE_NORMAL, FILE_BEGIN,
    FILE_FLAG_NO_BUFFERING, FILE_FLAG_RANDOM_ACCESS, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, GetProcessHeap, HeapCompact, MapViewOfFile, UnmapViewOfFile,
    FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READONLY,
};
use windows_sys::Win32::System::ProcessStatus::{
    K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

pub const BLOCK_SIZE: usize = 512;
pub const SECTION_ALIGN: usize = 4096;
pub const HEADER_U64_COUNT: usize = 40;

pub const LTHG_MAGIC: u64 = 0x4C54_4847_3030_3031; // "LTHG0001"
pub const FORMAT_VERSION: u64 = 1;

pub const PARENT_MASK: u32 = 0x00FF_FFFF;
pub const FLAG_IS_DIR: u32 = 1 << 24;
pub const FLAG_SIZE_OVERFLOW: u32 = 1 << 25;
pub const FLAG_NON_ASCII: u32 = 1 << 26;
pub const FLAG_SIZE_UNKNOWN: u32 = 1 << 27;

const fn make_crc32c_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0x82F6_3B78u32 & mask);
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

const CRC32C_TABLE: [u32; 256] = make_crc32c_table();

pub fn crc32c(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc = (crc >> 8) ^ CRC32C_TABLE[((crc as u8) ^ b) as usize];
    }
    !crc
}

#[derive(Clone, Copy, Debug)]
pub struct FileHeader {
    pub raw: [u64; HEADER_U64_COUNT],
}

impl Default for FileHeader {
    fn default() -> Self {
        Self {
            raw: [0u64; HEADER_U64_COUNT],
        }
    }
}

impl FileHeader {
    pub fn magic(&self) -> u64 { self.raw[0] }
    pub fn version(&self) -> u64 { self.raw[1] }
    pub fn num_entries(&self) -> usize { self.raw[2] as usize }
    pub fn num_dirs(&self) -> usize { self.raw[3] as usize }
    pub fn num_exts(&self) -> usize { self.raw[4] as usize }
    pub fn num_blocks(&self) -> usize { self.raw[5] as usize }
    pub fn num_overflow_sizes(&self) -> usize { self.raw[6] as usize }
    pub fn num_trigrams(&self) -> usize { self.raw[7] as usize }
    pub fn raw_names_bytes(&self) -> u64 { self.raw[8] }

    pub fn ext_offsets_off(&self) -> u64 { self.raw[9] }
    pub fn ext_bytes_off(&self) -> u64 { self.raw[10] }
    pub fn ext_bytes_len(&self) -> usize { self.raw[11] as usize }

    pub fn dir_parent_off(&self) -> u64 { self.raw[12] }
    pub fn dir_name_offsets_off(&self) -> u64 { self.raw[13] }
    pub fn dir_name_bytes_off(&self) -> u64 { self.raw[14] }
    pub fn dir_name_bytes_len(&self) -> usize { self.raw[15] as usize }
    pub fn dir_sizes_off(&self) -> u64 { self.raw[16] }

    pub fn parent_and_flags_off(&self) -> u64 { self.raw[17] }
    pub fn ext_id_off(&self) -> u64 { self.raw[18] }
    pub fn size_compact_off(&self) -> u64 { self.raw[19] }
    pub fn size_overflow_off(&self) -> u64 { self.raw[20] }
    pub fn mtime_sec_off(&self) -> u64 { self.raw[21] }

    pub fn block_offsets_off(&self) -> u64 { self.raw[22] }
    pub fn raw_block_lens_off(&self) -> u64 { self.raw[23] }
    pub fn names_blob_off(&self) -> u64 { self.raw[24] }
    pub fn names_blob_len(&self) -> u64 { self.raw[25] }

    pub fn trigram_keys_off(&self) -> u64 { self.raw[26] }
    pub fn trigram_spans_off(&self) -> u64 { self.raw[27] }
    pub fn trigram_postings_off(&self) -> u64 { self.raw[28] }
    pub fn trigram_postings_len(&self) -> u64 { self.raw[29] }

    pub fn ext_post_spans_off(&self) -> u64 { self.raw[30] }
    pub fn ext_post_blob_off(&self) -> u64 { self.raw[31] }
    pub fn ext_post_blob_len(&self) -> u64 { self.raw[32] }
    pub fn build_unix_sec(&self) -> u64 { self.raw[33] }
    pub fn expected_file_len(&self) -> u64 { self.raw[34] }
    pub fn header_crc32c(&self) -> u32 { self.raw[35] as u32 }

    pub fn compute_header_crc32c(&self) -> u32 {
        let mut buf = [0u8; 35 * 8];
        for i in 0..35 {
            buf[i * 8..(i + 1) * 8].copy_from_slice(&self.raw[i].to_le_bytes());
        }
        crc32c(&buf)
    }

    pub fn validate(&self, actual_file_len: usize) -> io::Result<()> {
        if self.magic() != LTHG_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid .lthg magic header",
            ));
        }
        if self.version() != FORMAT_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported .lthg format version",
            ));
        }
        let header_bytes = (HEADER_U64_COUNT * 8) as u64;
        let file_len = actual_file_len as u64;
        if file_len < header_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                ".lthg file smaller than header",
            ));
        }
        if self.raw[35] != 0 {
            if self.header_crc32c() != self.compute_header_crc32c() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    ".lthg header CRC32C mismatch",
                ));
            }
            if self.expected_file_len() != file_len {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    ".lthg file length mismatch",
                ));
            }
        }

        let num_entries = self.raw[2];
        let num_dirs = self.raw[3];
        let num_exts = self.raw[4];
        let num_blocks = self.raw[5];
        let num_overflow = self.raw[6];
        let num_trigrams = self.raw[7];
        if num_blocks > u16::MAX as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                ".lthg block count exceeds u16::MAX",
            ));
        }
        if num_entries > 0 && num_entries.div_ceil(BLOCK_SIZE as u64) != num_blocks {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                ".lthg entry/block count mismatch",
            ));
        }

        let check_range = |name: &str, off: u64, count: u64, elem_sz: u64, align: u64| -> io::Result<()> {
            let byte_len = count
                .checked_mul(elem_sz)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, name))?;
            if byte_len == 0 {
                return Ok(());
            }
            if !off.is_multiple_of(align)
                || off
                    .checked_add(byte_len)
                    .is_none_or(|end| end > file_len)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(".lthg section {name} out of bounds or misaligned"),
                ));
            }
            Ok(())
        };

        check_range("ext_offsets", self.ext_offsets_off(), num_exts.saturating_add(1), 4, 4)?;
        check_range("ext_bytes", self.ext_bytes_off(), self.raw[11], 1, 1)?;
        check_range("dir_parent", self.dir_parent_off(), num_dirs, 4, 4)?;
        check_range("dir_name_offsets", self.dir_name_offsets_off(), num_dirs.saturating_add(1), 4, 4)?;
        check_range("dir_name_bytes", self.dir_name_bytes_off(), self.raw[15], 1, 1)?;
        check_range("dir_sizes", self.dir_sizes_off(), num_dirs, 8, 8)?;
        check_range("parent_and_flags", self.parent_and_flags_off(), num_entries, 4, 4)?;
        check_range("ext_id", self.ext_id_off(), num_entries, 2, 2)?;
        check_range("size_compact", self.size_compact_off(), num_entries, 4, 4)?;
        check_range("size_overflow", self.size_overflow_off(), num_overflow, 8, 8)?;
        check_range("mtime_sec", self.mtime_sec_off(), num_entries, 4, 4)?;
        check_range("block_offsets", self.block_offsets_off(), num_blocks.saturating_add(1), 8, 8)?;
        check_range("raw_block_lens", self.raw_block_lens_off(), num_blocks, 4, 4)?;
        check_range("names_blob", self.names_blob_off(), self.names_blob_len(), 1, 1)?;
        check_range("trigram_keys", self.trigram_keys_off(), num_trigrams, 4, 4)?;
        check_range("trigram_spans", self.trigram_spans_off(), num_trigrams, 8, 8)?;
        check_range("trigram_postings", self.trigram_postings_off(), self.trigram_postings_len(), 1, 1)?;
        check_range("ext_post_spans", self.ext_post_spans_off(), num_exts.saturating_add(1), 8, 8)?;
        check_range("ext_post_blob", self.ext_post_blob_off(), self.ext_post_blob_len(), 1, 1)?;
        Ok(())
    }

    pub fn from_bytes(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() < HEADER_U64_COUNT * 8 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "header too small"));
        }
        let mut raw = [0u64; HEADER_U64_COUNT];
        for (i, slot) in raw.iter_mut().enumerate() {
            let s = i * 8;
            *slot = u64::from_le_bytes(bytes[s..s + 8].try_into().unwrap());
        }
        Ok(Self { raw })
    }
}

pub struct AlignedWriter {
    w: BufWriter<File>,
    pos: u64,
}

impl AlignedWriter {
    pub fn create(path: &Path) -> io::Result<Self> {
        let f = File::create(path)?;
        Ok(Self {
            w: BufWriter::with_capacity(4 * 1024 * 1024, f),
            pos: 0,
        })
    }

    pub fn align(&mut self) -> io::Result<u64> {
        let rem = (self.pos as usize) % SECTION_ALIGN;
        if rem != 0 {
            let pad = SECTION_ALIGN - rem;
            let zeros = [0u8; SECTION_ALIGN];
            self.w.write_all(&zeros[..pad])?;
            self.pos += pad as u64;
        }
        Ok(self.pos)
    }

    pub fn write_bytes(&mut self, data: &[u8]) -> io::Result<u64> {
        let start = self.align()?;
        self.w.write_all(data)?;
        self.pos += data.len() as u64;
        Ok(start)
    }

    pub fn append_raw(&mut self, data: &[u8]) -> io::Result<()> {
        self.w.write_all(data)?;
        self.pos += data.len() as u64;
        Ok(())
    }

    pub fn write_u16_slice(&mut self, data: &[u16]) -> io::Result<u64> {
        let bytes = unsafe {
            std::slice::from_raw_parts(data.as_ptr() as *const u8, std::mem::size_of_val(data))
        };
        self.write_bytes(bytes)
    }

    pub fn write_u32_slice(&mut self, data: &[u32]) -> io::Result<u64> {
        let bytes = unsafe {
            std::slice::from_raw_parts(data.as_ptr() as *const u8, std::mem::size_of_val(data))
        };
        self.write_bytes(bytes)
    }

    pub fn write_u64_slice(&mut self, data: &[u64]) -> io::Result<u64> {
        let bytes = unsafe {
            std::slice::from_raw_parts(data.as_ptr() as *const u8, std::mem::size_of_val(data))
        };
        self.write_bytes(bytes)
    }

    pub fn finish(mut self, header: &FileHeader) -> io::Result<u64> {
        self.align()?;
        let final_len = self.pos;
        let mut stamped = *header;
        let now_sec = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        stamped.raw[33] = now_sec;
        stamped.raw[34] = final_len;
        stamped.raw[35] = stamped.compute_header_crc32c() as u64;

        self.w.flush()?;
        let mut f = self.w.into_inner().map_err(|e| e.into_error())?;
        f.seek(SeekFrom::Start(0))?;
        let mut hbytes = [0u8; HEADER_U64_COUNT * 8];
        for i in 0..HEADER_U64_COUNT {
            hbytes[i * 8..(i + 1) * 8].copy_from_slice(&stamped.raw[i].to_le_bytes());
        }
        f.write_all(&hbytes)?;
        f.flush()?;
        f.sync_all()?;
        Ok(final_len)
    }
}

#[derive(Clone)]
pub struct DirTable {
    pub dir_parent: Vec<u32>,
    pub dir_name_offsets: Vec<u32>,
    pub dir_name_bytes: Vec<u8>,
    pub dir_sizes: Vec<u64>,
}

impl DirTable {
    pub fn len(&self) -> usize {
        self.dir_parent.len()
    }

    pub fn is_empty(&self) -> bool {
        self.dir_parent.is_empty()
    }

    pub fn memory_bytes(&self) -> usize {
        self.dir_parent.len() * 4
            + self.dir_name_offsets.len() * 4
            + self.dir_name_bytes.len()
            + self.dir_sizes.len() * 8
    }

    #[inline]
    pub fn dir_name(&self, dir_id: u32) -> &str {
        let i = dir_id as usize;
        if i >= self.dir_parent.len() || i + 1 >= self.dir_name_offsets.len() {
            return "";
        }
        let s = self.dir_name_offsets[i] as usize;
        let e = self.dir_name_offsets[i + 1] as usize;
        if s > e || e > self.dir_name_bytes.len() {
            return "";
        }
        std::str::from_utf8(&self.dir_name_bytes[s..e]).unwrap_or("")
    }

    pub fn reconstruct_dir_path(&self, dir_id: u32, out: &mut String) {
        out.clear();
        if dir_id as usize >= self.dir_parent.len() {
            return;
        }
        let mut stack = [0u32; 256];
        let mut depth = 0usize;
        let mut cur = dir_id;
        while (cur as usize) < self.dir_parent.len() && depth < stack.len() {
            stack[depth] = cur;
            depth += 1;
            let p = self.dir_parent[cur as usize];
            if p == u32::MAX || p == cur {
                break;
            }
            cur = p;
        }
        for idx in (0..depth).rev() {
            if !out.is_empty() {
                out.push('\\');
            }
            out.push_str(self.dir_name(stack[idx]));
        }
    }

    pub fn build_path_match_bitset(&self, needle_lower: &str) -> Vec<u64> {
        self.build_path_match_bitset_opts(needle_lower, false)
    }

    pub fn build_path_match_bitset_opts(&self, needle_lower: &str, pinyin: bool) -> Vec<u64> {
        let m = self.dir_parent.len();
        let words = m.div_ceil(64);
        let mut bits = vec![0u64; words];
        if m == 0 || needle_lower.is_empty() {
            return bits;
        }
        let needle_bytes = needle_lower.as_bytes();
        let is_ascii = needle_lower.is_ascii();
        let chunk_words = 1024usize;
        bits.par_chunks_mut(chunk_words)
            .enumerate()
            .for_each(|(cw_idx, chunk)| {
                let mut path_buf = String::with_capacity(260);
                let mut lower_buf = String::with_capacity(260);
                let base_dir = cw_idx * chunk_words * 64;
                for (w_off, word) in chunk.iter_mut().enumerate() {
                    let w_dir = base_dir + w_off * 64;
                    let mut mask = 0u64;
                    let limit = (m - w_dir).min(64);
                    for bit in 0..limit {
                        let d = (w_dir + bit) as u32;
                        self.reconstruct_dir_path(d, &mut path_buf);
                        let mut matched = if is_ascii {
                            contains_ascii_ci(path_buf.as_bytes(), needle_bytes)
                        } else {
                            lower_buf.clear();
                            for ch in path_buf.chars() {
                                for lc in ch.to_lowercase() {
                                    lower_buf.push(lc);
                                }
                            }
                            lower_buf.contains(needle_lower)
                        };
                        if !matched && pinyin && !path_buf.is_ascii() {
                            matched = crate::pinyin::matches_pinyin(&path_buf, needle_lower);
                        }
                        if matched {
                            mask |= 1u64 << bit;
                        }
                    }
                    *word = mask;
                }
            });
        bits
    }

    pub fn find_exact_dir_ids(&self, clean_target: &str, match_case: bool) -> Vec<u32> {
        let mut clean = clean_target.trim();
        if clean.len() >= 4 && clean.starts_with(r"\\?\") {
            clean = &clean[4..];
        }
        while clean.len() > 3 && clean.ends_with('\\') {
            clean = &clean[..clean.len() - 1];
        }
        if clean.len() == 3 && clean.as_bytes()[0].is_ascii_alphabetic() && clean.ends_with(":\\") {
            clean = &clean[..2];
        }
        if clean.is_empty() || self.dir_parent.is_empty() {
            return Vec::new();
        }
        let leaf = clean.rsplit('\\').next().unwrap_or(clean);
        if leaf.is_empty() {
            return Vec::new();
        }
        let is_ascii = clean.is_ascii();
        let leaf_ascii = leaf.is_ascii();
        let leaf_lower = (!match_case && !leaf_ascii).then(|| leaf.to_lowercase());
        let clean_lower = (!match_case && !is_ascii).then(|| clean.to_lowercase());
        let mut out = Vec::new();
        let mut path_buf = String::with_capacity(260);
        for d in 0..self.dir_parent.len() {
            let dn = self.dir_name(d as u32);
            let leaf_ok = if match_case {
                dn == leaf
            } else if leaf_ascii {
                dn.len() == leaf.len() && dn.eq_ignore_ascii_case(leaf)
            } else {
                dn.to_lowercase() == *leaf_lower.as_deref().unwrap_or("")
            };
            if !leaf_ok {
                continue;
            }
            self.reconstruct_dir_path(d as u32, &mut path_buf);
            let eq = if match_case {
                path_buf == clean
            } else if is_ascii {
                path_buf.eq_ignore_ascii_case(clean)
            } else {
                path_buf.to_lowercase() == *clean_lower.as_deref().unwrap_or("")
            };
            if eq {
                out.push(d as u32);
            }
        }
        out
    }
}

#[derive(Clone)]
pub struct ExtTable {
    pub offsets: Vec<u32>,
    pub bytes: Vec<u8>,
}

impl ExtTable {
    pub fn len(&self) -> usize {
        self.offsets.len().saturating_sub(1)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn memory_bytes(&self) -> usize {
        self.offsets.len() * 4 + self.bytes.len()
    }

    pub fn find_id(&self, ext_lower: &str) -> Option<u16> {
        let b = ext_lower.as_bytes();
        for id in 1..self.len() {
            let s = self.offsets[id] as usize;
            let e = self.offsets[id + 1] as usize;
            if s <= e && e <= self.bytes.len() && &self.bytes[s..e] == b {
                return Some(id as u16);
            }
        }
        None
    }
}

#[inline]
pub fn pack_trigram(b0: u8, b1: u8, b2: u8) -> u32 {
    (b0 as u32) | ((b1 as u32) << 8) | ((b2 as u32) << 16)
}

#[inline]
pub fn contains_ascii_ci(haystack: &[u8], needle_lower: &[u8]) -> bool {
    let nlen = needle_lower.len();
    if nlen == 0 {
        return true;
    }
    if haystack.len() < nlen {
        return false;
    }
    if nlen == 1 {
        let b = needle_lower[0];
        let u = b.to_ascii_uppercase();
        return if b == u {
            memchr::memchr(b, haystack).is_some()
        } else {
            memchr::memchr2(b, u, haystack).is_some()
        };
    }
    let first = needle_lower[0];
    let first_u = first.to_ascii_uppercase();
    let end = haystack.len() - nlen + 1;
    let mut i = 0usize;
    while i < end {
        let pos = if first == first_u {
            memchr::memchr(first, &haystack[i..end])
        } else {
            memchr::memchr2(first, first_u, &haystack[i..end])
        };
        match pos {
            Some(off) => {
                let p = i + off;
                if haystack[p..p + nlen].eq_ignore_ascii_case(needle_lower) {
                    return true;
                }
                i = p + 1;
            }
            None => return false,
        }
    }
    false
}

pub fn encode_delta_u16(ids: &[u16], out: &mut Vec<u8>) {
    let mut prev: u32 = 0;
    for (idx, &id) in ids.iter().enumerate() {
        let mut v = if idx == 0 {
            id as u32
        } else {
            (id as u32) - prev - 1
        };
        prev = id as u32;
        while v >= 0x80 {
            out.push(((v & 0x7F) as u8) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }
}

pub fn decode_delta_u16(blob: &[u8], out: &mut Vec<u16>) {
    out.clear();
    let mut i = 0usize;
    let mut first = true;
    let mut cur: u32 = 0;
    while i < blob.len() {
        let mut v: u32 = 0;
        let mut shift = 0u32;
        loop {
            if i >= blob.len() || shift >= 32 {
                return;
            }
            let b = blob[i];
            i += 1;
            v |= ((b & 0x7F) as u32) << shift;
            if b & 0x80 == 0 {
                break;
            }
            shift += 7;
        }
        if first {
            cur = v;
            first = false;
        } else {
            cur = cur.saturating_add(1).saturating_add(v);
        }
        if cur > u16::MAX as u32 {
            return;
        }
        out.push(cur as u16);
    }
}

pub fn intersect_sorted_u16(a: &[u16], b: &[u16], out: &mut Vec<u16>) {
    out.clear();
    let mut i = 0usize;
    let mut j = 0usize;
    while i < a.len() && j < b.len() {
        let va = a[i];
        let vb = b[j];
        match va.cmp(&vb) {
            std::cmp::Ordering::Equal => {
                out.push(va);
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
        }
    }
}

pub fn union_sorted_u16(a: &[u16], b: &[u16], out: &mut Vec<u16>) {
    out.clear();
    let mut i = 0usize;
    let mut j = 0usize;
    while i < a.len() && j < b.len() {
        let va = a[i];
        let vb = b[j];
        match va.cmp(&vb) {
            std::cmp::Ordering::Equal => {
                out.push(va);
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => {
                out.push(va);
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                out.push(vb);
                j += 1;
            }
        }
    }
    if i < a.len() {
        out.extend_from_slice(&a[i..]);
    }
    if j < b.len() {
        out.extend_from_slice(&b[j..]);
    }
}

pub fn to_wide_null(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let mut v: Vec<u16> = path.as_os_str().encode_wide().collect();
    v.push(0);
    v
}

pub struct MmapFile {
    file_handle: HANDLE,
    map_handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
}

unsafe impl Send for MmapFile {}
unsafe impl Sync for MmapFile {}

impl MmapFile {
    pub fn open(path: &Path) -> io::Result<Self> {
        let wide = to_wide_null(path);
        unsafe {
            let file_handle = CreateFileW(
                wide.as_ptr(),
                0x8000_0000,
                FILE_SHARE_READ | FILE_SHARE_DELETE,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_RANDOM_ACCESS,
                null_mut(),
            );
            if file_handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::from_raw_os_error(GetLastError() as i32));
            }
            let mut size: i64 = 0;
            if GetFileSizeEx(file_handle, &mut size) == 0 {
                let err = GetLastError() as i32;
                CloseHandle(file_handle);
                return Err(io::Error::from_raw_os_error(err));
            }
            if size <= 0 {
                CloseHandle(file_handle);
                return Err(io::Error::new(io::ErrorKind::InvalidData, "empty file"));
            }
            let map_handle = CreateFileMappingW(
                file_handle,
                null_mut(),
                PAGE_READONLY,
                0,
                0,
                null_mut(),
            );
            if map_handle.is_null() {
                let err = GetLastError() as i32;
                CloseHandle(file_handle);
                return Err(io::Error::from_raw_os_error(err));
            }
            let view = MapViewOfFile(map_handle, FILE_MAP_READ, 0, 0, 0);
            if view.Value.is_null() {
                let err = GetLastError() as i32;
                CloseHandle(map_handle);
                CloseHandle(file_handle);
                return Err(io::Error::from_raw_os_error(err));
            }
            Ok(Self {
                file_handle,
                map_handle,
                view,
                len: size as usize,
            })
        }
    }

    pub fn file_len(&self) -> usize {
        self.len
    }

    pub fn as_bytes(&self) -> &[u8] {
        if self.view.Value.is_null() || self.len == 0 {
            return &[];
        }
        unsafe { std::slice::from_raw_parts(self.view.Value as *const u8, self.len) }
    }

    pub fn slice_bytes(&self, offset: u64, len: usize) -> &[u8] {
        if len == 0 {
            return &[];
        }
        let start = offset as usize;
        let end = start.checked_add(len).expect("mmap slice_bytes overflow");
        &self.as_bytes()[start..end]
    }

    pub fn slice_u16(&self, offset: u64, count: usize) -> &[u16] {
        if count == 0 {
            return &[];
        }
        let start = offset as usize;
        let valid = !self.view.Value.is_null()
            && start.is_multiple_of(2)
            && count
                .checked_mul(2)
                .and_then(|b| start.checked_add(b))
                .is_some_and(|e| e <= self.len);
        assert!(valid, "mmap slice_u16 out of bounds or misaligned");
        unsafe {
            std::slice::from_raw_parts((self.view.Value as *const u8).add(start) as *const u16, count)
        }
    }

    pub fn slice_u32(&self, offset: u64, count: usize) -> &[u32] {
        if count == 0 {
            return &[];
        }
        let start = offset as usize;
        let valid = !self.view.Value.is_null()
            && start.is_multiple_of(4)
            && count
                .checked_mul(4)
                .and_then(|b| start.checked_add(b))
                .is_some_and(|e| e <= self.len);
        assert!(valid, "mmap slice_u32 out of bounds or misaligned");
        unsafe {
            std::slice::from_raw_parts((self.view.Value as *const u8).add(start) as *const u32, count)
        }
    }

    pub fn slice_u64(&self, offset: u64, count: usize) -> &[u64] {
        if count == 0 {
            return &[];
        }
        let start = offset as usize;
        let valid = !self.view.Value.is_null()
            && start.is_multiple_of(8)
            && count
                .checked_mul(8)
                .and_then(|b| start.checked_add(b))
                .is_some_and(|e| e <= self.len);
        assert!(valid, "mmap slice_u64 out of bounds or misaligned");
        unsafe {
            std::slice::from_raw_parts((self.view.Value as *const u8).add(start) as *const u64, count)
        }
    }

    pub(crate) fn close_handles(&mut self) {
        unsafe {
            if !self.view.Value.is_null() {
                UnmapViewOfFile(self.view);
                self.view.Value = null_mut();
            }
            if !self.map_handle.is_null() {
                CloseHandle(self.map_handle);
                self.map_handle = null_mut();
            }
            if self.file_handle != INVALID_HANDLE_VALUE && !self.file_handle.is_null() {
                CloseHandle(self.file_handle);
                self.file_handle = INVALID_HANDLE_VALUE;
            }
        }
        self.len = 0;
    }
}

impl Drop for MmapFile {
    fn drop(&mut self) {
        unsafe {
            if !self.view.Value.is_null() {
                UnmapViewOfFile(self.view);
            }
            if !self.map_handle.is_null() {
                CloseHandle(self.map_handle);
            }
            if self.file_handle != INVALID_HANDLE_VALUE && !self.file_handle.is_null() {
                CloseHandle(self.file_handle);
            }
        }
    }
}

pub struct AlignedBuf {
    ptr: *mut u8,
    cap: usize,
}

unsafe impl Send for AlignedBuf {}

impl AlignedBuf {
    pub fn new(cap: usize) -> Self {
        let cap = cap
            .max(SECTION_ALIGN)
            .checked_next_multiple_of(SECTION_ALIGN)
            .expect("aligned cap overflow");
        let layout = Layout::from_size_align(cap, SECTION_ALIGN).unwrap();
        let ptr = unsafe { alloc_zeroed(layout) };
        assert!(!ptr.is_null(), "aligned alloc failed");
        Self { ptr, cap }
    }

    pub fn ensure(&mut self, needed: usize) {
        if needed <= self.cap {
            return;
        }
        let rounded = needed
            .checked_next_multiple_of(SECTION_ALIGN)
            .expect("aligned realloc overflow");
        let new_cap = rounded.max(self.cap.saturating_mul(2));
        let old_layout = Layout::from_size_align(self.cap, SECTION_ALIGN).unwrap();
        let new_layout = Layout::from_size_align(new_cap, SECTION_ALIGN).unwrap();
        unsafe {
            let np = alloc_zeroed(new_layout);
            assert!(!np.is_null(), "aligned realloc failed");
            dealloc(self.ptr, old_layout);
            self.ptr = np;
            self.cap = new_cap;
        }
    }

    pub fn as_mut_slice(&mut self, len: usize) -> &mut [u8] {
        assert!(len <= self.cap);
        unsafe { std::slice::from_raw_parts_mut(self.ptr, len) }
    }

    pub fn as_slice(&self, len: usize) -> &[u8] {
        assert!(len <= self.cap);
        unsafe { std::slice::from_raw_parts(self.ptr, len) }
    }
}

impl Drop for AlignedBuf {
    fn drop(&mut self) {
        let layout = Layout::from_size_align(self.cap, SECTION_ALIGN).unwrap();
        unsafe { dealloc(self.ptr, layout) };
    }
}

pub struct DirectHandle {
    handle: HANDLE,
    file_size: u64,
}

unsafe impl Send for DirectHandle {}

impl DirectHandle {
    pub fn open(path: &Path) -> io::Result<Self> {
        let wide = to_wide_null(path);
        unsafe {
            let handle = CreateFileW(
                wide.as_ptr(),
                0x8000_0000,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_NO_BUFFERING | FILE_FLAG_RANDOM_ACCESS,
                null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::from_raw_os_error(GetLastError() as i32));
            }
            let mut size: i64 = 0;
            if GetFileSizeEx(handle, &mut size) == 0 {
                let err = GetLastError() as i32;
                CloseHandle(handle);
                return Err(io::Error::from_raw_os_error(err));
            }
            if size < 0 {
                CloseHandle(handle);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "negative file size",
                ));
            }
            Ok(Self {
                handle,
                file_size: size as u64,
            })
        }
    }

    pub fn read_unbuffered<'a>(
        &self,
        offset: u64,
        len: usize,
        buf: &'a mut AlignedBuf,
    ) -> io::Result<(&'a [u8], u64)> {
        if len == 0 {
            return Ok((&[], 0));
        }
        if offset
            .checked_add(len as u64)
            .is_none_or(|e| e > self.file_size)
        {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "direct read past EOF",
            ));
        }
        let align = SECTION_ALIGN as u64;
        let aligned_start = (offset / align) * align;
        let end = offset + len as u64;
        let aligned_end = end
            .checked_next_multiple_of(align)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "direct read overflow"))?;
        let to_read = usize::try_from(aligned_end - aligned_start)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "direct read too large"))?;
        buf.ensure(to_read);

        unsafe {
            let mut new_pos: i64 = 0;
            if SetFilePointerEx(self.handle, aligned_start as i64, &mut new_pos, FILE_BEGIN) == 0 {
                return Err(io::Error::from_raw_os_error(GetLastError() as i32));
            }
            let mut total_read = 0usize;
            let dst = buf.as_mut_slice(to_read);
            while total_read < to_read {
                let want = (to_read - total_read).min(32 * 1024 * 1024) as u32;
                let mut got: u32 = 0;
                if ReadFile(
                    self.handle,
                    dst[total_read..].as_mut_ptr(),
                    want,
                    &mut got,
                    null_mut(),
                ) == 0
                {
                    return Err(io::Error::from_raw_os_error(GetLastError() as i32));
                }
                if got == 0 {
                    break;
                }
                total_read += got as usize;
                if aligned_start.saturating_add(total_read as u64) >= self.file_size
                    || got < want
                {
                    break;
                }
            }
            let head = (offset - aligned_start) as usize;
            if head + len > total_read {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "short direct read"));
            }
            Ok((&buf.as_slice(total_read)[head..head + len], total_read as u64))
        }
    }
}

impl Drop for DirectHandle {
    fn drop(&mut self) {
        unsafe {
            if self.handle != INVALID_HANDLE_VALUE && !self.handle.is_null() {
                CloseHandle(self.handle);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessMem {
    pub private_bytes: u64,
    pub working_set_bytes: u64,
    pub peak_working_set_bytes: u64,
}

impl ProcessMem {
    pub fn current() -> Self {
        unsafe {
            let mut pmc: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
            pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            if K32GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX as *mut _,
                pmc.cb,
            ) != 0
            {
                Self {
                    private_bytes: pmc.PrivateUsage as u64,
                    working_set_bytes: pmc.WorkingSetSize as u64,
                    peak_working_set_bytes: pmc.PeakWorkingSetSize as u64,
                }
            } else {
                Self::default()
            }
        }
    }

    pub fn private_mib(&self) -> f64 {
        self.private_bytes as f64 / (1024.0 * 1024.0)
    }

    pub fn working_set_mib(&self) -> f64 {
        self.working_set_bytes as f64 / (1024.0 * 1024.0)
    }
}

static HEAP_TRIM_HOOK: OnceLock<fn()> = OnceLock::new();

/// Registers an allocator-specific thread-local reclaim callback (e.g. `mi_collect(true)`)
/// invoked by [`trim_process_heap`] and [`trim_process_heap_thorough`].
pub fn register_heap_trim_hook(hook: fn()) {
    let _ = HEAP_TRIM_HOOK.set(hook);
}

#[inline]
fn run_heap_trim_hook() {
    if let Some(hook) = HEAP_TRIM_HOOK.get() {
        hook();
    }
}

/// Coalesces free blocks in the default serialized Windows NT process heap and
/// returns decommittable pages back to the OS.
///
/// Intentionally avoids `GetProcessHeaps()` + `HeapCompact()` on foreign private
/// heaps owned by COM/IME/shell DLLs: third-party heaps created with
/// `HEAP_NO_SERIALIZE` or destroyed concurrently by their owning DLL can trigger
/// `STATUS_HEAP_CORRUPTION` (`0xc0000374`) if compacted from another thread.
/// Physical pages held by secondary heaps are reclaimed safely at the kernel
/// memory-manager level via [`trim_working_set`].
pub fn trim_process_heap() {
    run_heap_trim_hook();
    unsafe {
        let h = GetProcessHeap();
        if !h.is_null() {
            let _ = HeapCompact(h, 0);
        }
    }
}

/// Reclaims allocator pages on the calling thread AND across all persistent Rayon
/// worker threads, then compacts the default Windows NT process heap.
/// Intended for background jobs (e.g. after compaction/rebuild), not the UI thread.
pub fn trim_process_heap_thorough() {
    if HEAP_TRIM_HOOK.get().is_some() {
        rayon::broadcast(|_| run_heap_trim_hook());
    }
    trim_process_heap();
}

/// Asks Windows to trim unreferenced working-set pages for this process when idle/hidden.
pub fn trim_working_set() {
    unsafe {
        let _ = K32EmptyWorkingSet(GetCurrentProcess());
    }
}

/// Compacts all process heaps and optionally trims the OS working set.
pub fn trim_process_memory(trim_ws: bool) {
    trim_process_heap();
    if trim_ws {
        trim_working_set();
    }
}

#[inline]
pub fn cmp_ascii_ci(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    let min_len = a.len().min(b.len());
    for i in 0..min_len {
        let ca = a[i].to_ascii_lowercase();
        let cb = b[i].to_ascii_lowercase();
        if ca != cb {
            return ca.cmp(&cb);
        }
    }
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

#[inline]
pub fn cmp_ascii_ci_only(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    let min_len = a.len().min(b.len());
    for i in 0..min_len {
        let ca = a[i].to_ascii_lowercase();
        let cb = b[i].to_ascii_lowercase();
        if ca != cb {
            return ca.cmp(&cb);
        }
    }
    a.len().cmp(&b.len())
}

#[inline]
pub fn read_u64_slice_copy(src: &[u8]) -> Vec<u64> {
    let n = src.len() / 8;
    let mut out = vec![0u64; n];
    unsafe {
        copy_nonoverlapping(src.as_ptr(), out.as_mut_ptr() as *mut u8, n * 8);
    }
    out
}

#[inline]
pub fn read_u32_slice_copy(src: &[u8]) -> Vec<u32> {
    let n = src.len() / 4;
    let mut out = vec![0u32; n];
    unsafe {
        copy_nonoverlapping(src.as_ptr(), out.as_mut_ptr() as *mut u8, n * 4);
    }
    out
}

#[inline]
pub fn read_u16_slice_copy(src: &[u8]) -> Vec<u16> {
    let n = src.len() / 2;
    let mut out = vec![0u16; n];
    unsafe {
        copy_nonoverlapping(src.as_ptr(), out.as_mut_ptr() as *mut u8, n * 2);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use std::thread;
    use windows_sys::Win32::System::Memory::{
        HeapAlloc, HeapCreate, HeapDestroy, HeapFree, HEAP_NO_SERIALIZE,
    };

    #[test]
    fn crc32c_and_cmp_ascii_ci_only_basics() {
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
        assert_eq!(cmp_ascii_ci_only(b"Foo", b"foo"), std::cmp::Ordering::Equal);
        assert_eq!(cmp_ascii_ci_only(b"abc", b"abd"), std::cmp::Ordering::Less);
        assert_eq!(cmp_ascii_ci_only(b"abcd", b"abc"), std::cmp::Ordering::Greater);
    }

    #[test]
    fn trim_process_heap_safe_with_concurrent_no_serialize_private_heap() {
        let stop = Arc::new(AtomicBool::new(false));

        let stop_no_ser = Arc::clone(&stop);
        let t_no_ser = thread::spawn(move || unsafe {
            let heap = HeapCreate(HEAP_NO_SERIALIZE, 0, 0);
            assert!(!heap.is_null());
            let sizes = [32usize, 128, 1024, 8192, 65536];
            let mut i = 0usize;
            while !stop_no_ser.load(Ordering::Relaxed) {
                let sz = sizes[i % sizes.len()];
                let ptr = HeapAlloc(heap, HEAP_NO_SERIALIZE, sz);
                if !ptr.is_null() {
                    std::ptr::write_bytes(ptr as *mut u8, 0xA5, sz.min(64));
                    let ok = HeapFree(heap, HEAP_NO_SERIALIZE, ptr);
                    assert_ne!(ok, 0);
                }
                i = i.wrapping_add(1);
            }
            let ok = HeapDestroy(heap);
            assert_ne!(ok, 0);
        });

        let stop_churn = Arc::clone(&stop);
        let t_churn = thread::spawn(move || unsafe {
            while !stop_churn.load(Ordering::Relaxed) {
                let heap = HeapCreate(HEAP_NO_SERIALIZE, 0, 0);
                if !heap.is_null() {
                    let ptr = HeapAlloc(heap, HEAP_NO_SERIALIZE, 256);
                    if !ptr.is_null() {
                        let _ = HeapFree(heap, HEAP_NO_SERIALIZE, ptr);
                    }
                    let _ = HeapDestroy(heap);
                }
            }
        });

        let trimmers: Vec<_> = (0..2)
            .map(|_| {
                thread::spawn(|| {
                    for _ in 0..200 {
                        trim_process_heap();
                    }
                })
            })
            .collect();

        for h in trimmers {
            h.join().expect("trim_process_heap thread panicked");
        }
        stop.store(true, Ordering::Release);
        t_no_ser.join().expect("no-serialize heap worker panicked");
        t_churn.join().expect("short-lived heap churn worker panicked");
    }

    #[test]
    fn corrupt_header_varint_and_dir_table_bounds_rejected() {
        let mut raw = [0u64; HEADER_U64_COUNT];
        raw[0] = LTHG_MAGIC;
        raw[1] = FORMAT_VERSION;
        raw[2] = 1; // num_entries
        raw[5] = 1; // num_blocks
        raw[17] = 514; // parent_and_flags_off misaligned (< align 4)
        let hdr = FileHeader { raw };
        assert!(hdr.validate(4096).is_err());

        // Entry/block count mismatch rejected
        let mut raw_mismatch = [0u64; HEADER_U64_COUNT];
        raw_mismatch[0] = LTHG_MAGIC;
        raw_mismatch[1] = FORMAT_VERSION;
        raw_mismatch[2] = 5;
        raw_mismatch[5] = 0;
        assert!(FileHeader { raw: raw_mismatch }.validate(4096).is_err());

        // Truncated/overflowing varints must not panic or shift >= 32
        let mut ids = Vec::new();
        decode_delta_u16(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x80], &mut ids);
        assert!(ids.is_empty());
        let mut ids2 = Vec::new();
        decode_delta_u16(&[0xFF, 0xFF, 0x03, 0xFF, 0xFF, 0x03], &mut ids2);
        assert_eq!(ids2, vec![u16::MAX]);

        // DirTable::dir_name invalid UTF-8 and OOB safely return empty string
        let dt = DirTable {
            dir_parent: vec![0, 0],
            dir_name_offsets: vec![0, 2, 99],
            dir_name_bytes: vec![0xFF, 0xFE],
            dir_sizes: vec![0, 0],
        };
        assert_eq!(dt.dir_name(0), "");
        assert_eq!(dt.dir_name(1), "");
        assert_eq!(dt.dir_name(999), "");
    }

    #[test]
    fn trim_process_heap_and_thorough_do_not_panic() {
        trim_process_heap();
        trim_process_heap_thorough();
    }
}
