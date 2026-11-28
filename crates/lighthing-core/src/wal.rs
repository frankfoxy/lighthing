use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::engine::HybridEngine;
use crate::filter::CompiledExclude;
use crate::format::crc32c;
use crate::overlay::{split_parent_and_name, DeltaOverlay};

const WAL_MAGIC: [u8; 4] = *b"LWAL";
const WAL_VERSION: u32 = 1;
const WAL_HEADER_LEN: usize = 16;

const FRAME_MAGIC: [u8; 4] = *b"LFRM";
const OP_UPSERT: u8 = 1;
const OP_DELETE: u8 = 2;

#[derive(Clone, Copy, Debug, Default)]
pub struct WalStats {
    pub frames_replayed: u64,
    pub truncated_tail_bytes: u64,
    pub file_bytes: u64,
}

pub struct IndexWal {
    path: PathBuf,
    file: File,
    base_signature: u64,
    frames_written: u64,
    file_bytes: u64,
}

impl IndexWal {
    pub fn default_wal_path_for(index_path: &Path) -> PathBuf {
        let mut s = index_path.as_os_str().to_os_string();
        s.push(".wal");
        PathBuf::from(s)
    }

    pub fn open_and_replay(
        wal_path: &Path,
        engine: &HybridEngine,
        overlay: &mut DeltaOverlay,
        filter: &CompiledExclude,
    ) -> io::Result<(Self, WalStats)> {
        if let Some(parent) = wal_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let sig = engine.snapshot_signature();
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(wal_path)?;

        let len = file.metadata()?.len();
        let mut stats = WalStats::default();
        let mut valid_frames = 0u64;

        if len < WAL_HEADER_LEN as u64 {
            write_fresh_header(&mut file, sig)?;
            stats.file_bytes = WAL_HEADER_LEN as u64;
            return Ok((
                Self {
                    path: wal_path.to_path_buf(),
                    file,
                    base_signature: sig,
                    frames_written: 0,
                    file_bytes: WAL_HEADER_LEN as u64,
                },
                stats,
            ));
        }

        let mut hdr = [0u8; WAL_HEADER_LEN];
        file.seek(SeekFrom::Start(0))?;
        file.read_exact(&mut hdr)?;
        let ver = u32::from_le_bytes(hdr[4..8].try_into().unwrap());
        let file_sig = u64::from_le_bytes(hdr[8..16].try_into().unwrap());
        if hdr[0..4] != WAL_MAGIC || ver != WAL_VERSION || file_sig != sig {
            write_fresh_header(&mut file, sig)?;
            stats.file_bytes = WAL_HEADER_LEN as u64;
            return Ok((
                Self {
                    path: wal_path.to_path_buf(),
                    file,
                    base_signature: sig,
                    frames_written: 0,
                    file_bytes: WAL_HEADER_LEN as u64,
                },
                stats,
            ));
        }

        let mut body = Vec::with_capacity((len as usize).saturating_sub(WAL_HEADER_LEN));
        file.read_to_end(&mut body)?;

        let mut pos = 0usize;
        while pos + 22 <= body.len() {
            if body[pos..pos + 4] != FRAME_MAGIC {
                break;
            }
            let op = body[pos + 4];
            let flags = body[pos + 5];
            let size = u64::from_le_bytes(body[pos + 6..pos + 14].try_into().unwrap());
            let mtime_sec = u32::from_le_bytes(body[pos + 14..pos + 18].try_into().unwrap());
            let path_len = u32::from_le_bytes(body[pos + 18..pos + 22].try_into().unwrap()) as usize;
            let frame_len = 22usize.saturating_add(path_len).saturating_add(4);
            if path_len == 0 || path_len > 32_768 || pos + frame_len > body.len() {
                break;
            }
            let expected_crc = u32::from_le_bytes(
                body[pos + 22 + path_len..pos + frame_len].try_into().unwrap(),
            );
            let actual_crc = crc32c(&body[pos..pos + 22 + path_len]);
            if expected_crc != actual_crc {
                break;
            }
            let Ok(path_str) = std::str::from_utf8(&body[pos + 22..pos + 22 + path_len]) else {
                break;
            };
            match op {
                OP_UPSERT => {
                    let is_dir = (flags & 1) != 0;
                    let size_opt = if !is_dir && (flags & 2) != 0 {
                        Some(size)
                    } else {
                        None
                    };
                    let (_, name) = split_parent_and_name(path_str);
                    if filter.allows_entry(path_str, &name, is_dir, false) {
                        overlay.apply_upsert(engine, path_str, is_dir, size_opt, mtime_sec);
                    }
                    valid_frames += 1;
                }
                OP_DELETE => {
                    overlay.apply_remove(engine, path_str);
                    valid_frames += 1;
                }
                _ => break,
            }
            pos += frame_len;
        }

        let valid_end = (WAL_HEADER_LEN + pos) as u64;
        if valid_end < len {
            file.set_len(valid_end)?;
            file.sync_data()?;
            stats.truncated_tail_bytes = len - valid_end;
        }
        file.seek(SeekFrom::Start(valid_end))?;

        stats.frames_replayed = valid_frames;
        stats.file_bytes = valid_end;

        Ok((
            Self {
                path: wal_path.to_path_buf(),
                file,
                base_signature: sig,
                frames_written: valid_frames,
                file_bytes: valid_end,
            },
            stats,
        ))
    }

    pub fn append_upsert(
        &mut self,
        full_path: &str,
        is_dir: bool,
        size: Option<u64>,
        mtime_sec: u32,
    ) -> io::Result<()> {
        let mut flags = 0u8;
        if is_dir {
            flags |= 1;
        }
        let sz = if !is_dir {
            if let Some(s) = size {
                flags |= 2;
                s
            } else {
                0
            }
        } else {
            0
        };
        self.write_frame(OP_UPSERT, flags, sz, mtime_sec, full_path)
    }

    pub fn append_delete(&mut self, full_path: &str) -> io::Result<()> {
        self.write_frame(OP_DELETE, 0, 0, 0, full_path)
    }

    fn write_frame(
        &mut self,
        op: u8,
        flags: u8,
        size: u64,
        mtime_sec: u32,
        full_path: &str,
    ) -> io::Result<()> {
        let pb = full_path.as_bytes();
        if pb.is_empty() || pb.len() > 32_768 {
            return Ok(());
        }
        let mut buf = Vec::with_capacity(26 + pb.len());
        buf.extend_from_slice(&FRAME_MAGIC);
        buf.push(op);
        buf.push(flags);
        buf.extend_from_slice(&size.to_le_bytes());
        buf.extend_from_slice(&mtime_sec.to_le_bytes());
        buf.extend_from_slice(&(pb.len() as u32).to_le_bytes());
        buf.extend_from_slice(pb);
        let crc = crc32c(&buf);
        buf.extend_from_slice(&crc.to_le_bytes());

        self.file.seek(SeekFrom::End(0))?;
        self.file.write_all(&buf)?;
        self.frames_written += 1;
        self.file_bytes += buf.len() as u64;
        Ok(())
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }

    pub fn reset_for_base(&mut self, base_signature: u64) -> io::Result<()> {
        self.base_signature = base_signature;
        write_fresh_header(&mut self.file, base_signature)?;
        self.frames_written = 0;
        self.file_bytes = WAL_HEADER_LEN as u64;
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn frames_written(&self) -> u64 {
        self.frames_written
    }

    pub fn file_bytes(&self) -> u64 {
        self.file_bytes
    }

    pub fn base_signature(&self) -> u64 {
        self.base_signature
    }
}

fn write_fresh_header(file: &mut File, base_signature: u64) -> io::Result<()> {
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    let mut hdr = [0u8; WAL_HEADER_LEN];
    hdr[0..4].copy_from_slice(&WAL_MAGIC);
    hdr[4..8].copy_from_slice(&WAL_VERSION.to_le_bytes());
    hdr[8..16].copy_from_slice(&base_signature.to_le_bytes());
    file.write_all(&hdr)?;
    file.flush()?;
    file.sync_data()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IndexBuilder, RawInputEntry, StorageMode};

    #[test]
    fn wal_replay_and_torn_tail_truncation() {
        let dir = std::env::temp_dir().join("lighthing_wal_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let idx_path = dir.join("index.lthg");
        IndexBuilder::build(
            vec![
                RawInputEntry {
                    full_path: r"D:\work".into(),
                    is_dir: true,
                    size: None,
                    mtime_sec: 100,
                },
                RawInputEntry {
                    full_path: r"D:\work\old.txt".into(),
                    is_dir: false,
                    size: Some(123),
                    mtime_sec: 100,
                },
            ],
            &idx_path,
        )
        .unwrap();

        let eng = HybridEngine::open(&idx_path, StorageMode::SsdMmap).unwrap();
        let wal_path = IndexWal::default_wal_path_for(&idx_path);
        let filter = CompiledExclude::default();

        {
            let mut ov = DeltaOverlay::new(eng.total_entries());
            let (mut wal, st) = IndexWal::open_and_replay(&wal_path, &eng, &mut ov, &filter).unwrap();
            assert_eq!(st.frames_replayed, 0);
            wal.append_upsert(r"D:\work\小县城223", true, None, 200).unwrap();
            wal.append_upsert(r"D:\work\小县城223\note.md", false, Some(42), 201).unwrap();
            wal.append_delete(r"D:\work\old.txt").unwrap();
            wal.flush().unwrap();
        }

        // Simulate crash leaving partial garbage bytes at WAL tail
        {
            let mut f = OpenOptions::new().append(true).open(&wal_path).unwrap();
            f.write_all(b"LFRM_CORRUPT_TAIL").unwrap();
        }

        let mut ov2 = DeltaOverlay::new(eng.total_entries());
        let (_wal2, st2) = IndexWal::open_and_replay(&wal_path, &eng, &mut ov2, &filter).unwrap();
        assert_eq!(st2.frames_replayed, 3);
        assert_eq!(st2.truncated_tail_bytes, 17);
        assert_eq!(ov2.live_added_count(), 2);
        assert_eq!(ov2.deleted_count(), 1);
        assert!(ov2.contains_live_path(&eng, Path::new(r"D:\work\小县城223\note.md")));
        assert!(!ov2.contains_live_path(&eng, Path::new(r"D:\work\old.txt")));

        drop(eng);
        let _ = fs::remove_dir_all(&dir);
    }
}
