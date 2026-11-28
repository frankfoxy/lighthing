use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use lighthing_core::{HybridEngine, ProcessMem, SearchOptions, SortKey, StorageMode};
use lighthing_ipc::{IpcClient, IpcRequest, IpcResponse, IpcServer};

#[derive(Clone)]
struct BenchCase {
    label: &'static str,
    query: &'static str,
    sort: SortKey,
    ascending: bool,
}

fn bench_cases() -> Vec<BenchCase> {
    vec![
        BenchCase { label: "kernel32", query: "kernel32", sort: SortKey::Name, ascending: true },
        BenchCase { label: "fpga", query: "fpga", sort: SortKey::Name, ascending: true },
        BenchCase { label: "ext:sldprt", query: "ext:sldprt", sort: SortKey::Name, ascending: true },
        BenchCase { label: "ext:pcbdoc", query: "ext:pcbdoc", sort: SortKey::Name, ascending: true },
        BenchCase { label: "ext:pdf", query: "ext:pdf", sort: SortKey::Name, ascending: true },
        BenchCase { label: "nomatch", query: "attbench_nomatch_47c094ab", sort: SortKey::Name, ascending: true },
        BenchCase { label: "short_2ch (fp)", query: "fp", sort: SortKey::Name, ascending: true },
        BenchCase { label: "and (fpga pdf)", query: "fpga pdf", sort: SortKey::Name, ascending: true },
        BenchCase { label: "path:FPGA ext:v", query: "path:FPGA ext:v", sort: SortKey::Name, ascending: true },
        BenchCase { label: "ext:pdf size:>10mb", query: "ext:pdf size:>10mb", sort: SortKey::Name, ascending: true },
        BenchCase { label: "ALL [Size DESC]", query: "", sort: SortKey::Size, ascending: false },
        BenchCase { label: "ALL [Mod DESC]", query: "", sort: SortKey::Modified, ascending: false },
        BenchCase { label: "ALL [Path ASC]", query: "", sort: SortKey::Path, ascending: true },
        BenchCase { label: "folder: [Size DESC]", query: "folder:", sort: SortKey::Size, ascending: false },
    ]
}

fn median(sorted: &[f64]) -> f64 {
    let mid = sorted.len() / 2;
    if sorted.len().is_multiple_of(2) {
        (sorted[mid - 1] + sorted[mid]) * 0.5
    } else {
        sorted[mid]
    }
}

fn p95(sorted: &[f64]) -> f64 {
    let idx = ((sorted.len() - 1) as f64 * 0.95).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

pub fn run_bench_one(index_path: &Path, mode: StorageMode, runs: usize) -> io::Result<()> {
    let t_load = Instant::now();
    let eng = HybridEngine::open(index_path, mode)?;
    let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;
    let idle = ProcessMem::current();
    let tag = match mode {
        StorageMode::SsdMmap => "ssd-mmap",
        StorageMode::InMemory => "in-memory",
        StorageMode::SsdDirectCold => "ssd-cold",
    };
    println!(
        "META|mode={tag}|entries={}|load_ms={load_ms:.2}|idle_priv_mib={:.2}|idle_ws_mib={:.2}|heap_est_mib={:.2}",
        eng.total_entries(),
        idle.private_mib(),
        idle.working_set_mib(),
        eng.private_heap_estimate_bytes() as f64 / 1048576.0,
    );

    let iters = if mode == StorageMode::SsdDirectCold {
        runs.min(3)
    } else {
        runs
    };

    for c in bench_cases() {
        let opts = SearchOptions {
            query: c.query.to_string(),
            limit: 50,
            sort: c.sort,
            ascending: c.ascending,
            ..Default::default()
        };
        if mode != StorageMode::SsdDirectCold {
            let _ = eng.search(&opts, None);
        }
        let mut times = Vec::with_capacity(iters);
        let mut hits = 0usize;
        let mut blocks = 0usize;
        let mut ssd_bytes = 0u64;
        for _ in 0..iters {
            let st = eng.search(&opts, None);
            times.push(st.elapsed_ms);
            hits = st.total_hits;
            blocks = st.blocks_scanned;
            ssd_bytes = st.ssd_bytes_read;
        }
        times.sort_by(|a, b| a.total_cmp(b));
        println!(
            "ROW|{tag}|{}|{hits}|{:.2}|{:.2}|{blocks}|{:.2}",
            c.label,
            median(&times),
            p95(&times),
            ssd_bytes as f64 / 1048576.0,
        );
    }

    let post = ProcessMem::current();
    println!(
        "POST|mode={tag}|post_priv_mib={:.2}|post_ws_mib={:.2}|peak_ws_mib={:.2}",
        post.private_mib(),
        post.working_set_mib(),
        post.peak_working_set_bytes as f64 / 1048576.0,
    );
    Ok(())
}

pub fn run_bench_suite(index_path: &Path, runs: usize) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let bin_dir = exe.parent().unwrap();
    println!("=== Artifact & Binary Sizes ===");
    for name in ["lighthing-cli.exe", "lighthing-gui.exe"] {
        let p = bin_dir.join(name);
        if let Ok(meta) = fs::metadata(&p) {
            println!("  {name:20} : {:.2} MiB ({} B)", meta.len() as f64 / 1048576.0, meta.len());
        }
    }
    if let Ok(meta) = fs::metadata(index_path) {
        println!(
            "  {:20} : {:.2} MiB ({} B)",
            index_path.file_name().unwrap_or_default().to_string_lossy(),
            meta.len() as f64 / 1048576.0,
            meta.len()
        );
    }

    let mut counts_by_query: Vec<(String, String, usize)> = Vec::new();
    for mode_arg in ["cold", "mmap", "memory"] {
        println!("\n>>> Isolated child bench: mode={mode_arg}");
        let out = Command::new(&exe)
            .args([
                "bench-one",
                "--index",
                &index_path.to_string_lossy(),
                "--mode",
                mode_arg,
                "--runs",
                &runs.to_string(),
            ])
            .output()?;
        if !out.status.success() {
            return Err(io::Error::other(format!(
                "bench-one {mode_arg} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            )));
        }
        let s = String::from_utf8_lossy(&out.stdout);
        for line in s.lines() {
            println!("  {line}");
            if let Some(rest) = line.strip_prefix("ROW|") {
                let p: Vec<&str> = rest.split('|').collect();
                if p.len() >= 3 {
                    counts_by_query.push((
                        p[0].to_string(),
                        p[1].to_string(),
                        p[2].parse().unwrap_or(0),
                    ));
                }
            }
        }
    }

    for c in bench_cases() {
        let matched: Vec<usize> = counts_by_query
            .iter()
            .filter(|(_, lbl, _)| lbl == c.label)
            .map(|(_, _, n)| *n)
            .collect();
        if let Some(&first) = matched.first() {
            for &n in &matched {
                if n != first {
                    return Err(io::Error::other(format!(
                        "Mismatch on {}: {n} vs {first}",
                        c.label
                    )));
                }
            }
        }
    }
    println!("\nConsistency PASSED across cold, ssd-mmap, and in-memory!");

    // Named Pipe IPC round-trip latency test (using HybridEngine in SsdMmap mode)
    let eng = Arc::new(RwLock::new(HybridEngine::open(index_path, StorageMode::SsdMmap)?));
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let pipe = format!(r"\\.\pipe\LighthingBench_{nonce}");
    let mut srv = IpcServer::start(&pipe, eng, index_path.to_string_lossy().into_owned())?;
    thread::sleep(std::time::Duration::from_millis(40));

    println!("\n=== Named Pipe IPC Round-Trip Latency (SSD-mmap warm, limit=50) ===");
    for q in ["kernel32", "fpga", "ext:pdf", "attbench_nomatch_47c094ab"] {
        let opts = SearchOptions {
            query: q.to_string(),
            limit: 50,
            ..Default::default()
        };
        let _ = IpcClient::request(&pipe, &IpcRequest::Search(opts.clone()))?;
        let mut rtts = Vec::with_capacity(runs);
        let mut engine_ms = 0.0;
        let mut hits = 0usize;
        for _ in 0..runs {
            let t0 = Instant::now();
            if let IpcResponse::Search(sr) =
                IpcClient::request(&pipe, &IpcRequest::Search(opts.clone()))?
            {
                rtts.push(t0.elapsed().as_secs_f64() * 1000.0);
                engine_ms = sr.took_ms;
                hits = sr.total;
            }
        }
        rtts.sort_by(|a, b| a.total_cmp(b));
        println!(
            "  IPC|{q:26}|hits={hits:6}|rtt_median={:.2}ms|rtt_p95={:.2}ms|last_engine={engine_ms:.2}ms",
            median(&rtts),
            p95(&rtts),
        );
    }
    srv.stop();
    Ok(())
}
