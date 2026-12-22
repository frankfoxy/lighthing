# Lighthing v0.6.1 Release Notes

## 新特性 (New Features)
- **Image & Video Preview Rotation (`0° / 90° / 180° / 270°`)**: Both built-in image and video previews now support quarter-turn rotation with seamless integration into zoom, 4-way pan, and the top-right minimap.
- **Crisp Lanczos-2 / Box-Area Preview Downscaling & 4K Native Video Decode**: Upgraded preview resampling to Lanczos-2 / Box-Area filtering and raised native video decode fidelity to 4K so HUD overlays, fine text, and dense technical imagery remain razor-sharp when fit or zoomed.

## 修复 (Fixes)
- **Critical `USN_RECORD_V2` Struct-Padding Bug (`FileNameOffset == 60` vs `size_of == 64`)**: Fixed `name_off_rel >= std::mem::size_of::<USN_RECORD_V2>()` (`60 >= 64`, always false) across `mft.rs` (`enumerate_handle`, `diff_mft_dirs_against_base`) and `usn.rs` (`UsnJournalWatcher::poll_changes`) using `std::mem::offset_of!(USN_RECORD_V2, FileName)`. Restores full NTFS MFT scanning, MFT dir-tree diff self-healing, and live USN event parsing; bumps the audit marker key to `audit2.<D>` so existing installs automatically run one clean MFT audit and heal historical missing files on next startup.
- **Eliminated 5 Systemic Incremental-Sync Drop Paths**:
  - Raised `ReadDirectoryChangesW` watcher buffer from `256 KiB` to `1 MiB` (with `[256 KiB, 64 KiB]` fallback) and added an automatic `Overflow` recovery queue (`live-overflow-reconcile`) that blocks `checkpoint_usn_cursors` until recovered.
  - Added atomic concurrent-write detection during index compaction (`finish_swap_after_compact` via `overlay.mutation_seq()`) and post-swap reconciliation (`notify_base_swapped_ex`) so writes arriving mid-compaction or mid-rebuild are never wiped.
  - Raised `DIR_CHILD_WALK_CAP` (`2,000 → 50,000`) and queued truncated directories for full fallback reconciliation.
  - Enabled recursive child indexing on cross-directory folder `Added` moves (with 8.3 short-path prefix rebasing and upsert deduplication).
  - Added periodic 24-hour MFT dir-tree audits persisted via `audit2.<D>` in `index.lthg.usn`.
- **Enter-to-Highest-`run_count` Jump Race Fix**: Pressing `Enter` right after typing now waits cleanly for in-flight refinement when the top `run_count` match is missing from preview results and handles cap truncation reliably.

## 增强 (Enhancements)
- **Fast Parallel Incremental Sync & Startup Catchup**:
  - Removed `THREAD_MODE_BACKGROUND_BEGIN` (`IoPriorityVeryLow`) disk I/O throttling in `run_startup_catchup` and `run_overflow_reconcile` in favor of CPU-only below-normal priority (`SetThreadPriority(-1)`).
  - Enlarged `FSCTL_ENUM_USN_DATA` / USN journal buffers (`1 MiB` / `512 KiB` with `64 KiB` / `256 KiB` fallback).
  - Added single-pass multi-drive base summaries (`collect_drives_dir_summaries`), 3-way parallel Pass-2 `MFT DirDiff`, parallel Pass-1 USN scans, parallel `OpenFileById` FRN resolution, parallel `list_dir_win32` / `paf` scans / `apply_flushed_ops` Phase 1, and parallel `shrink_candidates` / `unseen_dids` checks.
  - Eliminated redundant 2,000-directory `equal_heap` probes after `Exact USN` catchup.
  - Lowered live sync structural flush interval (`250ms → 80ms`, throttled `2000ms → 600ms`) and active GUI live-refresh delay (`250ms → 100ms`).
