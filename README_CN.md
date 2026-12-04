<div align="center">

# Lighthing

**[English](README.md) | [简体中文](README_CN.md)**

[![Release](https://img.shields.io/badge/release-v0.5.2-10b981?style=flat-square)](https://github.com/frankfoxy/lighthing/releases)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64%20(Pure%20Win32)-0078d4?style=flat-square)](#为什么选择-lighthing对比-everything)
[![Built with Rust](https://img.shields.io/badge/built%20with-Rust-dea584?style=flat-square)](Cargo.toml)
[![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-blue?style=flat-square)](LICENSE-MIT)

**使用 Rust + 原生 Win32 API 从零构建的超轻量、超低内存 Windows 实时文件搜索引擎。**  
保留 Everything 般的毫秒级交互与语法，融合 Zstd-3 块级 Trigram 剪枝、**免管理员实时同步**、**原生中文拼音首字母搜索**、内置代码/媒体预览、长按透明快捷键浮层（OSD）与 GitHub 自动更新——在 **1,496 万** 本地 NTFS 条目下，Hybrid 模式私有内存仅 **8.5–9.3 MiB**。

<img src="docs/images/main-pinyin-search.png" alt="Lighthing v0.5.2 中文拼音首字母高亮检索" width="900" />

</div>

---

## 为什么选择 Lighthing？（对比 Everything）

Lighthing 在兼容 Everything 查询语法、配置项与使用习惯的基础上，专门解决了大索引内存占用、权限门槛、中文检索与高阶键盘效率痛点：

| 对比维度 | **Lighthing v0.5.2** | **Everything 1.4 / 1.5** |
|---|---|---|
| **1,496 万条目的私有内存占用** | **`Hybrid` 默认 mmap 模式仅 8.5 – 9.3 MiB** / `In-RAM` 模式 **344.6 MiB** | **1,116 – 1,248 MiB**（开启文件夹大小 + 快速排序时） |
| **热查询延迟 (`kernel32` / `fpga` / `ext:pdf`)** | **1.41 ms / 2.13 ms / 2.61 ms** | 64.40 ms / 81.59 ms / 39.59 ms |
| **免管理员实时自动更新索引** | **无需 UAC / 系统服务**：内置高频增删冷却（Burst Cooldown）、写入大小防抖与 CRC32C WAL 崩溃日志 | NTFS USN 监控通常依赖管理员权限或额外安装的后台 Service |
| **中文拼音与首字母混搜** | **原生内置且按需懒加载**：未启用时占 0 字节，开启 `Alt+Z` 后输入 `jgsj` 秒中 `架构设计文档` 并精准高亮汉字 | 需依赖第三方插件或非官方魔改版 |
| **内置极速文件预览面板** | **开箱即用**：代码语法高亮（Rust/C/Verilog/Python 等）、Markdown/UTF-16/GBK、图片、音视频（`Alt+P`），支持左/下/右停靠并兼容系统 Shell 扩展 | 主要依赖第三方 Windows Explorer 预览程序 |
| **透明快捷键导航浮层 (OSD)** | **长按 `Alt` / `Ctrl` 自动在底部弹出半透明导航浮层**（10%–95% 不透明度可调，默认 33%），不遮挡屏幕中心搜索结果 | 需记忆快捷键或翻找设置面板 |
| **左手快捷键与智能选中体验** | 专属 **`Key` 快选列**（`Alt+1..9/0` 或 `1..0/A..Z`）、左手复制（`Alt+C/W/Q/E`）、**两段式回车**自动定位最高运行热度条目 | 常规方向键逐行选择 |
| **双击 `Path` 路径列动作** | **默认直接打开所在父目录**（支持在设置中自由切换） | 需额外调整设置或因版本而异 |
| **WSL2 原生开发工作流** | 一键复制 `/mnt/...` 路径（`Alt+W`）、安全高效的 **通过 WSL 强制删除**弹窗（带影响统计与 `rmdir` 安全防护） | 无原生内置支持 |
| **平滑迁移与 16 页分组设置** | 支持直接导入 **`Everything.ini`**、**`Run History.csv`** 与 **`.efu` 文件列表**；完全对标 Everything 分组的 **16 页设置面板** | 仅支持自有格式 |
| **自动更新与开源生态** | **内置 GitHub 自动更新**：顶栏实时更新徽章 + 新特性/修复/增强三分类变更弹窗 + 一键无感替换重启；**完全开源（MIT / Apache-2.0）** | 手动下载安装包升级，闭源 |

---

## 核心功能实机展示

### 1. 原生拼音混搜、快选键列（Key）与热键两段回车
输入拼音首字母 `jgsj` 即刻命中 `架构设计_搜索引擎核心.md`、`结构数据格式规范_lthg.md` 等中文文档并高亮匹配汉字；左侧 `Key` 列配合 `Alt+1..9/0` 单手秒开目标文件：

<div align="center">
  <img src="docs/images/main-pinyin-search.png" alt="中文拼音搜索与 Key 快选列" width="840" />
</div>

### 2. 内置语法高亮代码与多媒体预览面板（`Alt+P`）
支持左侧、底部、右侧三种停靠位置（`Ctrl+L` 循环切换）。自动识别源代码、文本编码（UTF-8 / UTF-16 / GBK）、图片与音视频文件，也可一键切换 Windows 系统 Shell 预览扩展查看 PDF / Office / SVG：

<div align="center">
  <img src="docs/images/preview-panel.png" alt="内置代码与媒体预览面板" width="840" />
</div>

### 3. 底部停靠 33% 半透明长按快捷键导航（OSD）
按住 `Alt`、`Ctrl`、`Alt+Shift` 或 `Ctrl+Shift` 约 280 ms 即可在窗口底部边缘呼出半透明快捷键导览面板，自带自定义热键实时同步与文字描边，绝不遮挡屏幕中间正在查看的文件列表；可在设置中开关或调节 10%–95% 不透明度：

<div align="center">
  <img src="docs/images/shortcut-osd.png" alt="长按 Alt 呼出 33% 半透明底部快捷键 OSD" width="840" />
</div>

### 4. 对标 Everything 分组的 16 页原生选项设置面板（`Ctrl+P`）
覆盖 `常规`、`界面与浮层`、`主页默认`、`搜索行为`、`搜索结果`、`字体与颜色`、`预览面板`、`右键菜单`、`快捷键与热键`、`历史记录`、`索引`、`NTFS 卷`、`自定义目录`、`文件列表 (EFU)`、`排除规则` 与 `高级/同步节流`，支持实时应用与一键导入 `Everything.ini`：

<div align="center">
  <img src="docs/images/options-dialog.png" alt="16 页分组设置对话框" width="700" />
</div>

---

## 性能基准测试报告（1,496 万真实 NTFS 条目）

测试环境：Windows x64（AMD Ryzen AI 9 HX 370，64 GiB 内存，PCIe 4.0 NVMe SSD，横跨 5 个卷共 **14,959,189** 条本地 NTFS 记录）。详细冷盘/热盘与 Named Pipe IPC 数据见 [docs/BENCHMARK.md](docs/BENCHMARK.md)：

| 检索引擎 / 存储模式 | 私有内存 (MiB) | `kernel32` (ms) | `fpga` (ms) | `ext:pdf` (ms) | `全量按大小倒排` (ms) |
|---|---:|---:|---:|---:|---:|
| **Lighthing `Hybrid` (`SsdMmap`)** | **3.9 – 9.3** | **1.41** | **2.13** | **2.61** | **15.46** |
| **Lighthing `InMemory`** | **339.0 – 344.6** | **1.28** | **1.85** | **3.02** | **14.38** |
| Everything 1.5（文件夹大小 + 快速排序） | 1,116.2 – 1,248.2 | 64.40 | 81.59 | 39.59 | — |
| AllTheThings v0.21.1 | 4,339.3 | 100.65 | 107.59 | 92.49 | — |

Release 产物体积（`opt-level = 3`，Thin LTO，去符号）：
- `lighthing-gui.exe`：**~2.0 MiB**（纯 Win32 原生界面，无 Electron / WebView2 依赖）
- `lighthing-cli.exe`：**~2.7 MiB**
- 统一 `.lthg` v1 索引文件（1,496 万条目，Zstd-3 块压缩 6.35× + Trigram/扩展名索引）：**337.05 MiB**

---

## 内置 GitHub 自动更新

Lighthing 直接使用 Windows 原生 `WinHTTP` 网络栈在后台自动检查 GitHub Releases（`frankfoxy/lighthing`，无任何第三方 HTTP 库膨胀，可在 `选项 -> 常规` 中开启或关闭，或点击 `帮助 -> 检查更新...`）：
- **顶栏更新标签徽章**：当 GitHub 有新版本发布时，顶栏右上角及窗口标题自动出现可点击的绿色圆角标签（`↑ vX.Y.Z`）。
- **三分类更新详情弹窗**：点击标签弹出更新对话框，将变更日志清晰划分为 **新特性**、**修复**、**增强**三大板块展示。
- **一键自动升级重启**：点击“立即更新”即带进度条下载校验并原子热替换主程序，释放锁后自动以新版无感重启。

---

## 快速上手

### 方式一：直接下载 Release 程序
前往 [GitHub Releases](https://github.com/frankfoxy/lighthing/releases) 下载单文件 `lighthing-gui.exe` 或完整压缩包 `lighthing-v0.5.2-windows-x64.zip`。

### 方式二：从源码编译运行

```powershell
# 编译 Release 版本
cargo build --workspace --release

# 无需管理员权限即可极速构建目录索引：
.\target\release\lighthing-cli.exe index --dir D:\Projects --out "$env:LOCALAPPDATA\Lighthing\index.lthg"

# 或以管理员权限直读 NTFS MFT 主文件表构建全盘索引：
.\target\release\lighthing-cli.exe index-ntfs --drives C,D --out "$env:LOCALAPPDATA\Lighthing\index.lthg"

# 启动桌面 GUI（默认 Hybrid mmap 极低内存模式，或传入 --mode memory）
.\target\release\lighthing-gui.exe
```

从 **Everything** 无缝迁移：
- **配置导入**：`工具 -> 选项 -> 导入...`，直接选中原有的 `Everything.ini`。
- **运行历史导入**：`历史 -> 运行历史与热度 -> 导入 CSV...`，一键合并 Everything 的 `Run History.csv` 点击热度。
- **静态文件列表**：可在 `选项 -> 索引 -> 文件列表 (EFU)` 直接挂载 `.efu` 归档索引。

---

## 检索语法与常用快捷键

### 查询语法
- **布尔逻辑**：空格 = `AND`、`|` = `OR`、`!` = `NOT`、`( ... )` 括号分组、`"精确短语"`、`*` / `?` 通配符
- **属性筛选**：`ext:pdf;docx`、`path:src`、`file:`、`folder:`、`size:>10mb`、`size:1kb..5mb`、`dm:2026`、`dm:>2026-01-01`

### 默认高效快捷键（支持自定义与多快捷键绑定）
| 快捷键 | 功能说明 | 快捷键 | 功能说明 |
|---|---|---|---|
| `Alt+Shift+Space` | 全局呼出 / 隐藏窗口 | `Alt+1..9 / Alt+0` | 快速选中并打开前 1..10 项 |
| `Alt+Z` | 开启/关闭中文拼音混搜 | `Alt+Enter` / `双击 Path 列` | 在资源管理器打开所在目录 |
| `Alt+P` / `Ctrl+L` | 开关预览面板 / 切换停靠边 | `Alt+C` / `Alt+Q` / `Alt+E` | 复制文件实体 / 完整路径 / 文件名 |
| `Alt+W` / `Alt+T` | 复制 WSL 路径 / 打开终端 | `Alt+B` | 实时切换 `Hybrid` ↔ `In-RAM` 模式 |
| `Ctrl+P` / `F1` | 打开 16 页选项设置 / 快捷键卡片 | **长按 `Alt` / `Ctrl`** | 底部半透明 **快捷键 OSD 浮层** |

---

## `v0.5.2` 核心更新

- **自然语言日期与时间筛选**：支持在检索词任意位置输入 `today`、`yesterday`、`last week`、`今天`、`昨天`、`近3天`、`jintian`、`10/25`、`10/20..10/25` 等进行日期过滤与高亮（可在 `选项 -> 搜索` 开关）。
- **专业图片预览、鸟瞰小地图与圆形放大镜**：支持平滑缩放/平移、`Fit` / `1:1` 模式、鸟瞰 `Map` 导航图与支持 `1/5/10px` 步进的光学圆形像素放大镜（`Loupe`）。
- **全高侧边栏预览与状态持久化**：支持全高预览停靠（保持菜单与搜索框固定）、窗口位置/大小及排序列/方向记忆、运行历史排序加权，以及一键管理员重启与开机提权启动。
- **mimalloc v3 内存调优与空闲回收**：引入桌面端 `mimalloc` 激进页回收配置、空闲视频/预览内存回收、同步与快照内存固定清理及默认 Git 内部子目录排除。
- **Win32 架构加固与界面重绘修复**：全面迁移至 `SetWindowSubclass` 与 `Rc<RefCell>` 状态管理，修复空闲裁剪 `STATUS_HEAP_CORRUPTION` 崩溃、预览/列表重绘残影及 `NM_CUSTOMDRAW` 重入导致的实时输入不刷新问题，并新增 `Ctrl+Backspace`/`Ctrl+Delete` 按词删除。

完整发布说明见 [docs/RELEASE_NOTES.md](docs/RELEASE_NOTES.md)，存储格式与架构详述见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

---

## 开源协议

本项目采用 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 双重开源协议，你可以自由选择其中之一使用或分发。
