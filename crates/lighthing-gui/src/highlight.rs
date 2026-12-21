use lighthing_core::{find_date_filter_spans, SearchOptions, WholeMatchMode};
use regex::{Regex, RegexBuilder};

#[derive(Clone, Debug, Default)]
pub struct HighlightMatcher {
    name_terms: Vec<String>,
    path_terms: Vec<String>,
    full_name_joined: Option<String>,
    regex: Option<Regex>,
    match_case: bool,
    whole_mode: WholeMatchMode,
    match_path: bool,
    pinyin: bool,
}

impl HighlightMatcher {
    #[allow(clippy::too_many_arguments)]
    pub fn from_query(
        raw_query: &str,
        match_case: bool,
        whole_mode: WholeMatchMode,
        match_path: bool,
        is_regex: bool,
        pinyin: bool,
        natural_date_keywords: bool,
    ) -> Self {
        let trimmed = raw_query.trim();
        if trimmed.is_empty() {
            return Self::default();
        }
        if is_regex {
            let re = RegexBuilder::new(trimmed)
                .case_insensitive(!match_case)
                .build()
                .ok();
            return Self {
                name_terms: Vec::new(),
                path_terms: Vec::new(),
                full_name_joined: None,
                regex: re,
                match_case,
                whole_mode,
                match_path,
                pinyin: false,
            };
        }

        let mut name_terms = Vec::new();
        let mut path_terms = Vec::new();
        let mut first_regex: Option<Regex> = None;
        let date_spans = find_date_filter_spans(
            trimmed,
            &SearchOptions {
                natural_date_keywords,
                ..Default::default()
            },
        );

        let bytes = trimmed.as_bytes();
        let mut i = 0usize;
        let mut negate_next = false;
        while i < bytes.len() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            if let Some(sp) = date_spans
                .iter()
                .find(|sp| i >= sp.byte_start && i < sp.byte_end)
            {
                i = sp.byte_end;
                negate_next = false;
                continue;
            }
            match bytes[i] {
                b'|' | b'(' | b')' => {
                    i += 1;
                    negate_next = false;
                }
                b'!' => {
                    i += 1;
                    if i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                        // skip negated token immediately attached to '!'
                        while i < bytes.len()
                            && !bytes[i].is_ascii_whitespace()
                            && !matches!(bytes[i], b'|' | b'(' | b')')
                        {
                            i += 1;
                        }
                        negate_next = false;
                    } else {
                        negate_next = true;
                    }
                }
                b'"' => {
                    i += 1;
                    let start = i;
                    while i < bytes.len() && bytes[i] != b'"' {
                        i += 1;
                    }
                    let phrase = &trimmed[start..i];
                    if i < bytes.len() && bytes[i] == b'"' {
                        i += 1;
                    }
                    if !negate_next && !phrase.is_empty() {
                        push_unique(&mut name_terms, phrase, match_case);
                    }
                    negate_next = false;
                }
                _ => {
                    let start = i;
                    let mut in_quote = false;
                    while i < bytes.len()
                        && (in_quote
                            || (!bytes[i].is_ascii_whitespace()
                                && !matches!(bytes[i], b'|' | b'(' | b')')))
                    {
                        if bytes[i] == b'"' {
                            in_quote = !in_quote;
                        }
                        i += 1;
                    }
                    let tok = &trimmed[start..i];
                    if !negate_next && !tok.is_empty() {
                        let lower = tok.to_ascii_lowercase();
                        if lower == "file:"
                            || lower == "folder:"
                            || lower.starts_with("ext:")
                            || lower.starts_with("parent:")
                            || lower.starts_with("size:")
                            || lower.starts_with("dm:")
                            || lower.starts_with("date:")
                            || lower.starts_with("datemodified:")
                            || lower.starts_with("modified:")
                            || lower.starts_with("mtime:")
                            || lower.starts_with("time:")
                        {
                            // filter modifiers don't highlight text in filename
                        } else if let Some(rest_raw) = tok.strip_prefix("path:") {
                            let rest = rest_raw.trim_matches('"');
                            if !rest.is_empty() {
                                if rest.contains('*') || rest.contains('?') {
                                    for seg in rest.split(['*', '?']) {
                                        let seg = seg.trim_matches('\\');
                                        if !seg.is_empty() {
                                            push_unique(&mut path_terms, seg, match_case);
                                        }
                                    }
                                } else {
                                    push_unique(&mut path_terms, rest, match_case);
                                }
                            }
                        } else if lower.starts_with("path:") {
                            let actual = tok[5..].trim_matches('"');
                            if !actual.is_empty() {
                                if actual.contains('*') || actual.contains('?') {
                                    for seg in actual.split(['*', '?']) {
                                        let seg = seg.trim_matches('\\');
                                        if !seg.is_empty() {
                                            push_unique(&mut path_terms, seg, match_case);
                                        }
                                    }
                                } else {
                                    push_unique(&mut path_terms, actual, match_case);
                                }
                            }
                        } else if lower.starts_with("regex:") {
                            let pat = &tok[6..];
                            if !pat.is_empty() && first_regex.is_none() {
                                first_regex = RegexBuilder::new(pat)
                                    .case_insensitive(!match_case)
                                    .build()
                                    .ok();
                            }
                        } else if tok.contains('\\') || tok.contains('/') {
                            let norm = tok.replace('/', "\\");
                            if norm.contains('*') || norm.contains('?') {
                                for seg in norm.split(['*', '?']) {
                                    let seg = seg.trim_matches('\\');
                                    if !seg.is_empty() {
                                        push_unique(&mut path_terms, seg, match_case);
                                    }
                                }
                            } else {
                                push_unique(&mut path_terms, &norm, match_case);
                            }
                        } else if tok.contains('*') || tok.contains('?') {
                            for seg in tok.split(['*', '?']) {
                                if !seg.is_empty() {
                                    push_unique(&mut name_terms, seg, match_case);
                                }
                            }
                        } else {
                            push_unique(&mut name_terms, tok, match_case);
                        }
                    }
                    negate_next = false;
                }
            }
        }

        let full_name_joined = if whole_mode == WholeMatchMode::FullName
            && !trimmed.contains('|')
            && name_terms.len() >= 2
        {
            Some(name_terms.join(" "))
        } else {
            None
        };

        Self {
            name_terms,
            path_terms,
            full_name_joined,
            regex: first_regex,
            match_case,
            whole_mode,
            match_path,
            pinyin,
        }
    }

    pub fn is_active(&self) -> bool {
        !self.name_terms.is_empty() || !self.path_terms.is_empty() || self.regex.is_some()
    }

    /// Returns sorted, merged UTF-16 code-unit spans `(start, end)` inside `text`.
    pub fn find_utf16_spans(&self, text: &str, is_path_col: bool) -> Vec<(usize, usize)> {
        if text.is_empty() || !self.is_active() {
            return Vec::new();
        }
        let mut byte_spans: Vec<(usize, usize)> = Vec::new();
        if let Some(re) = &self.regex {
            if !is_path_col || self.match_path {
                for m in re.find_iter(text) {
                    if m.start() < m.end() {
                        byte_spans.push((m.start(), m.end()));
                    }
                }
            }
        }

        let joined_slice: [&str; 1];
        let mut active_terms: Vec<&str> = Vec::new();
        if is_path_col {
            for p in &self.path_terms {
                active_terms.push(p.as_str());
            }
            if self.match_path {
                if let Some(ref joined) = self.full_name_joined {
                    joined_slice = [joined.as_str()];
                    active_terms.extend_from_slice(&joined_slice);
                } else {
                    for t in &self.name_terms {
                        active_terms.push(t.as_str());
                    }
                }
            }
        } else if let Some(ref joined) = self.full_name_joined {
            joined_slice = [joined.as_str()];
            active_terms.extend_from_slice(&joined_slice);
        } else {
            for t in &self.name_terms {
                active_terms.push(t.as_str());
            }
        }

        for term in active_terms {
            collect_term_byte_spans(text, term, self.match_case, self.whole_mode, &mut byte_spans);
            if self.pinyin
                && !self.match_case
                && self.whole_mode == WholeMatchMode::Off
                && !text.is_ascii()
            {
                lighthing_core::find_pinyin_byte_spans(text, term, &mut byte_spans);
            }
        }

        if byte_spans.is_empty() {
            return Vec::new();
        }
        byte_spans.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(byte_spans.len());
        for (s, e) in byte_spans {
            if let Some(last) = merged.last_mut() {
                if s <= last.1 {
                    if e > last.1 {
                        last.1 = e;
                    }
                    continue;
                }
            }
            merged.push((s, e));
        }

        // Convert valid UTF-8 byte offsets to UTF-16 code unit indices in one pass
        utf8_spans_to_utf16(text, &merged)
    }
}

/// Converts sorted non-overlapping UTF-8 byte spans `(start, end)` inside `text`
/// into UTF-16 code-unit spans `(start_u16, end_u16)`.
pub fn utf8_spans_to_utf16(text: &str, merged: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut out = Vec::with_capacity(merged.len());
    let mut m_idx = 0usize;
    let mut cur_u16 = 0usize;
    let mut start_u16 = 0usize;
    for (b_idx, ch) in text.char_indices() {
        while m_idx < merged.len() {
            if merged[m_idx].0 == b_idx {
                start_u16 = cur_u16;
            }
            if merged[m_idx].1 <= b_idx {
                out.push((start_u16, cur_u16));
                m_idx += 1;
                continue;
            }
            break;
        }
        cur_u16 += ch.len_utf16();
    }
    while m_idx < merged.len() {
        if merged[m_idx].1 == text.len() {
            out.push((start_u16, cur_u16));
        }
        m_idx += 1;
    }
    out
}

fn push_unique(list: &mut Vec<String>, s: &str, match_case: bool) {
    let val = if match_case {
        s.to_string()
    } else {
        s.to_lowercase()
    };
    if !list.iter().any(|x| x == &val) {
        list.push(val);
    }
}

#[inline]
fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn collect_term_byte_spans(
    text: &str,
    term: &str,
    match_case: bool,
    whole_mode: WholeMatchMode,
    out: &mut Vec<(usize, usize)>,
) {
    if term.is_empty() {
        return;
    }
    if whole_mode == WholeMatchMode::FullName {
        let eq = if match_case {
            text == term
        } else if text.is_ascii() && term.is_ascii() {
            text.eq_ignore_ascii_case(term)
        } else {
            text.to_lowercase() == term.to_lowercase()
        };
        if eq {
            out.push((0, text.len()));
        }
        return;
    }
    let whole_word = whole_mode == WholeMatchMode::Word;
    if match_case {
        let mut off = 0usize;
        while let Some(pos) = text[off..].find(term) {
            let s = off + pos;
            let e = s + term.len();
            if !whole_word || check_word_bounds(text.as_bytes(), s, e) {
                out.push((s, e));
            }
            off = s + text[s..].chars().next().map_or(1, char::len_utf8);
        }
    } else if text.is_ascii() && term.is_ascii() {
        let hay = text.as_bytes();
        let needle = term.as_bytes();
        let mut i = 0usize;
        while i + needle.len() <= hay.len() {
            if hay[i..i + needle.len()].eq_ignore_ascii_case(needle) {
                let e = i + needle.len();
                if !whole_word || check_word_bounds(hay, i, e) {
                    out.push((i, e));
                }
                i = e;
            } else {
                i += 1;
            }
        }
    } else {
        // Unicode-safe case-insensitive character matching
        let term_lower = term.to_lowercase();
        let mut cur = 0usize;
        while cur < text.len() {
            let mut matched_end = None;
            let rest = &text[cur..];
            if rest.len() >= term_lower.len() || !rest.is_ascii() {
                let mut acc = String::new();
                for (off, ch) in rest.char_indices() {
                    for lc in ch.to_lowercase() {
                        acc.push(lc);
                    }
                    if acc.len() == term_lower.len() && acc == term_lower {
                        matched_end = Some(cur + off + ch.len_utf8());
                        break;
                    }
                    if !term_lower.starts_with(&acc) {
                        break;
                    }
                }
            }
            if let Some(e) = matched_end {
                if !whole_word || check_word_bounds(text.as_bytes(), cur, e) {
                    out.push((cur, e));
                }
                cur = e;
            } else {
                cur += rest.chars().next().map_or(1, char::len_utf8);
            }
        }
    }
}

#[inline]
fn check_word_bounds(bytes: &[u8], s: usize, e: usize) -> bool {
    let left = s == 0 || !is_word_byte(bytes[s - 1]);
    let right = e == bytes.len() || !is_word_byte(bytes[e]);
    left && right
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlight_spans_and_cjk_utf16() {
        let m = HighlightMatcher::from_query(
            "ext:v fpga !old path:Specs",
            false,
            WholeMatchMode::Off,
            false,
            false,
            false,
            true,
        );
        assert!(m.is_active());
        assert_eq!(m.find_utf16_spans("FPGA_spi_fpga.v", false), vec![(0, 4), (9, 13)]);
        assert_eq!(m.find_utf16_spans("old_fpga.v", false), vec![(4, 8)]);
        assert!(m.find_utf16_spans("D:\\Specs\\FPGA", true) == vec![(3, 8)]);

        let m2 = HighlightMatcher::from_query("设计", false, WholeMatchMode::Off, false, false, false, true);
        let text = "项目架构设计文档.pdf";
        assert_eq!(m2.find_utf16_spans(text, false), vec![(4, 6)]);

        let m_ww = HighlightMatcher::from_query("fpga", false, WholeMatchMode::Word, false, false, false, true);
        assert!(m_ww.find_utf16_spans("fpga_top.v", false).is_empty());
        assert_eq!(m_ww.find_utf16_spans("fpga-top.v", false), vec![(0, 4)]);

        let m_full = HighlightMatcher::from_query(
            "Program Files",
            false,
            WholeMatchMode::FullName,
            false,
            false,
            false,
            true,
        );
        assert_eq!(m_full.find_utf16_spans("Program Files", false), vec![(0, 13)]);
        assert!(m_full.find_utf16_spans("Program Files (x86)", false).is_empty());

        let m_py = HighlightMatcher::from_query("fpga wd", false, WholeMatchMode::Off, false, false, true, true);
        assert_eq!(
            m_py.find_utf16_spans("FPGA设计文档.pdf", false),
            vec![(0, 4), (6, 8)]
        );
        let m_py_full = HighlightMatcher::from_query("wendang", false, WholeMatchMode::Off, false, false, true, true);
        assert_eq!(
            m_py_full.find_utf16_spans("FPGA设计文档.pdf", false),
            vec![(6, 8)]
        );

        let m_wc = HighlightMatcher::from_query("*.docx", false, WholeMatchMode::Off, false, false, false, true);
        assert_eq!(m_wc.find_utf16_spans("report.docx", false), vec![(6, 11)]);

        // Date/time keywords & calendar tokens must NOT highlight filenames/paths,
        // while remaining search terms and quoted literals still highlight normally.
        let m_dt1 = HighlightMatcher::from_query(
            "yesterday *.MP4",
            false,
            WholeMatchMode::Off,
            false,
            false,
            false,
            true,
        );
        assert!(m_dt1.find_utf16_spans("yesterday_clip.mkv", false).is_empty());
        assert_eq!(m_dt1.find_utf16_spans("clip.MP4", false), vec![(4, 8)]);

        let m_dt2 = HighlightMatcher::from_query(
            "10/25 10月25 *.c",
            false,
            WholeMatchMode::Off,
            true,
            false,
            false,
            true,
        );
        assert!(m_dt2.find_utf16_spans(r"D:\10\25\notes.txt", true).is_empty());
        assert!(m_dt2.find_utf16_spans("10月25.txt", false).is_empty());
        assert_eq!(m_dt2.find_utf16_spans("main.c", false), vec![(4, 6)]);

        let m_dt3 = HighlightMatcher::from_query(
            "last week *.rs",
            false,
            WholeMatchMode::Off,
            false,
            false,
            false,
            true,
        );
        assert!(m_dt3.find_utf16_spans("last_week_plan.txt", false).is_empty());
        assert_eq!(m_dt3.find_utf16_spans("lib.rs", false), vec![(3, 6)]);

        let m_quoted = HighlightMatcher::from_query(
            "\"today\" *.log",
            false,
            WholeMatchMode::Off,
            false,
            false,
            false,
            true,
        );
        assert_eq!(m_quoted.find_utf16_spans("today_app.log", false), vec![(0, 5), (9, 13)]);

        // When natural_date_keywords is false, bare date words highlight normally while dm: stays skipped
        let m_dt_off = HighlightMatcher::from_query(
            "dm:yesterday yesterday *.MP4",
            false,
            WholeMatchMode::Off,
            false,
            false,
            false,
            false,
        );
        assert_eq!(
            m_dt_off.find_utf16_spans("yesterday_clip.MP4", false),
            vec![(0, 9), (14, 18)]
        );

        let m_parent = HighlightMatcher::from_query(
            r#"parent:"D:\My Videos" cats"#,
            false,
            WholeMatchMode::Off,
            true,
            false,
            false,
            true,
        );
        assert_eq!(
            m_parent.find_utf16_spans("x12_cats_195042.mp4", false),
            vec![(4, 8)]
        );
        assert!(m_parent.find_utf16_spans(r"D:\My Videos", true).is_empty());
    }
}
