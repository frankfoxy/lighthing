# Lighthing Architecture

## 1. Design Principles

1. **No Per-Entry Heap Allocations**: Never store millions of `String`, `Vec<u32>`, or `Option<T>` structs in memory. Pack names into `\0`-separated 512-entry blocks and metadata into flat Structure-of-Arrays (SoA) columns.
2. **Pre-Sorted Entry Order**: Entries are globally sorted by case-insensitive ASCII basename (`Name ASC`) at build time. This eliminates dedicated `by_name` index arrays (~57 MiB saved at 15M entries) and turns `Name ASC` / `Name DESC` queries into sequential or reverse scans without sorting.
3. **Block-Level Compression & Inverted Pruning**: Grouping 512 alphabetically adjacent filenames into one `\0`-separated block yields ~6.35× Zstd-3 compression (290 MiB → ~45.7 MiB at 14.96M entries) while allowing `u16` block IDs (up to 33.5M entries) in delta-varint trigram and extension posting lists.
4. **Hybrid Switchable Storage (`StorageMode`)**: A single unified `.lthg` file powers both:
   - `SsdMmap` (~5–15 MiB private RAM): keeps only headers, extension table, block offsets, and the trigram/extension directory in heap; maps the rest read-only via Win32 `MapViewOfFile`.
   - `InMemory` (~340 MiB private RAM at 15M entries): loads Zstd blocks, SoA metadata, `DirTable`, and posting blobs into RAM for zero-I/O queries.
   - `SsdDirectCold`: reads via `FILE_FLAG_NO_BUFFERING` into 4096-byte-aligned buffers for uncached NVMe I/O measurement.

## 2. `.lthg` Binary File Layout (4096-Byte Section Aligned)

Every section inside `.lthg` starts on a 4096-byte boundary so typed `mmap` slice views (`u16`/`u32`/`u64`) and `FILE_FLAG_NO_BUFFERING` sector-aligned NVMe reads are both directly sound.

```text
+-------------------------------------------------------------------+
| 0x0000: FileHeader (40 x u64 = 320 B, padded to 4096 B)           |
+-------------------------------------------------------------------+
| ExtTable: ext_offsets [u32; E+2], ext_bytes [u8]                  |
+-------------------------------------------------------------------+
| DirTable (~39–58 MiB @ 1.94M dirs):                               |
|   dir_parent [u32; M] (u32::MAX for volume roots)                 |
|   dir_name_offsets [u32; M+1], dir_name_bytes [u8]                |
|   dir_sizes [u64; M] (cumulative folder byte sizes)               |
+-------------------------------------------------------------------+
| Entry Metadata SoA (14 B/entry, ~199.7 MiB @ 14.96M entries):     |
|   parent_and_flags [u32; N]                                       |
|     bits 0..23 : parent_dir_id (up to 16.7M dirs)                 |
|     bit 24     : FLAG_IS_DIR                                      |
|     bit 25     : FLAG_SIZE_OVERFLOW (size_compact = overflow idx) |
|     bit 26     : FLAG_NON_ASCII                                   |
|     bit 27     : FLAG_SIZE_UNKNOWN                                |
|   ext_id [u16; N] (0 = dir or no extension)                       |
|   size_compact [u32; N] + size_overflow [u64; K] (>= 4 GiB)       |
|   mtime_sec [u32; N] (Unix seconds, 0 = unknown)                  |
+-------------------------------------------------------------------+
| Compressed Name Blocks (512 entries/block):                       |
|   block_offsets [u64; B+1], raw_block_lens [u32; B]               |
|   names_zstd_blob [u8] (Zstd-3 compressed '\0'-delimited names)   |
+-------------------------------------------------------------------+
| Inverted Block Indexes (delta-varint encoded sorted u16 IDs):     |
|   trigram_keys [u32; T], trigram_spans [u64; T]                   |
|   trigram_postings [u8]                                           |
|   ext_post_spans [u64; E+1], ext_post_blob [u8]                   |
+-------------------------------------------------------------------+
```

## 3. Query Execution Pipeline

1. **Parse & Compile (`query.rs`)**: Tokenizes Everything-compatible boolean syntax (`AND`, `|`, `!`, `(...)`, `"..."`, `ext:`, `path:`, `size:`, `dm:`, `file:`, `folder:`). For `path:` filters, builds a compact `DirTable` bitset (~240 KiB) in parallel once per query.
2. **Block Pruning (`build_trigram_plan`)**: Extracts positive `ext:` IDs and `>=3`-byte trigram lists; fetches the shortest posting lists first and intersects sorted `u16` block IDs. Falls back cleanly to streaming Zstd block scans for `<3`-char queries or pure negations.
3. **SIMD Block Scan (`scan_block_substr`)**: Picks the rarest byte in the query needle (using a filename frequency table), scans the decompressed `\0`-delimited block with `memchr` / `memchr2`, increments the local entry counter by counting `\0` separators lazily, and skips to the next `\0` after a match to prevent duplicate hits per filename.
4. **Bounded Top-K Aggregation**:
   - `Name ASC` (no `folders_first`): threads collect `(count, first_k_ids)` with zero sorting.
   - `Size` / `Modified` / `Name DESC` / `Path`: threads maintain bounded size-`K` `BinaryHeap`s and merge only `num_threads * K` items — avoiding full-result sorting.
5. **Empty-Query Fast Paths**: `Name ASC/DESC` (including `folders_first`) scans only `parent_and_flags` without touching name blocks; `Size`/`Modified` sorts scan only metadata columns.

## 4. Live Updates (`DeltaOverlay` & NTFS Ingestion)

- **`crates/lighthing-ntfs`**:
  - `NtfsVolumeEnumerator` enumerates NTFS MFT records directly via `FSCTL_ENUM_USN_DATA` (`USN_RECORD_V2`) when elevated, or falls back to `WalkdirSource` for non-admin directory indexing.
  - `UsnJournalWatcher` polls `FSCTL_QUERY_USN_JOURNAL` / `FSCTL_READ_USN_JOURNAL` for live create/rename/delete/size changes.
- **`DeltaOverlay`**:
  - Deletes and renames mark base entry IDs in an `N`-bit tombstone bitset (~1.8 MiB at 15M entries).
  - Creations and new names append to a compact in-memory `added: Vec<DeltaEntry>` scanned alongside pruned base results.
  - Periodic background compaction merges `DeltaOverlay` into a fresh `.lthg` snapshot atomically.
