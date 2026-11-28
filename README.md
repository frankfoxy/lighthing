# Lighthing

A lightweight, ultra-fast local file search engine for Windows built in Rust — combining **Everything**-style instant UX, **plocate**-style Zstd-compressed block trigram pruning, compact columnar memory layouts (SoA), and a native Win32 virtual ListView UI with zero WebView overhead.

> **轻量、低内存、毫秒级响应的 Windows 本地文件搜索引擎** —— 结合 Everything 的极速原生交互、plocate 的 Zstd 块级 Trigram 倒排剪枝、紧凑列式数据结构与混合可切换存储后端。

## Why Lighthing?

Existing desktop search tools face a trade-off between **memory footprint**, **query latency**, and **UI responsiveness**:
- Object-heavy Rust + WebView2 architectures can easily consume **4+ GiB RAM** at ~15M entries because of per-entry heap `String`/`Vec` objects, duplicate lowercased names, and multi-process browser runtimes.
- Traditional in-memory engines stay fast (~40–100 ms) but still take **~1.1–1.25 GiB RAM** when folder sizes and fast-sort tables are enabled.

**Lighthing** resolves this with a **hybrid switchable architecture** over a single 4096-byte-aligned `.lthg` columnar binary index:
- **Hybrid Switchable Backends** (`StorageMode`):
  - **`ssd-mmap` (default)**: Keeps only headers, extension tables, block offsets, and the trigram/extension lookup directory in private heap (**~5–15 MiB private RAM** for 15M entries). Streams or prunes Zstd blocks directly via read-only OS memory mapping (**1–3 ms** warm queries).
  - **`in-memory`**: Loads the Zstd-compressed name blocks (6.35× compression), compact 14 B/entry SoA metadata, directory tree, and inverted postings into RAM (**~340 MiB total** for 15M entries) for zero-I/O **1–3 ms** queries even under memory pressure.
  - **`ssd-cold`**: Uses `FILE_FLAG_NO_BUFFERING` unbuffered NVMe I/O for deterministic cold-cache benchmarking.
- **No Duplicate `String`s or Full-Sort Arrays**: Entries are pre-sorted by basename (`Name ASC`), removing separate `by_name` arrays; bounded per-thread Top-K heaps sort `Size` / `Modified` in **~11–14 ms** across 15M entries without persistent sort tables.
- **Live Incremental `DeltaOverlay`**: Tracks creates, renames, and deletes via a bitset tombstone + compact delta log before background compaction.
- **Native Win32 Virtual ListView UI**: Built directly on `SysListView32` (`LVS_OWNERDATA`) with background worker threads and 30 ms debounce — zero WebView2 bloat.

## Benchmark Snapshot (~14.96M Real NTFS Entries, 5 NVMe Volumes)

Evaluated in isolated processes on Windows x64 (Ryzen AI 9 HX 370, 64 GiB RAM, PCIe 4.0 NVMe, 14,959,189 entries):

| Engine / Mode | Private RAM (MiB) | `kernel32` (ms) | `fpga` (ms) | `ext:pdf` (ms) | `nomatch` (ms) | `ALL [Size DESC]` (ms) |
|---|---:|---:|---:|---:|---:|---:|
| AllTheThings v0.21.1 | 4,339.3 | 100.65 | 107.59 | 92.49 | 57.59 | — |
| Everything 1.5 (folder size + fast sort) | 1,116.2–1,248.2 | 64.40 | 81.59 | 39.59 | 105.08 | — |
| Lighthing Proto `InRam-SoA` | 555.1 | 6.31 | 8.87 | 4.17 | 13.77 | 10.93 |
| Lighthing Proto `InRam-Zstd` | 311.4 | 23.08 | 26.62 | 4.80 | 28.35 | 14.38 |
| Lighthing Proto `SSD-Trigram` (Cold NVMe) | 9.0 | 5.63 | 39.54 | 41.52 | 0.65 | — |
| Lighthing Proto `SSD-Trigram` (Warm `mmap`) | 11.8 | **1.41** | **2.91** | **2.96** | **0.00** | 12.99 |

See [docs/BENCHMARK.md](docs/BENCHMARK.md) and [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for full methodology and breakdowns.

## Workspace Layout

- [`crates/lighthing-core`](crates/lighthing-core): `.lthg` binary format, `IndexBuilder`, Everything-compatible query parser & SIMD `memchr` scanner, `DeltaOverlay`, and `HybridEngine`.
- [`crates/lighthing-ntfs`](crates/lighthing-ntfs): Directory walker (`WalkdirSource`), raw NTFS MFT enumerator (`NtfsVolumeEnumerator` via `FSCTL_ENUM_USN_DATA`), and USN change-journal watcher (`UsnJournalWatcher`).
- [`crates/lighthing-cli`](crates/lighthing-cli): CLI tool for building `.lthg` indexes (`index` / `index-ntfs`), inspecting metadata (`info`), and running queries (`search`).
- [`crates/lighthing-gui`](crates/lighthing-gui): Lightweight native Win32 virtual-ListView GUI with live `ssd-mmap` ↔ `in-memory` mode switching.

## Quick Start

```powershell
# Build all workspace crates in release mode
cargo build --workspace --release

# Index a directory into a .lthg archive (no admin required)
.\target\release\lighthing-cli.exe index --dir D:\Projects --out index.lthg

# Or index local NTFS volumes directly via USN/MFT (requires Administrator)
.\target\release\lighthing-cli.exe index-ntfs --drives C,D --out system.lthg

# Inspect index stats
.\target\release\lighthing-cli.exe info --index index.lthg

# Search via SSD-mmap (default ~5-15 MiB private RAM) or In-Memory mode
.\target\release\lighthing-cli.exe search --index index.lthg --mode mmap "ext:rs"
.\target\release\lighthing-cli.exe search --index index.lthg --mode memory "size:>1mb dm:2026"

# Launch the native Win32 GUI
.\target\release\lighthing-gui.exe --index index.lthg --mode mmap
```

## Query Syntax

Supports Everything-style boolean expressions:
- **Operators**: space = `AND`, `|` = `OR`, `!` = `NOT`, `( ... )` grouping, `"exact phrase"`
- **Filters**: `ext:pdf;docx`, `path:src`, `file:`, `folder:`, `size:>10mb`, `size:1kb..5mb`, `dm:2026`, `dm:>2026-01-01`

## Roadmap

- [x] 4096B-aligned `.lthg` columnar + Zstd-3 block + trigram/ext inverted index format
- [x] Switchable `HybridEngine` (`SsdMmap` / `InMemory` / `SsdDirectCold`)
- [x] `DeltaOverlay` live mutation layer & NTFS MFT/USN bindings (`lighthing-ntfs`)
- [x] Native Win32 `SysListView32` (`LVS_OWNERDATA`) GUI (`lighthing-gui`)
- [ ] Background Windows Service wiring `UsnJournalWatcher` -> `DeltaOverlay` -> periodic `.lthg` compaction
- [ ] Incremental folder-size propagation on USN updates
- [ ] Context menu, keyboard shortcuts, and system tray integration

## License

Dual-licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) at your option.
