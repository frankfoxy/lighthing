# Benchmark & Validation Report

All prototype measurements below were collected on a Windows x64 workstation (AMD Ryzen AI 9 HX 370, 64 GiB RAM, dual PCIe 4.0 NVMe SSDs) indexing **14,959,189** real local NTFS entries (**1,942,010** folders and **13,017,179** files across 5 volumes).

## 1. Ingestion & Compression Characteristics

- **Raw UTF-8 basenames**: 275.91 MiB (mean ~19.3 B/entry; 290.18 MiB with `\0` block delimiters across 29,218 blocks of 512 entries)
- **Zstd-3 block compression**: **290.18 MiB → 45.66 MiB** (**6.35× ratio**) in **0.13 s** parallel
- **Unique extensions**: 12,169 interned into `u16` (`ext_table` = 0.12 MiB; `ext_postings` = 0.67 MiB)
- **64-bit size overflow entries (`>= 4 GiB`)**: 730 entries (all remaining sizes fit in `u32`)
- **Block-level trigram inverted index**: 171,527 unique 3-byte trigrams, lookup directory 1.96 MiB, delta-varint postings 30.19 MiB
- **Artifact sizes**:
  - Uncompressed SoA (`base.ff`): 548.53 MiB
  - Zstd SoA (`zstd.ff`): 304.13 MiB
  - Zstd SoA + Trigram/Ext (`trigram.ff`, `.lthg` layout): 337.05 MiB

## 2. Memory Footprint (Isolated Process Measurements)

| Backend | Idle Private RAM | Post-Query Private RAM | Working Set (WS) | Notes |
|---|---:|---:|---:|---|
| AllTheThings v0.21.1 | 4,339.3 MiB | — | 4,642.9 MiB | 136 B/entry struct + 2× `String` + `HashMap<u64, Vec<u32>>` + WebView2 |
| Everything 1.5 (folder sizes + fast sort) | 1,116.2–1,248.2 MiB | — | 1,176.6–1,225.7 MiB | Mature C engine with full metadata + fast-sort tables |
| Proto `InRam-SoA` | 550.8 MiB | 555.1 MiB | 558.4 MiB | Names 290.4 MiB + Meta 199.7 MiB + Dirs 58.3 MiB |
| Proto `InRam-Zstd` | 305.9 MiB | 311.4 MiB | 314.5 MiB | Zstd names 46.0 MiB + Meta 199.7 MiB + Dirs 58.3 MiB |
| Proto `SSD-Stream` (`mmap`) | 2.3 MiB | 7.1 MiB | 300.1 MiB | Private metadata 0.46 MiB; OS file cache populates WS |
| Proto `SSD-Trigram` (`mmap`) | 4.4 MiB | 11.8 MiB | 286.4 MiB | Private metadata + trigram dir 2.51 MiB; OS file cache populates WS |

## 3. Query Latency Comparison (Limit = 50, Median ms)

Warm runs: 1 warmup + 9 repetitions. Cold NVMe runs: `FILE_FLAG_NO_BUFFERING` bypassing OS page cache (3 repetitions).

| Query | Hits | Everything 1.5 | AllTheThings v0.21.1 | `InRam-SoA` | `InRam-Zstd` | `SSD-Stream` Cold / Warm | `SSD-Trigram` Cold / Warm |
|---|---:|---:|---:|---:|---:|---:|---:|
| `kernel32` | 352 | 64.40 ms | 100.65 ms | 6.31 ms | 23.08 ms | 39.67 / 24.06 ms | **5.63 / 1.41 ms** (16 blks, 0.18 MiB) |
| `fpga` | 9,596 | 81.59 ms | 107.59 ms | 8.87 ms | 26.62 ms | 45.97 / 27.57 ms | 39.54 / **2.91 ms** (585 blks, 8.04 MiB) |
| `ext:sldprt` | 9,728 | 39.08 ms | 85.45 ms | 3.81 ms | 4.58 ms | 19.85 / 4.97 ms | 36.10 / **2.01 ms** (11.58 MiB cold) |
| `ext:pcbdoc` | 1,355 | 39.76 ms | 88.38 ms | 3.88 ms | 4.36 ms | 18.64 / 4.54 ms | 30.98 / **1.12 ms** (3.95 MiB cold) |
| `ext:pdf` | 33,733 | 39.59 ms | 92.49 ms | 4.17 ms | 4.80 ms | 18.97 / 4.93 ms | 41.52 / **2.96 ms** (31.09 MiB cold) |
| Synthetic miss | 0 | 105.08 ms | 57.59 ms | 13.77 ms | 28.35 ms | 47.98 / 30.19 ms | **0.65 / 0.00 ms** (0 blks, 12 KiB) |
| 2-char fallback (`fp`) | 51,377 | — | — | 9.10 ms | 28.57 ms | 43.26 / 28.55 ms | 46.58 / 30.19 ms (29,218 blks) |
| `fpga pdf` (AND) | 751 | — | — | 41.69 ms | 60.68 ms | 96.27 / 62.01 ms | 31.43 / **3.06 ms** (287 blks, 3.80 MiB) |
| `path:FPGA ext:v` | 187,707 | — | — | 53.34 ms | 74.38 ms | 111.02 / 81.35 ms | 73.87 / 53.01 ms (10,796 blks) |
| `ext:pdf size:>10mb` | 1,039 | — | — | 24.74 ms | 52.41 ms | 68.67 / 49.19 ms | 51.18 / **10.02 ms** (4,674 blks) |
| `ALL [Size DESC]` | 14,959,189 | — | — | **10.93 ms** | **14.38 ms** | 67.97 / 13.52 ms | — / **12.99 ms** |
| `ALL [Mod DESC]` | 14,959,189 | — | — | **11.20 ms** | **15.17 ms** | 66.52 / 15.67 ms | — / **13.38 ms** |

## 4. `DeltaOverlay` Live Mutation Verification

Applying **17,000 live USN-equivalent operations** (10,000 creates + 5,000 renames + 2,000 deletes) on top of the 14.96M-entry index:
- Mutation time: **1.96 ms**
- Extra RAM: **3.19 MiB** (including 1.78 MiB base tombstone bitset)
- `fpga` query latency: **5.00 ms** with overlay vs **7.70 ms** baseline

## 5. Native Win32 GUI & Binary Footprint (Milestone 1 + Milestone 2, 14.96M Entries)

Release binaries built with `opt-level = 3`, `lto = "thin"`, `strip = "symbols"`:
- `lighthing-cli.exe`: **2.72 MiB** (2,847,744 B)
- `lighthing-gui.exe`: **1.97 MiB** (2,062,336 B)
- Unified `.lthg` index (14,959,189 entries): **337.05 MiB** (353,427,456 B)

### HybridEngine Isolated Benchmark (14,959,189 Entries)

| Mode | Load (ms) | Idle / Post Private RAM (MiB) | WS (MiB) | `kernel32` (ms) | `fpga` (ms) | `ext:pdf` (ms) | `nomatch` (ms) | `ALL [Size DESC]` (ms) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `SsdDirectCold` | 1.21 | 3.88 / 7.89 | 181.01 | 4.99 | 31.74 | 36.36 | 0.27 | 49.52 |
| `SsdMmap` | 1.22 | 3.87 / 9.33 | 294.10 | 1.41 | 2.13 | 2.61 | 0.00 | 15.46 |
| `InMemory` | 119.61 | 339.04 / 344.61 | 682.84 | 1.28 | 1.85 | 3.02 | 0.00 | 14.38 |

### Named Pipe IPC Round-Trip Latency (`SsdMmap`, limit = 50)

- `kernel32`: **3.20 ms** median RTT (P95 4.05 ms)
- `fpga`: **2.21 ms** median RTT (P95 2.28 ms)
- `ext:pdf`: **2.66 ms** median RTT (P95 2.83 ms)
- `attbench_nomatch_47c094ab`: **0.09 ms** median RTT (P95 0.13 ms)

### Native Win32 GUI Smoke Check (PerMonitorV2 DPI + Virtual ListView, 250,000 View Rows)

- `Hybrid: SSD-mmap`: **15.94 ms** initial query, **8.5 MiB** Private RAM, **45.0 MiB** WS
- `Hybrid: In-Memory`: **9.21 ms** initial query, **343.7 MiB** Private RAM, **692.7 MiB** WS

