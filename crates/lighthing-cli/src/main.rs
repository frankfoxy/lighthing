mod bench;
mod mcp;

use std::io;
use std::path::PathBuf;
use std::process;
use std::sync::{Arc, RwLock};
use std::time::Instant;

use lighthing_core::{
    CompiledExclude, ExcludeConfig, HybridEngine, IndexBuilder, ProcessMem, SearchHit,
    SearchOptions, SortKey, StorageMode,
};
use lighthing_ipc::{IpcClient, IpcRequest, IpcResponse, IpcServer, DEFAULT_PIPE_NAME};
use lighthing_ntfs::{list_local_volumes, NtfsVolumeEnumerator, WalkdirSource};
use serde_json::json;

fn usage() {
    eprintln!(
        "lighthing-cli — Hybrid NTFS/File Search CLI, IPC Daemon & MCP Server

Usage:
  lighthing-cli index --dir <path> --out <file.lthg> [--exclude <globs>] [--exclude-dirs <dirs>] [--exclude-hidden-system] [--atomic]
  lighthing-cli index-ntfs --drives <C,D,...|auto> --out <file.lthg> [--exclude <globs>] [--exclude-dirs <dirs>] [--exclude-hidden-system] [--atomic]
  lighthing-cli info --index <file.lthg>
  lighthing-cli serve --index <file.lthg> [--mode mmap|memory]
  lighthing-cli status [--index <file.lthg>] [--json]
  lighthing-cli mcp [--index <file.lthg>] [--mode mmap|memory]
  lighthing-cli bench --index <file.lthg> [--runs 9]
  lighthing-cli search [options] <query>

Search Options:
  --index <file.lthg>     Index path (fallback when IPC server is not running)
  --mode mmap|memory|cold Storage mode (default: mmap)
  --ipc-only              Require live Named Pipe IPC (exit 3 if unavailable)
  --no-ipc                Bypass IPC and open index file directly
  --ext <a,b>             Filter by extensions (comma or semicolon separated)
  --in <substr>           Filter by parent path substring
  --files-only            Only return files
  --dirs-only             Only return folders
  --min-size <val>        Minimum size (e.g. 1mb)
  --max-size <val>        Maximum size (e.g. 50mb)
  --case                  Case-sensitive match
  --whole-word            Whole-word match
  --match-path            Match against full path
  --regex                 Treat query as regular expression
  --pinyin                Enable Chinese Pinyin + English mixed matching
  --sort name|path|size|modified
  --desc                  Sort descending
  --folders-first         Group folders before files
  --limit <N>             Max hits to return (default: 50)
  --offset <N>            Pagination offset (default: 0)
  --json                  Output structured JSON envelope
  --jsonl                 Output 1 JSON object per line
  --paths                 Output bare full paths only
  --count                 Output total match count only
  --total-size            Output total matched bytes (files)
  --tsv                   Output tab-separated size/mtime/path
  --no-result-error       Exit with code 2 when 0 matches"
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    Table,
    Json,
    Jsonl,
    Paths,
    Count,
    TotalSize,
    Tsv,
}

fn full_path_of(h: &SearchHit) -> String {
    if h.path.is_empty() {
        h.name.clone()
    } else {
        format!("{}\\{}", h.path, h.name)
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
    let mut index_path =
        lighthing_core::discover_index_path().unwrap_or_else(lighthing_core::default_index_path);
    let mut out_path = PathBuf::from("index.lthg");
    let mut mode = StorageMode::SsdMmap;
    let mut mode_explicit = false;
    let mut ipc_only = false;
    let mut no_ipc = false;
    let mut sort = SortKey::Name;
    let mut ascending = true;
    let mut folders_first = false;
    let mut match_case = false;
    let mut whole_word = false;
    let mut whole_name = false;
    let mut match_path = false;
    let mut regex = false;
    let mut pinyin = false;
    let mut limit = 50usize;
    let mut offset = 0usize;
    let mut runs = 9usize;
    let mut out_fmt = OutputFormat::Table;
    let mut no_result_error = false;
    let mut ext_filter: Option<String> = None;
    let mut in_filter: Option<String> = None;
    let mut files_only = false;
    let mut dirs_only = false;
    let mut min_size: Option<String> = None;
    let mut max_size: Option<String> = None;
    let mut exclude_globs: Option<String> = None;
    let mut exclude_dirs: Vec<String> = Vec::new();
    let mut exclude_hidden_sys = false;
    let mut atomic_build = false;
    let mut query_parts = Vec::new();

    let mut i = 2usize;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" => { i += 1; if i < args.len() { dir = PathBuf::from(&args[i]); } }
            "--drives" => { i += 1; if i < args.len() { drives = args[i].clone(); } }
            "--exclude" => { i += 1; if i < args.len() { exclude_globs = Some(args[i].clone()); } }
            "--exclude-dirs" => {
                i += 1;
                if i < args.len() {
                    exclude_dirs = args[i]
                        .split([';', '|'])
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                }
            }
            "--exclude-hidden-system" => exclude_hidden_sys = true,
            "--atomic" => atomic_build = true,
            "--index" => { i += 1; if i < args.len() { index_path = PathBuf::from(&args[i]); } }
            "--out" => { i += 1; if i < args.len() { out_path = PathBuf::from(&args[i]); } }
            "--mode" => { i += 1; if i < args.len() { mode = parse_mode(&args[i]); mode_explicit = true; } }
            "--ipc-only" => ipc_only = true,
            "--no-ipc" => no_ipc = true,
            "--sort" => { i += 1; if i < args.len() { sort = parse_sort(&args[i]); } }
            "--desc" => ascending = false,
            "--folders-first" => folders_first = true,
            "--case" => match_case = true,
            "--whole-word" => whole_word = true,
            "--whole-name" => whole_name = true,
            "--match-path" => match_path = true,
            "--regex" => regex = true,
            "--pinyin" => pinyin = true,
            "--limit" => { i += 1; if i < args.len() { limit = args[i].parse().unwrap_or(50); } }
            "--offset" => { i += 1; if i < args.len() { offset = args[i].parse().unwrap_or(0); } }
            "--runs" => { i += 1; if i < args.len() { runs = args[i].parse().unwrap_or(9); } }
            "--ext" => { i += 1; if i < args.len() { ext_filter = Some(args[i].clone()); } }
            "--in" => { i += 1; if i < args.len() { in_filter = Some(args[i].clone()); } }
            "--files-only" => files_only = true,
            "--dirs-only" => dirs_only = true,
            "--min-size" => { i += 1; if i < args.len() { min_size = Some(args[i].clone()); } }
            "--max-size" => { i += 1; if i < args.len() { max_size = Some(args[i].clone()); } }
            "--json" => out_fmt = OutputFormat::Json,
            "--jsonl" => out_fmt = OutputFormat::Jsonl,
            "--paths" => out_fmt = OutputFormat::Paths,
            "--count" => out_fmt = OutputFormat::Count,
            "--total-size" => out_fmt = OutputFormat::TotalSize,
            "--tsv" => out_fmt = OutputFormat::Tsv,
            "--no-result-error" => no_result_error = true,
            "-h" | "--help" => { usage(); return; }
            other => query_parts.push(other.to_string()),
        }
        i += 1;
    }

    let build_exclude = CompiledExclude::from_config(&ExcludeConfig {
        enable_exclude: exclude_globs.is_some() || !exclude_dirs.is_empty() || exclude_hidden_sys,
        exclude_hidden_and_system: exclude_hidden_sys,
        exclude_files: exclude_globs.unwrap_or_default(),
        exclude_folders: exclude_dirs,
        include_only_files: String::new(),
    });

    match cmd {
        "index" => {
            let t0 = Instant::now();
            let entries = WalkdirSource::new(&dir)
                .enumerate_with_filter(&build_exclude, None, None)
                .unwrap_or_else(|e| {
                    eprintln!("Enumeration error: {e}");
                    process::exit(1);
                });
            let summary = if atomic_build {
                IndexBuilder::build_atomic(entries, &out_path, Some(&build_exclude))
            } else {
                IndexBuilder::build_with_filter(entries, &out_path, Some(&build_exclude))
            }
            .unwrap_or_else(|e| {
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
            let drive_list: Vec<char> = if drives.trim().eq_ignore_ascii_case("auto") {
                list_local_volumes()
                    .into_iter()
                    .filter(|v| v.is_fixed && v.is_ntfs)
                    .map(|v| v.drive)
                    .collect()
            } else {
                drives
                    .split(',')
                    .filter_map(|p| p.trim().chars().next())
                    .collect()
            };
            let mut all_entries = Vec::new();
            for ch in drive_list {
                let enumerator = NtfsVolumeEnumerator::new(ch);
                match enumerator.enumerate_with_filter(&build_exclude, None) {
                    Ok((mut v, _)) => {
                        println!("Enumerated {} entries from {}:", v.len(), enumerator.drive());
                        all_entries.append(&mut v);
                    }
                    Err(e) => {
                        eprintln!("Failed to enumerate {}: ({e}). Try running as Administrator.", enumerator.drive());
                        process::exit(1);
                    }
                }
            }
            let summary = if atomic_build {
                IndexBuilder::build_atomic(all_entries, &out_path, Some(&build_exclude))
            } else {
                IndexBuilder::build_with_filter(all_entries, &out_path, Some(&build_exclude))
            }
            .unwrap_or_else(|e| {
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
        "serve" => {
            let eng = Arc::new(RwLock::new(
                HybridEngine::open(&index_path, mode).unwrap_or_else(|e| {
                    eprintln!("Open error: {e}");
                    process::exit(1);
                }),
            ));
            let _srv = IpcServer::start(
                DEFAULT_PIPE_NAME,
                Arc::clone(&eng),
                index_path.to_string_lossy().into_owned(),
            )
            .unwrap_or_else(|e| {
                eprintln!("IPC server error: {e}");
                process::exit(1);
            });
            let mem = ProcessMem::current();
            println!(
                "Serving {} on {} (mode={}, entries={}, priv_ram={:.2} MiB, ws={:.2} MiB). Press Ctrl+C to stop.",
                index_path.display(),
                DEFAULT_PIPE_NAME,
                mode.label(),
                eng.read().unwrap().total_entries(),
                mem.private_mib(),
                mem.working_set_mib()
            );
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
        "status" => {
            if let Ok(IpcResponse::Status(s)) =
                IpcClient::request(DEFAULT_PIPE_NAME, &IpcRequest::Status)
            {
                if out_fmt == OutputFormat::Json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "source": "ipc",
                            "entries": s.entries,
                            "mode": s.mode,
                            "private_ram_mib": s.private_ram_mib,
                            "working_set_mib": s.working_set_mib,
                            "uptime_ms": s.uptime_ms,
                            "index_path": s.index_path,
                        }))
                        .unwrap()
                    );
                } else {
                    println!(
                        "IPC online: entries={}, mode={}, priv_ram={:.2} MiB, ws={:.2} MiB, uptime={}ms, index={}",
                        s.entries,
                        s.mode.label(),
                        s.private_ram_mib,
                        s.working_set_mib,
                        s.uptime_ms,
                        s.index_path
                    );
                }
            } else {
                if ipc_only {
                    eprintln!("IPC service not running");
                    process::exit(3);
                }
                let eng = HybridEngine::open(&index_path, mode).unwrap_or_else(|e| {
                    eprintln!("IPC offline and failed to open {}: {e}", index_path.display());
                    process::exit(1);
                });
                let mem = ProcessMem::current();
                if out_fmt == OutputFormat::Json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "source": "local",
                            "entries": eng.total_entries(),
                            "mode": eng.mode(),
                            "private_ram_mib": mem.private_mib(),
                            "working_set_mib": mem.working_set_mib(),
                            "index_path": index_path.display().to_string(),
                        }))
                        .unwrap()
                    );
                } else {
                    println!(
                        "IPC offline (local file): entries={}, mode={}, priv_ram={:.2} MiB, index={}",
                        eng.total_entries(),
                        eng.mode().label(),
                        mem.private_mib(),
                        index_path.display()
                    );
                }
            }
        }
        "mcp" => {
            if let Err(e) = mcp::run_mcp_server(&index_path, mode) {
                eprintln!("MCP error: {e}");
                process::exit(1);
            }
        }
        "bench" => {
            if let Err(e) = bench::run_bench_suite(&index_path, runs) {
                eprintln!("Bench error: {e}");
                process::exit(1);
            }
        }
        "bench-one" => {
            if let Err(e) = bench::run_bench_one(&index_path, mode, runs) {
                eprintln!("Bench-one error: {e}");
                process::exit(1);
            }
        }
        "search" => {
            let mut prefix_parts = Vec::new();
            if files_only { prefix_parts.push("file:".to_string()); }
            if dirs_only { prefix_parts.push("folder:".to_string()); }
            if let Some(ext) = ext_filter {
                prefix_parts.push(format!("ext:{}", ext.replace(',', ";")));
            }
            if let Some(in_d) = in_filter {
                prefix_parts.push(format!("path:{in_d}"));
            }
            if let Some(mn) = min_size {
                prefix_parts.push(format!("size:>={mn}"));
            }
            if let Some(mx) = max_size {
                prefix_parts.push(format!("size:<={mx}"));
            }
            let raw_q = query_parts.join(" ");
            if !raw_q.trim().is_empty() {
                prefix_parts.push(raw_q);
            }

            let compute_total_size = out_fmt == OutputFormat::TotalSize || out_fmt == OutputFormat::Json;
            let eff_limit = if matches!(out_fmt, OutputFormat::Count | OutputFormat::TotalSize) {
                0
            } else {
                limit
            };

            let opts = SearchOptions {
                query: prefix_parts.join(" "),
                limit: eff_limit,
                offset,
                sort,
                ascending,
                folders_first,
                match_case,
                whole_word,
                whole_name,
                match_path,
                regex,
                pinyin,
                compute_total_size,
                ..Default::default()
            };

            let use_ipc = !(no_ipc || (mode_explicit && mode == StorageMode::SsdDirectCold));
            let mut from_ipc = None;
            if use_ipc {
                if let Ok(IpcResponse::Search(sr)) =
                    IpcClient::request(DEFAULT_PIPE_NAME, &IpcRequest::Search(opts.clone()))
                {
                    from_ipc = Some(sr);
                } else if ipc_only {
                    eprintln!("IPC service not running on {DEFAULT_PIPE_NAME}");
                    process::exit(3);
                }
            }

            let (source, total, total_size_bytes, took_ms, mode_used, blocks_scanned, blocks_total, hits) =
                if let Some(sr) = from_ipc {
                    (
                        "ipc",
                        sr.total,
                        sr.total_size_bytes,
                        sr.took_ms,
                        sr.mode,
                        sr.blocks_scanned,
                        sr.blocks_total,
                        sr.hits,
                    )
                } else {
                    let eng = HybridEngine::open(&index_path, mode).unwrap_or_else(|e| {
                        eprintln!("Open error ({}): {e}", index_path.display());
                        process::exit(1);
                    });
                    let st = eng.search(&opts, None);
                    (
                        "local",
                        st.total_hits,
                        st.total_size_bytes,
                        st.elapsed_ms,
                        eng.mode(),
                        st.blocks_scanned,
                        st.blocks_total,
                        st.hits,
                    )
                };

            emit_search_output(
                out_fmt,
                source,
                total,
                total_size_bytes,
                took_ms,
                mode_used,
                blocks_scanned,
                blocks_total,
                offset,
                &hits,
            )
            .unwrap();

            if no_result_error && total == 0 {
                process::exit(2);
            }
        }
        _ => {
            usage();
            process::exit(1);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_search_output(
    fmt: OutputFormat,
    source: &str,
    total: usize,
    total_size_bytes: u64,
    took_ms: f64,
    mode: StorageMode,
    blocks_scanned: usize,
    blocks_total: usize,
    offset: usize,
    hits: &[SearchHit],
) -> io::Result<()> {
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    use std::io::Write;

    match fmt {
        OutputFormat::Count => writeln!(out, "{total}")?,
        OutputFormat::TotalSize => writeln!(out, "{total_size_bytes}")?,
        OutputFormat::Paths => {
            for h in hits {
                writeln!(out, "{}", full_path_of(h))?;
            }
        }
        OutputFormat::Tsv => {
            for h in hits {
                writeln!(
                    out,
                    "{}\t{}\t{}",
                    h.size.map_or(String::new(), |v| v.to_string()),
                    h.mtime_sec,
                    full_path_of(h)
                )?;
            }
        }
        OutputFormat::Jsonl => {
            for h in hits {
                let row = json!({
                    "name": h.name,
                    "path": h.path,
                    "full_path": full_path_of(h),
                    "size": h.size,
                    "mtime": h.mtime_sec,
                    "is_dir": h.is_dir,
                });
                writeln!(out, "{}", serde_json::to_string(&row).unwrap())?;
            }
        }
        OutputFormat::Json => {
            let arr: Vec<serde_json::Value> = hits
                .iter()
                .map(|h| {
                    json!({
                        "name": h.name,
                        "path": h.path,
                        "full_path": full_path_of(h),
                        "size": h.size,
                        "mtime": h.mtime_sec,
                        "is_dir": h.is_dir,
                    })
                })
                .collect();
            let env = json!({
                "source": source,
                "total": total,
                "returned": hits.len(),
                "truncated": offset + hits.len() < total,
                "total_size_bytes": total_size_bytes,
                "took_ms": took_ms,
                "mode": mode,
                "blocks_scanned": blocks_scanned,
                "blocks_total": blocks_total,
                "hits": arr,
            });
            writeln!(out, "{}", serde_json::to_string(&env).unwrap())?;
        }
        OutputFormat::Table => {
            let mem = ProcessMem::current();
            writeln!(
                out,
                "source={source} mode={} hits={total} showing={} time={took_ms:.2}ms blocks={blocks_scanned}/{blocks_total} priv_ram={:.2}MiB",
                mode.label(),
                hits.len(),
                mem.private_mib()
            )?;
            for h in hits {
                let sz = h.size.map_or(String::from("-"), |v| v.to_string());
                writeln!(out, "{sz} | {}", full_path_of(h))?;
            }
        }
    }
    out.flush()
}
