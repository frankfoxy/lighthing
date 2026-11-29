# Lighthing v0.5.0 Release Notes

## 新特性 (New Features)
- **GitHub Auto-Updater & Title-Bar Release Badge**: Automatically checks GitHub Releases (`frankfoxy/lighthing`) in the background (configurable in Options → General) and shows a clickable green pill badge (`↑ vX.Y.Z`) right-aligned on the top bar and window title when a newer version is available.
- **Categorized Update Dialog & One-Click Atomic Upgrade**: Clicking the update badge opens a themed update dialog with release notes grouped into **新特性 (New Features)**, **修复 (Fixes)**, and **增强 (Enhancements)**, download progress bar, and automatic executable swap + clean single-instance restart.
- **16-Page Everything-Compatible Options Dialog**: Redesigned Options (`Tools → Options`) into 16 structured categories matching Everything (`General`, `UI`, `Home`, `Search`, `Results`, `Fonts & Colors`, `Preview`, `Context Menu`, `Keyboard`, `History`, `Indexes`, `NTFS`, `Folders`, `File Lists`, `Exclude`, `Advanced`) with live Apply and dark/light theming.
- **Hold-Alt/Ctrl Translucent Shortcut OSD**: Holding `Alt` / `Ctrl` / `Alt+Shift` / `Ctrl+Shift` reveals a bottom-docked floating shortcut HUD with configurable enable toggle and glass opacity slider (`10%–95%`, default `33%`).
- **Everything `.efu` File Lists & NTFS/Folder Synchronization**: Load static/offline `.efu` file lists alongside live NTFS drives, pick monitored NTFS volumes interactively, configure periodic custom folder rescans, import `Everything.ini` & `Run History.csv`, and customize fonts and 8 core UI/highlight colors.

## 修复 (Fixes)
- **Double-Click Path Column Opens Parent Folder**: Double-clicking inside the `Path` column (`LVM_SUBITEMHITTEST`) opens the parent directory directly in Explorer (enabled by default and toggleable in Options → Results).
- **Bottom-Edge OSD Placement & Crisp Translucent Border**: Anchored the Shortcut OSD near the bottom of the main window with layered premultiplied alpha border rendering so active search results in the center are never obscured.
- **Consistent Context Menu & Run Count Management**: Added configurable Context Menu item visibility (`Show` / `Shift-Only` / `Hide`) and the `Set Run Count...` action dialog.

## 增强 (Enhancements)
- **Zero-Bloat Native WinHTTP Client**: Implemented HTTPS release checks and streaming binary downloads using Windows `winhttp.dll` with automatic system proxy support and zero external HTTP crate dependencies.
- **Multi-Shortcut Command Bindings**: Options → Keyboard supports `+ Add` to bind multiple key chords per command cleanly while filtering and searching commands.
- **Bilingual Homepage & Verified Benchmarks Showcase**: Updated `README.md` and `README_CN.md` with Everything comparisons, live v0.5.0 feature screenshots, and 14.96M NTFS entry benchmark metrics.
