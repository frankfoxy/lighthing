<div align="center">

# Lighthing

**[English](README.md) | [简体中文](README_CN.md)**

[![Release](https://img.shields.io/badge/release-v0.5.2-10b981?style=flat-square)](https://github.com/frankfoxy/lighthing/releases)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64%20(Pure%20Win32)-0078d4?style=flat-square)](#why-lighthing--vs-everything)
[![Built with Rust](https://img.shields.io/badge/built%20with-Rust-dea584?style=flat-square)](Cargo.toml)
[![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-blue?style=flat-square)](LICENSE-MIT)

**Ultra-lightweight, open-source Windows file search engine built in Pure Rust + Native Win32.**  
Combines Everything-style instant UX, Zstd-3 block trigram pruning, live zero-admin sync, native Chinese Pinyin search, built-in code/media preview, hold-key translucent Shortcut OSD, and GitHub auto-updates — using **< 10 MiB private RAM** on **14.96 million files**.

<img src="docs/images/main-pinyin-search.png" alt="Lighthing v0.5.2 Dark UI with Chinese Pinyin Search" width="900" />

</div>

---

## Why Lighthing? (vs. Everything)

Lighthing keeps Everything's speed, query syntax, and familiar workflow — and removes its pain points around memory footprint, admin privileges, Pinyin search, file previews, keyboard ergonomics, and closed-source extensibility:

| Capability | **Lighthing v0.5.2** | **Everything 1.4 / 1.5** |
|---|---|---|
| **Private RAM on 14.96M NTFS Entries** | **8.5 – 9.3 MiB** (`Hybrid` mmap default) / **344.6 MiB** (`In-RAM`) | **1,116 – 1,248 MiB** (1.5 with folder size + fast sort) |
| **Warm Query Speed (`kernel32` / `fpga` / `ext:pdf`)** | **1.41 ms / 2.13 ms / 2.61 ms** | 64.40 ms / 81.59 ms / 39.59 ms |
| **Live Sync Without Admin Service** | **Zero-admin ReadDirectoryChangesW** + Burst Cooldown + Size Debounce + CRC32C WAL + `.bak` rollback | Requires elevated Windows Service (`Everything Service`) or UAC prompt for NTFS USN |
| **Chinese Pinyin & Initials Search** | **Built-in & zero-overhead** (`jgsj` -> `架构设计文档`, 0 B RAM until enabled with `Alt+Z`) | Requires third-party plugins / external forks |
| **Built-in File Preview Panel** | **Native multi-format preview**: syntax-highlighted code, Markdown/UTF-16/GBK, images, video/audio (`Alt+P`), Left/Bottom/Right dock, plus Windows Shell handler fallback | Relies mainly on external Windows Explorer preview handlers |
| **Shortcut Discovery (OSD)** | **Hold `Alt` / `Ctrl` Translucent OSD** at bottom edge (`10%–95%` opacity, default `33%`) | Manual memory or Options lookup |
| **Quick-Select & Smart Enter** | Dedicated **`Key` column** (`Alt+1..9/0` or `1..0/A..Z`), left-hand copy (`Alt+C/W/Q/E`), **Two-step Enter** jumps to highest Run Count match | Standard arrow navigation |
| **Double-Click `Path` Column** | **Opens parent folder directly** (default ON, matching top productivity workflow) | Configured manually / depends on version |
| **WSL2 Power Utilities** | **One-key WSL `/mnt/...` path copy** (`Alt+W`) & **Delete by WSL** with impact preview and safe `rmdir` guard | Not built-in |
| **Migration & Compatibility** | Imports **`Everything.ini`**, **`Run History.csv`**, and **`.efu` File Lists**; familiar **16-page grouped Options** | Native format only |
| **Self-Updating & Open Source** | **Built-in GitHub Auto-Updater** with top-bar badge, 3-category changelog dialog & atomic upgrade; **100% Open Source (MIT / Apache-2.0)** | Manual installer downloads; closed-source |

---

## Feature Showcase

### 1. Native Pinyin Search, Quick-Select `Key` Column & Compact Status Pills
Search Chinese filenames with full Pinyin, initials (`jgsj` -> `架构设计文档`), or mixed English tokens, see matched characters highlighted directly in CJK UTF-16 spans, and launch any top item instantly with `Alt+1..9/0`:

<div align="center">
  <img src="docs/images/main-pinyin-search.png" alt="Pinyin search highlighting and Key column" width="840" />
</div>

### 2. Built-in Syntax-Highlighted Code & Media Preview Panel (`Alt+P`)
Toggle an instant zero-jank preview pane on the Left, Bottom, or Right (`Ctrl+L` cycles dock side). Renders Rust, C/C++, Verilog/SystemVerilog, VHDL, Python, Markdown, configs, images, audio/video, or switches to native Windows Shell handlers (`Shell` button) for PDF / Office / SVG:

<div align="center">
  <img src="docs/images/preview-panel.png" alt="Built-in code preview panel" width="840" />
</div>

### 3. Bottom-Docked Translucent Hold-`Alt` / `Ctrl` Shortcut OSD
Hold `Alt`, `Ctrl`, `Alt+Shift`, or `Ctrl+Shift` for ~280 ms to peek all active custom keybindings at a glance. Anchored at the bottom edge with **33% customizable translucent glass** (configurable `10%–95%` or disabled in Options) so center search results remain completely unobstructed:

<div align="center">
  <img src="docs/images/shortcut-osd.png" alt="Hold-Alt translucent Shortcut OSD" width="840" />
</div>

### 4. Everything-Grouped 16-Page Options Dialog (`Ctrl+P`)
Clean dark/light native Win32 Options dialog organized into all 16 familiar categories (`General`, `UI`, `Home`, `Search`, `Results`, `Fonts & Colors`, `Preview`, `Context Menu`, `Keyboard`, `History`, `Indexes`, `NTFS`, `Folders`, `File Lists (.efu)`, `Exclude`, `Advanced`), with live `Apply` and `Everything.ini` import:

<div align="center">
  <img src="docs/images/options-dialog.png" alt="16-page Everything-grouped Options dialog" width="700" />
</div>

---

## Benchmark Summary (~14.96M Real NTFS Entries)

Measured in isolated processes on Windows x64 (Ryzen AI 9 HX 370, 64 GiB RAM, PCIe 4.0 NVMe SSD, **14,959,189** local NTFS entries across 5 volumes). See [docs/BENCHMARK.md](docs/BENCHMARK.md) for complete methodology, cold NVMe runs, and IPC numbers:

| Engine / Mode | Private RAM (MiB) | `kernel32` (ms) | `fpga` (ms) | `ext:pdf` (ms) | `ALL [Size DESC]` (ms) |
|---|---:|---:|---:|---:|---:|
| **Lighthing `Hybrid` (`SsdMmap`)** | **3.9 – 9.3** | **1.41** | **2.13** | **2.61** | **15.46** |
| **Lighthing `InMemory`** | **339.0 – 344.6** | **1.28** | **1.85** | **3.02** | **14.38** |
| Everything 1.5 (folder size + fast sort) | 1,116.2 – 1,248.2 | 64.40 | 81.59 | 39.59 | — |
| AllTheThings v0.21.1 | 4,339.3 | 100.65 | 107.59 | 92.49 | — |

Release binary footprint (`opt-level = 3`, thin LTO, stripped symbols):
- `lighthing-gui.exe`: **~2.0 MiB** (pure Win32 API, zero Electron / WebView2 / runtime deps)
- `lighthing-cli.exe`: **~2.7 MiB**
- Unified `.lthg` v1 index (14.96M entries, Zstd-3 blocks + trigram/ext index): **337.05 MiB** (6.35× basename compression)

---

## Built-in GitHub Auto-Updater

Lighthing automatically checks GitHub Releases (`frankfoxy/lighthing`) in the background (toggleable in **Options → General**, or triggered manually via **Help → Check for Updates...**) using Windows' native `WinHTTP` stack (zero extra binary bloat):
- Displays a clickable green badge (`↑ vX.Y.Z`) right-aligned on the top bar & window title whenever a newer version ships.
- Clicking the badge opens the **Software Update** dialog with release notes organized into **New Features (`新特性`)**, **Fixes (`修复`)**, and **Enhancements (`增强`)**.
- **Update Now** downloads the release binary with progress feedback, atomically swaps the executable, and restarts cleanly into the new version.

---

## Quick Start

### Option A: Download Release Binary
Grab `lighthing-gui.exe` or `lighthing-v0.5.2-windows-x64.zip` from [GitHub Releases](https://github.com/frankfoxy/lighthing/releases).

### Option B: Build from Source

```powershell
# Build all crates in release mode
cargo build --workspace --release

# Index folders without Administrator privileges:
.\target\release\lighthing-cli.exe index --dir D:\Projects --out "$env:LOCALAPPDATA\Lighthing\index.lthg"

# Or index full local NTFS volumes directly from MFT (requires Administrator):
.\target\release\lighthing-cli.exe index-ntfs --drives C,D --out "$env:LOCALAPPDATA\Lighthing\index.lthg"

# Launch the GUI (Hybrid mmap default, or pass --mode memory)
.\target\release\lighthing-gui.exe
```

If you are migrating from Everything:
- **Settings**: Open `Tools → Options → Import...` and select your `Everything.ini`.
- **Run History**: Run `History → Run History... → Import CSV...` to import Everything's `Run History.csv` sorting weights.
- **Offline File Lists**: Add any `.efu` archives in `Options → Indexes → File Lists`.

---

## Query Syntax & Default Shortcuts

### Search Modifiers & Syntax
- **Boolean**: space = `AND`, `|` = `OR`, `!` = `NOT`, `( ... )` grouping, `"exact phrase"`, `*` / `?` wildcards
- **Filters**: `ext:pdf;docx`, `path:src`, `file:`, `folder:`, `size:>10mb`, `size:1kb..5mb`, `dm:2026`, `dm:>2026-01-01`
- **Quick Search Macros** (menu / hotkeys): All, Folder, File, Audio, Compressed, Document, Executable, Image, Video, Code

### Default Keyboard Shortcuts (Customizable & Multi-Bindable)
| Shortcut | Action | Shortcut | Action |
|---|---|---|---|
| `Alt+Shift+Space` | Global Show / Hide window | `Alt+1..9 / Alt+0` | Quick-select & open top item 1..10 |
| `Alt+Z` | Toggle Chinese Pinyin search | `Alt+Enter` / `DblClk Path` | Open parent folder in Explorer |
| `Alt+P` / `Ctrl+L` | Toggle Preview Panel / Cycle dock | `Alt+C` / `Alt+Q` / `Alt+E` | Copy File / Full Path / Name |
| `Alt+W` / `Alt+T` | Copy WSL Path / Open Terminal | `Alt+B` | Live-switch `Hybrid` ↔ `In-RAM` |
| `Ctrl+P` / `F1` | Options (16 pages) / Shortcuts card | **Hold `Alt` / `Ctrl`** | Peek translucent **Shortcut OSD** |

---

## What's New in `v0.5.2`

- **Natural-Language Date Search**: Filter files with `today`, `yesterday`, `last week`, `今天`, `昨天`, `近3天`, `jintian`, `10/25`, or `10/20..10/25` anywhere in the query (toggleable via `Options → Search`).
- **Pro Image Preview, Minimap & Optical Circular Loupe**: Smooth zoom/pan, `Fit` / `1:1`, bird's-eye `Map` navigator, and optical circular `Loupe` with `1/5/10px` keyboard stepping.
- **Full-Height Side Preview & State Persistence**: Full-height dock layout with fixed menu/search bar, window geometry and last sort column/direction persistence, Run History ranking boost, plus Run as Administrator & elevated startup.
- **mimalloc v3 Tuning & Idle Memory Reclaim**: Desktop `mimalloc` purge/reclaim tuning, idle video/preview memory reclamation, sync/snapshot pin cleanup, and default Git internal subdirectory exclusions.
- **Win32 Hardening & Repaint/Refresh Fixes**: Migrated subclassing to `SetWindowSubclass` and window states to `Rc<RefCell>`, fixed idle-trim `STATUS_HEAP_CORRUPTION`, resolved preview/list ghosting and `NM_CUSTOMDRAW` re-entrancy freezes, and added `Ctrl+Backspace`/`Ctrl+Delete` word deletion.

See full history in [docs/RELEASE_NOTES.md](docs/RELEASE_NOTES.md) and architecture deep-dives in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

---

## Workspace Crates

- [`crates/lighthing-core`](crates/lighthing-core): `.lthg` columnar format, Zstd-3 blocks, trigram/ext/Pinyin engines, `.efu` parser, `DeltaOverlay`, `IndexWal`, and `HybridEngine`.
- [`crates/lighthing-ntfs`](crates/lighthing-ntfs): Zero-admin `ReadDirectoryChangesW` watcher with burst cooldown & write debounce, NTFS MFT enumerator, USN journal tailer, and directory walker.
- [`crates/lighthing-ipc`](crates/lighthing-ipc): Sub-3 ms Named Pipe IPC server & client.
- [`crates/lighthing-cli`](crates/lighthing-cli): Fast CLI (`index`, `index-ntfs`, `search`, `info`).
- [`crates/lighthing-gui`](crates/lighthing-gui): Pure Win32 virtual ListView desktop app, preview panel, layered OSD, 16-page Options, and GitHub auto-updater.

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) at your option.
