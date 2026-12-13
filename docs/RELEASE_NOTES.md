# Lighthing v0.5.5 Release Notes

## 新特性 (New Features)
- **Zero-Friction First-Run Silent Auto-Scan**: On first launch (such as right after finishing the Windows Installer wizard) when no `.lthg` index exists yet, Lighthing now immediately bootstraps `%LOCALAPPDATA%\Lighthing\index.lthg`, opens the main UI without any file-picker or warning dialog (with the **APP Quick-Launcher** ready right away), and silently starts full-disk background indexing (fast NTFS MFT direct read when elevated, or zero-admin parallel scan for standard users) with live status bar progress and seamless hot-swap on completion.

## 修复 (Fixes)
- **Elevated Startup Task 72-Hour & Battery Auto-Termination Fix**: Switched `\LighthingStartup` Task Scheduler registration from `schtasks /Create` CLI defaults to explicit Task Scheduler v1.2 UTF-16LE XML with `<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>`, `<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>`, `<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>`, `<StopOnIdleEnd>false</StopOnIdleEnd>`, and `<Priority>5</Priority>`, preventing Windows Task Scheduler from terminating Lighthing after 72 hours (`0x41306`) or when switching to laptop battery power.
- **Automatic Silent Self-Heal for Existing Elevated Startup Tasks**: Elevated single-instance launches now automatically inspect `\LighthingStartup` in the background and silently repair legacy tasks that still carry the 72-hour execution timeout or battery-stop flags (zero UAC prompt, preserving the existing executable path).

## 增强 (Enhancements)
- **Clean Empty-Index Startup & Interrupted-Scan Resume**: Guarded `run_startup_catchup` against running unnecessary offline diffing on a 0-entry bootstrap index, and ensured an interrupted initial scan automatically resumes silently on the next launch.
