use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use hashbrown::HashMap;
use lighthing_core::{matches_path_query, SearchOptions};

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

    #[cfg(test)]
    pub fn count_of(&self, full_path: &str) -> u32 {
        self.entries
            .get(&norm_key(full_path))
            .map_or(0, |r| r.run_count)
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

    pub fn best_match_for_query(&self, opts: &SearchOptions) -> Option<RunRecord> {
        if self.entries.is_empty() {
            return None;
        }
        let candidates = self.sorted_entries("");
        for rec in candidates {
            let Ok(meta) = fs::metadata(&rec.full_path) else {
                continue;
            };
            let is_dir = meta.is_dir();
            let size = if is_dir { None } else { Some(meta.len()) };
            let mtime_sec = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs().min(u32::MAX as u64) as u32);
            if matches_path_query(opts, &rec.full_path, is_dir, size, mtime_sec) {
                return Some(rec);
            }
        }
        None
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
        loaded.clear();
        assert!(loaded.sorted_entries("").is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
