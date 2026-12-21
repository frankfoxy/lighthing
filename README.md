<div align="center">

# Lighthing

**[English](README.md) | [简体中文](README_CN.md)**

[![Release](https://img.shields.io/badge/release-v0.6.0-10b981?style=flat-square)](https://github.com/frankfoxy/lighthing/releases)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64%20(Pure%20Win32)-0078d4?style=flat-square)](#why-lighthing--vs-everything)
[![Built with Rust](https://img.shields.io/badge/built%20with-Rust-dea584?style=flat-square)](Cargo.toml)
[![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-blue?style=flat-square)](LICENSE-MIT)

**Ultra-lightweight, open-source Windows file search engine & instant APP launcher built in Pure Rust + Native Win32.**  
Combines Everything-style millisecond search, an **Instant Bilingual APP Quick-Launcher (`Alt+Space` / `Alt+A`)**, **Thumbnail Grid view**, **Batch Rename (`Shift+F2`)**, **EFU File List Editor**, Zstd-3 block trigram pruning, live zero-admin sync with USN offline catchup, native Chinese Pinyin search, built-in code/media preview, hold-key translucent Shortcut OSD, a Windows x64 installer, and GitHub auto-updates — using **< 10 MiB private RAM** (`Hybrid` cold footprint) on **14.96 million files**.

<img src="docs/images/main-pinyin-search.png" alt="Lighthing v0.6.0 Dark UI with Chinese Pinyin Search" width="900" />

</div>

---

## Why Lighthing? (vs. Everything)

Lighthing keeps Everything's speed, query syntax, and familiar workflow — and removes its pain points around memory footprint, application launching, admin privileges, Pinyin search, batch file tooling, file previews, keyboard ergonomics, and closed-source extensibility:

| Capability | **Lighthing v0.6.0** | **Everything 1.4 / 1.5** |
|---|---|---|
| **Private RAM on 14.96M NTFS Entries** | **8.5 – 9.3 MiB** (`Hybrid` mmap cold) / **344.6 MiB** (`In-RAM`), multi-thread `mimalloc` idle trim | **1,116 – 1,248 MiB** (1.5 with folder size + fast sort) |
| **Warm Query Speed (`kernel32` / `fpga` / `ext:pdf`)** | **1.41 ms / 2.13 ms / 2.61 ms** | 64.40 ms / 81.59 ms / 39.59 ms |
| **Instant APP Quick-Launcher (`Alt+Space` / `Alt+A`)** | **Built-in**: 9 Windows app sources + live NTFS portable `.exe`/`.bat`/`.cmd` supplement, bilingual aliases, Pinyin/acronym/fuzzy match & Run Count ranking | File search only — no dedicated UWP/Start Menu/alias APP launcher |
| **Live Sync & Offline Catchup** | **Zero-admin `ReadDirectoryChangesW`** + **USN offline catchup**, Burst Cooldown, Size Debounce, CRC32C WAL & `.bak` rollback | Requires elevated Windows Service (`Everything Service`) or UAC prompt for NTFS USN |
| **Chinese Pinyin & Initials Search** | **Built-in & zero-overhead** (`jgsj` -> `架构设计文档`, lazy-loaded on demand) | Requires third-party plugins / external forks |
| **Built-in File Preview & Thumbnail Grid** | **Native multi-format preview** (`Alt+Shift+Q` / `Alt+Shift+E` dock, circular pixel Loupe, Minimap, video/audio, Shell handler) + **Thumbnail Grid** (`Ctrl+Wheel` zoom) | Thumbnail view in 1.5; previews rely mainly on external Explorer handlers |
| **Shortcut Discovery (OSD)** | **Hold `Alt` / `Ctrl` Translucent OSD** at bottom edge (`10%–95%` opacity, default `33%`) | Manual memory or Options lookup |
| **Power File Tooling** | **`Batch Rename` (`Shift+F2`)** with regex/templates & two-phase cycle swap, **`.efu` Editor**, **WSL2 `/mnt/...` copy & safe WSL delete** | Multi-file renamer & standalone EFU editor (no native WSL workflows) |
| **Quick-Select & Smart Enter** | Dedicated **`Key` column** (`Alt+1..9/0`), left-hand copy/filter chords, **Two-step Enter** jumps to highest Run Count match | Standard arrow navigation |
| **Migration & 17-Page Options** | Imports **`Everything.ini`**, **`Run History.csv`**, and **`.efu` File Lists**; familiar **17-page grouped Options** including `APP Launcher` | Native format only |
| **Installer, Self-Updater & Open Source** | Official **Windows x64 Installer** + portable ZIP + built-in **GitHub Auto-Updater** (`WinHTTP`, 3-category changelog, atomic swap); **100% Open Source (MIT / Apache-2.0)** | Manual installer downloads; closed-source |

---

## Feature Showcase

### 1. Instant Bilingual APP Quick-Launcher (`Alt+Space` / `Alt+A`)
Turn Lighthing into an Everything-speed application launcher without running a separate tool like Flow Launcher or PowerToys Run:
- **Instant Global Invocation**: Press **`Alt+Space`** anywhere in Windows to pop open Lighthing directly in **APP mode** (launching an item auto-hides the window back to background), or press **`Alt+A`** inside Lighthing to toggle the `APP` filter pill. Pressing Enter with an empty query can browse installed apps immediately, while **Run Count** sorting + two-step Enter keeps your most-used tools at the top.
- **9 Windows Discovery Sources + Live NTFS Portable Supplement**: Scans **Microsoft Store / UWP apps** (via `Shell:AppsFolder` AUMID), **Start Menu** (resolving localized `.lnk` / `desktop.ini` names), **Taskbar Pins**, **Desktop**, Registry **`App Paths`**, **`Uninstall`** metadata, **`MuiCache`**, **`PCA Store`**, **Windows System Tools** (`cmd`, `regedit`, `taskmgr`, `.msc`, etc.), and **Run History** — then **supplements matching portable `.exe` / `.bat` / `.cmd` tools directly from Lighthing's live NTFS index**, automatically preserving versioned filenames (e.g. `demo_v2.1.4`) and filtering noisy helpers or Linux/U-Boot Kbuild `.*.cmd` build artifacts.
- **Bilingual Chinese–English Aliases, Pinyin & Fuzzy Matching**:
  - Uses an editable `%LOCALAPPDATA%\Lighthing\app_aliases.ini` rule file (`Options → APP Launcher → Edit App Aliases` or press **`F5`** in APP mode to reload live) so **`wx` / `weixin` / `微信`**, **`jsq` / `calc` / `计算器`**, **`vsc` / `code` / `代码编辑器`**, or **`fy` / `翻译`** all find and highlight the target app.
  - Supports **full Chinese Pinyin**, **Pinyin initials** (`txhy` → `腾讯会议`), **CamelCase / multi-word acronyms** (`vsc` → `Visual Studio Code`), **typo-tolerant fuzzy matching**, and smart 2-character noise suppression so short inputs stay razor sharp.
- **Non-Blocking Async Icons & Full Customization**: Extracts PE/Shell/UWP icons asynchronously off the UI thread so typing stays 0-jank, and lets you tune extensions, custom exclude wildcards, supplement cap (`32–2000`, default `512`), Run Count priority, and script extension visibility in **Options → APP Launcher**.

### 2. Native Pinyin Search, Quick-Select `Key` Column & Compact Status Pills
Search Chinese filenames with full Pinyin, initials (`jgsj` -> `架构设计文档`), natural-language dates (`today`, `yesterday`, `今天`, `近3天`, `10/25`), or mixed English tokens, see matched characters highlighted directly in CJK UTF-16 spans, and launch any top item instantly with `Alt+1..9/0`:

<div align="center">
  <img src="docs/images/main-pinyin-search.png" alt="Pinyin search highlighting and Key column" width="840" />
</div>

### 3. Built-in Syntax-Highlighted Code, Media Preview & Pixel Loupe (`Alt+Shift+Q`)
Toggle an instant zero-jank preview pane on the Left, Bottom, or Right (`Alt+Shift+E` cycles dock side). Renders Rust, C/C++, Verilog/SystemVerilog, VHDL, Python, Markdown, configs, zoomed images & **interactive videos** (cursor-anchored wheel zoom up to `64×`, 4-way drag/`WASD`/arrow pan, top-right **Minimap** via `Shift+M`, `,`/`.` frame step, and **Optical Circular Loupe**), audio, or switches to native Windows Shell handlers (`Shell` button) for PDF / Office / SVG. Open any video or image from Explorer / Directory Opus via **"Open With"**, Default Apps, or **"Preview in Lighthing"** to jump straight into `parent:"<dir>"` quick folder browsing:

<div align="center">
  <img src="docs/images/preview-panel.png" alt="Built-in code preview panel" width="840" />
</div>

### 4. Bottom-Docked Translucent Hold-`Alt` / `Ctrl` Shortcut OSD
Hold `Alt`, `Ctrl`, `Alt+Shift`, or `Ctrl+Shift` for ~280 ms to peek all active custom keybindings at a glance. Anchored at the bottom edge with **33% customizable translucent glass** (configurable `10%–95%` or disabled in Options) so center search results remain completely unobstructed:

<div align="center">
  <img src="docs/images/shortcut-osd.png" alt="Hold-Alt translucent Shortcut OSD" width="840" />
</div>

### 5. Everything-Grouped 17-Page Options Dialog (`Ctrl+P`)
Clean dark/light native Win32 Options dialog organized into all 17 categories (`General`, `UI`, `Home`, `Search`, `Results`, **`APP Launcher`**, `Fonts & Colors`, `Preview`, `Context Menu`, `Keyboard`, `History`, `Indexes`, `NTFS`, `Folders`, `File Lists (.efu)`, `Exclude`, `Advanced`), with live `Apply` and `Everything.ini` import:

<div align="center">
  <img src="docs/images/options-dialog.png" alt="Everything-grouped Options dialog" width="700" />
</div>

### 6. Thumbnail Grid, 10 Columns, Batch Rename (`Shift+F2`), EFU Editor & Offline USN Catchup
- **Thumbnail Grid View & 10 Columns**: Switch between Details and Virtual Thumbnail Grid (`Ctrl+Wheel` zoom `72–280 px`, 256-entry LRU cache with idle memory reclaim) and toggle/reorder 10 columns (`Name`, `Key`, `Size`, `Date Modified`, `Path`, `Extension`, `Date Created`, `Run Count`, `Type`, `Attributes`).
- **Batch Rename (`Shift+F2`)**: Live old→new preview table supporting literal/regex Find & Replace, template placeholders (`%1`, `%e`, `%f`, `%n`, `%03n`), case conversion, duplicate/illegal-name validation, and two-phase temporary renaming for cycle swaps and case-only renames.
- **Built-in `.efu` File List Editor**: Create, open, scan folders into, filter, edit, and export Everything-compatible `.efu` CSV snapshots (`Tools → File List Editor...`).
- **NTFS USN Offline Catchup & Active RAM Trim**: Automatically catches up offline filesystem changes on startup via USN journal cursor tracking and directory checksum reconciliation, while multi-thread `mimalloc` reclamation and lazy asset loading trim active GUI private RAM by **~42%** (`~58.7 MiB` vs `~100.8–104.2 MiB` pre-optimization in active multi-panel workloads, preserving `3.9–9.3 MiB` `Hybrid` cold footprint).

---

## Benchmark Summary (~14.96M Real NTFS Entries)

Measured in isolated processes on Windows x64 (Ryzen AI 9 HX 370, 64 GiB RAM, PCIe 4.0 NVMe SSD, **14,959,189** local NTFS entries across 5 volumes). See [docs/BENCHMARK.md](docs/BENCHMARK.md) for complete methodology, cold NVMe runs, and IPC numbers:

| Engine / Mode | Private RAM (MiB) | `kernel32` (ms) | `fpga` (ms) | `ext:pdf` (ms) | `ALL [Size DESC]` (ms) |
|---|---:|---:|---:|---:|---:|
| **Lighthing `Hybrid` (`SsdMmap`)** | **3.9 – 9.3** | **1.41** | **2.13** | **2.61** | **15.46** |
| **Lighthing `InMemory`** | **339.0 – 344.6** | **1.28** | **1.85** | **3.02** | **14.38** |
| Everything 1.5 (folder size + fast sort) | 1,116.2 – 1,248.2 | 64.40 | 81.59 | 39.59 | — |
| AllTheThings v0.21.1 | 4,339.3 | 100.65 | 107.59 | 92.49 | — |

Release binary & package footprint (`opt-level = 3`, thin LTO, stripped symbols):
- `lighthing-v0.6.0-windows-x64-setup.exe`: **4.49 MiB** (Inno Setup 6 LZMA2 solid installer containing GUI + CLI + docs)
- `lighthing-gui.exe`: **7.87 MiB** (pure Win32 API with embedded Pinyin dictionary, `mimalloc`, `zstd`, built-in & sandboxed previewers, and APP Launcher; zero Electron / WebView2 / runtime deps)
- `lighthing-cli.exe`: **3.56 MiB**
- Unified `.lthg` v1 index (14.96M entries, Zstd-3 blocks + trigram/ext index): **337.05 MiB** (6.35× basename compression)

---

## Built-in GitHub Auto-Updater

Lighthing automatically checks GitHub Releases (`frankfoxy/lighthing`) on startup and on a **configurable periodic schedule** (default **every 6 hours**, configurable in **Options → General** as Startup only / 1h / 6h / 12h / 24h, plus a **Check Now** button, 30-min error retry, and wake-from-sleep catch-up; toggleable or triggered manually via **Help → Check for Updates...**) using Windows' native `WinHTTP` stack (zero extra binary bloat):
- Highlights the Windows 11 title bar & border with a native emerald-slate / mint **colored title bar update accent** (`DwmSetWindowAttribute`) alongside a bilingual title notice (`↑ Update vX.Y.Z Available`) and a **vertical emerald gradient clickable badge pill** with glowing indicator dot on the top menu bar (or search row when hidden).
- Clicking the badge opens the **Software Update** dialog with release notes organized into **New Features (`新特性`)**, **Fixes (`修复`)**, and **Enhancements (`增强`)**.
- **Update Now** downloads the release binary (`lighthing-gui.exe` / ZIP archive, skipping setup installers) with progress feedback, atomically swaps the executable, and restarts cleanly into the new version.

---

## Quick Start

### Option A: Windows Installer or Portable Release
1. **Windows x64 Installer (Recommended)**: Download **`lighthing-v0.6.0-windows-x64-setup.exe`** from [GitHub Releases](https://github.com/frankfoxy/lighthing/releases).
   - **Zero-friction fast first launch**: Opens immediately after installation with no missing-index popup — triggers a single optional UAC elevation for seconds-fast NTFS MFT indexing (with live item-count & stage progress in both the status bar and ListView, or seamless multi-core work-stealing folder scan if UAC is declined) while the APP Quick-Launcher works immediately.
   - Defaults to per-user install (`%LOCALAPPDATA%\Programs\Lighthing`) with **zero UAC prompt** so built-in GitHub self-updates remain seamless, while allowing all-users `Program Files` selection in the setup dialog.
   - Offers optional Start Menu & Desktop shortcuts, Explorer folder context menu (`Search with Lighthing...`), **Open With / Default Apps** registration and `"Preview in Lighthing"` right-click menu for 24 video & image formats, logon autostart (`--minimized`), and `PATH` registration for `lighthing-cli`.
2. **Portable / Standalone**: Grab **`lighthing-v0.6.0-windows-x64.zip`** (`lighthing-gui.exe` + `lighthing-cli.exe`) or standalone **`lighthing-gui.exe`**.

### Option B: Build from Source

```powershell
# Build all crates in release mode
cargo build --workspace --release

# Build the Windows Inno Setup installer into .\dist\
.\packaging\windows\build-installer.ps1 -Version 0.6.0 -Tag v0.6.0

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
- **Offline File Lists**: Add or create `.efu` archives in `Tools → File List Editor...` or `Options → Indexes → File Lists`.

---

## Query Syntax & Default Shortcuts

### Search Modifiers & Syntax
- **Boolean**: space = `AND`, `|` = `OR`, `!` = `NOT`, `( ... )` grouping, `"exact phrase"`, `*` / `?` wildcards
- **Filters & Dates**: `ext:pdf;docx`, `path:src`, `parent:"D:\My Videos"`, `file:`, `folder:`, `size:>10mb`, `size:1kb..5mb`, `dm:2026`, `dm:>2026-01-01`, plus natural dates (`today`, `yesterday`, `last week`, `今天`, `近3天`, `jintian`, `10/25`, `10/20..10/25`)
- **Quick Search Macros** (`Search` menu / hotkeys): All, **APP (Application)**, Folder, File, Audio, Compressed, Document, Executable, Image, Video, Code, Work

### Default Keyboard Shortcuts (Customizable & Multi-Bindable)
| Shortcut | Action | Shortcut | Action |
|---|---|---|---|
| `Alt+Space` | Global **APP Quick-Launcher** hotkey | `Alt+Shift+Space` | Global Show / Hide main window |
| `Alt+A` / `Alt+F` / `Alt+V` / `Alt+D` | Toggle **APP** / Folder / Media / Work filter | `Alt+1..9 / Alt+0` | Quick-select & open top item 1..10 |
| `Alt+Z` | Toggle Chinese Pinyin search (default ON) | `Ctrl+Enter` / `DblClk Path` | Open parent folder in Explorer |
| `Alt+Shift+Q` / `Alt+Shift+E` | Toggle Preview Panel / Cycle dock side | `Ctrl+C` / `Ctrl+Shift+C` / `Ctrl+Alt+C` | Copy File / Full Path / File Name |
| `Alt+Shift+C` / `Alt+Shift+D` | Copy WSL `/mnt/...` path / Delete by WSL | `Ctrl+Shift+T` / `Shift+F2` | Open Terminal / **Batch Rename** |
| `Ctrl+P` / `Alt+B` / `F1` | Options (17 pages) / `Hybrid` ↔ `In-RAM` / Shortcuts | **Hold `Alt` / `Ctrl`** | Peek translucent **Shortcut OSD** |

---

## What's New in `v0.6.0`

- **Interactive Video Preview Zoom, 4-Way Pan & Top-Right Minimap**: Video preview now shares the full image viewport engine — cursor-anchored wheel zoom up to `64×`, 4-way drag / `W/A/S/D` / arrow panning, persistent zoom/pan across playback frames, top-right bird's-eye minimap (`Shift+M`), `[Loupe] [1:1] [Fit] [Map]` pills, double-click `Fit ↔ 1:1`, `,`/`.` frame stepping, `2048px` decode clamp, `32 MiB` frame history budget, and `.webp` image preview support.
- **Explorer "Open With", Default Apps & `parent:` Media Quick-Browse**: Registers Lighthing for 24 video & image formats (14 video + 10 image) in HKCU `"Open With"`, Windows Default Apps, and optional `"Preview in Lighthing"` right-click menu (configurable in `Options → General` & installer). Opening media files hands off via cross-UIPI `WM_COPYDATA` (no UAC), filters directly to `parent:"<dir>"` via zero-Zstd `DirTable::find_exact_dir_ids` + delta overlay, selects the target, and opens preview for instant `↑`/`↓` browsing. Includes self-default-handler launch loop protection.
- **UIA Screen-Recorder Freeze Fix, Unified Viewport Pinning & Tray Recovery**: Adds a zero-child `IRawElementProviderSimple` (`uia.rs`) to stop UIA screen recorders from enumerating 250k+ rows, unifies live auto-follow (`top == 0 && !selected`) vs scrollbar-only frozen updates (`top > 0 || selected`), and auto-recovers the tray icon on `TaskbarCreated` Explorer restarts.
- **v0.5.8 & Earlier Highlights Included**: Selection-anchored zero-flicker updates, scheduled auto-update checking with colored Windows 11 title bar accent, out-of-process OS Previewer Sandbox (`--preview-host`), first-run UAC NTFS MFT indexing, Instant Bilingual **APP Quick-Launcher** (`Alt+Space` / `Alt+A`), **Thumbnail Grid View**, **Batch Rename (`Shift+F2`)**, **Built-in EFU Editor**, and ~42% active GUI RAM reduction.

See full history in [docs/RELEASE_NOTES.md](docs/RELEASE_NOTES.md) and architecture deep-dives in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

---

## Workspace Crates

- [`crates/lighthing-core`](crates/lighthing-core): `.lthg` columnar format, Zstd-3 blocks, trigram/ext/Pinyin/natural-date engines, `.efu` reader/writer, `DeltaOverlay`, `IndexWal`, and `HybridEngine`.
- [`crates/lighthing-ntfs`](crates/lighthing-ntfs): Zero-admin `ReadDirectoryChangesW` watcher with burst cooldown & write debounce, NTFS MFT enumerator, USN journal tailer & offline catchup, and directory walker.
- [`crates/lighthing-ipc`](crates/lighthing-ipc): Sub-3 ms Named Pipe IPC server & client.
- [`crates/lighthing-cli`](crates/lighthing-cli): Fast CLI (`index`, `index-ntfs`, `search`, `info`).
- [`crates/lighthing-gui`](crates/lighthing-gui): Pure Win32 virtual ListView & Thumbnail Grid app, APP Quick-Launcher, Batch Rename, EFU Editor, preview/loupe panel, layered OSD, 17-page Options, and GitHub auto-updater.
- [`packaging/windows`](packaging/windows): Inno Setup 6 script (`lighthing.iss`) and automated PowerShell packaging helper (`build-installer.ps1`).

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) at your option.
