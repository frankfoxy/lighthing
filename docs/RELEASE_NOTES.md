# Lighthing v0.5.6 Release Notes

## 新特性 (New Features)
- **Out-of-Process Isolated OS Previewer Sandbox (`--preview-host`)**: Windows Shell `IPreviewHandler` COM hosting now runs inside a dedicated `--preview-host` sandbox child process managed by a non-blocking async supervisor, bound to a `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` Job Object with watchdog timeouts (`3.5s` load / `1.0s` op), instant `TerminateProcess` recovery, automatic fallback to Lighthing's built-in previewer, and a session CLSID circuit breaker (auto-trips after repeated timeouts with one-click Shell retry).
- **First-Run UAC Elevation for Ultra-Fast NTFS MFT Indexing (`--build-ntfs-index`)**: When installed or launched un-elevated without an existing `.lthg` index, Lighthing now automatically requests a single one-time UAC elevation to run an elevated headless `--build-ntfs-index` worker that reads all NTFS MFT volumes in seconds and captures initial USN Journal cursors — while staying immediately open for **APP Quick-Launcher** usage, or seamlessly falling back to parallel multi-core `WalkdirSource` if UAC is declined.
- **Live Scan Progress UI (Status Bar + Empty ListView Banner)**: Shows real-time rebuild stage (`Waiting for UAC...` / `Scanning NTFS MFT...` / `Building index...` / `Scanning folders...` / `Compacting...`), live scanned item count, and elapsed seconds in both the status bar and the centered empty ListView.

## 修复 (Fixes)
- **Complete UI Freeze Prevention for Hanging Shell Previewers**: Eliminated full-window freezes when opening, resizing, switching away from, or closing files whose OS `IPreviewHandler` hangs or crashes, and switched preview host geometry updates to non-blocking `SetWindowPos(..., SWP_ASYNCWINDOWPOS)` / `ShowWindowAsync`.
- **Slow First-Run Non-Elevated Indexing Fix**: Prevented standard-user first-run installs from silently stalling on single-subtree directory walks by prioritizing elevated MFT scans and adding live progress visibility.

## 增强 (Enhancements)
- **Work-Stealing Multi-Core `WalkdirSource` & Per-Buffer MFT Progress**: Replaced depth-1 directory fan-out in `WalkdirSource` with recursive work-stealing `rayon` parallel enumeration and `\\?\` extended-length path handling, and emitted per-buffer MFT read progress updates for smooth live counters.
- **Idle Sandbox Reclamation**: Automatically reclaims `--preview-host` COM extension memory after idle timeout or when hiding/closing the preview pane.
