# Lighthing v0.5.7 Release Notes

## 新特性 (New Features)
- **Periodic Scheduled Auto-Update Checking**: Upgraded update checks from startup-only to a configurable periodic scheduler (`update_check_interval_hours`, default **6 hours**). In **Options → General**, you can choose **Startup only**, **Every 1 hour**, **Every 6 hours (Recommended)**, **Every 12 hours**, or **Every 24 hours**, or trigger an immediate check via the new **Check Now** button.
- **Colored Windows 11 Title Bar Update Accent (`DwmSetWindowAttribute`)**: When a new version is available, Lighthing natively accents the window title bar and border (`DWMWA_CAPTION_COLOR`, `DWMWA_TEXT_COLOR`, `DWMWA_BORDER_COLOR`) with deep emerald-slate (`#0F2D24`) + luminous mint (`#6EE7B7`) in Dark mode and soft mint (`#DCFCE7`) + forest emerald (`#15803D`) in Light mode (gracefully ignored on Windows 10 and automatically restored to `DWMWA_COLOR_DEFAULT` once up to date).
- **Rich Bilingual Title Banner & Upgraded Emerald Gradient Pill**: Displays `•  ↑ Update {tag} Available` / `•  ↑ 发现新版本 {tag}（可更新）` directly in the window title, paired with a vertical emerald gradient clickable update pill featuring a glowing indicator dot, bold typography, and hand-pointer hover cursor.

## 修复 (Fixes)
- **Language-Switch Title Refresh & Sleep/Wake Missed-Check Catch-Up**: Switching languages immediately re-translates the title-bar update banner, transient update check failures automatically retry in **30 minutes**, and activating the main window after system sleep catches up any overdue scheduled check.

## 增强 (Enhancements)
- **System Tray Update Tooltip & Search-Bar Fallback Polish**: The tray hover tooltip appends `· ↑ {tag}` when an update is ready, and hiding the top menu bar keeps the upgraded clickable gradient update pill aligned cleanly beside the search box.
