use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use hashbrown::HashMap;
use lighthing_core::{matches_path_query_lazy, SearchOptions};

use crate::config::AppConfig;

pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRecord {
    pub full_path: String,
    pub run_count: u32,
    pub last_run_unix: u64,
}

pub struct RunHistory {
    path: PathBuf,
    entries: HashMap<String, RunRecord>,
    dirty_ops: usize,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn parse_csv_row_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::with_capacity(4);
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    let mut in_quotes = false;
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(ch);
            }
        } else if ch == '"' && cur.is_empty() {
            in_quotes = true;
        } else if ch == ',' {
            fields.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    fields.push(cur);
    fields
}

#[inline]
fn filetime_or_unix_to_unix(raw_ts: u64) -> u64 {
    // Windows FILETIME: 100-ns intervals since 1601-01-01; Unix epoch delta = 11_644_473_600 s.
    const FILETIME_UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
    if raw_ts >= FILETIME_UNIX_EPOCH_TICKS {
        (raw_ts - FILETIME_UNIX_EPOCH_TICKS) / 10_000_000
    } else {
        raw_ts
    }
}

pub fn parse_everything_csv_line(line: &str) -> Option<RunRecord> {
    let trimmed = line.trim_start_matches('\u{feff}').trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return None;
    }
    let fields = parse_csv_row_fields(trimmed);
    if fields.len() < 2 {
        return None;
    }
    let path = fields[0].trim();
    if path.is_empty() || path.eq_ignore_ascii_case("Filename") {
        return None;
    }
    let run_count: u32 = fields[1].trim().parse().ok()?;
    if run_count == 0 {
        return None;
    }
    let raw_date: u64 = fields
        .get(2)
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    Some(RunRecord {
        full_path: path.to_string(),
        run_count,
        last_run_unix: filetime_or_unix_to_unix(raw_date),
    })
}

fn norm_key(path: &str) -> String {
    path.to_ascii_lowercase()
}

impl RunHistory {
    pub fn default_wal_path() -> PathBuf {
        AppConfig::config_dir().join("run_history.wal")
    }

    pub fn load_default() -> Self {
        Self::load_from(Self::default_wal_path())
    }

    pub fn load_from(path: PathBuf) -> Self {
        let mut entries: HashMap<String, RunRecord> = HashMap::new();
        let mut total_lines = 0usize;
        if let Ok(file) = fs::File::open(&path) {
            let reader = BufReader::new(file);
            for line_res in reader.lines() {
                let Ok(line) = line_res else { break };
                total_lines += 1;
                if let Some(rest) = line.strip_prefix("R\t") {
                    let parts: Vec<&str> = rest.splitn(4, '\t').collect();
                    if parts.len() == 4 {
                        if let (Ok(expected_crc), Ok(count), Ok(ts)) = (
                            u32::from_str_radix(parts[0], 16),
                            parts[1].parse::<u32>(),
                            parts[2].parse::<u64>(),
                        ) {
                            let payload = format!("{}\t{}\t{}", parts[1], parts[2], parts[3]);
                            if crc32(payload.as_bytes()) == expected_crc && !parts[3].is_empty() {
                                let k = norm_key(parts[3]);
                                entries.insert(
                                    k,
                                    RunRecord {
                                        full_path: parts[3].to_string(),
                                        run_count: count,
                                        last_run_unix: ts,
                                    },
                                );
                            }
                        }
                    }
                } else if let Some(rest) = line.strip_prefix("D\t") {
                    if let Some((hex, fp)) = rest.split_once('\t') {
                        if let Ok(expected_crc) = u32::from_str_radix(hex, 16) {
                            if crc32(fp.as_bytes()) == expected_crc {
                                entries.remove(&norm_key(fp));
                            }
                        }
                    }
                } else if let Some(hex) = line.strip_prefix("C\t") {
                    if let Ok(expected_crc) = u32::from_str_radix(hex.trim(), 16) {
                        if crc32(b"CLEAR") == expected_crc {
                            entries.clear();
                        }
                    }
                }
            }
        }
        Self {
            path,
            entries,
            dirty_ops: total_lines,
        }
    }

    pub fn record_run(&mut self, full_path: &str) -> u32 {
        let key = norm_key(full_path);
        let ts = now_unix();
        let next = match self.entries.get_mut(&key) {
            Some(rec) => {
                rec.run_count = rec.run_count.saturating_add(1);
                rec.last_run_unix = ts;
                rec.full_path = full_path.to_string();
                rec.run_count
            }
            None => {
                self.entries.insert(
                    key,
                    RunRecord {
                        full_path: full_path.to_string(),
                        run_count: 1,
                        last_run_unix: ts,
                    },
                );
                1
            }
        };
        let payload = format!("{next}\t{ts}\t{full_path}");
        let line = format!("R\t{:08x}\t{payload}\n", crc32(payload.as_bytes()));
        self.append_line(&line);
        self.dirty_ops += 1;
        if self.dirty_ops > (self.entries.len() * 4).max(1024) {
            self.compact();
            self.dirty_ops = 0;
        }
        next
    }

    pub fn set_count(&mut self, full_path: &str, count: u32) {
        if count == 0 {
            self.remove(full_path);
            return;
        }
        let key = norm_key(full_path);
        let ts = now_unix();
        self.entries.insert(
            key,
            RunRecord {
                full_path: full_path.to_string(),
                run_count: count,
                last_run_unix: ts,
            },
        );
        let payload = format!("{count}\t{ts}\t{full_path}");
        let line = format!("R\t{:08x}\t{payload}\n", crc32(payload.as_bytes()));
        self.append_line(&line);
        self.dirty_ops += 1;
        if self.dirty_ops > (self.entries.len() * 4).max(1024) {
            self.compact();
            self.dirty_ops = 0;
        }
    }

    pub fn remove(&mut self, full_path: &str) {
        if self.entries.remove(&norm_key(full_path)).is_some() {
            let line = format!("D\t{:08x}\t{full_path}\n", crc32(full_path.as_bytes()));
            self.append_line(&line);
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.dirty_ops = 0;
        self.compact();
    }

    pub fn count_of(&self, full_path: &str) -> u32 {
        self.entries
            .get(&norm_key(full_path))
            .map_or(0, |r| r.run_count)
    }

    pub fn stats_of(&self, full_path: &str) -> (u32, u64) {
        self.entries
            .get(&norm_key(full_path))
            .map_or((0, 0), |r| (r.run_count, r.last_run_unix))
    }

    pub fn sorted_entries(&self, filter: &str) -> Vec<RunRecord> {
        let fl = filter.trim().to_ascii_lowercase();
        let mut out: Vec<RunRecord> = self
            .entries
            .values()
            .filter(|r| fl.is_empty() || r.full_path.to_ascii_lowercase().contains(&fl))
            .cloned()
            .collect();
        out.sort_by(|a, b| {
            b.run_count
                .cmp(&a.run_count)
                .then_with(|| b.last_run_unix.cmp(&a.last_run_unix))
                .then_with(|| a.full_path.cmp(&b.full_path))
        });
        out
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn best_match_for_query(&self, opts: &SearchOptions) -> Option<RunRecord> {
        self.matching_records_for_query(opts, 1).into_iter().next()
    }

    pub fn matching_records_for_query(&self, opts: &SearchOptions, max_n: usize) -> Vec<RunRecord> {
        if self.entries.is_empty() || max_n == 0 {
            return Vec::new();
        }
        let candidates = self.sorted_entries("");
        let mut out = Vec::new();
        for rec in candidates {
            let mut meta_checked = false;
            let mut path_exists = false;
            let matched = matches_path_query_lazy(opts, &rec.full_path, || {
                meta_checked = true;
                let Ok(meta) = fs::metadata(&rec.full_path) else {
                    path_exists = false;
                    return None;
                };
                path_exists = true;
                let is_dir = meta.is_dir();
                let size = if is_dir { None } else { Some(meta.len()) };
                let mtime_sec = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs().min(u32::MAX as u64) as u32);
                Some((is_dir, size, mtime_sec))
            });
            if matched {
                if !meta_checked {
                    path_exists = fs::metadata(&rec.full_path).is_ok();
                }
                if path_exists {
                    out.push(rec);
                    if out.len() >= max_n {
                        break;
                    }
                }
            }
        }
        out
    }

    pub fn import_everything_csv(&mut self, csv_path: &Path) -> io::Result<usize> {
        let content = fs::read_to_string(csv_path)?;
        let mut imported = 0usize;
        for line in content.lines() {
            let Some(rec) = parse_everything_csv_line(line) else {
                continue;
            };
            let k = norm_key(&rec.full_path);
            match self.entries.get_mut(&k) {
                Some(existing) => {
                    if rec.run_count > existing.run_count {
                        existing.run_count = rec.run_count;
                    }
                    if rec.last_run_unix > existing.last_run_unix {
                        existing.last_run_unix = rec.last_run_unix;
                    }
                    existing.full_path = rec.full_path;
                }
                None => {
                    self.entries.insert(k, rec);
                }
            }
            imported += 1;
        }
        if imported > 0 {
            self.dirty_ops = 0;
            self.compact();
        }
        Ok(imported)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn discover_everything_run_history() -> Option<PathBuf> {
        let mut candidates = Vec::new();
        if let Ok(appdata) = std::env::var("APPDATA") {
            let dir = PathBuf::from(appdata).join("Everything");
            candidates.push(dir.join("Run History-1.5a.csv"));
            candidates.push(dir.join("Run History.csv"));
        }
        candidates.push(PathBuf::from(r"E:\Program Files\Everything\Run History.csv"));
        candidates.push(PathBuf::from(r"C:\Program Files\Everything\Run History.csv"));
        candidates.into_iter().find(|p| p.is_file())
    }

    pub fn compact(&self) {
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let tmp = self.path.with_extension("wal.tmp");
        let Ok(mut f) = fs::File::create(&tmp) else {
            return;
        };
        let mut all = self.sorted_entries("");
        all.reverse();
        for rec in all {
            let payload = format!("{}\t{}\t{}", rec.run_count, rec.last_run_unix, rec.full_path);
            let _ = writeln!(f, "R\t{:08x}\t{payload}", crc32(payload.as_bytes()));
        }
        let _ = f.sync_all();
        drop(f);
        if self.path.exists() {
            let _ = fs::remove_file(&self.path);
        }
        let _ = fs::rename(&tmp, &self.path);
    }

    fn append_line(&self, line: &str) {
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wal_corruption_tolerance_and_best_match() {
        let dir = std::env::temp_dir().join("lighthing_hist_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let f1 = dir.join("fpga_alpha.v");
        let f2 = dir.join("fpga_beta.v");
        fs::write(&f1, b"a").unwrap();
        fs::write(&f2, b"ab").unwrap();

        let wal = dir.join("run_history.wal");
        {
            let mut hist = RunHistory::load_from(wal.clone());
            hist.record_run(&f1.to_string_lossy());
            hist.record_run(&f2.to_string_lossy());
            hist.record_run(&f2.to_string_lossy());
        }

        // Simulate crash mid-frame + corrupted CRC line at WAL tail
        {
            let mut f = OpenOptions::new().append(true).open(&wal).unwrap();
            writeln!(f, "R\tDEADBEEF\t99\t12345\tC:\\fake\\tampered.exe").unwrap();
            write!(f, "R\t00000000\t1\t").unwrap();
        }

        let mut loaded = RunHistory::load_from(wal.clone());
        assert_eq!(loaded.count_of(&f1.to_string_lossy()), 1);
        assert_eq!(loaded.count_of(&f2.to_string_lossy()), 2);
        assert_eq!(loaded.count_of("C:\\fake\\tampered.exe"), 0);

        let best = loaded
            .best_match_for_query(&SearchOptions {
                query: "fpga".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(best.full_path, f2.to_string_lossy());
        assert_eq!(best.run_count, 2);

        loaded.remove(&f2.to_string_lossy());
        assert_eq!(loaded.count_of(&f2.to_string_lossy()), 0);

        loaded.set_count(&f2.to_string_lossy(), 42);
        assert_eq!(loaded.count_of(&f2.to_string_lossy()), 42);
        let reloaded = RunHistory::load_from(wal.clone());
        assert_eq!(reloaded.count_of(&f2.to_string_lossy()), 42);
        loaded.set_count(&f2.to_string_lossy(), 0);
        assert_eq!(loaded.count_of(&f2.to_string_lossy()), 0);

        // Test Everything Run History CSV import (BOM, quoted comma, FILETIME, idempotent merge, Pinyin match)
        let f_cn = dir.join("中文设计文档,v2.pdf");
        fs::write(&f_cn, b"cn").unwrap();
        let csv_path = dir.join("Run History.csv");
        let csv_body = format!(
            "\u{feff}Filename,Run Count,Last Run Date\n\"{}\",7,134403453569552912\n{},3,134403295879553371\n",
            f_cn.to_string_lossy(),
            f1.to_string_lossy()
        );
        fs::write(&csv_path, csv_body).unwrap();
        let n_imp = loaded.import_everything_csv(&csv_path).unwrap();
        assert_eq!(n_imp, 2);
        assert_eq!(loaded.count_of(&f_cn.to_string_lossy()), 7);
        assert_eq!(loaded.count_of(&f1.to_string_lossy()), 3);

        // Idempotent second import retains max count
        loaded.record_run(&f_cn.to_string_lossy());
        assert_eq!(loaded.count_of(&f_cn.to_string_lossy()), 8);
        assert_eq!(loaded.import_everything_csv(&csv_path).unwrap(), 2);
        assert_eq!(loaded.count_of(&f_cn.to_string_lossy()), 8);

        let py_best = loaded
            .best_match_for_query(&SearchOptions {
                query: "sjwd".into(),
                pinyin: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(py_best.full_path, f_cn.to_string_lossy());

        loaded.clear();
        assert!(loaded.sorted_entries("").is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
