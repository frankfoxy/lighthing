# Lighthing v0.5.8 Release Notes

## 新特性 (New Features)
- **Selection-Anchored Viewport Stability (`Date Modified ▼` & Live Refresh)**: When one or more files are selected and new files continuously arrive above them in the sorted view, Lighthing now preserves the focused/visible selected item's exact visual position in the viewport instead of letting new entries push it off-screen (supported in both Details ListView and Thumbnail Grid).
- **Zero-Flicker Scrollbar-Only Fast Path (`WM_SETREDRAW` + `ValidateRect` + `WM_NCPAINT`)**: When pinned visible rows, relative selection/focus offsets, and stripe parity remain identical across live updates, Lighthing updates item counts, selection state, and scroll position invisibly and redraws **only the scrollbar frame** — zero client-area repaint and zero flicker.

## 修复 (Fixes)
- **Eliminated Live-Update Flicker, Blank Rows, Corrupted `Key` Column & `Not Responding` Freezes**: Refactored `WM_QUERY_DONE` and APP-mode live updates into a two-phase flow that drops `RefCell` state borrows completely before mutating or scrolling `SysListView32`, preventing re-entrant `NM_CUSTOMDRAW` / `LVN_GETDISPINFOW` contention, black strips, and skipped quick-select keys (`1, 2, [blank], T..Z`).
- **Removed UI-Thread Zstd Decompression Freeze (`find_path_in_snap_near`)**: Replaced the up-to-8,192-row UI-thread Zstd decompression scan with zero-decompression overlay lookup + `find_all_entry_ids_by_paths_batch` (`resolve_path_row_fast`), added zero-Zstd `entry_size_and_is_dir` for status bar selection sizing, and reused thread-local Zstd decompressors in `HybridEngine::decompress_block`.
- **Fixed Sustained CPU & 380+ MiB Memory Growth Under Filter-Chip Live Updates**: Fixed `WM_INDEX_UPDATED` mistaking active filter chips (`File` -> `"file:"`) for narrow user queries (re-enabling `1200ms` throttling on empty search boxes and >100k hit views with single-timer arming) and added periodic `trim_process_heap_thorough()` in the background query worker.

## 增强 (Enhancements)
- **Zebra Striping Parity Compensation (`zebra_parity_xor`)**: Tracks row parity across odd/even viewport shifts during live anchoring so pinned rows never strobe alternating background colors as new files arrive above them.
- **Programmatic List Notification Suppression (`SuppressListSyncGuard`)**: Suppresses spurious `LVN_ENDSCROLL` and `LVN_ITEMCHANGED` notifications during batch ListView scroll/selection synchronization.
