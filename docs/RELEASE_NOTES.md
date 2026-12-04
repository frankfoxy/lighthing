# Lighthing v0.5.2 Release Notes

## 新特性 (New Features)
- **Natural-Language Date & Time Search**: Filter directly by relative/calendar dates anywhere in queries (`today`, `yesterday`, `last week`, `今天`, `昨天`, `上周`, `近3天`, `jintian`, `10/25`, `10/20..10/25`, `>=10/25`), with matching keyword highlights and an `Options → Search` toggle (`natural_date_keywords`).
- **Pro Image Preview Viewer, Minimap & Optical Circular Loupe**: Smooth zoom/pan, `Fit` / `1:1` modes, bird's-eye `Map` navigator, and optical circular pixel `Loupe` with `1/5/10px` keyboard stepping.
- **Full-Height Side Preview & Window/Sort Memory**: Full-height preview dock keeping the menu/search bar fixed, automatic window geometry persistence, last sort column/direction persistence, and Run History ranking boost.
- **Run as Administrator & Elevated Startup**: Added one-click elevation, elevated startup support, and expanded shortcut bindings (while removing conflicting `Ctrl+Shift+Q/W`).

## 修复 (Fixes)
- **Idle Trim Heap Corruption Fix**: Fixed `STATUS_HEAP_CORRUPTION` crashes during background idle memory trim.
- **Comprehensive Preview/List Repaint & Live Input Refresh Fixes**: Resolved panel expand/collapse ghosting, splitter drag artifacts, tooltip remnants, theme background erase issues, and a re-entrant `NM_CUSTOMDRAW` / `LVN_GETDISPINFOW` borrow loop that could freeze live typing refresh.
- **Non-Modal Update Status & Input Word Deletion**: Made update check status dialogs non-modal and added `Ctrl+Backspace` / `Ctrl+Delete` word deletion across search and dialog inputs.

## 增强 (Enhancements)
- **mimalloc v3 Allocator & Aggressive Desktop Memory Trim**: Adopted `mimalloc` with desktop purge/reclaim tuning, cleared sync/snapshot memory pins, reclaimed idle video/preview memory, and added default Git internal subdirectory exclusions.
- **Win32 Architecture Hardening**: Migrated subclassing to safe `SetWindowSubclass`, window states to `Rc<RefCell>`, and completed a broad FFI, COM, GDI, concurrency, and security hardening pass plus lazy-initialized fast Options loading.
