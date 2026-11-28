use pinyin::ToPinyinMulti;

const MAX_READINGS: usize = 8;

/// Returns `(readings_array, count)` of unique plain ASCII pinyin strings for a Hanzi char.
#[inline]
pub fn hanzi_readings(ch: char) -> ([&'static str; MAX_READINGS], usize) {
    let mut out = [""; MAX_READINGS];
    let mut len = 0usize;
    if let Some(multi) = ch.to_pinyin_multi() {
        for py in multi {
            let p = py.plain();
            if p.is_empty() {
                continue;
            }
            if !out[..len].contains(&p) {
                out[len] = p;
                len += 1;
                if len == MAX_READINGS {
                    break;
                }
            }
        }
    }
    (out, len)
}

#[inline]
pub fn has_hanzi(s: &str) -> bool {
    s.chars().any(|c| !c.is_ascii() && c.to_pinyin_multi().is_some())
}

/// Computes a 26-bit mask of ASCII letters `'a'..='z'` present either literally
/// (ASCII-lowercased) in `name` or inside any pinyin reading of Hanzi chars in `name`.
#[inline]
pub fn letter_mask_of_name(name: &str) -> u32 {
    let mut mask = 0u32;
    for ch in name.chars() {
        if ch.is_ascii() {
            let b = (ch as u8).to_ascii_lowercase();
            if b.is_ascii_lowercase() {
                mask |= 1u32 << (b - b'a');
            }
        } else {
            let (reads, len) = hanzi_readings(ch);
            for &r in &reads[..len] {
                for &b in r.as_bytes() {
                    if b.is_ascii_lowercase() {
                        mask |= 1u32 << (b - b'a');
                    }
                }
            }
        }
    }
    mask
}

/// Computes the 26-bit mask of ASCII letters `'a'..='z'` required by `needle_lower`.
#[inline]
pub fn query_ascii_letter_mask(needle_lower: &str) -> u32 {
    let mut mask = 0u32;
    for &b in needle_lower.as_bytes() {
        if b.is_ascii_lowercase() {
            mask |= 1u32 << (b - b'a');
        }
    }
    mask
}

/// Advance state `p` in `needle` (`needle_bytes`) by consuming a single haystack character `ch`.
/// Calls `on_next(next_pos)` for every reachable offset in `1..=needle.len()`.
#[inline]
fn step_char<F>(ch: char, needle: &str, mut on_next: impl FnMut(usize), cur_positions: &mut F)
where
    F: FnMut(&mut dyn FnMut(usize)),
{
    let nbytes = needle.as_bytes();
    let nlen = nbytes.len();
    let (reads, rlen) = if !ch.is_ascii() {
        hanzi_readings(ch)
    } else {
        ([""; MAX_READINGS], 0)
    };

    if rlen > 0 {
        let mut ch_utf8 = [0u8; 4];
        let ch_bytes = ch.encode_utf8(&mut ch_utf8).as_bytes();
        cur_positions(&mut |p| {
            // 1. Exact UTF-8 character match (literal Chinese mixed in query)
            if p + ch_bytes.len() <= nlen && &nbytes[p..p + ch_bytes.len()] == ch_bytes {
                on_next(p + ch_bytes.len());
            }
            // 2. Any polyphone reading: initial letter, full syllable, or trailing partial match
            let tail = &nbytes[p..];
            for &r in &reads[..rlen] {
                let rb = r.as_bytes();
                if rb.is_empty() {
                    continue;
                }
                if tail[0] == rb[0] {
                    on_next(p + 1);
                }
                if tail.len() >= rb.len() {
                    if &tail[..rb.len()] == rb {
                        on_next(p + rb.len());
                    }
                } else if rb.starts_with(tail) {
                    on_next(nlen);
                }
            }
        });
    } else {
        let mut lc_buf = [0u8; 16];
        let mut lc_len = 0usize;
        if ch.is_ascii() {
            lc_buf[0] = (ch as u8).to_ascii_lowercase();
            lc_len = 1;
        } else {
            for lc in ch.to_lowercase() {
                let s = lc.encode_utf8(&mut lc_buf[lc_len..]);
                lc_len += s.len();
            }
        }
        let lc_bytes = &lc_buf[..lc_len];
        cur_positions(&mut |p| {
            if p + lc_len <= nlen && &nbytes[p..p + lc_len] == lc_bytes {
                on_next(p + lc_len);
            }
        });
    }
}

/// Returns `true` if `needle_lower` matches any contiguous substring of `haystack`
/// under mixed CJK literal + Chinese Pinyin (initial, full, polyphone, and tail-prefix) rules.
pub fn matches_pinyin(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.is_empty() {
        return false;
    }
    let nlen = needle_lower.len();
    if nlen <= 63 {
        let mut cur: u64 = 1;
        for ch in haystack.chars() {
            let mut nxt: u64 = 1;
            let mut hit = false;
            let reads_iter = cur;
            let mut iter_fn = |emit: &mut dyn FnMut(usize)| {
                let mut m = reads_iter;
                while m != 0 {
                    let p = m.trailing_zeros() as usize;
                    m &= m - 1;
                    emit(p);
                }
            };
            step_char(
                ch,
                needle_lower,
                |np| {
                    if np >= nlen {
                        hit = true;
                    } else {
                        nxt |= 1u64 << np;
                    }
                },
                &mut iter_fn,
            );
            if hit {
                return true;
            }
            cur = nxt;
        }
        false
    } else {
        let mut cur = vec![false; nlen];
        let mut nxt = vec![false; nlen];
        cur[0] = true;
        for ch in haystack.chars() {
            nxt.fill(false);
            nxt[0] = true;
            let mut hit = false;
            let mut iter_fn = |emit: &mut dyn FnMut(usize)| {
                for (p, &active) in cur.iter().enumerate() {
                    if active {
                        emit(p);
                    }
                }
            };
            step_char(
                ch,
                needle_lower,
                |np| {
                    if np >= nlen {
                        hit = true;
                    } else {
                        nxt[np] = true;
                    }
                },
                &mut iter_fn,
            );
            if hit {
                return true;
            }
            std::mem::swap(&mut cur, &mut nxt);
        }
        false
    }
}

/// Appends non-overlapping UTF-8 byte spans `(start, end)` in `haystack` where
/// `needle_lower` matches via Pinyin (each returned span is guaranteed to contain
/// at least one Hanzi character so pure-ASCII matches aren't duplicated).
pub fn find_pinyin_byte_spans(haystack: &str, needle_lower: &str, out: &mut Vec<(usize, usize)>) {
    if haystack.is_empty() || needle_lower.is_empty() || haystack.is_ascii() {
        return;
    }
    let nlen = needle_lower.len();
    let chars: Vec<(usize, char)> = haystack.char_indices().collect();
    let mut idx = 0usize;

    if nlen <= 63 {
        while idx < chars.len() {
            let start_byte = chars[idx].0;
            let mut cur: u64 = 1;
            let mut matched_end: Option<usize> = None;
            let mut j = idx;
            while j < chars.len() {
                let (bpos, ch) = chars[j];
                let end_b = bpos + ch.len_utf8();
                let mut nxt: u64 = 0;
                let mut hit = false;
                let mut iter_fn = |emit: &mut dyn FnMut(usize)| {
                    let mut m = cur;
                    while m != 0 {
                        let p = m.trailing_zeros() as usize;
                        m &= m - 1;
                        emit(p);
                    }
                };
                step_char(
                    ch,
                    needle_lower,
                    |np| {
                        if np >= nlen {
                            hit = true;
                        } else {
                            nxt |= 1u64 << np;
                        }
                    },
                    &mut iter_fn,
                );
                if hit {
                    matched_end = Some(end_b);
                    j += 1;
                    break;
                }
                if nxt == 0 {
                    break;
                }
                cur = nxt;
                j += 1;
            }
            if let Some(end_byte) = matched_end {
                if has_hanzi(&haystack[start_byte..end_byte]) {
                    out.push((start_byte, end_byte));
                    idx = j;
                    continue;
                }
            }
            idx += 1;
        }
    } else {
        let mut cur = vec![false; nlen];
        let mut nxt = vec![false; nlen];
        while idx < chars.len() {
            let start_byte = chars[idx].0;
            cur.fill(false);
            cur[0] = true;
            let mut matched_end: Option<usize> = None;
            let mut j = idx;
            while j < chars.len() {
                let (bpos, ch) = chars[j];
                let end_b = bpos + ch.len_utf8();
                nxt.fill(false);
                let mut hit = false;
                let mut any_nxt = false;
                let mut iter_fn = |emit: &mut dyn FnMut(usize)| {
                    for (p, &active) in cur.iter().enumerate() {
                        if active {
                            emit(p);
                        }
                    }
                };
                step_char(
                    ch,
                    needle_lower,
                    |np| {
                        if np >= nlen {
                            hit = true;
                        } else {
                            nxt[np] = true;
                            any_nxt = true;
                        }
                    },
                    &mut iter_fn,
                );
                if hit {
                    matched_end = Some(end_b);
                    j += 1;
                    break;
                }
                if !any_nxt {
                    break;
                }
                std::mem::swap(&mut cur, &mut nxt);
                j += 1;
            }
            if let Some(end_byte) = matched_end {
                if has_hanzi(&haystack[start_byte..end_byte]) {
                    out.push((start_byte, end_byte));
                    idx = j;
                    continue;
                }
            }
            idx += 1;
        }
    }
}

/// Compact lazy in-RAM index covering ONLY entries with `FLAG_NON_ASCII`.
/// Typically < 1% of an NTFS volume (~2–4 MiB RAM for 15M entries).
pub struct PinyinIndex {
    pub entry_ids: Vec<u32>,
    pub name_offsets: Vec<u32>,
    pub name_bytes: Vec<u8>,
    pub letter_masks: Vec<u32>,
}

impl PinyinIndex {
    #[inline]
    pub fn len(&self) -> usize {
        self.entry_ids.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entry_ids.is_empty()
    }

    #[inline]
    pub fn name_at(&self, i: usize) -> &[u8] {
        let s = self.name_offsets[i] as usize;
        let e = self.name_offsets[i + 1] as usize;
        &self.name_bytes[s..e]
    }

    pub fn memory_bytes(&self) -> usize {
        self.entry_ids.len() * 4
            + self.name_offsets.len() * 4
            + self.name_bytes.len()
            + self.letter_masks.len() * 4
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinyin_matching_and_spans() {
        assert!(matches_pinyin("设计文档.pdf", "wd"));
        assert!(matches_pinyin("设计文档.pdf", "wendang"));
        assert!(matches_pinyin("设计文档.pdf", "wend"));
        assert!(matches_pinyin("设计文档.pdf", "sh"));
        assert!(matches_pinyin("FPGA设计文档.pdf", "fpgasjwd"));
        assert!(matches_pinyin("FPGA设计文档.pdf", "fpga设计"));
        assert!(matches_pinyin("FPGA设计文档.pdf", "wd.pdf"));
        assert!(matches_pinyin("重庆银行.txt", "cqyh"));
        assert!(matches_pinyin("重庆银行.txt", "zqyh"));
        assert!(matches_pinyin("绿色通道.txt", "lstd"));
        assert!(!matches_pinyin("设计文档.pdf", "xyz"));
        assert!(!matches_pinyin("plain_ascii.txt", "pa"));

        let mut spans = Vec::new();
        find_pinyin_byte_spans("FPGA设计文档.pdf", "wd", &mut spans);
        assert_eq!(spans.len(), 1);
        assert_eq!(&"FPGA设计文档.pdf"[spans[0].0..spans[0].1], "文档");

        spans.clear();
        find_pinyin_byte_spans("FPGA设计文档.pdf", "wendang", &mut spans);
        assert_eq!(&"FPGA设计文档.pdf"[spans[0].0..spans[0].1], "文档");

        spans.clear();
        find_pinyin_byte_spans("FPGA设计文档.pdf", "fpgasjwd", &mut spans);
        assert_eq!(&"FPGA设计文档.pdf"[spans[0].0..spans[0].1], "FPGA设计文档");

        spans.clear();
        find_pinyin_byte_spans("plain_fpga_wd.txt", "wd", &mut spans);
        assert!(spans.is_empty());
    }
}
