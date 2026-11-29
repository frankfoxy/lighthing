use std::fs;
use std::io;
use std::path::Path;

use crate::builder::RawInputEntry;

fn split_csv_line(line: &str) -> Vec<String> {
    let mut cols = Vec::with_capacity(6);
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' && cur.is_empty() {
            in_quotes = true;
        } else if c == ',' {
            cols.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    cols.push(cur);
    cols
}

fn parse_efu_filetime(s: &str) -> u32 {
    let Ok(val) = s.trim().parse::<u64>() else {
        return 0;
    };
    const FILETIME_EPOCH_DIFF_SECS: u64 = 11_644_473_600;
    const FILETIME_UNIX_ZERO: u64 = FILETIME_EPOCH_DIFF_SECS * 10_000_000;
    if val >= FILETIME_UNIX_ZERO {
        let secs = (val / 10_000_000).saturating_sub(FILETIME_EPOCH_DIFF_SECS);
        secs.min(u32::MAX as u64) as u32
    } else if val > 0 && val < 10_000_000_000 {
        val.min(u32::MAX as u64) as u32
    } else {
        0
    }
}

fn parse_efu_attrs(s: &str) -> u32 {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).unwrap_or(0)
    } else {
        t.parse::<u32>().unwrap_or(0)
    }
}

fn normalize_efu_path(raw: &str) -> String {
    let mut s = raw.trim().replace('/', "\\");
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s
}

/// Parses an Everything File List (`.efu`) CSV payload into `RawInputEntry` items.
pub fn parse_efu_csv(csv_text: &str) -> Vec<RawInputEntry> {
    let stripped = csv_text.strip_prefix('\u{FEFF}').unwrap_or(csv_text);
    let mut out = Vec::new();
    for raw_line in stripped.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let cols = split_csv_line(line);
        if cols.is_empty() {
            continue;
        }
        let col0 = cols[0].trim();
        if out.is_empty() && col0.eq_ignore_ascii_case("Filename") {
            continue;
        }
        let full_path = normalize_efu_path(col0);
        if full_path.is_empty() {
            continue;
        }
        let attr = cols.get(4).map_or(0, |s| parse_efu_attrs(s));
        let is_dir = (attr & 0x10) != 0;
        let size = if is_dir {
            None
        } else {
            cols.get(1).and_then(|s| s.trim().parse::<u64>().ok())
        };
        let mtime_sec = cols.get(2).map_or(0, |s| parse_efu_filetime(s));
        out.push(RawInputEntry {
            full_path,
            is_dir,
            size,
            mtime_sec,
        });
    }
    out
}

/// Reads an `.efu` file from disk (UTF-8, with or without BOM, or UTF-16LE with BOM) and parses it.
pub fn parse_efu_file(path: &Path) -> io::Result<Vec<RawInputEntry>> {
    let bytes = fs::read(path)?;
    let text = if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    Ok(parse_efu_csv(&text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn efu_csv_parsing_quotes_filetime_and_dirs() {
        let sample = "\u{FEFF}Filename,Size,Date Modified,Date Created,Attributes\r\n\
            \"D:\\Archive\\Folder, 1\\\",,,133500000000000000,16\r\n\
            \"D:\\Archive\\Folder, 1\\hello \"\"world\"\".txt\",4096,133500000000000000,,32\r\n\
            E:/Unix/Slash/doc.pdf,,1700000000,,0x20\r\n\
            ,123,,,0\r\n\
            D:\\EmptyDir,,,,16\r\n";

        let entries = parse_efu_csv(sample);
        assert_eq!(entries.len(), 4);

        assert_eq!(entries[0].full_path, "D:\\Archive\\Folder, 1");
        assert!(entries[0].is_dir);
        assert_eq!(entries[0].size, None);
        assert_eq!(entries[0].mtime_sec, 0);

        assert_eq!(
            entries[1].full_path,
            "D:\\Archive\\Folder, 1\\hello \"world\".txt"
        );
        assert!(!entries[1].is_dir);
        assert_eq!(entries[1].size, Some(4096));
        // 133500000000000000 / 10_000_000 - 11_644_473_600 = 1705526400
        assert_eq!(entries[1].mtime_sec, 1_705_526_400);

        assert_eq!(entries[2].full_path, "E:\\Unix\\Slash\\doc.pdf");
        assert!(!entries[2].is_dir);
        assert_eq!(entries[2].size, None);
        assert_eq!(entries[2].mtime_sec, 1_700_000_000);

        assert_eq!(entries[3].full_path, "D:\\EmptyDir");
        assert!(entries[3].is_dir);
        assert_eq!(entries[3].size, None);
    }
}
