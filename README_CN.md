<div align="center">

# Lighthing

**[English](README.md) | [简体中文](README_CN.md)**

[![Release](https://img.shields.io/badge/release-v0.6.0-10b981?style=flat-square)](https://github.com/frankfoxy/lighthing/releases)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64%20(Pure%20Win32)-0078d4?style=flat-square)](#为什么选择-lighthing对比-everything)
[![Built with Rust](https://img.shields.io/badge/built%20with-Rust-dea584?style=flat-square)](Cargo.toml)
[![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-blue?style=flat-square)](LICENSE-MIT)

**使用 Rust + 原生 Win32 API 从零构建的超轻量、超低内存 Windows 实时文件搜索引擎与极速 APP 启动器。**  
保留 Everything 般的毫秒级交互与语法，新增 **中英双语 APP 快速启动器（`Alt+Space` / `Alt+A`）**、**缩略图网格视图**、**批量重命名（`Shift+F2`）**、**内置 `.efu` 文件列表编辑器**、**Windows 安装包**、NTFS USN 离线追平、Zstd-3 块级 Trigram 剪枝、**免管理员实时同步**、**原生中文拼音首字母搜索**、内置代码/媒体预览、长按透明快捷键浮层（OSD）与 GitHub 自动更新——在 **1,496 万** 本地 NTFS 条目下，Hybrid 模式冷启动私有内存仅 **8.5–9.3 MiB**。

<img src="docs/images/main-pinyin-search.png" alt="Lighthing v0.6.0 中文拼音首字母高亮检索" width="900" />

</div>

---

## 为什么选择 Lighthing？（对比 Everything）

Lighthing 在兼容 Everything 查询语法、配置项与使用习惯的基础上，专门解决了大索引内存占用、应用快速启动、权限门槛、中文检索、文件工具链与高阶键盘效率痛点：

| 对比维度 | **Lighthing v0.6.0** | **Everything 1.4 / 1.5** |
|---|---|---|
| **1,496 万条目的私有内存占用** | **`Hybrid` 默认 mmap 模式仅 8.5 – 9.3 MiB** / `In-RAM` 模式 **344.6 MiB**，多线程 `mimalloc` 空闲回收 | **1,116 – 1,248 MiB**（开启文件夹大小 + 快速排序时） |
| **热查询延迟 (`kernel32` / `fpga` / `ext:pdf`)** | **1.41 ms / 2.13 ms / 2.61 ms** | 64.40 ms / 81.59 ms / 39.59 ms |
| **APP 极速应用启动器 (`Alt+Space` / `Alt+A`)** | **原生集成**：聚合 9 大系统源 + NTFS 便携 `.exe`/`.bat`/`.cmd` 实时补充，中英双语别名 + 拼音/首字母/模糊匹配 + 运行热度优先 | 仅面向文件检索，无独立 UWP/开始菜单/别名应用启动器 |
| **免管理员实时同步与离线追平** | **无需 UAC / 系统服务**：`ReadDirectoryChangesW` + **USN 离线追平**、高频冷却、写入防抖与 CRC32C WAL 日志 | NTFS USN 监控通常依赖管理员权限或额外安装的后台 Service |
| **中文拼音与首字母混搜** | **原生内置且按需懒加载**：支持全拼/简拼/自然日期筛选，开启 `Alt+Z` 后输入 `jgsj` 秒中 `架构设计文档` 并精准高亮汉字 | 需依赖第三方插件或非官方魔改版 |
| **内置预览面板与缩略图网格** | **开箱即用**：代码高亮（Rust/C/Verilog/Python 等）、图片缩放/像素圆形放大镜、音视频（`Alt+Shift+Q`/`Alt+Shift+E` 停靠）+ **缩略图网格视图**（`Ctrl+滚轮`缩放） | 1.5 支持缩略图，内容预览主要依赖外部 Windows Shell 扩展 |
| **透明快捷键导航浮层 (OSD)** | **长按 `Alt` / `Ctrl` 自动在底部弹出半透明导航浮层**（10%–95% 不透明度可调，默认 33%），不遮挡中心搜索结果 | 需记忆快捷键或翻找设置面板 |
| **效率工具链与左手快捷键** | **批量重命名（`Shift+F2`）**、**内置 `.efu` 编辑器**、专属 **`Key` 快选列**（`Alt+1..9/0`）、**两段式回车**、**WSL2 路径复制与安全删除** | 批量重命名与独立 EFU 编辑器（无 WSL2 原生工作流） |
| **平滑迁移与 17 页分组设置** | 支持导入 **`Everything.ini`**、**`Run History.csv`** 与 **`.efu` 文件列表**；对标 Everything 分组的 **17 页设置面板**（含 `APP 启动器`） | 仅支持自有格式 |
| **Windows 安装包、自动更新与开源** | 提供官方 **Windows x64 安装包**、便携 ZIP 与内置 **GitHub 自动更新**（`WinHTTP` + 三分类弹窗 + 原子热替换）；**完全开源（MIT / Apache-2.0）** | 手动下载安装包升级，闭源 |

---

## 核心功能实机展示

### 1. 极速中英双语 APP 快速启动器（`Alt+Space` / `Alt+A`）
无需再额外常驻 Flow Launcher 或 PowerToys Run，Lighthing 原生提供毫秒级应用与绿色工具直达启动体验：
- **全局秒呼出 & 切换**：在任意窗口按下全局热键 **`Alt+Space`** 直接以 **APP 启动器模式** 呼出 Lighthing（选中启动应用后窗口自动隐藏）；在 Lighthing 内按 **`Alt+A`** 可随时切换 `APP` 筛选标签。空搜索框可直接浏览本机应用列表，开启 **Run Count 运行热度优先** 与两段式回车后，敲下关键词即可直接锁定最高使用频次的常用工具。
- **9 大 Windows 发现源 + NTFS 便携绿色软件实时补充**：
  - 自动聚合 **Microsoft Store / UWP 应用**（支持 `Shell:AppsFolder` AUMID 启动）、**开始菜单**（自动解析 `.lnk` 与 `desktop.ini` 本地化名称）、**任务栏固定应用**、**桌面快捷方式**、注册表 **`App Paths`** / **`Uninstall`** 安装信息 / **`MuiCache`** / **`PCA Store`**、**Windows 内置系统工具**（`cmd`、`regedit`、`taskmgr`、`.msc` 等）与 **运行历史 `Run History`**。
  - 更结合 Lighthing **全盘 NTFS 实时索引补充匹配便携免安装 `.exe` / `.bat` / `.cmd` 工具**：自动保留带版本号的文件名（如 `demo_v2.1.4`，不被笼统 PE 描述覆盖），自动降噪并默认剔除 Linux/U-Boot Kbuild 生成的 `.*.cmd` 构建产物。
- **可编辑中英双语别名 + 拼音/首字母/模糊匹配引擎**：
  - 首次使用自动生成 **`%LOCALAPPDATA%\Lighthing\app_aliases.ini`**（涵盖 Windows 系统工具、浏览器、通信办公、PDF/笔记及开发工具），支持自定义补充任意中英文别名，在 `APP` 模式下按 **`F5`** 即可实时热重载。输入 `wx` / `weixin` / `微信`、`jsq` / `calc` / `计算器`、`vsc` / `code`、`txhy` / `腾讯会议` 均可命中并高亮匹配片段。
  - 原生支持**中文全拼与拼音首字母、驼峰拆词、英文首字母缩写（Acronym）、拼写容错模糊子序列匹配**，并针对 2 字符短查询优化防噪排序，避免高频常用软件被无关散落字母干扰。
- **非阻塞异步图标与专属设置页**：系统图标通过独立后台工作线程异步提取，输入过程绝不卡顿；在 **`选项 -> APP 启动器`** 中可自由定制便携程序扩展名、自定义通配排除规则、索引补充上限（32–2000，默认 512）、脚本扩展名显示与热度排序策略。

### 2. 原生拼音混搜、快选键列（Key）与自然日期筛选
输入拼音首字母 `jgsj` 即刻命中 `架构设计_搜索引擎核心.md`、`结构数据格式规范_lthg.md` 等中文文档并高亮匹配汉字，或直接混搭 `today` / `yesterday` / `今天` / `近3天` / `10/25` 自然日期筛选；左侧 `Key` 列配合 `Alt+1..9/0` 单手秒开目标文件：

<div align="center">
  <img src="docs/images/main-pinyin-search.png" alt="中文拼音搜索与 Key 快选列" width="840" />
</div>

### 3. 内置语法高亮代码、多媒体预览与像素圆形放大镜（`Alt+Shift+Q`）
支持左侧、底部、右侧三种停靠位置（`Alt+Shift+E` 循环切换）。自动识别源代码、文本编码（UTF-8 / UTF-16 / GBK）、带鸟瞰 `Map` 与 `1/5/10px` 步进圆形像素 `Loupe` 放大镜的图片、以及支持 **滚轮缩放（最高 `64×`）、四向拖拽/`WASD`/方向键平移、右上角鸟瞰小窗（`Shift+M`）与 `,`/`.` 逐帧步进** 的内置视频预览，也可一键切换 Windows 系统 Shell 预览扩展查看 PDF / Office / SVG。还支持从资源管理器 / Directory Opus 的“打开方式”、默认应用或右键“用 Lighthing 预览”直接打开音视频/图片并自动筛选到 `parent:"<dir>"` 快速上下翻页浏览：

<div align="center">
  <img src="docs/images/preview-panel.png" alt="内置代码与媒体预览面板" width="840" />
</div>

### 4. 底部停靠 33% 半透明长按快捷键导航（OSD）
按住 `Alt`、`Ctrl`、`Alt+Shift` 或 `Ctrl+Shift` 约 280 ms 即可在窗口底部边缘呼出半透明快捷键导览面板，自带自定义热键实时同步与文字描边，绝不遮挡屏幕中间正在查看的文件列表；可在设置中开关或调节 10%–95% 不透明度：

<div align="center">
  <img src="docs/images/shortcut-osd.png" alt="长按 Alt 呼出 33% 半透明底部快捷键 OSD" width="840" />
</div>

### 5. 对标 Everything 分组的 17 页原生选项设置面板（`Ctrl+P`）
覆盖 `常规`、`界面与浮层`、`主页默认`、`搜索行为`、`搜索结果`、**`APP 启动器`**、`字体与颜色`、`预览面板`、`右键菜单`、`快捷键与热键`、`历史记录`、`索引`、`NTFS 卷`、`自定义目录`、`文件列表 (EFU)`、`排除规则` 与 `高级/同步节流`，支持实时应用与一键导入 `Everything.ini`：

<div align="center">
  <img src="docs/images/options-dialog.png" alt="17 页分组设置对话框" width="700" />
</div>

### 6. 缩略图网格视图、10 列定制、批量重命名（`Shift+F2`）、EFU 编辑器与 USN 离线追平
- **缩略图网格与 10 列自由定制**：支持详情表 ↔ 虚拟缩略图网格无缝切换（`Ctrl+滚轮` `72–280 px` 无级缩放，256 项 LRU 缩略图缓存带空闲回收），并可在表头自由勾选、调整宽度与拖拽顺序控制 10 个列（`名称`、`键`、`大小`、`修改日期`、`路径`、`扩展名`、`创建日期`、`运行次数`、`类型`、`属性`），支持隔行底纹、窗口透明度与单击打开模式。
- **批量重命名（`Shift+F2`）**：内置新旧文件名实时对照预览列表，支持文本/正则查找替换、`%1/%e/%f/%n/%03n` 序号模板、大小写转换、重名/非法字符校验以及两阶段中转防冲突环形重命名（完美支持仅修改字母大小写及循环互换命名）。
- **内置 `.efu` 文件列表编辑器**：通过 `工具 -> 文件列表编辑器 (.efu)...` 即可新建、浏览、按目录扫描追加并导出 Everything 兼容 `.efu` CSV 归档。
- **NTFS USN 离线追平与内存再瘦身 42%**：程序启动后自动结合 NTFS USN 日志增量追平离线期间文件变动并防重复扫描子目录；同时配合多线程 `mimalloc` 页回收与 APP/图标懒加载，活跃多面板工作状态下 GUI 私有内存较优化前降低约 **42%**（由 `~100.8–104.2 MiB` 降至 `~58.7 MiB`），并继续保持 `3.9–9.3 MiB` 的 `Hybrid` 冷启动超低占优表现。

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
- `lighthing-v0.6.0-windows-x64-setup.exe`：**4.49 MiB**（Inno Setup 6 固实压缩安装包，打包 GUI + CLI + 协议与说明文档）
- `lighthing-gui.exe`：**7.87 MiB**（纯 Win32 原生界面，内嵌拼音词表、`mimalloc`、`zstd`、内置与沙盒隔离预览器及 APP 启动器，无 Electron / WebView2 依赖）
- `lighthing-cli.exe`：**3.56 MiB**
- 统一 `.lthg` v1 索引文件（1,496 万条目，Zstd-3 块压缩 6.35× + Trigram/扩展名索引）：**337.05 MiB**

---

## 内置 GitHub 自动更新

Lighthing 直接使用 Windows 原生 `WinHTTP` 网络栈按**可配置定时间隔**（默认**每 6 小时**，支持仅启动/1h/6h/12h/24h 与“立即检查”按钮，失败 30 分钟重试及睡眠唤醒自动补检，可在 `选项 -> 常规` 配置，或点击 `帮助 -> 检查更新...`）在后台检查 GitHub Releases：
- **彩色标题栏 & 渐变徽章提示**：有新版本时，Windows 11 原生着色窗口标题栏与边框（深色翠绿暗调 / 浅色清新薄荷），并在标题显示更新横幅（`↑ 发现新版本 vX.Y.Z（可更新）`）；同时在菜单栏右侧（或隐藏菜单栏时的搜索栏旁）渲染带发光圆点的垂直渐变翡翠可点击更新胶囊（`↑ 更新 vX.Y.Z`），并同步更新托盘提示。
- **三分类更新详情弹窗**：点击标签弹出更新对话框，将变更日志清晰划分为 **新特性**、**修复**、**增强**三大板块展示。
- **一键自动升级重启**：点击“立即更新”即带进度条下载校验主程序（自动跳过安装包文件）并原子热替换，释放锁后自动以新版无感重启。

---

## 快速上手

### 方式一：直接下载 Windows 安装包或免安装版
前往 [GitHub Releases](https://github.com/frankfoxy/lighthing/releases) 下载：
1. **Windows x64 安装包（推荐）**：**`lighthing-v0.6.0-windows-x64-setup.exe`**
   - **装完即用 & UAC 极速建索引**：首次启动若尚无 `.lthg` 索引，直接进入主界面并立即启用 APP 快速启动器；同时自动拉起一次性 UAC 提权后台 MFT 极速全盘扫描（数秒完成并建立 USN 游标，若取消提权则自动无缝降级为多核工作窃取目录扫描），并在状态栏与列表区实时显示扫描阶段、条目数与耗时。
   - 默认单用户免 UAC 安装到 `%LOCALAPPDATA%\Programs\Lighthing`，与内置免重启热更新完美配合；也支持在向导中切换到“所有用户”安装至 `Program Files`。
   - 支持一键勾选：开始菜单与桌面快捷方式、文件夹右键菜单（`用 Lighthing 搜索...` / `Search with Lighthing...`）、**24 种音视频与图片格式的“打开方式”/默认应用与“用 Lighthing 预览”右键菜单**、开机自动静默启动以及将安装目录写入 `PATH` 以便终端直接调用 `lighthing-cli`。
2. **绿色便携版 / 单文件**：压缩包 **`lighthing-v0.6.0-windows-x64.zip`**（含 `lighthing-gui.exe` 与 `lighthing-cli.exe`）或单文件 **`lighthing-gui.exe`**。

### 方式二：从源码编译运行

```powershell
# 编译 Release 版本
cargo build --workspace --release

# 本地打包 Windows 安装包（产物输出至 .\dist\）
.\packaging\windows\build-installer.ps1 -Version 0.6.0 -Tag v0.6.0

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
- **静态文件列表**：可在 `工具 -> 文件列表编辑器 (.efu)...` 制作编辑，或在 `选项 -> 索引 -> 文件列表 (EFU)` 直接挂载 `.efu` 归档索引。

---

## 检索语法与常用快捷键

### 查询语法
- **布尔逻辑**：空格 = `AND`、`|` = `OR`、`!` = `NOT`、`( ... )` 括号分组、`"精确短语"`、`*` / `?` 通配符
- **属性与自然日期筛选**：`ext:pdf;docx`、`path:src`、`parent:"D:\My Videos"`、`file:`、`folder:`、`size:>10mb`、`size:1kb..5mb`、`dm:2026`、`dm:>2026-01-01`，以及 `today`、`yesterday`、`今天`、`近3天`、`10/25`、`10/20..10/25`
- **内置快捷筛选宏**（菜单 / 热键）：全部、**APP（应用程序）**、文件夹、文件、音频、压缩包、文档、可执行程序、图片、视频、代码、Work（工作文档）

### 默认高效快捷键（支持自定义与多快捷键绑定）
| 快捷键 | 功能说明 | 快捷键 | 功能说明 |
|---|---|---|---|
| `Alt+Space` | 全局呼出 **APP 快速启动器** | `Alt+Shift+Space` | 全局呼出 / 隐藏主窗口 |
| `Alt+A` / `Alt+F` / `Alt+V` / `Alt+D` | 切换 **APP** / 文件夹 / 媒体 / Work 筛选 | `Alt+1..9 / Alt+0` | 快速选中并打开前 1..10 项 |
| `Alt+Z` | 开启/关闭中文拼音混搜（默认开启） | `Ctrl+Enter` / `双击 Path 列` | 在资源管理器打开所在父目录 |
| `Alt+Shift+Q` / `Alt+Shift+E` | 开关预览面板 / 切换左/下/右停靠边 | `Ctrl+C` / `Ctrl+Shift+C` / `Ctrl+Alt+C` | 复制文件实体 / 完整路径 / 文件名 |
| `Alt+Shift+C` / `Alt+Shift+D` | 复制 WSL 路径 / 通过 WSL 安全删除 | `Ctrl+Shift+T` / `Shift+F2` | 打开终端 / **批量重命名** |
| `Ctrl+P` / `Alt+B` / `F1` | 打开 17 页选项 / 切换 `Hybrid` ↔ `In-RAM` / 快捷键卡片 | **长按 `Alt` / `Ctrl`** | 底部半透明 **快捷键 OSD 浮层** |

---

## `v0.6.0` 核心更新

- **内置视频预览交互缩放、四向平移与右上角鸟瞰小窗**：视频预览与图片共享同一套交互视口引擎——支持光标锚定滚轮缩放（最高 `64×`）、缩放后左键拖拽及 `W/A/S/D` / 方向键四向平移、播放切帧保持缩放/平移状态、右上角鸟瞰小窗（`Shift+M`，避让底部播控栏）、顶栏 `[取色/Loupe] [1:1] [适配/Fit] [鸟瞰/Map]` 胶囊按钮、双击 `适配 ↔ 1:1`、`,`/`.` 逐帧步进，解码上限提升至 `2048px`、帧历史预算提升至 `32 MiB`，并新增 `.webp` 原生图片预览支持。
- **资源管理器“打开方式”、默认应用与 `parent:` 目录媒体快览**：在 HKCU 中为 24 种视频/图片格式（14 种视频 + 10 种图片）注册“打开方式”、默认应用与可选右键“用 Lighthing 预览”（可在 `选项 -> 常规` 与安装包中勾选）。外部打开通过跨 UIPI `WM_COPYDATA` 无 UAC 移交给运行中实例，自动筛选 `parent:"<dir>"` 直接子项（零 Zstd 解压 `DirTable::find_exact_dir_ids` + delta overlay 补全）、选中目标并展开预览，并自带防自身默认应用死循环保护。
- **录屏/UIA 卡死修复、统一零闪烁视口固定与托盘自恢复**：实现零子节点 `IRawElementProviderSimple`（`uia.rs`）避免 UIA 录屏工具枚举 25 万+ 行导致未响应；统一实时刷新策略（仅在顶端且未选中时自动跟随，滚动离开顶端或有选中项时仅更新滚动条）；增加 `TaskbarCreated` 过滤与重试定时恢复，Explorer 重启后托盘图标自动找回。
- **完整包含 `v0.5.8` 及前期核心特性**：选中项零闪烁视口锚定、可配置定时检查更新与 Windows 11 彩色标题栏更新提示、OS Previewer 独立沙盒进程隔离（`--preview-host`）、首次启动 UAC 提权极速 MFT 建索引、APP 双语快速启动器（`Alt+Space` / `Alt+A`）、缩略图网格视图、批量重命名（`Shift+F2`）、内置 `.efu` 编辑器与 Hybrid 极低内存架构。

完整发布说明见 [docs/RELEASE_NOTES.md](docs/RELEASE_NOTES.md)，存储格式与架构详述见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

---

## 开源协议

本项目采用 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 双重开源协议，你可以自由选择其中之一使用或分发。
