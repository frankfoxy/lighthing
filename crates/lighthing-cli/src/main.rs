use std::path::PathBuf;
use std::process;
use std::time::Instant;

use lighthing_core::{HybridEngine, IndexBuilder, ProcessMem, SearchOptions, SortKey, StorageMode};
use lighthing_ntfs::{NtfsVolumeEnumerator, VolumeSource, WalkdirSource};

fn usage() {
    eprintln!(
        "lighthing-cli — hybrid Zstd + Trigram file search CLI

Usage:
  lighthing-cli index --dir <path> --out <file.lthg>
  lighthing-cli index-ntfs --drives <C,D,...> --out <file.lthg>
  lighthing-cli info --index <file.lthg>
  lighthing-cli search --index <file.lthg> [--mode mmap|memory|cold] [--sort name|path|size|modified] [--desc] [--folders-first] [--limit 50] <query>"
    );
}

fn parse_mode(s: &str) -> StorageMode {
    match s {
        "memory" | "mem" | "in-memory" => StorageMode::InMemory,
        "cold" | "direct" => StorageMode::SsdDirectCold,
        _ => StorageMode::SsdMmap,
    }
}

fn parse_sort(s: &str) -> SortKey {
    match s {
        "path" => SortKey::Path,
        "size" => SortKey::Size,
        "modified" | "dm" => SortKey::Modified,
        _ => SortKey::Name,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        usage();
        process::exit(1);
    }

    let cmd = args[1].as_str();
    let mut dir = PathBuf::from(".");
    let mut drives = String::from("C");
    let mut index_path = PathBuf::from("index.lthg");
    let mut out_path = PathBuf::from("index.lthg");
    let mut mode = StorageMode::SsdMmap;
    let mut sort = SortKey::Name;
    let mut ascending = true;
    let mut folders_first = false;
    let mut limit = 50usize;
    let mut query_parts = Vec::new();

    let mut i = 2usize;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" => {
                i += 1;
                if i < args.len() {
                    dir = PathBuf::from(&args[i]);
                }
            }
            "--drives" => {
                i += 1;
                if i < args.len() {
                    drives = args[i].clone();
                }
            }
            "--index" => {
                i += 1;
                if i < args.len() {
                    index_path = PathBuf::from(&args[i]);
                }
            }
            "--out" => {
                i += 1;
                if i < args.len() {
                    out_path = PathBuf::from(&args[i]);
                }
            }
            "--mode" => {
                i += 1;
                if i < args.len() {
                    mode = parse_mode(&args[i]);
                }
            }
            "--sort" => {
                i += 1;
                if i < args.len() {
                    sort = parse_sort(&args[i]);
                }
            }
            "--desc" => ascending = false,
            "--folders-first" => folders_first = true,
            "--limit" => {
                i += 1;
                if i < args.len() {
                    limit = args[i].parse().unwrap_or(50);
                }
            }
            other => query_parts.push(other.to_string()),
        }
        i += 1;
    }

    match cmd {
        "index" => {
            let t0 = Instant::now();
            let src = WalkdirSource::new(&dir);
            let entries = src.enumerate().unwrap_or_else(|e| {
                eprintln!("Enumeration error: {e}");
                process::exit(1);
            });
            let summary = IndexBuilder::build(entries, &out_path).unwrap_or_else(|e| {
                eprintln!("Build error: {e}");
                process::exit(1);
            });
            println!(
                "Built {} in {:.2}s: {} entries ({} dirs, {} files), {} exts, {} trigrams, raw={:.2} MiB -> zstd={:.2} MiB, file={:.2} MiB",
                out_path.display(),
                t0.elapsed().as_secs_f64(),
                summary.total_entries,
                summary.num_dirs,
                summary.num_files,
                summary.num_exts,
                summary.num_trigrams,
                summary.raw_names_bytes as f64 / 1048576.0,
                summary.zstd_names_bytes as f64 / 1048576.0,
                summary.file_size_bytes as f64 / 1048576.0,
            );
        }
        "index-ntfs" => {
            let t0 = Instant::now();
            let mut all_entries = Vec::new();
            for part in drives.split(',') {
                let Some(ch) = part.trim().chars().next() else { continue };
                let enumerator = NtfsVolumeEnumerator::new(ch);
                match enumerator.enumerate() {
                    Ok(mut v) => {
                        println!("Enumerated {} entries from {}:", v.len(), enumerator.drive());
                        all_entries.append(&mut v);
                    }
                    Err(e) => {
                        eprintln!("Failed to enumerate {}: ({e}). Try running as Administrator.", enumerator.drive());
                        process::exit(1);
                    }
                }
            }
            let summary = IndexBuilder::build(all_entries, &out_path).unwrap_or_else(|e| {
                eprintln!("Build error: {e}");
                process::exit(1);
            });
            println!(
                "Built {} in {:.2}s: {} entries, file={:.2} MiB",
                out_path.display(),
                t0.elapsed().as_secs_f64(),
                summary.total_entries,
                summary.file_size_bytes as f64 / 1048576.0,
            );
        }
        "info" => {
            let eng = HybridEngine::open(&index_path, StorageMode::SsdMmap).unwrap_or_else(|e| {
                eprintln!("Open error: {e}");
                process::exit(1);
            });
            let h = eng.header();
            let mem = ProcessMem::current();
            println!(
                "File: {} ({:.2} MiB)\nVersion: {}\nEntries: {} (dirs: {}, blocks: {}, exts: {}, trigrams: {})\nNames: raw={:.2} MiB -> zstd={:.2} MiB\nPostings: trigram={:.2} MiB, ext={:.2} MiB\nSsdMmap heap estimate: {:.2} MiB (process private={:.2} MiB)",
                index_path.display(),
                eng.file_len() as f64 / 1048576.0,
                h.version(),
                h.num_entries(),
                h.num_dirs(),
                h.num_blocks(),
                h.num_exts(),
                h.num_trigrams(),
                h.raw_names_bytes() as f64 / 1048576.0,
                h.names_blob_len() as f64 / 1048576.0,
                h.trigram_postings_len() as f64 / 1048576.0,
                h.ext_post_blob_len() as f64 / 1048576.0,
                eng.private_heap_estimate_bytes() as f64 / 1048576.0,
                mem.private_mib(),
            );
        }
        "search" => {
            let eng = HybridEngine::open(&index_path, mode).unwrap_or_else(|e| {
                eprintln!("Open error: {e}");
                process::exit(1);
            });
            let q = query_parts.join(" ");
            let st = eng.search(
                &SearchOptions {
                    query: q,
                    limit,
                    sort,
                    ascending,
                    folders_first,
                },
                None,
            );
            let mem = ProcessMem::current();
            println!(
                "mode={} hits={} showing={} time={:.2}ms blocks={}/{} ssd_read={:.2}MiB priv_ram={:.2}MiB",
                eng.mode().label(),
                st.total_hits,
                st.hits.len(),
                st.elapsed_ms,
                st.blocks_scanned,
                st.blocks_total,
                st.ssd_bytes_read as f64 / 1048576.0,
                mem.private_mib()
            );
            for h in st.hits {
                let sz = h.size.map_or(String::from("-"), |v| v.to_string());
                println!("{} | {}\\{}", sz, h.path, h.name);
            }
        }
        _ => {
            usage();
            process::exit(1);
        }
    }
}
