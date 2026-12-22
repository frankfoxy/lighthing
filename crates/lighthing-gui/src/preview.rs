use std::cell::RefCell;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Once, OnceLock};
use std::thread;

use std::time::{Duration, Instant};

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Globalization::MultiByteToWideChar;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect,
    GetDC, GetDIBits, GetObjectW, GetTextExtentPoint32W, IntersectClipRect, InvalidateRect, LineTo,
    MoveToEx, ReleaseDC, RestoreDC, SaveDC, ScreenToClient, SelectObject, SetBkMode, SetStretchBltMode,
    SetTextColor, StretchDIBits, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_NORMAL, HALFTONE, HBITMAP,
    HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::Graphics::GdiPlus::{
    BitmapData, GdipBitmapLockBits, GdipBitmapUnlockBits, GdipCreateBitmapFromScan0,
    GdipCreateBitmapFromStream, GdipDeleteGraphics, GdipDisposeImage, GdipDrawImageRectI,
    GdipGetImageGraphicsContext, GdipGetImageHeight, GdipGetImageWidth, GdipSetInterpolationMode,
    GdiplusStartup, GdiplusStartupInput, GdiplusStartupOutput, GpBitmap, GpGraphics, GpImage,
    ImageLockModeRead, InterpolationModeHighQualityBicubic, Rect as GpRect,
};
use windows_sys::Win32::System::Com::{
    CLSIDFromString, CoFreeUnusedLibrariesEx, CoInitializeEx, CoUninitialize,
    COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{
    SetScrollInfo, TOOLTIPS_CLASSW, TTF_ABSOLUTE, TTF_TRACK, TTM_ADDTOOLW, TTM_SETMAXTIPWIDTH,
    TTM_TRACKACTIVATE, TTM_TRACKPOSITION, TTM_UPDATETIPTEXTW, TTS_ALWAYSTIP, TTS_NOPREFIX,
    TTTOOLINFOW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_CONTROL, VK_MENU,
};
use windows_sys::Win32::UI::Shell::{
    AssocQueryStringW, SHCreateItemFromParsingName, SHCreateMemStream, ASSOCF_INIT_DEFAULTTOSTAR,
    ASSOCSTR_SHELLEXTENSION, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY, SIIGBF_THUMBNAILONLY,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetClientRect, GetCursorPos, GetForegroundWindow, GetScrollInfo, IsChild, IsWindow,
    IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, RegisterClassExW, SendMessageW,
    SetCursor, SetTimer, SetWindowPos, ShowWindowAsync, TrackPopupMenu, CREATESTRUCTW, CS_DBLCLKS,
    CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HMENU, IDC_ARROW, IDC_HAND, MF_CHECKED, MF_GRAYED,
    MF_SEPARATOR, MF_STRING, SB_BOTTOM, SB_LINEDOWN, SB_LINEUP, SB_PAGEDOWN, SB_PAGEUP,
    SB_THUMBPOSITION, SB_THUMBTRACK, SB_TOP, SB_VERT, SCROLLINFO, SIF_ALL, SIF_PAGE, SIF_POS,
    SIF_RANGE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_SHOW, TPM_LEFTALIGN,
    TPM_RETURNCMD, TPM_TOPALIGN, WM_APP, WM_COMMAND, WM_CREATE, WM_DESTROY, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_NCDESTROY, WM_PAINT, WM_RBUTTONUP, WM_SETFONT, WM_SIZE, WM_TIMER, WM_VSCROLL, WNDCLASSEXW,
    WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_TOPMOST, WS_POPUP, WS_VSCROLL,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowLongPtrW, SetWindowLongPtrW};

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_MBUTTONUP_MSG: u32 = 0x0208;
const WM_CAPTURECHANGED_MSG: u32 = 0x0215;
const IDC_IBEAM_ID: usize = 32513;
const IDC_CROSS_ID: usize = 32515;
const IDC_SIZEALL_ID: usize = 32646;
const TIMER_VID_FLASH: usize = 1;
const TIMER_IMG_FLASH: usize = 2;

use crate::config::AppConfig;
use crate::i18n::I18n;
use crate::image_view::{
    paint_image_footer_bar, paint_image_loupe, paint_image_minimap, paint_image_minimap_ex,
    paint_image_viewport, ImageViewState, LoupeMode,
};
use crate::preview_host::{
    ClsidCircuitBreaker, ShellPreviewEvent, ShellPreviewManager, WM_SHELL_PREVIEW_EVENT,
};
use crate::shell::{copy_bgra_image_to_clipboard, copy_text_to_clipboard};
use crate::theme::{
    apply_control_theme, create_micro_font_bold, create_ui_font, create_ui_font_bold, rgb, scale,
    wide, ThemePalette,
};
use crate::video::{format_timecode, DecodedVideoFrame, VideoController, VideoEvent, VideoMeta};

pub const WM_PREVIEW_READY: u32 = WM_APP + 17;
pub const WM_PREVIEW_OPTS_CHANGED: u32 = WM_APP + 19;
const WM_PREVIEW_REPAINT: u32 = WM_APP + 80;

const CLS_PREVIEW_PANE: &str = "LighthingPreviewPane";
const CLS_SHELL_HOST: &str = "LighthingPreviewShellHost";
static REG_PREVIEW_CLS: Once = Once::new();
static GDIPLUS_TOKEN: OnceLock<usize> = OnceLock::new();

const PIXEL_FORMAT_32BPP_ARGB: i32 = 0x0026_200A;
const ASSOCF_NOTRUNCATE: u32 = 0x0000_0020;
const MAX_IMAGE_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FULLRES_PIXELS: u64 = 16_777_216;
const MAX_FULLRES_EDGE: u32 = 16_384;
const MAX_PREVIEW_LINES: usize = 1200;

const IID_ISHELLITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);
const IID_ISHELLITEMIMAGEFACTORY: GUID = GUID::from_u128(0xbcc18b79_ba16_442f_80c4_8a59c30c463b);

#[repr(C)]
struct IUnknownVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct ComPtr {
    vtbl: *const IUnknownVtbl,
}

#[repr(C)]
struct IShellItemImageFactoryVtbl {
    base: IUnknownVtbl,
    get_image: unsafe extern "system" fn(
        this: *mut c_void,
        size: SIZE,
        flags: i32,
        phbm: *mut HBITMAP,
    ) -> i32,
}

unsafe fn com_release(ptr: *mut c_void) {
    if !ptr.is_null() {
        let obj = ptr as *const ComPtr;
        ((*(*obj).vtbl).release)(ptr);
    }
}

unsafe fn com_qi(ptr: *mut c_void, iid: &GUID) -> *mut c_void {
    if ptr.is_null() {
        return null_mut();
    }
    let mut out: *mut c_void = null_mut();
    let obj = ptr as *const ComPtr;
    let hr = ((*(*obj).vtbl).query_interface)(ptr, iid as *const GUID, &mut out);
    if hr >= 0 && !out.is_null() {
        out
    } else {
        null_mut()
    }
}

fn ensure_gdiplus() -> bool {
    *GDIPLUS_TOKEN.get_or_init(|| unsafe {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        let mut output = GdiplusStartupOutput::default();
        let mut token: usize = 0;
        let status = GdiplusStartup(&mut token, &input, &mut output);
        if status == 0 {
            token
        } else {
            0
        }
    }) != 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewModeOverride {
    Auto,
    ForceBuiltin,
    ForceShell,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeLang {
    Verilog,
    Vhdl,
    Tcl,
    Rust,
    Cpp,
    Python,
    JsTs,
    GoJavaCs,
    Json,
    TomlIni,
    Yaml,
    Markup,
    Markdown,
    Shell,
    Sql,
    Plain,
}

impl CodeLang {
    pub fn label(self) -> &'static str {
        match self {
            Self::Verilog => "Verilog / SV",
            Self::Vhdl => "VHDL",
            Self::Tcl => "Tcl / XDC",
            Self::Rust => "Rust",
            Self::Cpp => "C / C++",
            Self::Python => "Python",
            Self::JsTs => "JS / TS",
            Self::GoJavaCs => "Go / Java / C#",
            Self::Json => "JSON",
            Self::TomlIni => "TOML / INI",
            Self::Yaml => "YAML",
            Self::Markup => "Markup",
            Self::Markdown => "Markdown",
            Self::Shell => "Shell / Script",
            Self::Sql => "SQL",
            Self::Plain => "Text",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewKind {
    Folder,
    Image,
    Video,
    Code(CodeLang),
    ShellDoc,
    Other,
}

pub fn classify_preview_kind(path: &Path, is_dir: bool) -> PreviewKind {
    if is_dir {
        return PreviewKind::Folder;
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "tif" | "tiff" | "ico" | "jfif" => {
            PreviewKind::Image
        }
        "mp4" | "m4v" | "mov" | "wmv" | "avi" | "mkv" | "webm" | "m2ts" | "mts" | "mpg"
        | "mpeg" | "3gp" | "asf" | "flv" => PreviewKind::Video,
        "v" | "sv" | "svh" | "vh" => PreviewKind::Code(CodeLang::Verilog),
        "vhd" | "vhdl" => PreviewKind::Code(CodeLang::Vhdl),
        "tcl" | "xdc" | "sdc" | "ucf" => PreviewKind::Code(CodeLang::Tcl),
        "rs" => PreviewKind::Code(CodeLang::Rust),
        "c" | "h" | "cpp" | "hpp" | "cc" | "cxx" | "ino" => PreviewKind::Code(CodeLang::Cpp),
        "py" | "pyw" | "pyi" => PreviewKind::Code(CodeLang::Python),
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "vue" => PreviewKind::Code(CodeLang::JsTs),
        "go" | "java" | "cs" | "kt" | "kts" | "swift" => PreviewKind::Code(CodeLang::GoJavaCs),
        "json" | "jsonc" | "jsonl" => PreviewKind::Code(CodeLang::Json),
        "toml" | "ini" | "cfg" | "conf" | "env" | "properties" => {
            PreviewKind::Code(CodeLang::TomlIni)
        }
        "yaml" | "yml" => PreviewKind::Code(CodeLang::Yaml),
        "xml" | "html" | "htm" | "xsd" | "xsl" | "css" | "scss" | "less" | "csproj" | "sln" => {
            PreviewKind::Code(CodeLang::Markup)
        }
        "md" | "markdown" => PreviewKind::Code(CodeLang::Markdown),
        "sh" | "bash" | "zsh" | "bat" | "cmd" | "ps1" | "psm1" => {
            PreviewKind::Code(CodeLang::Shell)
        }
        "sql" => PreviewKind::Code(CodeLang::Sql),
        "txt" | "log" | "csv" | "tsv" | "rst" | "tex" | "asm" | "s" | "ld" | "dts" | "dtsi"
        | "mk" | "cmake" | "gitignore" | "gitattributes" | "editorconfig" | "diff" | "patch" => {
            PreviewKind::Code(CodeLang::Plain)
        }
        "pdf" | "docx" | "doc" | "xlsx" | "xls" | "pptx" | "ppt" | "rtf" | "svg" | "vsdx"
        | "eml" | "msg" | "epub" | "stl" | "gcode" => PreviewKind::ShellDoc,
        _ => {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if matches!(
                name.as_str(),
                "makefile" | "cmakelists.txt" | "dockerfile" | "readme" | "license" | "cargo.lock"
            ) {
                PreviewKind::Code(CodeLang::Plain)
            } else {
                PreviewKind::Other
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Normal,
    Keyword,
    TypeName,
    StringLit,
    Comment,
    Number,
    Preproc,
}

#[derive(Clone, Debug)]
pub struct DecodedImage {
    pub width: i32,
    pub height: i32,
    pub orig_width: u32,
    pub orig_height: u32,
    pub has_alpha: bool,
    pub bgra: Vec<u8>,
    pub source_label: String,
}

fn visual_image(content: &PreviewContent) -> Option<&DecodedImage> {
    match content {
        PreviewContent::Image(im) => Some(im),
        PreviewContent::Video(v) => Some(&v.frame.image),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct FolderChildItem {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct VideoViewState {
    pub meta: VideoMeta,
    pub frame: Arc<DecodedVideoFrame>,
    pub playing: bool,
    pub muted: bool,
    pub speed: f32,
    pub eof: bool,
    pub copied_flash_until: Option<Instant>,
}

#[derive(Clone, Debug)]
pub enum PreviewContent {
    Empty,
    Loading,
    Image(DecodedImage),
    Video(VideoViewState),
    Code {
        lines: Vec<Vec<(TokenKind, String)>>,
        plain_lines: Vec<String>,
        encoding: &'static str,
        lang: CodeLang,
        truncated: bool,
        total_lines: usize,
    },
    Folder {
        entries: Vec<FolderChildItem>,
        shown: usize,
        more: bool,
    },
    ShellActive {
        handler_name: String,
    },
    MetaOnly {
        reason: String,
        hex_lines: Vec<String>,
        thumb: Option<DecodedImage>,
    },
}

pub struct PreviewWorkerResult {
    pub gen: u64,
    pub path: PathBuf,
    pub shell_available: bool,
    pub content: PreviewContent,
}

struct PreviewWorkerReq {
    gen: u64,
    path: PathBuf,
    is_dir: bool,
    size: u64,
    max_dim: u32,
    max_text_kb: usize,
    shell_available: bool,
}

enum PreviewWorkerMsg {
    Load(PreviewWorkerReq),
    Reclaim,
}

fn utf8_trim_tail_incomplete(bytes: &[u8]) -> &[u8] {
    match std::str::from_utf8(bytes) {
        Ok(_) => bytes,
        Err(e) => {
            if e.error_len().is_none() {
                &bytes[..e.valid_up_to()]
            } else {
                bytes
            }
        }
    }
}

pub fn decode_text_bytes(bytes: &[u8]) -> Option<(String, &'static str)> {
    if bytes.is_empty() {
        return Some((String::new(), "UTF-8"));
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let body = utf8_trim_tail_incomplete(&bytes[3..]);
        if let Ok(s) = std::str::from_utf8(body) {
            return Some((s.to_string(), "UTF-8 BOM"));
        }
    }
    if bytes.starts_with(&[0xFF, 0xFE]) && bytes.len() >= 4 {
        let even = (bytes.len() - 2) & !1;
        let units: Vec<u16> = bytes[2..2 + even]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return Some((String::from_utf16_lossy(&units), "UTF-16 LE"));
    }
    if bytes.starts_with(&[0xFE, 0xFF]) && bytes.len() >= 4 {
        let even = (bytes.len() - 2) & !1;
        let units: Vec<u16> = bytes[2..2 + even]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return Some((String::from_utf16_lossy(&units), "UTF-16 BE"));
    }

    let sniff_len = bytes.len().min(4096);
    if bytes[..sniff_len].contains(&0) {
        return None;
    }

    let trimmed = utf8_trim_tail_incomplete(bytes);
    if let Ok(s) = std::str::from_utf8(trimmed) {
        return Some((s.to_string(), "UTF-8"));
    }

    // Fallback: decode as Windows GBK / CP936
    if let Ok(len_i32) = i32::try_from(bytes.len()) {
        let wlen = unsafe {
            MultiByteToWideChar(
                936,
                0,
                bytes.as_ptr(),
                len_i32,
                null_mut(),
                0,
            )
        };
        if wlen > 0 {
            let mut wbuf = vec![0u16; wlen as usize];
            let got = unsafe {
                MultiByteToWideChar(
                    936,
                    0,
                    bytes.as_ptr(),
                    len_i32,
                    wbuf.as_mut_ptr(),
                    wlen,
                )
            };
            if got > 0 {
                return Some((String::from_utf16_lossy(&wbuf[..got as usize]), "GBK"));
            }
        }
    }

    Some((String::from_utf8_lossy(bytes).into_owned(), "Lossy UTF-8"))
}

fn is_keyword(word: &str, lang: CodeLang) -> bool {
    match lang {
        CodeLang::Rust => matches!(
            word,
            "fn" | "let"
                | "mut"
                | "pub"
                | "struct"
                | "enum"
                | "impl"
                | "trait"
                | "for"
                | "while"
                | "loop"
                | "if"
                | "else"
                | "match"
                | "return"
                | "use"
                | "mod"
                | "crate"
                | "self"
                | "super"
                | "where"
                | "async"
                | "await"
                | "const"
                | "static"
                | "unsafe"
                | "type"
                | "as"
                | "in"
                | "true"
                | "false"
        ),
        CodeLang::Cpp => matches!(
            word,
            "if" | "else"
                | "for"
                | "while"
                | "do"
                | "switch"
                | "case"
                | "default"
                | "return"
                | "break"
                | "continue"
                | "class"
                | "struct"
                | "enum"
                | "union"
                | "public"
                | "private"
                | "protected"
                | "virtual"
                | "override"
                | "const"
                | "constexpr"
                | "static"
                | "inline"
                | "template"
                | "typename"
                | "namespace"
                | "using"
                | "auto"
                | "nullptr"
                | "true"
                | "false"
        ),
        CodeLang::Python => matches!(
            word,
            "def" | "class"
                | "if"
                | "elif"
                | "else"
                | "for"
                | "while"
                | "in"
                | "not"
                | "and"
                | "or"
                | "is"
                | "return"
                | "yield"
                | "import"
                | "from"
                | "as"
                | "with"
                | "try"
                | "except"
                | "finally"
                | "raise"
                | "pass"
                | "break"
                | "continue"
                | "lambda"
                | "async"
                | "await"
                | "True"
                | "False"
                | "None"
        ),
        CodeLang::JsTs => matches!(
            word,
            "function"
                | "const"
                | "let"
                | "var"
                | "if"
                | "else"
                | "for"
                | "while"
                | "switch"
                | "case"
                | "return"
                | "import"
                | "export"
                | "from"
                | "default"
                | "class"
                | "interface"
                | "type"
                | "extends"
                | "implements"
                | "async"
                | "await"
                | "try"
                | "catch"
                | "finally"
                | "new"
                | "true"
                | "false"
                | "null"
                | "undefined"
        ),
        CodeLang::GoJavaCs => matches!(
            word,
            "func" | "package"
                | "import"
                | "var"
                | "const"
                | "type"
                | "struct"
                | "interface"
                | "class"
                | "public"
                | "private"
                | "protected"
                | "static"
                | "void"
                | "return"
                | "if"
                | "else"
                | "for"
                | "range"
                | "switch"
                | "case"
                | "defer"
                | "go"
                | "select"
                | "async"
                | "await"
                | "true"
                | "false"
                | "null"
                | "nil"
        ),
        CodeLang::Verilog => matches!(
            word,
            "module"
                | "endmodule"
                | "input"
                | "output"
                | "inout"
                | "wire"
                | "reg"
                | "logic"
                | "bit"
                | "byte"
                | "int"
                | "integer"
                | "parameter"
                | "localparam"
                | "always"
                | "always_ff"
                | "always_comb"
                | "always_latch"
                | "begin"
                | "end"
                | "if"
                | "else"
                | "case"
                | "casex"
                | "casez"
                | "endcase"
                | "default"
                | "for"
                | "generate"
                | "endgenerate"
                | "genvar"
                | "assign"
                | "posedge"
                | "negedge"
                | "function"
                | "endfunction"
                | "task"
                | "endtask"
                | "interface"
                | "endinterface"
                | "typedef"
                | "struct"
                | "enum"
                | "package"
                | "endpackage"
                | "return"
        ),
        CodeLang::Vhdl => {
            let low = word.to_ascii_lowercase();
            matches!(
                low.as_str(),
                "library"
                    | "use"
                    | "entity"
                    | "architecture"
                    | "is"
                    | "of"
                    | "begin"
                    | "end"
                    | "port"
                    | "generic"
                    | "signal"
                    | "variable"
                    | "constant"
                    | "process"
                    | "if"
                    | "then"
                    | "elsif"
                    | "else"
                    | "case"
                    | "when"
                    | "for"
                    | "loop"
                    | "generate"
                    | "component"
                    | "map"
                    | "in"
                    | "out"
                    | "inout"
                    | "downto"
                    | "to"
            )
        }
        CodeLang::Tcl => matches!(
            word,
            "set" | "puts"
                | "proc"
                | "if"
                | "else"
                | "elseif"
                | "for"
                | "foreach"
                | "while"
                | "return"
                | "create_clock"
                | "set_property"
                | "get_ports"
                | "get_pins"
                | "get_nets"
                | "set_input_delay"
                | "set_output_delay"
                | "set_false_path"
                | "set_max_delay"
        ),
        CodeLang::Shell => matches!(
            word,
            "if" | "then"
                | "else"
                | "elif"
                | "fi"
                | "for"
                | "in"
                | "do"
                | "done"
                | "while"
                | "case"
                | "esac"
                | "function"
                | "return"
                | "export"
                | "local"
                | "set"
                | "echo"
                | "param"
                | "foreach"
                | "try"
                | "catch"
        ),
        CodeLang::Sql => {
            let up = word.to_ascii_uppercase();
            matches!(
                up.as_str(),
                "SELECT"
                    | "FROM"
                    | "WHERE"
                    | "INSERT"
                    | "INTO"
                    | "VALUES"
                    | "UPDATE"
                    | "DELETE"
                    | "CREATE"
                    | "TABLE"
                    | "INDEX"
                    | "JOIN"
                    | "LEFT"
                    | "RIGHT"
                    | "INNER"
                    | "ON"
                    | "GROUP"
                    | "ORDER"
                    | "BY"
                    | "LIMIT"
                    | "AND"
                    | "OR"
                    | "NOT"
                    | "NULL"
                    | "AS"
            )
        }
        CodeLang::Json | CodeLang::Yaml | CodeLang::TomlIni => {
            matches!(word, "true" | "false" | "null" | "yes" | "no")
        }
        _ => false,
    }
}

fn is_type_name(word: &str, lang: CodeLang) -> bool {
    match lang {
        CodeLang::Rust => matches!(
            word,
            "u8" | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "f32"
                | "f64"
                | "bool"
                | "char"
                | "str"
                | "String"
                | "Vec"
                | "Option"
                | "Result"
                | "Box"
                | "Arc"
                | "Mutex"
                | "Path"
                | "PathBuf"
                | "Self"
        ),
        CodeLang::Cpp => matches!(
            word,
            "void" | "int"
                | "char"
                | "short"
                | "long"
                | "float"
                | "double"
                | "bool"
                | "unsigned"
                | "signed"
                | "size_t"
                | "uint8_t"
                | "uint16_t"
                | "uint32_t"
                | "uint64_t"
                | "int8_t"
                | "int16_t"
                | "int32_t"
                | "int64_t"
                | "std"
                | "string"
                | "vector"
        ),
        CodeLang::Vhdl => {
            let low = word.to_ascii_lowercase();
            matches!(
                low.as_str(),
                "std_logic" | "std_logic_vector" | "unsigned" | "signed" | "integer" | "boolean"
            )
        }
        _ => word
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase())
            && word.chars().any(|c| c.is_ascii_lowercase()),
    }
}

fn push_tok(out: &mut Vec<(TokenKind, String)>, kind: TokenKind, slice: &str) {
    if slice.is_empty() {
        return;
    }
    if let Some((last_k, last_s)) = out.last_mut() {
        if *last_k == kind {
            last_s.push_str(slice);
            return;
        }
    }
    out.push((kind, slice.to_string()));
}

pub fn highlight_code_lines(text: &str, lang: CodeLang) -> (Vec<Vec<(TokenKind, String)>>, usize) {
    let uses_c_comments = matches!(
        lang,
        CodeLang::Rust
            | CodeLang::Cpp
            | CodeLang::JsTs
            | CodeLang::GoJavaCs
            | CodeLang::Verilog
            | CodeLang::Json
            | CodeLang::Markup
    );
    let uses_hash_comments = matches!(
        lang,
        CodeLang::Python | CodeLang::Shell | CodeLang::Tcl | CodeLang::TomlIni | CodeLang::Yaml
    );
    let uses_dash_comments = matches!(lang, CodeLang::Vhdl | CodeLang::Sql);

    let mut out = Vec::new();
    let mut in_block_comment = false;
    let mut total_lines = 0usize;

    for raw_line in text.lines() {
        total_lines += 1;
        if out.len() >= MAX_PREVIEW_LINES {
            continue;
        }
        let line = raw_line.replace('\t', "    ");
        let mut toks: Vec<(TokenKind, String)> = Vec::new();
        let bytes = line.as_bytes();
        let mut i = 0usize;

        if lang == CodeLang::Markdown {
            let trimmed = line.trim_start();
            if trimmed.starts_with('#') {
                toks.push((TokenKind::Keyword, line));
                out.push(toks);
                continue;
            } else if trimmed.starts_with("```") {
                toks.push((TokenKind::Preproc, line));
                out.push(toks);
                continue;
            }
        }

        if matches!(lang, CodeLang::TomlIni) && line.trim_start().starts_with('[') {
            toks.push((TokenKind::TypeName, line));
            out.push(toks);
            continue;
        }

        while i < bytes.len() {
            if in_block_comment {
                if let Some(rel) = line[i..].find("*/") {
                    push_tok(&mut toks, TokenKind::Comment, &line[i..i + rel + 2]);
                    i += rel + 2;
                    in_block_comment = false;
                    continue;
                } else {
                    push_tok(&mut toks, TokenKind::Comment, &line[i..]);
                    break;
                }
            }

            let b = bytes[i];
            if uses_c_comments && i + 1 < bytes.len() && b == b'/' && bytes[i + 1] == b'/' {
                push_tok(&mut toks, TokenKind::Comment, &line[i..]);
                break;
            }
            if uses_c_comments && i + 1 < bytes.len() && b == b'/' && bytes[i + 1] == b'*' {
                if let Some(rel) = line[i + 2..].find("*/") {
                    push_tok(&mut toks, TokenKind::Comment, &line[i..i + 2 + rel + 2]);
                    i += 2 + rel + 2;
                    continue;
                } else {
                    push_tok(&mut toks, TokenKind::Comment, &line[i..]);
                    in_block_comment = true;
                    break;
                }
            }
            if uses_hash_comments && b == b'#' {
                push_tok(&mut toks, TokenKind::Comment, &line[i..]);
                break;
            }
            if uses_dash_comments && i + 1 < bytes.len() && b == b'-' && bytes[i + 1] == b'-' {
                push_tok(&mut toks, TokenKind::Comment, &line[i..]);
                break;
            }
            if matches!(lang, CodeLang::TomlIni) && b == b';' {
                push_tok(&mut toks, TokenKind::Comment, &line[i..]);
                break;
            }

            if (b == b'"' || (b == b'\'' && lang != CodeLang::Rust && lang != CodeLang::Verilog))
                && lang != CodeLang::Plain
            {
                let quote = b;
                let start = i;
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 2;
                        continue;
                    }
                    if bytes[i] == quote {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                push_tok(&mut toks, TokenKind::StringLit, &line[start..i]);
                continue;
            }

            if matches!(lang, CodeLang::Cpp | CodeLang::Verilog | CodeLang::Rust)
                && (b == b'#' || b == b'`')
                && line[..i].trim().is_empty()
            {
                let start = i;
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                push_tok(&mut toks, TokenKind::Preproc, &line[start..i]);
                continue;
            }

            if b.is_ascii_digit() {
                let start = i;
                i += 1;
                while i < bytes.len()
                    && (bytes[i].is_ascii_hexdigit()
                        || matches!(bytes[i], b'x' | b'X' | b'b' | b'B' | b'o' | b'O' | b'h' | b'H' | b'_' | b'\'' | b'.'))
                {
                    i += 1;
                }
                push_tok(&mut toks, TokenKind::Number, &line[start..i]);
                continue;
            }

            if b.is_ascii_alphabetic() || b == b'_' {
                let start = i;
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let word = &line[start..i];
                let kind = if is_keyword(word, lang) {
                    TokenKind::Keyword
                } else if is_type_name(word, lang) {
                    TokenKind::TypeName
                } else {
                    TokenKind::Normal
                };
                push_tok(&mut toks, kind, word);
                continue;
            }

            if !b.is_ascii() {
                let ch = line[i..].chars().next().unwrap_or(' ');
                let next = i + ch.len_utf8();
                push_tok(&mut toks, TokenKind::Normal, &line[i..next]);
                i = next;
                continue;
            }

            push_tok(&mut toks, TokenKind::Normal, &line[i..i + 1]);
            i += 1;
        }
        out.push(toks);
    }
    if out.is_empty() {
        out.push(Vec::new());
    }
    (out, total_lines.max(1))
}

unsafe fn copy_hbitmap_to_bgra(hbm: HBITMAP, source_label: &str) -> Option<DecodedImage> {
    if hbm.is_null() {
        return None;
    }
    let mut bm: BITMAP = std::mem::zeroed();
    if GetObjectW(hbm as _, std::mem::size_of::<BITMAP>() as i32, &mut bm as *mut _ as *mut _) == 0
    {
        return None;
    }
    let w = bm.bmWidth;
    let h = bm.bmHeight.checked_abs()?;
    if w <= 0 || h <= 0 || w > 4096 || h > 4096 {
        return None;
    }
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h, // top-down
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
    let hdc = CreateCompatibleDC(null_mut());
    if hdc.is_null() {
        return None;
    }
    let rows = GetDIBits(
        hdc,
        hbm,
        0,
        h as u32,
        bgra.as_mut_ptr() as *mut _,
        &mut bi,
        DIB_RGB_COLORS,
    );
    DeleteDC(hdc);
    if rows == 0 {
        return None;
    }
    let mut has_alpha = false;
    for px in bgra.chunks_exact(4) {
        if px[3] < 250 {
            has_alpha = true;
            break;
        }
    }
    Some(DecodedImage {
        width: w,
        height: h,
        orig_width: w as u32,
        orig_height: h as u32,
        has_alpha,
        bgra,
        source_label: source_label.to_string(),
    })
}

unsafe fn lock_gdiplus_bitmap_bgra(
    bmp: *mut GpBitmap,
    w: i32,
    h: i32,
    orig_w: u32,
    orig_h: u32,
) -> Option<DecodedImage> {
    let lock_rect = GpRect {
        X: 0,
        Y: 0,
        Width: w,
        Height: h,
    };
    let mut bd = BitmapData::default();
    let locked = GdipBitmapLockBits(
        bmp,
        &lock_rect,
        ImageLockModeRead as u32,
        PIXEL_FORMAT_32BPP_ARGB,
        &mut bd,
    );
    if locked != 0 || bd.Scan0.is_null() || bd.Stride == 0 {
        return None;
    }
    let row_bytes = (w as usize) * 4;
    if (bd.Stride.unsigned_abs() as usize) < row_bytes {
        GdipBitmapUnlockBits(bmp, &mut bd);
        return None;
    }
    let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
    let src_ptr = bd.Scan0 as *const u8;
    let stride = bd.Stride as isize;
    let mut has_alpha = false;
    for y in 0..h as usize {
        let src_row = std::slice::from_raw_parts(src_ptr.offset(y as isize * stride), row_bytes);
        let dst_row = &mut bgra[y * row_bytes..(y + 1) * row_bytes];
        dst_row.copy_from_slice(src_row);
        if !has_alpha {
            for px in dst_row.chunks_exact(4) {
                if px[3] < 250 {
                    has_alpha = true;
                    break;
                }
            }
        }
    }
    GdipBitmapUnlockBits(bmp, &mut bd);
    Some(DecodedImage {
        width: w,
        height: h,
        orig_width: orig_w,
        orig_height: orig_h,
        has_alpha,
        bgra,
        source_label: String::from("GDI+"),
    })
}

fn load_image_gdiplus(path: &Path, _max_dim: u32) -> Option<DecodedImage> {
    let meta = fs::metadata(path).ok()?;
    if meta.len() == 0 || meta.len() > MAX_IMAGE_FILE_BYTES {
        return None;
    }
    if !ensure_gdiplus() {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if bytes.is_empty() || bytes.len() > u32::MAX as usize {
        return None;
    }
    unsafe {
        let pstm = SHCreateMemStream(bytes.as_ptr(), bytes.len() as u32);
        drop(bytes);
        if pstm.is_null() {
            return None;
        }
        let mut src_bmp: *mut GpBitmap = null_mut();
        let st = GdipCreateBitmapFromStream(pstm, &mut src_bmp);
        com_release(pstm);
        if st != 0 || src_bmp.is_null() {
            return None;
        }
        let mut orig_w: u32 = 0;
        let mut orig_h: u32 = 0;
        GdipGetImageWidth(src_bmp as *mut GpImage, &mut orig_w);
        GdipGetImageHeight(src_bmp as *mut GpImage, &mut orig_h);
        if orig_w == 0 || orig_h == 0 {
            GdipDisposeImage(src_bmp as *mut GpImage);
            return None;
        }

        let pixels = (orig_w as u64).saturating_mul(orig_h as u64);
        let native_ok =
            pixels <= MAX_FULLRES_PIXELS && orig_w <= MAX_FULLRES_EDGE && orig_h <= MAX_FULLRES_EDGE;
        if native_ok {
            if let Some(direct) =
                lock_gdiplus_bitmap_bgra(src_bmp, orig_w as i32, orig_h as i32, orig_w, orig_h)
            {
                GdipDisposeImage(src_bmp as *mut GpImage);
                return Some(direct);
            }
        }

        let mut scale_f = 1.0_f64;
        if pixels > MAX_FULLRES_PIXELS {
            scale_f = (MAX_FULLRES_PIXELS as f64 / pixels as f64).sqrt();
        }
        if orig_w > MAX_FULLRES_EDGE || orig_h > MAX_FULLRES_EDGE {
            let edge_s =
                (MAX_FULLRES_EDGE as f64 / orig_w as f64).min(MAX_FULLRES_EDGE as f64 / orig_h as f64);
            scale_f = scale_f.min(edge_s);
        }
        let dst_w = if native_ok {
            orig_w as i32
        } else {
            ((orig_w as f64 * scale_f).floor() as i32).max(1)
        };
        let dst_h = if native_ok {
            orig_h as i32
        } else {
            ((orig_h as f64 * scale_f).floor() as i32).max(1)
        };

        let mut dst_bmp: *mut GpBitmap = null_mut();
        if GdipCreateBitmapFromScan0(dst_w, dst_h, 0, PIXEL_FORMAT_32BPP_ARGB, null(), &mut dst_bmp)
            != 0
            || dst_bmp.is_null()
        {
            GdipDisposeImage(src_bmp as *mut GpImage);
            return None;
        }
        let mut gfx: *mut GpGraphics = null_mut();
        let ok_draw = GdipGetImageGraphicsContext(dst_bmp as *mut GpImage, &mut gfx) == 0
            && !gfx.is_null();
        if ok_draw {
            GdipSetInterpolationMode(gfx, InterpolationModeHighQualityBicubic);
            GdipDrawImageRectI(gfx, src_bmp as *mut GpImage, 0, 0, dst_w, dst_h);
            GdipDeleteGraphics(gfx);
        }
        GdipDisposeImage(src_bmp as *mut GpImage);
        if !ok_draw {
            GdipDisposeImage(dst_bmp as *mut GpImage);
            return None;
        }

        let out = lock_gdiplus_bitmap_bgra(dst_bmp, dst_w, dst_h, orig_w, orig_h);
        GdipDisposeImage(dst_bmp as *mut GpImage);
        out
    }
}

pub struct ThumbBgra {
    pub width: i32,
    pub height: i32,
    pub bgra: Vec<u8>,
}

pub fn load_shell_thumbnail_bgra(
    path: &Path,
    target_px: i32,
    allow_icon_fallback: bool,
) -> Option<ThumbBgra> {
    let img = load_shell_thumbnail(path, target_px.clamp(64, 320), allow_icon_fallback)?;
    Some(ThumbBgra {
        width: img.width,
        height: img.height,
        bgra: img.bgra,
    })
}

fn load_shell_thumbnail(path: &Path, target_px: i32, allow_icon_fallback: bool) -> Option<DecodedImage> {
    let wpath = wide(&path.to_string_lossy());
    unsafe {
        let mut psi: *mut c_void = null_mut();
        let hr = SHCreateItemFromParsingName(
            wpath.as_ptr(),
            null_mut(),
            &IID_ISHELLITEM,
            &mut psi,
        );
        if hr < 0 || psi.is_null() {
            return None;
        }
        let factory = com_qi(psi, &IID_ISHELLITEMIMAGEFACTORY);
        com_release(psi);
        if factory.is_null() {
            return None;
        }
        let vtbl = &*(*(factory as *const *const IShellItemImageFactoryVtbl));
        let px = target_px.clamp(128, 768);
        let mut hbm: HBITMAP = null_mut();
        let hr_thumb = (vtbl.get_image)(
            factory,
            SIZE { cx: px, cy: px },
            SIIGBF_BIGGERSIZEOK | SIIGBF_THUMBNAILONLY,
            &mut hbm,
        );
        let mut source = "Shell Thumb";
        if hr_thumb < 0 || hbm.is_null() {
            if !hbm.is_null() {
                DeleteObject(hbm as _);
                hbm = null_mut();
            }
            if !allow_icon_fallback {
                com_release(factory);
                return None;
            }
            let hr_ico = (vtbl.get_image)(
                factory,
                SIZE { cx: 128, cy: 128 },
                SIIGBF_ICONONLY,
                &mut hbm,
            );
            if hr_ico < 0 || hbm.is_null() {
                if !hbm.is_null() {
                    DeleteObject(hbm as _);
                }
                com_release(factory);
                return None;
            }
            source = "Shell Icon";
        }
        com_release(factory);
        let img = copy_hbitmap_to_bgra(hbm, source);
        DeleteObject(hbm as _);
        img
    }
}

fn lookup_preview_handler_clsid_string(path: &Path) -> Option<String> {
    let ext = path.extension().and_then(|s| s.to_str())?;
    if ext.is_empty() {
        return None;
    }
    let dot_ext = format!(".{ext}");
    let w_ext = wide(&dot_ext);
    let w_extra = wide("{8895b1c6-b41f-4c1c-a562-0d564250836f}");
    let mut cch: u32 = 64;
    let mut buf = vec![0u16; cch as usize];
    unsafe {
        let hr = AssocQueryStringW(
            ASSOCF_INIT_DEFAULTTOSTAR | ASSOCF_NOTRUNCATE,
            ASSOCSTR_SHELLEXTENSION,
            w_ext.as_ptr(),
            w_extra.as_ptr(),
            buf.as_mut_ptr(),
            &mut cch,
        );
        if hr < 0 {
            return None;
        }
        let mut guid = GUID::from_u128(0);
        if CLSIDFromString(buf.as_ptr(), &mut guid) >= 0 {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        } else {
            None
        }
    }
}

fn load_folder_preview(path: &Path) -> PreviewContent {
    let Ok(rd) = fs::read_dir(path) else {
        return PreviewContent::MetaOnly {
            reason: String::from("Cannot open folder"),
            hex_lines: Vec::new(),
            thumb: None,
        };
    };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let mut more = false;
    for entry in rd.flatten() {
        if dirs.len() + files.len() >= 60 {
            more = true;
            break;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = entry.metadata().ok();
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let size = if is_dir {
            0
        } else {
            meta.as_ref().map_or(0, |m| m.len())
        };
        let item = FolderChildItem { name, is_dir, size };
        if is_dir {
            dirs.push(item);
        } else {
            files.push(item);
        }
    }
    dirs.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    files.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    dirs.extend(files);
    let shown = dirs.len();
    PreviewContent::Folder {
        entries: dirs,
        shown,
        more,
    }
}

fn load_code_preview(path: &Path, lang: CodeLang, max_kb: usize) -> PreviewContent {
    let max_bytes = max_kb.clamp(16, 1024) * 1024;
    let Ok(mut f) = File::open(path) else {
        return PreviewContent::MetaOnly {
            reason: String::from("Cannot open file"),
            hex_lines: Vec::new(),
            thumb: None,
        };
    };
    let file_len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut buf = Vec::with_capacity((file_len as usize).min(max_bytes + 4));
    let mut limited = (&mut f).take((max_bytes + 4) as u64);
    if limited.read_to_end(&mut buf).is_err() {
        return PreviewContent::MetaOnly {
            reason: String::from("Read error"),
            hex_lines: Vec::new(),
            thumb: None,
        };
    }
    let truncated_by_bytes = buf.len() > max_bytes || file_len > max_bytes as u64;
    if buf.len() > max_bytes {
        buf.truncate(max_bytes);
    }

    if let Some((text, encoding)) = decode_text_bytes(&buf) {
        let (lines, total_lines) = highlight_code_lines(&text, lang);
        let plain_lines: Vec<String> = lines
            .iter()
            .map(|toks| {
                let mut s = String::new();
                for (_, seg) in toks {
                    s.push_str(seg);
                }
                s
            })
            .collect();
        let truncated = truncated_by_bytes || total_lines > lines.len();
        PreviewContent::Code {
            lines,
            plain_lines,
            encoding,
            lang,
            truncated,
            total_lines,
        }
    } else {
        let thumb = load_shell_thumbnail(path, 384, false);
        let hex_lines = build_hex_dump(&buf[..buf.len().min(256)]);
        PreviewContent::MetaOnly {
            reason: String::from("Binary content"),
            hex_lines,
            thumb,
        }
    }
}

fn build_hex_dump(bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    for (idx, chunk) in bytes.chunks(16).enumerate() {
        let mut hex = String::with_capacity(48);
        let mut ascii = String::with_capacity(16);
        for (j, &b) in chunk.iter().enumerate() {
            if j == 8 {
                hex.push(' ');
            }
            hex.push_str(&format!("{b:02X} "));
            ascii.push(if (0x20..=0x7E).contains(&b) {
                b as char
            } else {
                '.'
            });
        }
        out.push(format!("{:04X}  {hex:<49} |{ascii}|", idx * 16));
    }
    out
}

fn run_worker_job(req: &PreviewWorkerReq) -> PreviewContent {
    let kind = classify_preview_kind(&req.path, req.is_dir);
    match kind {
        PreviewKind::Folder => load_folder_preview(&req.path),
        PreviewKind::Image => {
            if let Some(img) = load_image_gdiplus(&req.path, req.max_dim) {
                PreviewContent::Image(img)
            } else if let Some(img) = load_shell_thumbnail(&req.path, req.max_dim as i32, true) {
                PreviewContent::Image(img)
            } else {
                PreviewContent::MetaOnly {
                    reason: String::from("Unsupported image format"),
                    hex_lines: Vec::new(),
                    thumb: None,
                }
            }
        }
        PreviewKind::Video => {
            if let Some(img) = load_shell_thumbnail(&req.path, req.max_dim as i32, true) {
                PreviewContent::Image(img)
            } else {
                PreviewContent::MetaOnly {
                    reason: String::from("Video preview unavailable"),
                    hex_lines: Vec::new(),
                    thumb: None,
                }
            }
        }
        PreviewKind::Code(lang) => load_code_preview(&req.path, lang, req.max_text_kb),
        PreviewKind::ShellDoc | PreviewKind::Other => {
            if let Some(img) = load_shell_thumbnail(&req.path, req.max_dim as i32, false) {
                PreviewContent::Image(img)
            } else if kind == PreviewKind::Other && req.size > 0 && req.size <= 512 * 1024 {
                if let Ok(mut f) = File::open(&req.path) {
                    let mut buf = Vec::with_capacity((req.size as usize).min(64 * 1024));
                    if f.by_ref().take(64 * 1024).read_to_end(&mut buf).is_ok() {
                        if decode_text_bytes(&buf).is_some() {
                            return load_code_preview(&req.path, CodeLang::Plain, req.max_text_kb);
                        }
                        let thumb = load_shell_thumbnail(&req.path, 128, true);
                        return PreviewContent::MetaOnly {
                            reason: String::from("No preview handler"),
                            hex_lines: build_hex_dump(&buf[..buf.len().min(256)]),
                            thumb,
                        };
                    }
                }
                PreviewContent::MetaOnly {
                    reason: String::from("No preview available"),
                    hex_lines: Vec::new(),
                    thumb: None,
                }
            } else {
                let mut hex_lines = Vec::new();
                if req.size > 0 && req.size <= 16 * 1024 * 1024 {
                    if let Ok(mut f) = File::open(&req.path) {
                        let mut buf = [0u8; 256];
                        if let Ok(n) = f.read(&mut buf) {
                            hex_lines = build_hex_dump(&buf[..n]);
                        }
                    }
                }
                let thumb = load_shell_thumbnail(&req.path, 128, true);
                PreviewContent::MetaOnly {
                    reason: if req.shell_available {
                        String::from("Click [Shell] to open Windows Preview")
                    } else {
                        String::from("No built-in preview")
                    },
                    hex_lines,
                    thumb,
                }
            }
        }
    }
}

fn spawn_preview_worker(owner: HWND, gen_slot: Arc<AtomicU64>) -> mpsc::Sender<PreviewWorkerMsg> {
    let (tx, rx) = mpsc::channel::<PreviewWorkerMsg>();
    let owner_raw = owner as isize;
    thread::spawn(move || {
        let co_ok = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) >= 0 };
        let mut needs_reclaim = false;
        loop {
            let first = if needs_reclaim {
                match rx.recv_timeout(Duration::from_secs(10)) {
                    Ok(m) => m,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        unsafe {
                            CoFreeUnusedLibrariesEx(0, 0);
                        }
                        lighthing_core::trim_process_heap();
                        needs_reclaim = false;
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            } else {
                match rx.recv() {
                    Ok(m) => m,
                    Err(_) => break,
                }
            };

            let mut latest_req: Option<PreviewWorkerReq> = None;
            let mut do_reclaim = false;
            match first {
                PreviewWorkerMsg::Load(r) => latest_req = Some(r),
                PreviewWorkerMsg::Reclaim => do_reclaim = true,
            }
            while let Ok(newer) = rx.try_recv() {
                match newer {
                    PreviewWorkerMsg::Load(r) => {
                        latest_req = Some(r);
                        do_reclaim = false;
                    }
                    PreviewWorkerMsg::Reclaim => {
                        do_reclaim = true;
                    }
                }
            }

            if do_reclaim && latest_req.is_none() {
                unsafe {
                    CoFreeUnusedLibrariesEx(0, 0);
                }
                lighthing_core::trim_process_heap();
                needs_reclaim = false;
                continue;
            }

            let Some(req) = latest_req else {
                continue;
            };
            if req.gen != gen_slot.load(Ordering::Acquire) {
                needs_reclaim = true;
                continue;
            }
            let content = run_worker_job(&req);
            needs_reclaim = true;
            if req.gen != gen_slot.load(Ordering::Acquire) {
                continue;
            }
            let res = Box::new(PreviewWorkerResult {
                gen: req.gen,
                path: req.path,
                shell_available: req.shell_available,
                content,
            });
            let raw = Box::into_raw(res);
            unsafe {
                if PostMessageW(owner_raw as HWND, WM_PREVIEW_READY, req.gen as WPARAM, raw as LPARAM)
                    == 0
                {
                    drop(Box::from_raw(raw));
                }
            }
        }
        if co_ok {
            unsafe {
                CoUninitialize();
            }
        }
    });
    tx
}

pub fn fmt_size_short(sz: u64, is_dir: bool) -> String {
    if is_dir {
        return String::from("<DIR>");
    }
    if sz < 1024 {
        format!("{sz} B")
    } else if sz < 1024 * 1024 {
        format!("{:.1} KB", sz as f64 / 1024.0)
    } else if sz < 1024 * 1024 * 1024 {
        format!("{:.1} MB", sz as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", sz as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

fn fmt_mtime_short(sec: i64) -> String {
    if sec <= 0 {
        return String::from("-");
    }
    static TZ_OFF: OnceLock<i64> = OnceLock::new();
    let tz = *TZ_OFF.get_or_init(|| lighthing_core::local_utc_offset_sec() as i64);
    let local = sec + tz;
    let days_total = local.div_euclid(86_400);
    let rem = local.rem_euclid(86_400);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let z = days_total + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = if m <= 2 { y + 1 } else { y };
    format!("{yr:04}-{m:02}-{d:02} {hh:02}:{mm:02}")
}

#[derive(Clone, Debug)]
struct VisualCodeRow {
    line_idx: usize,
    is_first_wrap: bool,
    char_start: usize,
    char_end: usize,
    segs: Vec<(TokenKind, String)>,
    overflowed: bool,
}

fn slice_tokens_by_chars(
    toks: &[(TokenKind, String)],
    char_start: usize,
    char_end: usize,
) -> Vec<(TokenKind, String)> {
    let mut out: Vec<(TokenKind, String)> = Vec::new();
    let mut cur = 0usize;
    for (kind, seg) in toks {
        let len = seg.chars().count();
        let tok_end = cur + len;
        if tok_end > char_start && cur < char_end {
            let s_off = char_start.saturating_sub(cur);
            let e_off = char_end.min(tok_end) - cur;
            let mut sub = String::new();
            for (ci, ch) in seg.chars().enumerate() {
                if ci >= s_off && ci < e_off {
                    sub.push(ch);
                }
            }
            if !sub.is_empty() {
                if let Some((lk, ls)) = out.last_mut() {
                    if *lk == *kind {
                        ls.push_str(&sub);
                        cur = tok_end;
                        continue;
                    }
                }
                out.push((*kind, sub));
            }
        }
        cur = tok_end;
    }
    out
}

fn find_fit_char_end<F>(chars: &[char], start: usize, avail_w: i32, measure_px: &mut F) -> usize
where
    F: FnMut(&str) -> i32,
{
    let n = chars.len();
    if start >= n {
        return n;
    }
    let mut lo = start + 1;
    let mut hi = n;
    let mut best = lo;
    let mut buf = String::new();
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        buf.clear();
        for &c in &chars[start..mid] {
            buf.push(c);
        }
        if measure_px(&buf) <= avail_w {
            best = mid;
            lo = mid + 1;
        } else {
            if mid <= start + 1 {
                break;
            }
            hi = mid - 1;
        }
    }
    if best < n && best > start + 1 {
        let search_floor = start + ((best - start) * 2) / 3;
        for brk in (search_floor..best).rev() {
            let ch = chars[brk];
            if ch == ' ' || matches!(ch, ',' | ';' | ')' | ']' | '}' | '/' | '\\' | '.') {
                return brk + 1;
            }
        }
    }
    best.max(start + 1)
}

fn build_visual_code_rows_with<F>(
    lines: &[Vec<(TokenKind, String)>],
    plain_lines: &[String],
    avail_w: i32,
    word_wrap: bool,
    mut measure_px: F,
) -> Vec<VisualCodeRow>
where
    F: FnMut(&str) -> i32,
{
    let mut out = Vec::with_capacity(lines.len());
    let eff_w = avail_w.max(24);
    for (line_idx, toks) in lines.iter().enumerate() {
        let plain = plain_lines.get(line_idx).map(String::as_str).unwrap_or("");
        let chars: Vec<char> = plain.chars().collect();
        let total_chars = chars.len();
        if total_chars == 0 || !word_wrap || measure_px(plain) <= eff_w {
            let overflowed = !word_wrap && total_chars > 0 && measure_px(plain) > eff_w;
            out.push(VisualCodeRow {
                line_idx,
                is_first_wrap: true,
                char_start: 0,
                char_end: total_chars,
                segs: toks.clone(),
                overflowed,
            });
            continue;
        }
        let mut cur = 0usize;
        let mut first = true;
        while cur < total_chars {
            let end = find_fit_char_end(&chars, cur, eff_w, &mut measure_px);
            let segs = slice_tokens_by_chars(toks, cur, end);
            out.push(VisualCodeRow {
                line_idx,
                is_first_wrap: first,
                char_start: cur,
                char_end: end,
                segs,
                overflowed: false,
            });
            first = false;
            cur = end;
        }
    }
    out
}

fn normalized_sel(a: (usize, usize), b: (usize, usize)) -> ((usize, usize), (usize, usize)) {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

fn extract_code_selection_text(
    plain_lines: &[String],
    anchor: (usize, usize),
    caret: (usize, usize),
) -> String {
    if plain_lines.is_empty() {
        return String::new();
    }
    let ((sl, sc), (el, ec)) = normalized_sel(anchor, caret);
    let max_l = plain_lines.len() - 1;
    let sl = sl.min(max_l);
    let el = el.min(max_l);
    if (sl, sc) == (el, ec) {
        return String::new();
    }
    let slice_chars = |s: &str, a: usize, b: usize| -> String {
        s.chars().skip(a).take(b.saturating_sub(a)).collect()
    };
    if sl == el {
        return slice_chars(&plain_lines[sl], sc, ec);
    }
    let mut out = String::new();
    out.push_str(&plain_lines[sl].chars().skip(sc).collect::<String>());
    for mid in &plain_lines[(sl + 1)..el] {
        out.push_str("\r\n");
        out.push_str(mid);
    }
    out.push_str("\r\n");
    out.push_str(&slice_chars(&plain_lines[el], 0, ec));
    out
}

fn word_bounds_at(line: &str, char_col: usize) -> (usize, usize) {
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return (0, 0);
    }
    let idx = char_col.min(chars.len() - 1);
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    if !is_word(chars[idx]) {
        return (idx, idx + 1);
    }
    let mut s = idx;
    while s > 0 && is_word(chars[s - 1]) {
        s -= 1;
    }
    let mut e = idx + 1;
    while e < chars.len() && is_word(chars[e]) {
        e += 1;
    }
    (s, e)
}

struct PaneState {
    owner: HWND,
    hwnd: HWND,
    hwnd_shell_host: HWND,
    hwnd_tip: HWND,
    destroyed: bool,
    close_cmd_id: usize,
    flip_side_cmd_id: usize,
    dark: bool,
    dpi: u32,
    pal: ThemePalette,
    font_ui: HFONT,
    font_bold: HFONT,
    font_micro: HFONT,
    font_mono: HFONT,
    line_height: i32,
    scroll_line: usize,
    max_scroll: usize,
    current_path: Option<PathBuf>,
    current_is_dir: bool,
    current_size: u64,
    current_mtime: i64,
    mode_override: PreviewModeOverride,
    shell_available: bool,
    shell_mgr: Option<ShellPreviewManager>,
    shell_pending_gen: Option<u64>,
    shell_active_gen: Option<u64>,
    shell_prev_focus: HWND,
    shell_notice: Option<String>,
    clsid_breaker: ClsidCircuitBreaker,
    content: PreviewContent,
    visual_rows: Vec<VisualCodeRow>,
    word_wrap: bool,
    hover_full_line: bool,
    hovered_tip_key: Option<usize>,
    sel_anchor: Option<(usize, usize)>,
    sel_caret: Option<(usize, usize)>,
    sel_dragging: bool,
    btn_wrap_rect: RECT,
    btn_hover_rect: RECT,
    btn_mode_rect: RECT,
    btn_flip_rect: RECT,
    btn_close_rect: RECT,
    btn_img_loupe_rect: RECT,
    btn_img_rot_ccw_rect: RECT,
    btn_img_rot_cw_rect: RECT,
    btn_img_1to1_rect: RECT,
    btn_img_fit_rect: RECT,
    btn_img_map_rect: RECT,
    hot_wrap: bool,
    hot_hover: bool,
    hot_mode: bool,
    hot_flip: bool,
    hot_close: bool,
    hot_img_loupe: bool,
    hot_img_rot_ccw: bool,
    hot_img_rot_cw: bool,
    hot_img_1to1: bool,
    hot_img_fit: bool,
    hot_img_map: bool,
    tracking_mouse: bool,
    img_view: ImageViewState,
    txt_empty: String,
    txt_loading: String,
    txt_truncated: String,
    txt_shell_lbl: String,
    txt_builtin_lbl: String,
    txt_folder_lbl: String,
    txt_shell_loading: String,
    txt_shell_timeout: String,
    txt_shell_crashed: String,
    txt_shell_circuit_open: String,
    is_zh: bool,
    sc_flip_dock: String,
    sc_close_preview: String,
    cfg_shell_enabled: bool,
    cfg_max_text_kb: usize,
    gen_slot: Arc<AtomicU64>,
    tx: mpsc::Sender<PreviewWorkerMsg>,
    video_ctrl: VideoController,
    vid_muted: bool,
    vid_speed: f32,
    vid_canvas_rc: RECT,
    vid_hud_rc: RECT,
    vid_scrub_rc: RECT,
    vid_btn_rects: [RECT; 7],
    vid_hot_btn: Option<usize>,
    vid_hot_scrub: bool,
    vid_mouse_inside: bool,
    vid_scrubbing: bool,
    vid_last_scrub_send: Instant,
    vid_scrub_preview_hns: Option<i64>,
    vid_pan_moved: bool,
    vid_last_play_click: Option<Instant>,
    bb_dc: HDC,
    bb_bmp: HBITMAP,
    bb_old: HGDIOBJ,
    bb_w: i32,
    bb_h: i32,
}

impl Drop for PaneState {
    fn drop(&mut self) {
        self.video_ctrl.shutdown();
        self.img_view.clear_buffers();
        unsafe {
            release_back_buffer(self);
            if let Some(mgr) = self.shell_mgr.take() {
                mgr.shutdown_fast(Duration::from_millis(100));
            }
            for f in [
                &mut self.font_ui,
                &mut self.font_bold,
                &mut self.font_micro,
                &mut self.font_mono,
            ] {
                if !f.is_null() {
                    DeleteObject(*f as _);
                    *f = null_mut();
                }
            }
        }
    }
}

const WM_KILLFOCUS_PANE: u32 = 0x0008;

fn create_mono_font(dpi: u32) -> HFONT {
    let height = -((11 * dpi as i32 + 48) / 96);
    let face = wide("Consolas");
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            FF_DONTCARE as u32,
            face.as_ptr(),
        )
    }
}

fn token_color(kind: TokenKind, dark: bool) -> u32 {
    if dark {
        match kind {
            TokenKind::Normal => rgb(212, 212, 212),
            TokenKind::Keyword => rgb(197, 134, 192),
            TokenKind::TypeName => rgb(78, 201, 176),
            TokenKind::StringLit => rgb(206, 145, 120),
            TokenKind::Comment => rgb(106, 153, 85),
            TokenKind::Number => rgb(181, 206, 168),
            TokenKind::Preproc => rgb(86, 156, 214),
        }
    } else {
        match kind {
            TokenKind::Normal => rgb(36, 41, 47),
            TokenKind::Keyword => rgb(166, 38, 164),
            TokenKind::TypeName => rgb(0, 118, 110),
            TokenKind::StringLit => rgb(163, 21, 21),
            TokenKind::Comment => rgb(0, 128, 0),
            TokenKind::Number => rgb(9, 134, 88),
            TokenKind::Preproc => rgb(0, 0, 255),
        }
    }
}

fn has_shell_notice_bar(st: &PaneState) -> bool {
    st.shell_notice.is_some()
        && !matches!(st.content, PreviewContent::ShellActive { .. } | PreviewContent::Empty)
}

unsafe fn pane_body_rect(st: &PaneState) -> RECT {
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(st.hwnd, &mut rc);
    let hdr_h = scale(36, st.dpi);
    let notice_h = if has_shell_notice_bar(st) {
        scale(24, st.dpi)
    } else {
        0
    };
    let top = hdr_h + notice_h;
    RECT {
        left: 0,
        top,
        right: rc.right,
        bottom: rc.bottom.max(top),
    }
}

unsafe fn measure_mono_px(hdc: HDC, s: &str) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let w = wide(s);
    let mut sz = SIZE { cx: 0, cy: 0 };
    GetTextExtentPoint32W(hdc, w.as_ptr(), (w.len() - 1) as i32, &mut sz);
    sz.cx
}

unsafe fn code_avail_width(st: &PaneState) -> i32 {
    let mut rc: RECT = std::mem::zeroed();
    if !st.hwnd.is_null() {
        GetClientRect(st.hwnd, &mut rc);
    }
    let w = (rc.right - rc.left).max(scale(220, st.dpi));
    let gutter_w = scale(42, st.dpi);
    (w - gutter_w - scale(24, st.dpi)).max(scale(80, st.dpi))
}

unsafe fn rebuild_visual_rows(st: &mut PaneState) {
    let PreviewContent::Code {
        lines,
        plain_lines,
        ..
    } = &st.content
    else {
        st.visual_rows.clear();
        return;
    };
    let avail_w = code_avail_width(st);
    let hdc = if !st.hwnd.is_null() {
        GetDC(st.hwnd)
    } else {
        null_mut()
    };
    if hdc.is_null() {
        let char_w = scale(7, st.dpi).max(6);
        st.visual_rows = build_visual_code_rows_with(
            lines,
            plain_lines,
            avail_w,
            st.word_wrap,
            |s| s.chars().count() as i32 * char_w,
        );
        return;
    }
    let old_f = SelectObject(hdc, st.font_mono as _);
    st.visual_rows = build_visual_code_rows_with(
        lines,
        plain_lines,
        avail_w,
        st.word_wrap,
        |s| measure_mono_px(hdc, s),
    );
    SelectObject(hdc, old_f);
    ReleaseDC(st.hwnd, hdc);
}

unsafe fn hide_pane_tip(st: &mut PaneState) {
    if st.hovered_tip_key.take().is_some() && !st.hwnd_tip.is_null() {
        let mut ti: TTTOOLINFOW = std::mem::zeroed();
        ti.cbSize = std::mem::size_of::<TTTOOLINFOW>() as u32;
        ti.hwnd = st.hwnd;
        ti.uId = 1;
        SendMessageW(st.hwnd_tip, TTM_TRACKACTIVATE, 0, &ti as *const _ as LPARAM);
    }
}

unsafe fn show_pane_tip(st: &mut PaneState, key: usize, text: &str, client_x: i32, client_y: i32, use_mono: bool) {
    if st.hwnd_tip.is_null() || text.is_empty() {
        return;
    }
    let font = if use_mono { st.font_mono } else { st.font_ui };
    if !font.is_null() {
        SendMessageW(st.hwnd_tip, WM_SETFONT, font as WPARAM, 0);
    }
    let mut pt = POINT { x: client_x, y: client_y };
    ClientToScreen(st.hwnd, &mut pt);
    let lp = ((pt.x & 0xFFFF) as u32 | (((pt.y & 0xFFFF) as u32) << 16)) as LPARAM;
    if st.hovered_tip_key != Some(key) {
        let mut wt = wide(text);
        let mut ti: TTTOOLINFOW = std::mem::zeroed();
        ti.cbSize = std::mem::size_of::<TTTOOLINFOW>() as u32;
        ti.hwnd = st.hwnd;
        ti.uId = 1;
        ti.lpszText = wt.as_mut_ptr();
        SendMessageW(st.hwnd_tip, TTM_UPDATETIPTEXTW, 0, &ti as *const _ as LPARAM);
        SendMessageW(st.hwnd_tip, TTM_TRACKPOSITION, 0, lp);
        SendMessageW(st.hwnd_tip, TTM_TRACKACTIVATE, 1, &ti as *const _ as LPARAM);
        st.hovered_tip_key = Some(key);
    } else {
        SendMessageW(st.hwnd_tip, TTM_TRACKPOSITION, 0, lp);
    }
}

unsafe fn sync_pane_scrollbar(st: &mut PaneState) {
    let body = pane_body_rect(st);
    let body_h = (body.bottom - body.top - scale(26, st.dpi)).max(st.line_height);
    let visible_lines = (body_h / st.line_height.max(12)).max(1) as usize;
    let total_lines = match &st.content {
        PreviewContent::Code { .. } => st.visual_rows.len(),
        PreviewContent::Folder { entries, .. } => entries.len(),
        _ => 0,
    };
    st.max_scroll = total_lines.saturating_sub(visible_lines);
    if st.scroll_line > st.max_scroll {
        st.scroll_line = st.max_scroll;
    }
    let show_scroll = total_lines > visible_lines;
    let mut si: SCROLLINFO = std::mem::zeroed();
    si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
    si.fMask = SIF_RANGE | SIF_PAGE | SIF_POS;
    if show_scroll {
        si.nMin = 0;
        si.nMax = total_lines.saturating_sub(1) as i32;
        si.nPage = visible_lines as u32;
        si.nPos = st.scroll_line as i32;
    } else {
        si.nMin = 0;
        si.nMax = 0;
        si.nPage = 0;
        si.nPos = 0;
    }
    SetScrollInfo(st.hwnd, SB_VERT, &si, 1);
}

unsafe fn paint_image_fitted(
    hdc: HDC,
    rc: &RECT,
    img: &DecodedImage,
    dark: bool,
    dpi: u32,
) {
    if !crate::image_view::has_valid_bgra(img) {
        return;
    }
    let avail_w = (rc.right - rc.left).max(1);
    let avail_h = (rc.bottom - rc.top).max(1);
    let sx = avail_w as f64 / img.width.max(1) as f64;
    let sy = avail_h as f64 / img.height.max(1) as f64;
    let sc = sx.min(sy).min(1.0);
    let dw = ((img.width as f64 * sc).round() as i32).max(1);
    let dh = ((img.height as f64 * sc).round() as i32).max(1);
    let dx = rc.left + (avail_w - dw) / 2;
    let dy = rc.top + (avail_h - dh) / 2;

    if img.has_alpha {
        let c1 = if dark { rgb(42, 42, 46) } else { rgb(232, 232, 236) };
        let c2 = if dark { rgb(30, 30, 34) } else { rgb(212, 212, 218) };
        let b1 = CreateSolidBrush(c1);
        let b2 = CreateSolidBrush(c2);
        let cell = scale(8, dpi).max(4);
        let mut yy = dy;
        let mut row = 0;
        while yy < dy + dh {
            let y2 = (yy + cell).min(dy + dh);
            let mut xx = dx;
            let mut col = 0;
            while xx < dx + dw {
                let x2 = (xx + cell).min(dx + dw);
                let cr = RECT { left: xx, top: yy, right: x2, bottom: y2 };
                FillRect(hdc, &cr, if (row + col) % 2 == 0 { b1 } else { b2 });
                xx += cell;
                col += 1;
            }
            yy += cell;
            row += 1;
        }
        DeleteObject(b1 as _);
        DeleteObject(b2 as _);
    }

    // Composite premultiplied / ARGB onto background copy before StretchDIBits
    let bg_r: u8 = if dark { 24 } else { 246 };
    let bg_g: u8 = if dark { 24 } else { 246 };
    let bg_b: u8 = if dark { 26 } else { 248 };
    let mut composited;
    let bits_ptr: *const u8 = if img.has_alpha {
        composited = img.bgra.clone();
        for px in composited.chunks_exact_mut(4) {
            let a = px[3] as u32;
            if a < 255 {
                let inv = 255 - a;
                px[0] = ((px[0] as u32 * a + bg_b as u32 * inv) / 255) as u8;
                px[1] = ((px[1] as u32 * a + bg_g as u32 * inv) / 255) as u8;
                px[2] = ((px[2] as u32 * a + bg_r as u32 * inv) / 255) as u8;
                px[3] = 255;
            }
        }
        composited.as_ptr()
    } else {
        img.bgra.as_ptr()
    };

    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: img.width,
        biHeight: -img.height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    SetStretchBltMode(hdc, HALFTONE);
    StretchDIBits(
        hdc,
        dx,
        dy,
        dw,
        dh,
        0,
        0,
        img.width,
        img.height,
        bits_ptr as *const _,
        &bi,
        DIB_RGB_COLORS,
        SRCCOPY,
    );
}

fn fmt_fps_short(fps: f64) -> String {
    if (fps - fps.round()).abs() < 0.05 {
        format!("{:.0}fps", fps.round())
    } else {
        format!("{fps:.2}fps")
    }
}

fn speed_label(sp: f32) -> String {
    if (sp - 0.5).abs() < 0.05 {
        String::from("0.5×")
    } else if (sp - 1.0).abs() < 0.05 {
        String::from("1×")
    } else if (sp - 1.5).abs() < 0.05 {
        String::from("1.5×")
    } else {
        String::from("2×")
    }
}

fn next_video_speed(cur: f32) -> f32 {
    if cur < 0.8 {
        1.0
    } else if cur < 1.25 {
        1.5
    } else if cur < 1.75 {
        2.0
    } else {
        0.5
    }
}

unsafe fn release_back_buffer(st: &mut PaneState) {
    if !st.bb_dc.is_null() {
        if !st.bb_old.is_null() {
            SelectObject(st.bb_dc, st.bb_old);
        }
        if !st.bb_bmp.is_null() {
            DeleteObject(st.bb_bmp as _);
        }
        DeleteDC(st.bb_dc);
    } else if !st.bb_bmp.is_null() {
        DeleteObject(st.bb_bmp as _);
    }
    st.bb_dc = null_mut();
    st.bb_bmp = null_mut();
    st.bb_old = null_mut();
    st.bb_w = 0;
    st.bb_h = 0;
}

unsafe fn ensure_back_buffer(st: &mut PaneState, hdc_win: HDC, w: i32, h: i32) -> HDC {
    if st.bb_dc.is_null() || st.bb_bmp.is_null() || st.bb_w != w || st.bb_h != h {
        release_back_buffer(st);
        let dc = CreateCompatibleDC(hdc_win);
        let bmp = CreateCompatibleBitmap(hdc_win, w, h);
        if dc.is_null() || bmp.is_null() {
            if !bmp.is_null() {
                DeleteObject(bmp as _);
            }
            if !dc.is_null() {
                DeleteDC(dc);
            }
            return null_mut();
        }
        let old = SelectObject(dc, bmp as HGDIOBJ);
        st.bb_dc = dc;
        st.bb_bmp = bmp;
        st.bb_old = old;
        st.bb_w = w;
        st.bb_h = h;
    }
    st.bb_dc
}

unsafe fn paint_pane(st: &mut PaneState) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc_win = BeginPaint(st.hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(st.hwnd, &mut rc);
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);

    let hdc = ensure_back_buffer(st, hdc_win, w, h);
    if hdc.is_null() {
        EndPaint(st.hwnd, &ps);
        return;
    }

    let dpi = st.dpi;
    let hdr_h = scale(36, dpi);
    let hdr_bg = if st.dark { rgb(26, 27, 30) } else { rgb(243, 244, 246) };
    let body_bg = if st.dark { rgb(14, 15, 17) } else { rgb(252, 252, 253) };
    let border_col = if st.dark { rgb(54, 56, 62) } else { rgb(216, 220, 226) };
    let fg_main = st.pal.list_fg;
    let fg_muted = if st.dark { rgb(148, 154, 166) } else { rgb(100, 110, 125) };

    let b_body = CreateSolidBrush(body_bg);
    FillRect(hdc, &rc, b_body);
    DeleteObject(b_body as _);

    let hdr_rc = RECT { left: 0, top: 0, right: w, bottom: hdr_h };
    let b_hdr = CreateSolidBrush(hdr_bg);
    FillRect(hdc, &hdr_rc, b_hdr);
    DeleteObject(b_hdr as _);

    let pen = CreatePen(PS_SOLID, 1, border_col);
    let old_pen = SelectObject(hdc, pen as _);
    MoveToEx(hdc, 0, hdr_h - 1, null_mut());
    LineTo(hdc, w, hdr_h - 1);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as _);

    // Header buttons (right-to-left): [×] [⇄] [Shell] [⋯] [↩]
    let btn_sz = scale(22, dpi);
    let pad = scale(8, dpi);
    let gap_x = scale(4, dpi);
    let btn_y = (hdr_h - btn_sz) / 2;
    let mut right_edge = (w - pad).max(pad + btn_sz);

    let alloc_btn = |right: &mut i32, bw: i32| -> RECT {
        let x0 = (*right - bw).max(pad);
        let rc_b = RECT { left: x0, top: btn_y, right: x0 + bw, bottom: btn_y + btn_sz };
        *right = x0 - gap_x;
        rc_b
    };

    st.btn_close_rect = alloc_btn(&mut right_edge, btn_sz);
    st.btn_flip_rect = alloc_btn(&mut right_edge, btn_sz);

    let show_mode_btn = st.shell_available && !st.current_is_dir;
    if show_mode_btn {
        st.btn_mode_rect = alloc_btn(&mut right_edge, scale(52, dpi));
    } else {
        st.btn_mode_rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    }

    let is_code = matches!(st.content, PreviewContent::Code { .. });
    if is_code {
        st.btn_hover_rect = alloc_btn(&mut right_edge, btn_sz);
        st.btn_wrap_rect = alloc_btn(&mut right_edge, btn_sz);
    } else {
        st.btn_hover_rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        st.btn_wrap_rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    }

    let is_visual = matches!(st.content, PreviewContent::Image(_) | PreviewContent::Video(_));
    let zero_rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    if is_visual && right_edge - pad >= scale(176, dpi) {
        st.btn_img_map_rect = alloc_btn(&mut right_edge, scale(if st.is_zh { 32 } else { 30 }, dpi));
        st.btn_img_fit_rect = alloc_btn(&mut right_edge, scale(if st.is_zh { 32 } else { 26 }, dpi));
        st.btn_img_1to1_rect = alloc_btn(&mut right_edge, scale(28, dpi));
        st.btn_img_rot_cw_rect = alloc_btn(&mut right_edge, btn_sz);
        st.btn_img_rot_ccw_rect = alloc_btn(&mut right_edge, btn_sz);
        st.btn_img_loupe_rect = alloc_btn(&mut right_edge, scale(if st.is_zh { 32 } else { 38 }, dpi));
    } else if is_visual && right_edge - pad >= scale(104, dpi) {
        st.btn_img_map_rect = zero_rc;
        st.btn_img_fit_rect = alloc_btn(&mut right_edge, scale(if st.is_zh { 32 } else { 26 }, dpi));
        st.btn_img_1to1_rect = zero_rc;
        st.btn_img_rot_cw_rect = alloc_btn(&mut right_edge, btn_sz);
        st.btn_img_rot_ccw_rect = alloc_btn(&mut right_edge, btn_sz);
        st.btn_img_loupe_rect = zero_rc;
    } else {
        st.btn_img_map_rect = zero_rc;
        st.btn_img_fit_rect = zero_rc;
        st.btn_img_1to1_rect = zero_rc;
        st.btn_img_rot_cw_rect = zero_rc;
        st.btn_img_rot_ccw_rect = zero_rc;
        st.btn_img_loupe_rect = zero_rc;
    }
    let title_right = right_edge;

    let fill_pill = |rc_b: &RECT, col: u32| {
        if rc_b.right > rc_b.left {
            let bp = CreateSolidBrush(col);
            FillRect(hdc, rc_b, bp);
            DeleteObject(bp as _);
        }
    };

    if st.hot_close {
        fill_pill(&st.btn_close_rect, if st.dark { rgb(95, 36, 40) } else { rgb(239, 198, 198) });
    }
    fill_pill(
        &st.btn_flip_rect,
        if st.hot_flip {
            if st.dark { rgb(58, 66, 82) } else { rgb(219, 230, 245) }
        } else if st.dark {
            rgb(38, 40, 46)
        } else {
            rgb(230, 233, 238)
        },
    );
    if show_mode_btn {
        let pill_bg = if st.hot_mode {
            if st.dark { rgb(58, 66, 82) } else { rgb(219, 230, 245) }
        } else if matches!(st.content, PreviewContent::ShellActive { .. }) {
            if st.dark { rgb(34, 68, 118) } else { rgb(208, 226, 250) }
        } else if st.dark {
            rgb(38, 40, 46)
        } else {
            rgb(230, 233, 238)
        };
        fill_pill(&st.btn_mode_rect, pill_bg);
    }
    if is_code {
        let hover_active = st.hover_full_line && !st.word_wrap;
        let h_bg = if st.hot_hover {
            if st.dark { rgb(72, 54, 24) } else { rgb(248, 226, 184) }
        } else if hover_active {
            if st.dark { rgb(66, 42, 14) } else { rgb(254, 235, 198) }
        } else if st.hover_full_line {
            if st.dark { rgb(46, 38, 26) } else { rgb(242, 234, 218) }
        } else if st.dark {
            rgb(38, 40, 46)
        } else {
            rgb(230, 233, 238)
        };
        fill_pill(&st.btn_hover_rect, h_bg);

        let w_bg = if st.hot_wrap {
            if st.dark { rgb(46, 82, 132) } else { rgb(205, 224, 250) }
        } else if st.word_wrap {
            if st.dark { rgb(27, 58, 97) } else { rgb(219, 234, 254) }
        } else if st.dark {
            rgb(38, 40, 46)
        } else {
            rgb(230, 233, 238)
        };
        fill_pill(&st.btn_wrap_rect, w_bg);
    }
    if is_visual {
        let notice_h = if has_shell_notice_bar(st) {
            scale(24, dpi)
        } else {
            0
        };
        let is_video_cur = matches!(st.content, PreviewContent::Video(_));
        let est_vp = RECT {
            left: scale(4, dpi),
            top: hdr_h + notice_h + scale(4, dpi),
            right: (w - scale(4, dpi)).max(scale(4, dpi) + 1),
            bottom: (h - if is_video_cur { scale(4, dpi) } else { scale(28, dpi) })
                .max(hdr_h + scale(5, dpi)),
        };
        let (is_1to1, loupe_active) = if let Some(im) = visual_image(&st.content) {
            (
                !st.img_view.fit_mode && (st.img_view.effective_zoom(im, &est_vp) - 1.0).abs() < 0.02,
                st.img_view.is_loupe_active(im, &est_vp),
            )
        } else {
            (false, false)
        };
        let idle_bg = if st.dark { rgb(38, 40, 46) } else { rgb(230, 233, 238) };
        let blue_hot = if st.dark { rgb(46, 82, 132) } else { rgb(205, 224, 250) };
        let blue_act = if st.dark { rgb(27, 58, 97) } else { rgb(219, 234, 254) };
        let amber_hot = if st.dark { rgb(72, 54, 24) } else { rgb(248, 226, 184) };
        let amber_act = if st.dark { rgb(66, 42, 14) } else { rgb(254, 235, 198) };

        let rot_active = st.img_view.rotation_quarters != 0;
        fill_pill(
            &st.btn_img_loupe_rect,
            if st.hot_img_loupe { amber_hot } else if loupe_active { amber_act } else { idle_bg },
        );
        fill_pill(
            &st.btn_img_rot_ccw_rect,
            if st.hot_img_rot_ccw { blue_hot } else if rot_active { blue_act } else { idle_bg },
        );
        fill_pill(
            &st.btn_img_rot_cw_rect,
            if st.hot_img_rot_cw { blue_hot } else if rot_active { blue_act } else { idle_bg },
        );
        fill_pill(
            &st.btn_img_1to1_rect,
            if st.hot_img_1to1 { blue_hot } else if is_1to1 { blue_act } else { idle_bg },
        );
        fill_pill(
            &st.btn_img_fit_rect,
            if st.hot_img_fit { blue_hot } else if st.img_view.fit_mode { blue_act } else { idle_bg },
        );
        fill_pill(
            &st.btn_img_map_rect,
            if st.hot_img_map { blue_hot } else if st.img_view.minimap_on { blue_act } else { idle_bg },
        );
    }

    SetBkMode(hdc, TRANSPARENT as i32);

    // Draw button glyphs
    let old_f = SelectObject(hdc, st.font_bold as _);
    SetTextColor(hdc, if st.hot_close { rgb(255, 255, 255) } else { fg_muted });
    let x_str = wide("×");
    let mut r_close = st.btn_close_rect;
    DrawTextW(hdc, x_str.as_ptr(), (x_str.len() - 1) as i32, &mut r_close, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

    SetTextColor(hdc, if st.hot_flip { fg_main } else { fg_muted });
    let f_str = wide("⇄");
    let mut r_flip = st.btn_flip_rect;
    DrawTextW(hdc, f_str.as_ptr(), (f_str.len() - 1) as i32, &mut r_flip, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

    if is_code {
        SelectObject(hdc, st.font_micro as _);
        SetTextColor(
            hdc,
            if st.hover_full_line {
                if st.dark { rgb(251, 191, 36) } else { rgb(180, 83, 9) }
            } else {
                fg_muted
            },
        );
        let hv_str = wide("⋯");
        let mut r_hv = st.btn_hover_rect;
        DrawTextW(hdc, hv_str.as_ptr(), (hv_str.len() - 1) as i32, &mut r_hv, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

        SetTextColor(
            hdc,
            if st.word_wrap {
                if st.dark { rgb(125, 211, 252) } else { rgb(29, 78, 216) }
            } else {
                fg_muted
            },
        );
        let wp_str = wide("↩");
        let mut r_wp = st.btn_wrap_rect;
        DrawTextW(hdc, wp_str.as_ptr(), (wp_str.len() - 1) as i32, &mut r_wp, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }
    if is_visual && st.btn_img_fit_rect.right > st.btn_img_fit_rect.left {
        SelectObject(hdc, st.font_micro as _);
        let is_video_cur = matches!(st.content, PreviewContent::Video(_));
        let est_vp = RECT {
            left: scale(4, dpi),
            top: hdr_h + scale(4, dpi),
            right: (w - scale(4, dpi)).max(scale(4, dpi) + 1),
            bottom: (h - if is_video_cur { scale(4, dpi) } else { scale(28, dpi) })
                .max(hdr_h + scale(5, dpi)),
        };
        let (is_1to1, loupe_active) = if let Some(im) = visual_image(&st.content) {
            (
                !st.img_view.fit_mode && (st.img_view.effective_zoom(im, &est_vp) - 1.0).abs() < 0.02,
                st.img_view.is_loupe_active(im, &est_vp),
            )
        } else {
            (false, false)
        };
        let active_blue = if st.dark { rgb(125, 211, 252) } else { rgb(29, 78, 216) };
        let active_amber = if st.dark { rgb(251, 191, 36) } else { rgb(180, 83, 9) };
        let rot_active = st.img_view.rotation_quarters != 0;

        if st.btn_img_rot_ccw_rect.right > st.btn_img_rot_ccw_rect.left {
            let ccw_col = if rot_active || st.hot_img_rot_ccw { active_blue } else { fg_muted };
            crate::ui_draw::draw_rotate_icon(hdc, &st.btn_img_rot_ccw_rect, false, ccw_col, dpi);
        }
        if st.btn_img_rot_cw_rect.right > st.btn_img_rot_cw_rect.left {
            let cw_col = if rot_active || st.hot_img_rot_cw { active_blue } else { fg_muted };
            crate::ui_draw::draw_rotate_icon(hdc, &st.btn_img_rot_cw_rect, true, cw_col, dpi);
        }

        let img_btns: [(&RECT, &str, bool, u32); 4] = [
            (&st.btn_img_loupe_rect, if st.is_zh { "取色" } else { "Loupe" }, loupe_active || st.hot_img_loupe, active_amber),
            (&st.btn_img_1to1_rect, "1:1", is_1to1 || st.hot_img_1to1, active_blue),
            (&st.btn_img_fit_rect, if st.is_zh { "适配" } else { "Fit" }, st.img_view.fit_mode || st.hot_img_fit, active_blue),
            (&st.btn_img_map_rect, if st.is_zh { "鸟瞰" } else { "Map" }, st.img_view.minimap_on || st.hot_img_map, active_blue),
        ];
        for (rc_b, lbl, lit, lit_col) in img_btns {
            if rc_b.right > rc_b.left {
                SetTextColor(hdc, if lit { lit_col } else { fg_muted });
                let wl = wide(lbl);
                let mut rb = *rc_b;
                DrawTextW(hdc, wl.as_ptr(), (wl.len() - 1) as i32, &mut rb, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            }
        }
    }

    // Draw mode pill label
    if show_mode_btn {
        SelectObject(hdc, st.font_micro as _);
        SetTextColor(hdc, fg_main);
        let lbl = if matches!(st.content, PreviewContent::ShellActive { .. }) {
            &st.txt_builtin_lbl
        } else {
            &st.txt_shell_lbl
        };
        let wl = wide(lbl);
        let mut rm = st.btn_mode_rect;
        DrawTextW(hdc, wl.as_ptr(), (wl.len() - 1) as i32, &mut rm, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    }

    // Header title + subtitle
    let title = st
        .current_path
        .as_ref()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| String::from("Preview"));
    let sub = if st.current_path.is_none() {
        String::new()
    } else {
        match &st.content {
            PreviewContent::Image(im) => {
                let est_vp = RECT {
                    left: scale(4, dpi),
                    top: hdr_h + scale(4, dpi),
                    right: (w - scale(4, dpi)).max(scale(4, dpi) + 1),
                    bottom: (h - scale(28, dpi)).max(hdr_h + scale(5, dpi)),
                };
                let z_pct = (st.img_view.effective_zoom(im, &est_vp) * 100.0).round() as i32;
                let rot_deg = st.img_view.rotation_degrees();
                if rot_deg != 0 {
                    format!(
                        "{} · {}×{} · {}° · {}% · {}",
                        im.source_label,
                        im.orig_width,
                        im.orig_height,
                        rot_deg,
                        z_pct,
                        fmt_size_short(st.current_size, st.current_is_dir)
                    )
                } else {
                    format!(
                        "{} · {}×{} · {}% · {}",
                        im.source_label,
                        im.orig_width,
                        im.orig_height,
                        z_pct,
                        fmt_size_short(st.current_size, st.current_is_dir)
                    )
                }
            }
            PreviewContent::Video(v) => {
                let est_vp = RECT {
                    left: scale(4, dpi),
                    top: hdr_h + scale(4, dpi),
                    right: (w - scale(4, dpi)).max(scale(4, dpi) + 1),
                    bottom: (h - scale(4, dpi)).max(hdr_h + scale(5, dpi)),
                };
                let z_pct = (st.img_view.effective_zoom(&v.frame.image, &est_vp) * 100.0).round() as i32;
                let rot_deg = st.img_view.rotation_degrees();
                if rot_deg != 0 {
                    format!(
                        "Video · {}×{} · {} · {}° · {}% · {}",
                        v.meta.orig_width,
                        v.meta.orig_height,
                        fmt_fps_short(v.meta.fps()),
                        rot_deg,
                        z_pct,
                        fmt_size_short(st.current_size, false)
                    )
                } else {
                    format!(
                        "Video · {}×{} · {} · {}% · {}",
                        v.meta.orig_width,
                        v.meta.orig_height,
                        fmt_fps_short(v.meta.fps()),
                        z_pct,
                        fmt_size_short(st.current_size, false)
                    )
                }
            }
            PreviewContent::Code { encoding, lang, .. } => format!(
                "{} · {} · {}",
                lang.label(),
                encoding,
                fmt_size_short(st.current_size, false)
            ),
            PreviewContent::Folder { shown, more, .. } => format!(
                "{} · {}{}",
                st.txt_folder_lbl,
                shown,
                if *more { "+" } else { "" }
            ),
            PreviewContent::ShellActive { handler_name } => format!(
                "{handler_name} · {}",
                fmt_size_short(st.current_size, st.current_is_dir)
            ),
            _ => format!(
                "{} · {}",
                fmt_size_short(st.current_size, st.current_is_dir),
                fmt_mtime_short(st.current_mtime)
            ),
        }
    };

    SelectObject(hdc, st.font_bold as _);
    SetTextColor(hdc, fg_main);
    let mut rt = RECT {
        left: pad,
        top: scale(3, dpi),
        right: title_right.max(pad),
        bottom: scale(20, dpi),
    };
    let wt = wide(&title);
    DrawTextW(
        hdc,
        wt.as_ptr(),
        (wt.len() - 1) as i32,
        &mut rt,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    if !sub.is_empty() {
        SelectObject(hdc, st.font_micro as _);
        SetTextColor(hdc, fg_muted);
        let mut rs = RECT {
            left: pad,
            top: scale(19, dpi),
            right: title_right.max(pad),
            bottom: hdr_h - scale(2, dpi),
        };
        let ws = wide(&sub);
        DrawTextW(
            hdc,
            ws.as_ptr(),
            (ws.len() - 1) as i32,
            &mut rs,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
    }

    // Body rendering (only when Shell HWND is hidden)
    let notice_h = if has_shell_notice_bar(st) {
        scale(24, dpi)
    } else {
        0
    };
    if notice_h > 0 {
        if let Some(msg) = &st.shell_notice {
            let n_bg = if st.dark { rgb(56, 42, 18) } else { rgb(255, 244, 214) };
            let n_fg = if st.dark { rgb(247, 198, 92) } else { rgb(146, 90, 0) };
            let n_rc = RECT {
                left: 0,
                top: hdr_h,
                right: w,
                bottom: hdr_h + notice_h,
            };
            let b_n = CreateSolidBrush(n_bg);
            FillRect(hdc, &n_rc, b_n);
            DeleteObject(b_n as _);

            let pen_n = CreatePen(PS_SOLID, 1, border_col);
            let old_pn = SelectObject(hdc, pen_n as _);
            MoveToEx(hdc, 0, hdr_h + notice_h - 1, null_mut());
            LineTo(hdc, w, hdr_h + notice_h - 1);
            SelectObject(hdc, old_pn);
            DeleteObject(pen_n as _);

            SelectObject(hdc, st.font_micro as _);
            SetTextColor(hdc, n_fg);
            let mut trc = RECT {
                left: pad,
                top: hdr_h,
                right: (w - pad).max(pad),
                bottom: hdr_h + notice_h,
            };
            let wn = wide(msg);
            DrawTextW(
                hdc,
                wn.as_ptr(),
                (wn.len() - 1) as i32,
                &mut trc,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
    }
    let body_top = hdr_h + notice_h;
    let body = RECT {
        left: 0,
        top: body_top,
        right: w,
        bottom: h.max(body_top),
    };
    let zero_rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    if !matches!(st.content, PreviewContent::Video(_)) {
        st.vid_canvas_rc = zero_rc;
        st.vid_hud_rc = zero_rc;
        st.vid_scrub_rc = zero_rc;
        st.vid_btn_rects = [zero_rc; 7];
    }
    if !matches!(st.content, PreviewContent::Image(_) | PreviewContent::Video(_)) {
        st.img_view.canvas_rc = zero_rc;
        st.img_view.minimap_rc = zero_rc;
        st.img_view.minimap_img_rc = zero_rc;
    }
    match &st.content {
        PreviewContent::Empty | PreviewContent::Loading => {
            SelectObject(hdc, st.font_ui as _);
            SetTextColor(hdc, fg_muted);
            let msg = if matches!(st.content, PreviewContent::Loading) {
                if st.shell_pending_gen.is_some() {
                    &st.txt_shell_loading
                } else {
                    &st.txt_loading
                }
            } else {
                &st.txt_empty
            };
            let wm = wide(msg);
            let mut r = body;
            DrawTextW(
                hdc,
                wm.as_ptr(),
                (wm.len() - 1) as i32,
                &mut r,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        PreviewContent::Image(im) => {
            let foot_h = scale(26, dpi);
            let img_rc = RECT {
                left: body.left + scale(4, dpi),
                top: body.top + scale(4, dpi),
                right: (body.right - scale(4, dpi)).max(body.left + 1),
                bottom: (body.bottom - foot_h - scale(2, dpi)).max(body.top + 1),
            };
            paint_image_viewport(hdc, &img_rc, im, &mut st.img_view, st.dark, dpi);
            paint_image_minimap(hdc, &img_rc, im, &mut st.img_view, st.dark, dpi);

            let active_pair = st.img_view.active_sample(im, &img_rc);
            if st.img_view.is_loupe_active(im, &img_rc) {
                if let Some((ref smp, anchor_pt)) = active_pair {
                    paint_image_loupe(
                        hdc,
                        &img_rc,
                        im,
                        &st.img_view,
                        smp,
                        anchor_pt,
                        st.dark,
                        dpi,
                        st.font_mono,
                        st.font_micro,
                    );
                }
            }

            let eff_zoom = st.img_view.effective_zoom(im, &img_rc);
            let size_str = fmt_size_short(st.current_size, false);
            let mtime_str = fmt_mtime_short(st.current_mtime);
            let foot_rc = RECT {
                left: body.left,
                top: (body.bottom - foot_h).max(body.top),
                right: w,
                bottom: body.bottom,
            };
            paint_image_footer_bar(
                hdc,
                &foot_rc,
                im,
                &st.img_view,
                active_pair.as_ref().map(|(s, _)| s),
                eff_zoom,
                &size_str,
                &mtime_str,
                st.dark,
                dpi,
                st.font_micro,
                st.font_mono,
            );
        }
        PreviewContent::Video(v) => {
            // Maximize visual area: video occupies the entire body; minimap sits top-right clear of bottom HUD
            let canvas_rc = RECT {
                left: body.left + scale(4, dpi),
                top: body.top + scale(4, dpi),
                right: (body.right - scale(4, dpi)).max(body.left + 1),
                bottom: (body.bottom - scale(4, dpi)).max(body.top + 1),
            };
            st.vid_canvas_rc = canvas_rc;
            paint_image_viewport(hdc, &canvas_rc, &v.frame.image, &mut st.img_view, st.dark, dpi);
            paint_image_minimap_ex(hdc, &canvas_rc, &v.frame.image, &mut st.img_view, st.dark, dpi, true);

            let hud_visible = st.vid_mouse_inside || st.vid_scrubbing;
            if !hud_visible {
                st.vid_hud_rc = zero_rc;
                st.vid_scrub_rc = zero_rc;
                st.vid_btn_rects = [zero_rc; 7];
            } else {
                let body_h = (body.bottom - body.top).max(1);
            let hud_h = scale(64, dpi).min(body_h);
            let min_hud_w = scale(220, dpi).min((w - scale(8, dpi)).max(1));
            let hud_w = (w - scale(16, dpi)).clamp(min_hud_w, scale(430, dpi));
            let hud_left = ((w - hud_w) / 2).max(scale(4, dpi));
            let hud_top = (body.bottom - hud_h - scale(10, dpi)).max(body.top + scale(4, dpi));
            let hud_rc = RECT {
                left: hud_left,
                top: hud_top,
                right: (hud_left + hud_w).min(w - scale(4, dpi)),
                bottom: (hud_top + hud_h).min(body.bottom - scale(4, dpi)),
            };
            st.vid_hud_rc = hud_rc;

            let hud_pad = scale(10, dpi);
            let disp_hns = st.vid_scrub_preview_hns.unwrap_or(v.frame.pts_hns);
            let dur_hns = v.meta.duration_hns;
            let time_str = if dur_hns > 0 {
                format!(
                    "{} / {} · F{}",
                    format_timecode(disp_hns, true),
                    format_timecode(dur_hns, false),
                    v.frame.frame_index
                )
            } else {
                format!("{} · F{}", format_timecode(disp_hns, true), v.frame.frame_index)
            };

            let row1_y = hud_rc.top + scale(5, dpi);
            let row1_h = scale(18, dpi);
            let avail_w = (hud_rc.right - hud_rc.left - hud_pad * 2).max(40);
            let time_w = scale(136, dpi).min((avail_w / 2).max(scale(74, dpi)));
            let scrub_right = (hud_rc.right - hud_pad - time_w - scale(8, dpi))
                .max(hud_rc.left + hud_pad + scale(32, dpi));
            let scrub_rc = RECT {
                left: hud_rc.left + hud_pad,
                top: row1_y,
                right: scrub_right,
                bottom: row1_y + row1_h,
            };
            st.vid_scrub_rc = scrub_rc;

            let time_rc = RECT {
                left: scrub_right + scale(6, dpi),
                top: row1_y,
                right: (hud_rc.right - hud_pad).max(scrub_right + scale(6, dpi)),
                bottom: row1_y + row1_h,
            };
            let frac = if dur_hns > 0 {
                (disp_hns as f64 / dur_hns as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };

            let row2_y = hud_rc.top + scale(27, dpi);
            let btn_h = scale(30, dpi);
            let gap = scale(6, dpi);
            let widths = [
                scale(34, dpi),
                scale(34, dpi),
                scale(42, dpi),
                scale(34, dpi),
                scale(40, dpi),
                scale(36, dpi),
                scale(36, dpi),
            ];
            let total_bw: i32 = widths.iter().sum::<i32>() + gap * 6;
            let mut bx = (hud_rc.left + ((hud_rc.right - hud_rc.left - total_bw) / 2))
                .max(hud_rc.left + hud_pad);
            for (i, &bw) in widths.iter().enumerate() {
                let r_b = RECT {
                    left: bx,
                    top: row2_y,
                    right: (bx + bw).min(hud_rc.right - hud_pad),
                    bottom: (row2_y + btn_h).min(hud_rc.bottom - scale(4, dpi)),
                };
                st.vid_btn_rects[i] = r_b;
                bx += bw + gap;
            }

            let copied_active = v
                .copied_flash_until
                .is_some_and(|t| Instant::now() < t);
            let spd_txt = speed_label(v.speed);
            let kinds = [
                crate::ui_draw::VideoBtnIcon::Restart,
                crate::ui_draw::VideoBtnIcon::PrevFrame,
                if v.playing {
                    crate::ui_draw::VideoBtnIcon::Pause
                } else {
                    crate::ui_draw::VideoBtnIcon::Play
                },
                crate::ui_draw::VideoBtnIcon::NextFrame,
                crate::ui_draw::VideoBtnIcon::Speed,
                if !v.meta.has_audio || v.muted {
                    crate::ui_draw::VideoBtnIcon::Muted
                } else {
                    crate::ui_draw::VideoBtnIcon::Unmuted
                },
                if copied_active {
                    crate::ui_draw::VideoBtnIcon::CopiedCheck
                } else {
                    crate::ui_draw::VideoBtnIcon::CopyFrame
                },
            ];
            crate::ui_draw::draw_video_floating_hud(
                hdc,
                &hud_rc,
                &scrub_rc,
                &time_rc,
                &time_str,
                frac,
                st.vid_hot_scrub || st.vid_scrubbing,
                &st.vid_btn_rects,
                &kinds,
                &spd_txt,
                st.vid_hot_btn,
                v.playing,
                !v.meta.has_audio,
                st.dark,
                dpi,
                st.font_bold,
                st.font_micro,
            );
            }

            if st.img_view.is_loupe_active(&v.frame.image, &canvas_rc) && !st.vid_scrubbing {
                if let Some((ref smp, anchor_pt)) = st.img_view.active_sample(&v.frame.image, &canvas_rc) {
                    if !pt_in_rect(&st.vid_hud_rc, anchor_pt) {
                        paint_image_loupe(
                            hdc,
                            &canvas_rc,
                            &v.frame.image,
                            &st.img_view,
                            smp,
                            anchor_pt,
                            st.dark,
                            dpi,
                            st.font_mono,
                            st.font_micro,
                        );
                    }
                }
            }
        }
        PreviewContent::Code {
            plain_lines,
            truncated,
            total_lines,
            ..
        } => {
            let foot_h = if *truncated { scale(22, dpi) } else { 0 };
            let code_bottom = (body.bottom - foot_h).max(body.top);
            let gutter_w = scale(42, dpi);
            let g_bg = if st.dark { rgb(20, 21, 24) } else { rgb(245, 246, 248) };
            let bg_g = CreateSolidBrush(g_bg);
            let grc = RECT {
                left: 0,
                top: body.top,
                right: gutter_w.min(w),
                bottom: code_bottom,
            };
            FillRect(hdc, &grc, bg_g);
            DeleteObject(bg_g as _);

            let sel_range = match (st.sel_anchor, st.sel_caret) {
                (Some(a), Some(c)) if a != c => Some(normalized_sel(a, c)),
                _ => None,
            };
            let sel_brush = if sel_range.is_some() {
                CreateSolidBrush(if st.dark { rgb(38, 79, 120) } else { rgb(173, 214, 255) })
            } else {
                null_mut()
            };

            SelectObject(hdc, st.font_mono as _);
            let lh = st.line_height.max(14);
            let text_left = gutter_w + scale(8, dpi);
            let text_right = (w - scale(if st.word_wrap { 6 } else { 14 }, dpi)).max(text_left);
            let mut y = body.top + scale(6, dpi);
            for vrow in st.visual_rows.iter().skip(st.scroll_line) {
                if y >= code_bottom {
                    break;
                }
                if vrow.is_first_wrap {
                    let lno = format!("{:>4}", vrow.line_idx + 1);
                    let wlno = wide(&lno);
                    SetTextColor(hdc, fg_muted);
                    let mut rg = RECT {
                        left: scale(2, dpi),
                        top: y,
                        right: gutter_w - scale(6, dpi),
                        bottom: y + lh,
                    };
                    DrawTextW(hdc, wlno.as_ptr(), (wlno.len() - 1) as i32, &mut rg, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                }

                // Paint active text selection background for this visual row
                if let (Some(((sl, sc), (el, ec))), Some(plain)) =
                    (sel_range, plain_lines.get(vrow.line_idx))
                {
                    if vrow.line_idx >= sl && vrow.line_idx <= el {
                        let req_s = if vrow.line_idx == sl { sc } else { 0 };
                        let req_e = if vrow.line_idx == el { ec } else { usize::MAX };
                        let row_s = req_s.clamp(vrow.char_start, vrow.char_end);
                        let row_e = req_e.clamp(vrow.char_start, vrow.char_end);
                        let spans_newline = vrow.line_idx < el && vrow.char_end == plain.chars().count();
                        if row_e > row_s || spans_newline {
                            let pre: String = plain
                                .chars()
                                .skip(vrow.char_start)
                                .take(row_s - vrow.char_start)
                                .collect();
                            let sel_s: String = plain
                                .chars()
                                .skip(row_s)
                                .take(row_e - row_s)
                                .collect();
                            let x0 = text_left + measure_mono_px(hdc, &pre);
                            let mut x1 = x0 + measure_mono_px(hdc, &sel_s);
                            if spans_newline {
                                x1 = (x1 + scale(6, dpi)).min(text_right);
                            }
                            let sx0 = x0.clamp(text_left, text_right);
                            let sx1 = x1.clamp(sx0, text_right);
                            if sx1 > sx0 {
                                let src = RECT { left: sx0, top: y, right: sx1, bottom: y + lh };
                                FillRect(hdc, &src, sel_brush);
                            }
                        }
                    }
                }

                let saved = SaveDC(hdc);
                IntersectClipRect(hdc, text_left, y, text_right, (y + lh).min(code_bottom));
                let mut x = text_left;
                for (kind, seg) in &vrow.segs {
                    if x >= text_right {
                        break;
                    }
                    SetTextColor(hdc, token_color(*kind, st.dark));
                    let wseg = wide(seg);
                    let len = (wseg.len() - 1) as i32;
                    let mut sz = SIZE { cx: 0, cy: 0 };
                    GetTextExtentPoint32W(hdc, wseg.as_ptr(), len, &mut sz);
                    let mut rt_tok = RECT {
                        left: x,
                        top: y,
                        right: (x + sz.cx + 4).min(text_right),
                        bottom: y + lh,
                    };
                    DrawTextW(hdc, wseg.as_ptr(), len, &mut rt_tok, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                    x += sz.cx;
                }
                RestoreDC(hdc, saved);

                if !st.word_wrap && vrow.overflowed {
                    SetTextColor(
                        hdc,
                        if st.hover_full_line {
                            if st.dark { rgb(251, 191, 36) } else { rgb(217, 119, 6) }
                        } else {
                            fg_muted
                        },
                    );
                    let w_ind = wide("›");
                    let mut ri = RECT {
                        left: text_right,
                        top: y,
                        right: w - scale(2, dpi),
                        bottom: y + lh,
                    };
                    DrawTextW(hdc, w_ind.as_ptr(), 1, &mut ri, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                }
                y += lh;
            }
            if !sel_brush.is_null() {
                DeleteObject(sel_brush as _);
            }
            if *truncated {
                let b_ft = CreateSolidBrush(hdr_bg);
                let frc = RECT { left: 0, top: code_bottom, right: w, bottom: body.bottom };
                FillRect(hdc, &frc, b_ft);
                DeleteObject(b_ft as _);
                SelectObject(hdc, st.font_micro as _);
                SetTextColor(hdc, fg_muted);
                let msg = st.txt_truncated.replace("{lines}", &total_lines.to_string());
                let wm = wide(&msg);
                let mut r_ft = frc;
                DrawTextW(hdc, wm.as_ptr(), (wm.len() - 1) as i32, &mut r_ft, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            }
        }
        PreviewContent::Folder { entries, .. } => {
            SelectObject(hdc, st.font_ui as _);
            let lh = st.line_height.max(18);
            let mut y = body.top + scale(6, dpi);
            for item in entries.iter().skip(st.scroll_line) {
                if y >= body.bottom {
                    break;
                }
                SetTextColor(
                    hdc,
                    if item.is_dir {
                        rgb(245, 180, 60)
                    } else {
                        fg_main
                    },
                );
                let prefix = if item.is_dir { "📁 " } else { "📄 " };
                let left_txt = format!("{prefix}{}", item.name);
                let wl = wide(&left_txt);
                let sz_w = scale(74, dpi);
                let mut rl = RECT {
                    left: pad,
                    top: y,
                    right: (w - pad - sz_w).max(pad),
                    bottom: y + lh,
                };
                DrawTextW(hdc, wl.as_ptr(), (wl.len() - 1) as i32, &mut rl, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
                SetTextColor(hdc, fg_muted);
                let s_txt = fmt_size_short(item.size, item.is_dir);
                let ws = wide(&s_txt);
                let mut rr = RECT {
                    left: (w - pad - sz_w).max(pad),
                    top: y,
                    right: w - pad,
                    bottom: y + lh,
                };
                DrawTextW(hdc, ws.as_ptr(), (ws.len() - 1) as i32, &mut rr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                y += lh;
            }
        }
        PreviewContent::MetaOnly { reason, hex_lines, thumb } => {
            let mut y = body.top + scale(12, dpi);
            if let Some(im) = thumb {
                let thumb_h = scale(120, dpi);
                let trc = RECT {
                    left: pad,
                    top: y,
                    right: w - pad,
                    bottom: (y + thumb_h).min(body.bottom),
                };
                paint_image_fitted(hdc, &trc, im, st.dark, dpi);
                y += thumb_h + scale(10, dpi);
            }
            SelectObject(hdc, st.font_ui as _);
            SetTextColor(hdc, fg_muted);
            let meta_lines = [
                reason.as_str(),
                st.current_path.as_deref().map(|p| p.to_str().unwrap_or("")).unwrap_or(""),
            ];
            for line in meta_lines {
                if line.is_empty() || y >= body.bottom {
                    continue;
                }
                let wl = wide(line);
                let mut r = RECT { left: pad, top: y, right: w - pad, bottom: y + scale(18, dpi) };
                DrawTextW(hdc, wl.as_ptr(), (wl.len() - 1) as i32, &mut r, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
                y += scale(20, dpi);
            }
            if !hex_lines.is_empty() && y + scale(20, dpi) < body.bottom {
                y += scale(6, dpi);
                SelectObject(hdc, st.font_mono as _);
                SetTextColor(hdc, fg_main);
                let lh = st.line_height.max(14);
                for hline in hex_lines {
                    if y >= body.bottom {
                        break;
                    }
                    let wh = wide(hline);
                    let mut r = RECT { left: pad, top: y, right: w - pad, bottom: y + lh };
                    DrawTextW(hdc, wh.as_ptr(), (wh.len() - 1) as i32, &mut r, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                    y += lh;
                }
            }
        }
        PreviewContent::ShellActive { .. } => {}
    }

    SelectObject(hdc, old_f);
    let _ = BitBlt(hdc_win, 0, 0, w, h, hdc, 0, 0, SRCCOPY);
    EndPaint(st.hwnd, &ps);
}

unsafe extern "system" fn shell_host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => {
            let dark = GetWindowLongPtrW(hwnd, GWLP_USERDATA) != 0;
            let col = if dark { rgb(14, 15, 17) } else { rgb(252, 252, 253) };
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let br = CreateSolidBrush(col);
            FillRect(wparam as HDC, &rc, br);
            DeleteObject(br as _);
            1
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn pt_in_rect(rc: &RECT, pt: POINT) -> bool {
    rc.right > rc.left
        && rc.bottom > rc.top
        && pt.x >= rc.left
        && pt.x < rc.right
        && pt.y >= rc.top
        && pt.y < rc.bottom
}

unsafe fn hit_test_code_pos(
    st: &PaneState,
    pt: POINT,
    allow_outside_body: bool,
) -> Option<((usize, usize), usize)> {
    let PreviewContent::Code { plain_lines, truncated, .. } = &st.content else {
        return None;
    };
    if st.visual_rows.is_empty() {
        return None;
    }
    let body = pane_body_rect(st);
    let foot_h = if *truncated { scale(22, st.dpi) } else { 0 };
    let code_bottom = (body.bottom - foot_h).max(body.top);
    if !allow_outside_body && (pt.y < body.top || pt.y >= code_bottom || pt.x < 0) {
        return None;
    }
    let lh = st.line_height.max(14);
    let y_start = body.top + scale(6, st.dpi);
    let vis_idx = if pt.y <= y_start {
        st.scroll_line
    } else {
        let rel = ((pt.y - y_start) / lh) as usize;
        st.scroll_line.saturating_add(rel)
    }
    .min(st.visual_rows.len() - 1);

    let vrow = &st.visual_rows[vis_idx];
    let plain = plain_lines.get(vrow.line_idx)?;
    let gutter_w = scale(42, st.dpi);
    let text_left = gutter_w + scale(8, st.dpi);
    if pt.x <= text_left {
        return Some(((vrow.line_idx, vrow.char_start), vis_idx));
    }

    let rel_x = pt.x - text_left;
    let slice: String = plain
        .chars()
        .skip(vrow.char_start)
        .take(vrow.char_end.saturating_sub(vrow.char_start))
        .collect();
    let chars: Vec<char> = slice.chars().collect();
    if chars.is_empty() {
        return Some(((vrow.line_idx, vrow.char_start), vis_idx));
    }

    let hdc = if !st.hwnd.is_null() { GetDC(st.hwnd) } else { null_mut() };
    let mut chosen = chars.len();
    if !hdc.is_null() {
        let old_f = SelectObject(hdc, st.font_mono as _);
        let mut prev_w = 0i32;
        let mut buf = String::new();
        for (i, ch) in chars.iter().enumerate() {
            buf.push(*ch);
            let w_i = measure_mono_px(hdc, &buf);
            let mid = (prev_w + w_i) / 2;
            if rel_x < mid {
                chosen = i;
                break;
            }
            prev_w = w_i;
        }
        SelectObject(hdc, old_f);
        ReleaseDC(st.hwnd, hdc);
    } else {
        let char_w = scale(7, st.dpi).max(6);
        let idx = ((rel_x + char_w / 2) / char_w) as usize;
        chosen = idx.min(chars.len());
    }
    Some(((vrow.line_idx, vrow.char_start + chosen), vis_idx))
}

unsafe fn copy_selection_inner(st: &PaneState) -> bool {
    let PreviewContent::Code { plain_lines, .. } = &st.content else {
        return false;
    };
    let (Some(a), Some(c)) = (st.sel_anchor, st.sel_caret) else {
        return false;
    };
    if a == c {
        return false;
    }
    let txt = extract_code_selection_text(plain_lines, a, c);
    if txt.is_empty() {
        return false;
    }
    copy_text_to_clipboard(st.hwnd, &txt);
    true
}

unsafe fn show_code_context_menu(rc: &Rc<RefCell<PaneState>>) {
    let (hwnd, has_sel) = {
        let Ok(st) = rc.try_borrow() else {
            return;
        };
        if st.destroyed || !matches!(st.content, PreviewContent::Code { .. }) {
            return;
        }
        let has_sel = matches!((st.sel_anchor, st.sel_caret), (Some(a), Some(c)) if a != c);
        (st.hwnd, has_sel)
    };
    let hmenu = CreatePopupMenu();
    if hmenu.is_null() {
        return;
    }
    const IDM_COPY: usize = 1;
    const IDM_SELECT_ALL: usize = 2;
    let lbl_copy = wide("Copy\tCtrl+C");
    let lbl_all = wide("Select All\tCtrl+A");
    AppendMenuW(
        hmenu,
        MF_STRING | if has_sel { 0 } else { MF_GRAYED },
        IDM_COPY,
        lbl_copy.as_ptr(),
    );
    AppendMenuW(hmenu, MF_STRING, IDM_SELECT_ALL, lbl_all.as_ptr());

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let cmd = TrackPopupMenu(
        hmenu,
        TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
        pt.x,
        pt.y,
        0,
        hwnd,
        null(),
    ) as usize;
    DestroyMenu(hmenu);

    let Ok(mut st) = rc.try_borrow_mut() else {
        return;
    };
    if st.destroyed {
        return;
    }
    match cmd {
        IDM_COPY => {
            copy_selection_inner(&st);
        }
        IDM_SELECT_ALL => {
            if let PreviewContent::Code { plain_lines, .. } = &st.content {
                if !plain_lines.is_empty() {
                    let last = plain_lines.len() - 1;
                    let end_col = plain_lines[last].chars().count();
                    st.sel_anchor = Some((0, 0));
                    st.sel_caret = Some((last, end_col));
                    InvalidateRect(st.hwnd, null(), 0);
                }
            }
        }
        _ => {}
    }
}

unsafe fn scrub_x_to_hns(rc: &RECT, x: i32, dur_hns: i64) -> i64 {
    let w = (rc.right - rc.left).max(1);
    let frac = ((x - rc.left) as f64 / w as f64).clamp(0.0, 1.0);
    ((dur_hns.max(0) as f64) * frac).round() as i64
}

unsafe fn copy_video_frame_to_clipboard(st: &mut PaneState) -> bool {
    let rot_q = st.img_view.rotation_quarters;
    let PreviewContent::Video(v) = &mut st.content else {
        return false;
    };
    let ok = if (rot_q & 3) == 0 {
        copy_bgra_image_to_clipboard(
            st.hwnd,
            v.frame.image.width,
            v.frame.image.height,
            &v.frame.image.bgra,
        )
    } else {
        let (rw, rh, rbuf) = crate::image_view::rotate_bgra_copy(&v.frame.image, rot_q);
        copy_bgra_image_to_clipboard(st.hwnd, rw, rh, &rbuf)
    };
    if ok {
        v.copied_flash_until = Some(Instant::now() + Duration::from_millis(900));
        if !st.hwnd.is_null() {
            SetTimer(st.hwnd, TIMER_VID_FLASH, 950, None);
        }
        InvalidateRect(st.hwnd, null(), 0);
    }
    ok
}

unsafe fn trigger_video_btn(st: &mut PaneState, idx: usize) {
    let PreviewContent::Video(v) = &mut st.content else {
        return;
    };
    match idx {
        0 => {
            v.playing = false;
            v.eof = false;
            st.video_ctrl.set_playing(false);
            st.video_ctrl.seek_hns(0);
        }
        1 => {
            v.playing = false;
            v.eof = false;
            st.video_ctrl.step_prev();
        }
        2 => {
            let next = !v.playing;
            v.playing = next;
            if next {
                v.eof = false;
            }
            st.video_ctrl.set_playing(next);
            InvalidateRect(st.hwnd, null(), 0);
        }
        3 => {
            v.playing = false;
            st.video_ctrl.step_next();
        }
        4 => {
            let next_sp = next_video_speed(st.vid_speed);
            st.vid_speed = next_sp;
            v.speed = next_sp;
            st.video_ctrl.set_speed(next_sp);
            InvalidateRect(st.hwnd, null(), 0);
        }
        5 => {
            if v.meta.has_audio {
                let next_m = !st.vid_muted;
                st.vid_muted = next_m;
                v.muted = next_m;
                st.video_ctrl.set_muted(next_m);
                InvalidateRect(st.hwnd, null(), 0);
            }
        }
        6 => {
            let _ = copy_video_frame_to_clipboard(st);
        }
        _ => {}
    }
}

unsafe fn handle_video_key_inner(st: &mut PaneState, vk: u16, ctrl: bool, shift: bool) -> bool {
    if !matches!(st.content, PreviewContent::Video(_)) {
        return false;
    }
    let canvas_rc = st.img_view.canvas_rc;
    if ctrl && shift && vk == b'C' as u16 {
        let summary = if let PreviewContent::Video(v) = &st.content {
            st.img_view
                .active_sample(&v.frame.image, &canvas_rc)
                .map(|(s, _)| s.clipboard_summary(v.frame.image.has_alpha))
        } else {
            None
        };
        if let Some(txt) = summary {
            copy_text_to_clipboard(st.hwnd, &txt);
            let msg = if st.is_zh { format!("✓ 已复制 {txt}") } else { format!("✓ Copied {txt}") };
            flash_image_msg(st, msg);
            return true;
        }
        return false;
    }
    if ctrl && !shift && vk == b'C' as u16 {
        return copy_video_frame_to_clipboard(st);
    }

    // Arrow keys: when zoomed past viewport, pan 4 ways (or step loupe pixel if loupe ForceOn).
    // When fitted, ← / → keep stepping video frames.
    if matches!(vk, 0x25..=0x28) {
        let (dx, dy) = match vk {
            0x25 => (-1, 0),
            0x27 => (1, 0),
            0x26 => (0, -1),
            0x28 => (0, 1),
            _ => (0, 0),
        };
        let frame_opt = if let PreviewContent::Video(v) = &st.content {
            Some(Arc::clone(&v.frame))
        } else {
            None
        };
        if let Some(frame) = frame_opt {
            if st.img_view.loupe_mode == LoupeMode::ForceOn {
                let step = if ctrl { 10 } else if shift { 5 } else { 1 };
                if st.img_view.step_inspected_pixel(dx, dy, step, &frame.image, &canvas_rc) {
                    InvalidateRect(st.hwnd, null(), 0);
                    return true;
                }
            }
            if st.img_view.is_pannable(&frame.image, &canvas_rc) {
                let pan_step = if ctrl {
                    160.0
                } else if shift {
                    100.0
                } else {
                    40.0
                };
                st.img_view.pan_by_screen_delta(
                    (dx as f64) * pan_step,
                    (dy as f64) * pan_step,
                    &frame.image,
                    &canvas_rc,
                );
                InvalidateRect(st.hwnd, null(), 0);
                return true;
            }
        }
        if !ctrl {
            if vk == 0x25 {
                trigger_video_btn(st, 1);
                return true;
            }
            if vk == 0x27 {
                trigger_video_btn(st, 3);
                return true;
            }
        }
        return false;
    }

    if ctrl {
        return false;
    }
    let default_anchor = POINT {
        x: (canvas_rc.left + canvas_rc.right) / 2,
        y: (canvas_rc.top + canvas_rc.bottom) / 2,
    };
    let anchor = st.img_view.hover_pt.filter(|&pt| pt_in_rect(&canvas_rc, pt)).unwrap_or(default_anchor);
    match vk {
        0x20 => {
            // Space -> Play / Pause
            trigger_video_btn(st, 2);
            true
        }
        0xBC => {
            // ',' -> Prev Frame (always available even when zoomed)
            trigger_video_btn(st, 1);
            true
        }
        0xBE => {
            // '.' -> Next Frame (always available even when zoomed)
            trigger_video_btn(st, 3);
            true
        }
        0x24 => {
            // Home -> Jump to frame 0
            trigger_video_btn(st, 0);
            true
        }
        0x4D => {
            if shift {
                // Shift+M -> Toggle bird's-eye minimap
                st.img_view.minimap_on = !st.img_view.minimap_on;
                InvalidateRect(st.hwnd, null(), 0);
            } else {
                // M -> Mute / Unmute
                trigger_video_btn(st, 5);
            }
            true
        }
        0xBB | 0x6B => {
            if let PreviewContent::Video(v) = &st.content {
                st.img_view.zoom_at_point(anchor, 120, &v.frame.image, &canvas_rc);
                InvalidateRect(st.hwnd, null(), 0);
                return true;
            }
            false
        }
        0xBD | 0x6D => {
            if let PreviewContent::Video(v) = &st.content {
                st.img_view.zoom_at_point(anchor, -120, &v.frame.image, &canvas_rc);
                InvalidateRect(st.hwnd, null(), 0);
                return true;
            }
            false
        }
        0x30 | 0x60 => {
            if let PreviewContent::Video(v) = &st.content {
                st.img_view.set_fit(&v.frame.image);
                InvalidateRect(st.hwnd, null(), 0);
                return true;
            }
            false
        }
        0x31 | 0x61 => {
            if let PreviewContent::Video(v) = &st.content {
                let opt_anchor = st.img_view.hover_pt.filter(|&pt| pt_in_rect(&canvas_rc, pt));
                st.img_view.set_1to1(opt_anchor, &v.frame.image, &canvas_rc);
                InvalidateRect(st.hwnd, null(), 0);
                return true;
            }
            false
        }
        0x4C => {
            if let PreviewContent::Video(v) = &st.content {
                st.img_view.toggle_loupe(&v.frame.image, &canvas_rc);
                InvalidateRect(st.hwnd, null(), 0);
                return true;
            }
            false
        }
        0x52 => {
            if let PreviewContent::Video(v) = &st.content {
                if shift {
                    st.img_view.rotate_ccw(&v.frame.image, &canvas_rc);
                } else {
                    st.img_view.rotate_cw(&v.frame.image, &canvas_rc);
                }
                InvalidateRect(st.hwnd, null(), 0);
                return true;
            }
            false
        }
        0xDB => {
            if let PreviewContent::Video(v) = &st.content {
                st.img_view.rotate_ccw(&v.frame.image, &canvas_rc);
                InvalidateRect(st.hwnd, null(), 0);
                return true;
            }
            false
        }
        0xDD => {
            if let PreviewContent::Video(v) = &st.content {
                st.img_view.rotate_cw(&v.frame.image, &canvas_rc);
                InvalidateRect(st.hwnd, null(), 0);
                return true;
            }
            false
        }
        0x57 | 0x41 | 0x53 | 0x44 => {
            // W / A / S / D -> pan zoomed video
            if let PreviewContent::Video(v) = &st.content {
                if st.img_view.is_pannable(&v.frame.image, &canvas_rc) {
                    let step = if shift { 120.0 } else { 48.0 };
                    let (dx, dy) = match vk {
                        0x57 => (0.0, -step),
                        0x53 => (0.0, step),
                        0x41 => (-step, 0.0),
                        _ => (step, 0.0),
                    };
                    st.img_view.pan_by_screen_delta(dx, dy, &v.frame.image, &canvas_rc);
                    InvalidateRect(st.hwnd, null(), 0);
                    return true;
                }
            }
            false
        }
        0x1B => {
            if let PreviewContent::Video(v) = &st.content {
                if st.img_view.is_loupe_active(&v.frame.image, &canvas_rc) {
                    st.img_view.loupe_mode = LoupeMode::ForceOff;
                    st.img_view.inspected_px = None;
                    InvalidateRect(st.hwnd, null(), 0);
                    return true;
                } else if !st.img_view.fit_mode {
                    st.img_view.set_fit(&v.frame.image);
                    InvalidateRect(st.hwnd, null(), 0);
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

unsafe fn flash_image_msg(st: &mut PaneState, msg: String) {
    st.img_view.copied_flash_text = Some(msg);
    st.img_view.copied_flash_until = Some(Instant::now() + Duration::from_millis(950));
    if !st.hwnd.is_null() {
        SetTimer(st.hwnd, TIMER_IMG_FLASH, 1000, None);
    }
    InvalidateRect(st.hwnd, null(), 0);
}

unsafe fn copy_current_image_to_clipboard(st: &mut PaneState) -> bool {
    let rot_q = st.img_view.rotation_quarters;
    let ok = if let PreviewContent::Image(im) = &st.content {
        if (rot_q & 3) == 0 {
            copy_bgra_image_to_clipboard(st.hwnd, im.width, im.height, &im.bgra)
        } else {
            let (rw, rh, rbuf) = crate::image_view::rotate_bgra_copy(im, rot_q);
            copy_bgra_image_to_clipboard(st.hwnd, rw, rh, &rbuf)
        }
    } else {
        false
    };
    if ok {
        let lbl = if st.is_zh { "✓ 已复制图片" } else { "✓ Image Copied" };
        flash_image_msg(st, String::from(lbl));
    }
    ok
}

unsafe fn show_image_context_menu(rc: &Rc<RefCell<PaneState>>, client_pt: POINT) {
    let (hwnd, canvas_rc, sample, has_alpha, loupe_active, minimap_on, fit_mode, rot_q, is_zh, is_video) = {
        let Ok(st) = rc.try_borrow() else {
            return;
        };
        if st.destroyed {
            return;
        }
        let canvas_rc = st.img_view.canvas_rc;
        let is_video = matches!(st.content, PreviewContent::Video(_));
        let Some(im) = visual_image(&st.content) else {
            return;
        };
        let smp = if pt_in_rect(&canvas_rc, client_pt) && !pt_in_rect(&st.img_view.minimap_rc, client_pt) {
            st.img_view.sample_pixel_at_screen(client_pt, im, &canvas_rc)
        } else {
            st.img_view.active_sample(im, &canvas_rc).map(|(s, _)| s)
        };
        (
            st.hwnd,
            canvas_rc,
            smp,
            im.has_alpha,
            st.img_view.is_loupe_active(im, &canvas_rc),
            st.img_view.minimap_on,
            st.img_view.fit_mode,
            st.img_view.rotation_quarters & 3,
            st.is_zh,
            is_video,
        )
    };

    let hmenu = CreatePopupMenu();
    if hmenu.is_null() {
        return;
    }
    const IDM_IMG_COPY_PX: usize = 101;
    const IDM_IMG_COPY_HEX: usize = 102;
    const IDM_IMG_COPY_PIC: usize = 103;
    const IDM_IMG_LOUPE: usize = 104;
    const IDM_IMG_MINIMAP: usize = 105;
    const IDM_IMG_1TO1: usize = 106;
    const IDM_IMG_FIT: usize = 107;
    const IDM_IMG_ROT_CW: usize = 108;
    const IDM_IMG_ROT_CCW: usize = 109;
    const IDM_IMG_ROT_180: usize = 110;
    const IDM_IMG_ROT_RESET: usize = 111;

    if let Some(s) = sample {
        let px_txt = if is_zh {
            format!("复制像素值 ({}, {} · {})\tCtrl+Shift+C", s.x, s.y, s.hex_rgb())
        } else {
            format!("Copy Pixel Info ({}, {} · {})\tCtrl+Shift+C", s.x, s.y, s.hex_rgb())
        };
        let hex_txt = if is_zh {
            format!("复制颜色代码 ({})", s.hex_rgb())
        } else {
            format!("Copy Color Hex ({})", s.hex_rgb())
        };
        AppendMenuW(hmenu, MF_STRING, IDM_IMG_COPY_PX, wide(&px_txt).as_ptr());
        AppendMenuW(hmenu, MF_STRING, IDM_IMG_COPY_HEX, wide(&hex_txt).as_ptr());
        AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
    }

    let lbl_pic = if is_video {
        if is_zh { "复制当前帧\tCtrl+C" } else { "Copy Current Frame\tCtrl+C" }
    } else if is_zh {
        "复制图片\tCtrl+C"
    } else {
        "Copy Image\tCtrl+C"
    };
    AppendMenuW(hmenu, MF_STRING, IDM_IMG_COPY_PIC, wide(lbl_pic).as_ptr());
    AppendMenuW(hmenu, MF_SEPARATOR, 0, null());

    let lbl_loupe = if is_zh { "像素放大镜 (RGB/XY)\tL" } else { "Pixel Magnifier Loupe\tL" };
    let lbl_map = if is_video {
        if is_zh { "右上角鸟瞰窗口\tShift+M" } else { "Bird's-Eye Minimap\tShift+M" }
    } else if is_zh {
        "右下角鸟瞰窗口\tM"
    } else {
        "Bird's-Eye Minimap\tM"
    };
    AppendMenuW(
        hmenu,
        MF_STRING | if loupe_active { MF_CHECKED } else { 0 },
        IDM_IMG_LOUPE,
        wide(lbl_loupe).as_ptr(),
    );
    AppendMenuW(
        hmenu,
        MF_STRING | if minimap_on { MF_CHECKED } else { 0 },
        IDM_IMG_MINIMAP,
        wide(lbl_map).as_ptr(),
    );
    AppendMenuW(hmenu, MF_SEPARATOR, 0, null());

    let lbl_1to1 = if is_zh { "实际大小 (1:1)\t1" } else { "Actual Size (1:1)\t1" };
    let lbl_fit = if is_zh { "适应窗口大小\t0" } else { "Fit to Window\t0" };
    AppendMenuW(hmenu, MF_STRING, IDM_IMG_1TO1, wide(lbl_1to1).as_ptr());
    AppendMenuW(
        hmenu,
        MF_STRING | if fit_mode { MF_CHECKED } else { 0 },
        IDM_IMG_FIT,
        wide(lbl_fit).as_ptr(),
    );
    AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
    let lbl_cw = if is_zh { "顺时针旋转 90°\tR" } else { "Rotate 90° CW\tR" };
    let lbl_ccw = if is_zh { "逆时针旋转 90°\tShift+R" } else { "Rotate 90° CCW\tShift+R" };
    let lbl_180 = if is_zh { "旋转 180°" } else { "Rotate 180°" };
    let lbl_rot_rst = if is_zh { "重置旋转 (0°)" } else { "Reset Rotation (0°)" };
    AppendMenuW(hmenu, MF_STRING, IDM_IMG_ROT_CW, wide(lbl_cw).as_ptr());
    AppendMenuW(hmenu, MF_STRING, IDM_IMG_ROT_CCW, wide(lbl_ccw).as_ptr());
    AppendMenuW(hmenu, MF_STRING, IDM_IMG_ROT_180, wide(lbl_180).as_ptr());
    AppendMenuW(
        hmenu,
        MF_STRING | if rot_q == 0 { MF_GRAYED } else { 0 },
        IDM_IMG_ROT_RESET,
        wide(lbl_rot_rst).as_ptr(),
    );

    let mut scr_pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut scr_pt);
    let cmd = TrackPopupMenu(
        hmenu,
        TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
        scr_pt.x,
        scr_pt.y,
        0,
        hwnd,
        null(),
    ) as usize;
    DestroyMenu(hmenu);

    let Ok(mut st_ref) = rc.try_borrow_mut() else {
        return;
    };
    if st_ref.destroyed {
        return;
    }
    let st = &mut *st_ref;
    match cmd {
        IDM_IMG_COPY_PX => {
            if let Some(s) = sample {
                let txt = s.clipboard_summary(has_alpha);
                copy_text_to_clipboard(st.hwnd, &txt);
                let msg = if st.is_zh { format!("✓ 已复制 {txt}") } else { format!("✓ Copied {txt}") };
                flash_image_msg(st, msg);
            }
        }
        IDM_IMG_COPY_HEX => {
            if let Some(s) = sample {
                let hex = s.hex_rgb();
                copy_text_to_clipboard(st.hwnd, &hex);
                let msg = if st.is_zh { format!("✓ 已复制 {hex}") } else { format!("✓ Copied {hex}") };
                flash_image_msg(st, msg);
            }
        }
        IDM_IMG_COPY_PIC => {
            if matches!(st.content, PreviewContent::Video(_)) {
                let _ = copy_video_frame_to_clipboard(st);
            } else {
                let _ = copy_current_image_to_clipboard(st);
            }
        }
        IDM_IMG_LOUPE => {
            if let Some(im) = visual_image(&st.content) {
                st.img_view.toggle_loupe(im, &canvas_rc);
                InvalidateRect(st.hwnd, null(), 0);
            }
        }
        IDM_IMG_MINIMAP => {
            st.img_view.minimap_on = !st.img_view.minimap_on;
            InvalidateRect(st.hwnd, null(), 0);
        }
        IDM_IMG_1TO1 => {
            if let Some(im) = visual_image(&st.content) {
                let anchor = if pt_in_rect(&canvas_rc, client_pt) { Some(client_pt) } else { None };
                st.img_view.set_1to1(anchor, im, &canvas_rc);
                InvalidateRect(st.hwnd, null(), 0);
            }
        }
        IDM_IMG_FIT => {
            if let Some(im) = visual_image(&st.content) {
                st.img_view.set_fit(im);
                InvalidateRect(st.hwnd, null(), 0);
            }
        }
        IDM_IMG_ROT_CW => {
            if let Some(im) = visual_image(&st.content) {
                st.img_view.rotate_cw(im, &canvas_rc);
                InvalidateRect(st.hwnd, null(), 0);
            }
        }
        IDM_IMG_ROT_CCW => {
            if let Some(im) = visual_image(&st.content) {
                st.img_view.rotate_ccw(im, &canvas_rc);
                InvalidateRect(st.hwnd, null(), 0);
            }
        }
        IDM_IMG_ROT_180 => {
            if let Some(im) = visual_image(&st.content) {
                st.img_view.rotate_180(im, &canvas_rc);
                InvalidateRect(st.hwnd, null(), 0);
            }
        }
        IDM_IMG_ROT_RESET => {
            if let Some(im) = visual_image(&st.content) {
                st.img_view.reset_rotation(im, &canvas_rc);
                InvalidateRect(st.hwnd, null(), 0);
            }
        }
        _ => {}
    }
}

unsafe fn handle_image_key_inner(st: &mut PaneState, vk: u16, ctrl: bool, shift: bool) -> bool {
    if !matches!(st.content, PreviewContent::Image(_)) {
        return false;
    }
    if ctrl && !shift && vk == b'C' as u16 {
        return copy_current_image_to_clipboard(st);
    }
    let canvas_rc = st.img_view.canvas_rc;
    if ctrl && shift && vk == b'C' as u16 {
        let summary = if let PreviewContent::Image(im) = &st.content {
            st.img_view
                .active_sample(im, &canvas_rc)
                .map(|(s, _)| s.clipboard_summary(im.has_alpha))
        } else {
            None
        };
        if let Some(txt) = summary {
            copy_text_to_clipboard(st.hwnd, &txt);
            let msg = if st.is_zh { format!("✓ 已复制 {txt}") } else { format!("✓ Copied {txt}") };
            flash_image_msg(st, msg);
            return true;
        }
        return false;
    }

    // Handle pixel stepping (↑↓←→ = 1px, Shift+↑↓←→ = 5px, Ctrl+↑↓←→ = 10px) BEFORE `if ctrl`!
    if matches!(vk, 0x25..=0x28) {
        let (dx, dy) = match vk {
            0x25 => (-1, 0),
            0x27 => (1, 0),
            0x26 => (0, -1),
            0x28 => (0, 1),
            _ => (0, 0),
        };
        let step = if ctrl { 10 } else if shift { 5 } else { 1 };
        if let PreviewContent::Image(im) = &st.content {
            if st.img_view.loupe_mode != LoupeMode::ForceOff {
                if st.img_view.step_inspected_pixel(dx, dy, step, im, &canvas_rc) {
                    InvalidateRect(st.hwnd, null(), 0);
                    return true;
                }
            } else if st.img_view.is_pannable(im, &canvas_rc) {
                let pan_step = (step as f64) * st.img_view.effective_zoom(im, &canvas_rc).max(4.0);
                st.img_view.pan_by_screen_delta((dx as f64) * pan_step, (dy as f64) * pan_step, im, &canvas_rc);
                InvalidateRect(st.hwnd, null(), 0);
                return true;
            }
        }
        return false;
    }

    if ctrl {
        return false;
    }
    let default_anchor = POINT {
        x: (canvas_rc.left + canvas_rc.right) / 2,
        y: (canvas_rc.top + canvas_rc.bottom) / 2,
    };
    let anchor = st.img_view.hover_pt.filter(|&pt| pt_in_rect(&canvas_rc, pt)).unwrap_or(default_anchor);

    let PreviewContent::Image(im) = &st.content else {
        return false;
    };
    match vk {
        0xBB | 0x6B => {
            st.img_view.zoom_at_point(anchor, 120, im, &canvas_rc);
            InvalidateRect(st.hwnd, null(), 0);
            true
        }
        0xBD | 0x6D => {
            st.img_view.zoom_at_point(anchor, -120, im, &canvas_rc);
            InvalidateRect(st.hwnd, null(), 0);
            true
        }
        0x30 | 0x60 => {
            st.img_view.set_fit(im);
            InvalidateRect(st.hwnd, null(), 0);
            true
        }
        0x31 | 0x61 => {
            let opt_anchor = st.img_view.hover_pt.filter(|&pt| pt_in_rect(&canvas_rc, pt));
            st.img_view.set_1to1(opt_anchor, im, &canvas_rc);
            InvalidateRect(st.hwnd, null(), 0);
            true
        }
        0x4C => {
            st.img_view.toggle_loupe(im, &canvas_rc);
            InvalidateRect(st.hwnd, null(), 0);
            true
        }
        0x4D => {
            st.img_view.minimap_on = !st.img_view.minimap_on;
            InvalidateRect(st.hwnd, null(), 0);
            true
        }
        0x52 => {
            if shift {
                st.img_view.rotate_ccw(im, &canvas_rc);
            } else {
                st.img_view.rotate_cw(im, &canvas_rc);
            }
            InvalidateRect(st.hwnd, null(), 0);
            true
        }
        0xDB => {
            st.img_view.rotate_ccw(im, &canvas_rc);
            InvalidateRect(st.hwnd, null(), 0);
            true
        }
        0xDD => {
            st.img_view.rotate_cw(im, &canvas_rc);
            InvalidateRect(st.hwnd, null(), 0);
            true
        }
        0x1B => {
            if st.img_view.is_loupe_active(im, &canvas_rc) {
                st.img_view.loupe_mode = LoupeMode::ForceOff;
                st.img_view.inspected_px = None;
                InvalidateRect(st.hwnd, null(), 0);
                true
            } else if !st.img_view.fit_mode {
                st.img_view.set_fit(im);
                if st.img_view.loupe_mode == LoupeMode::ForceOff {
                    st.img_view.loupe_mode = LoupeMode::Auto;
                }
                InvalidateRect(st.hwnd, null(), 0);
                true
            } else {
                false
            }
        }
        _ => false,
    }
}

unsafe extern "system" fn preview_pane_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        if !cs.lpCreateParams.is_null() {
            let slot = &mut *(cs.lpCreateParams as *mut Option<Rc<RefCell<PaneState>>>);
            if let Some(rc) = slot.take() {
                if let Ok(mut st) = rc.try_borrow_mut() {
                    st.hwnd = hwnd;
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(rc) as isize);
            }
        }
        return 0;
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<PaneState>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    Rc::increment_strong_count(ptr);
    let rc = Rc::from_raw(ptr);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        preview_pane_wnd_proc_inner(hwnd, msg, wparam, lparam, &rc, ptr)
    }))
    .unwrap_or(0)
}

unsafe fn preview_pane_wnd_proc_inner(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    rc: &Rc<RefCell<PaneState>>,
    user_ptr: *const RefCell<PaneState>,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PREVIEW_REPAINT => {
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_SHELL_PREVIEW_EVENT => {
            if lparam != 0 {
                let raw_ptr = lparam as *mut ShellPreviewEvent;
                let Ok(mut st_ref) = rc.try_borrow_mut() else {
                    if PostMessageW(hwnd, WM_SHELL_PREVIEW_EVENT, wparam, lparam) == 0 {
                        drop(Box::from_raw(raw_ptr));
                    }
                    return 0;
                };
                let ev = *Box::from_raw(raw_ptr);
                let st = &mut *st_ref;
                if st.destroyed || ev.gen() != st.gen_slot.load(Ordering::Acquire) {
                    return 0;
                }
                match ev {
                    ShellPreviewEvent::Loaded {
                        gen,
                        clsid,
                        requested_w,
                        requested_h,
                    } => {
                        st.clsid_breaker.record_success(&clsid);
                        st.shell_pending_gen = None;
                        st.shell_active_gen = Some(gen);
                        st.shell_notice = None;
                        st.content = PreviewContent::ShellActive {
                            handler_name: String::from("Windows Preview"),
                        };
                        let b = pane_body_rect(st);
                        let bw = (b.right - b.left).max(1);
                        let bh = (b.bottom - b.top).max(1);
                        let hwnd_sh = st.hwnd_shell_host;
                        if !hwnd_sh.is_null() {
                            SetWindowPos(
                                hwnd_sh,
                                null_mut(),
                                b.left,
                                b.top,
                                bw,
                                bh,
                                SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                            );
                            ShowWindowAsync(hwnd_sh, SW_SHOW);
                        }
                        if bw != requested_w || bh != requested_h {
                            if let Some(mgr) = &st.shell_mgr {
                                mgr.request_resize(gen, bw, bh);
                            }
                        }
                        if GetForegroundWindow() == st.owner {
                            let cur = GetFocus();
                            let lost_into_host = !hwnd_sh.is_null()
                                && (cur.is_null() || cur == hwnd_sh || IsChild(hwnd_sh, cur) != 0);
                            if lost_into_host
                                && !st.shell_prev_focus.is_null()
                                && IsWindow(st.shell_prev_focus) != 0
                            {
                                SetFocus(st.shell_prev_focus);
                            }
                        }
                        sync_pane_scrollbar(st);
                        InvalidateRect(st.hwnd, null(), 0);
                    }
                    ShellPreviewEvent::TimedOut { gen, clsid } => {
                        st.shell_pending_gen = None;
                        st.shell_active_gen = None;
                        st.clsid_breaker.record_timeout(&clsid, Instant::now());
                        st.shell_notice = Some(st.txt_shell_timeout.clone());
                        if !st.hwnd_shell_host.is_null() {
                            ShowWindowAsync(st.hwnd_shell_host, SW_HIDE);
                        }
                        dispatch_builtin_preview(st, gen);
                    }
                    ShellPreviewEvent::CrashedOrHung { gen, clsid } => {
                        st.shell_pending_gen = None;
                        st.shell_active_gen = None;
                        if let Some(cid) = clsid {
                            st.clsid_breaker.record_timeout(&cid, Instant::now());
                        }
                        st.shell_notice = Some(st.txt_shell_crashed.clone());
                        if !st.hwnd_shell_host.is_null() {
                            ShowWindowAsync(st.hwnd_shell_host, SW_HIDE);
                        }
                        dispatch_builtin_preview(st, gen);
                    }
                    ShellPreviewEvent::Failed { gen, .. } => {
                        st.shell_pending_gen = None;
                        st.shell_active_gen = None;
                        st.shell_notice = None;
                        if !st.hwnd_shell_host.is_null() {
                            ShowWindowAsync(st.hwnd_shell_host, SW_HIDE);
                        }
                        dispatch_builtin_preview(st, gen);
                    }
                }
            }
            0
        }
        WM_PAINT => {
            let Ok(mut st) = rc.try_borrow_mut() else {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                BeginPaint(hwnd, &mut ps);
                EndPaint(hwnd, &ps);
                PostMessageW(hwnd, WM_PREVIEW_REPAINT, 0, 0);
                return 0;
            };
            if st.destroyed {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            paint_pane(&mut st);
            0
        }
        WM_SIZE => {
            let Ok(mut st) = rc.try_borrow_mut() else {
                return 0;
            };
            if st.destroyed {
                return 0;
            }
            let b = pane_body_rect(&st);
            let bw = (b.right - b.left).max(1);
            let bh = (b.bottom - b.top).max(1);
            if !st.hwnd_shell_host.is_null() {
                SetWindowPos(
                    st.hwnd_shell_host,
                    null_mut(),
                    b.left,
                    b.top,
                    bw,
                    bh,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                );
                if let (Some(mgr), Some(gen)) = (&st.shell_mgr, st.shell_active_gen) {
                    mgr.request_resize(gen, bw, bh);
                }
            }
            hide_pane_tip(&mut st);
            if bw > 1 && bh > 1 && matches!(st.content, PreviewContent::Code { .. }) {
                rebuild_visual_rows(&mut st);
            }
            sync_pane_scrollbar(&mut st);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_MOUSEMOVE => {
            let Ok(mut st) = rc.try_borrow_mut() else {
                return 0;
            };
            if st.destroyed {
                return 0;
            }
            let st = &mut *st;
            let pt = POINT {
                x: (lparam as i16) as i32,
                y: ((lparam >> 16) as i16) as i32,
            };
            let canvas_rc = st.img_view.canvas_rc;
            if st.img_view.minimap_dragging {
                hide_pane_tip(st);
                if let Some(im) = visual_image(&st.content) {
                    st.img_view.pan_to_minimap_pt(pt, im, &canvas_rc);
                    InvalidateRect(hwnd, null(), 0);
                }
                return 0;
            }
            if st.img_view.panning {
                hide_pane_tip(st);
                SetCursor(LoadCursorW(null_mut(), IDC_SIZEALL_ID as *const u16));
                if (pt.x - st.img_view.pan_start_pt.x).abs() >= 4
                    || (pt.y - st.img_view.pan_start_pt.y).abs() >= 4
                {
                    st.vid_pan_moved = true;
                }
                if let Some(im) = visual_image(&st.content) {
                    st.img_view.update_pan(pt, im, &canvas_rc);
                    InvalidateRect(hwnd, null(), 0);
                }
                return 0;
            }
            if st.vid_scrubbing {
                hide_pane_tip(st);
                if let PreviewContent::Video(v) = &st.content {
                    let hns = scrub_x_to_hns(&st.vid_scrub_rc, pt.x, v.meta.duration_hns);
                    st.vid_scrub_preview_hns = Some(hns);
                    if st.vid_last_scrub_send.elapsed() >= Duration::from_millis(45) {
                        st.vid_last_scrub_send = Instant::now();
                        st.video_ctrl.seek_hns(hns);
                    }
                    InvalidateRect(hwnd, null(), 0);
                }
                return 0;
            }
            if st.sel_dragging {
                hide_pane_tip(st);
                if let Some((pos, _)) = hit_test_code_pos(st, pt, true) {
                    if st.sel_caret != Some(pos) {
                        st.sel_caret = Some(pos);
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
                return 0;
            }
            if !st.tracking_mouse {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut tme);
                st.tracking_mouse = true;
            }
            let entered_vid = !st.vid_mouse_inside;
            st.vid_mouse_inside = true;
            let hw = pt_in_rect(&st.btn_wrap_rect, pt);
            let hh = pt_in_rect(&st.btn_hover_rect, pt);
            let hm = pt_in_rect(&st.btn_mode_rect, pt);
            let hf = pt_in_rect(&st.btn_flip_rect, pt);
            let hc = pt_in_rect(&st.btn_close_rect, pt);
            let hil = pt_in_rect(&st.btn_img_loupe_rect, pt);
            let hrot_ccw = pt_in_rect(&st.btn_img_rot_ccw_rect, pt);
            let hrot_cw = pt_in_rect(&st.btn_img_rot_cw_rect, pt);
            let hi1 = pt_in_rect(&st.btn_img_1to1_rect, pt);
            let hif = pt_in_rect(&st.btn_img_fit_rect, pt);
            let him = pt_in_rect(&st.btn_img_map_rect, pt);

            let new_img_hover = match &st.content {
                PreviewContent::Image(_) if pt_in_rect(&canvas_rc, pt) => {
                    st.img_view.inspected_px = None;
                    Some(pt)
                }
                PreviewContent::Video(_)
                    if pt_in_rect(&canvas_rc, pt)
                        && !pt_in_rect(&st.vid_hud_rc, pt)
                        && !pt_in_rect(&st.img_view.minimap_rc, pt) =>
                {
                    st.img_view.inspected_px = None;
                    Some(pt)
                }
                _ => None,
            };
            let img_hover_changed = new_img_hover.map(|p| (p.x, p.y))
                != st.img_view.hover_pt.map(|p| (p.x, p.y));
            st.img_view.hover_pt = new_img_hover;

            let mut new_vid_hot_btn: Option<usize> = None;
            let mut new_vid_hot_scrub = false;
            if matches!(st.content, PreviewContent::Video(_)) {
                for (bi, r_b) in st.vid_btn_rects.iter().enumerate() {
                    if pt_in_rect(r_b, pt) {
                        new_vid_hot_btn = Some(bi);
                        break;
                    }
                }
                if new_vid_hot_btn.is_none() && pt_in_rect(&st.vid_scrub_rc, pt) {
                    new_vid_hot_scrub = true;
                }
            }

            if hw || hh || hm || hf || hc || hil || hrot_ccw || hrot_cw || hi1 || hif || him {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                let owned_tip: String;
                let (tip_key, tip_rc, tip_txt): (usize, RECT, &str) = if hil {
                    let loupe_on_now = if let Some(im) = visual_image(&st.content) {
                        st.img_view.is_loupe_active(im, &canvas_rc)
                    } else {
                        false
                    };
                    (
                        10_010usize,
                        st.btn_img_loupe_rect,
                        if loupe_on_now {
                            if st.is_zh { "像素放大镜：开启（L 或中键切换）" } else { "Pixel Loupe: ON (L / Middle-click to toggle)" }
                        } else if st.is_zh {
                            "像素放大镜：关闭（按 L / 鼠标中键立即显示）"
                        } else {
                            "Pixel Loupe: OFF (press L / Middle-click)"
                        },
                    )
                } else if hrot_ccw {
                    (
                        10_014usize,
                        st.btn_img_rot_ccw_rect,
                        if st.is_zh { "逆时针旋转 90° (快捷键 Shift+R / [)" } else { "Rotate 90° CCW (Shift+R / [)" },
                    )
                } else if hrot_cw {
                    (
                        10_015usize,
                        st.btn_img_rot_cw_rect,
                        if st.is_zh { "顺时针旋转 90° (快捷键 R / ])" } else { "Rotate 90° CW (R / ])" },
                    )
                } else if hi1 {
                    (
                        10_011usize,
                        st.btn_img_1to1_rect,
                        if st.is_zh { "1:1 原始像素大小 (快捷键 1)" } else { "Actual Size 1:1 (Key 1)" },
                    )
                } else if hif {
                    (
                        10_012usize,
                        st.btn_img_fit_rect,
                        if st.is_zh { "适应窗口大小 (快捷键 0 / 双击)" } else { "Fit to Window (Key 0 / Double-click)" },
                    )
                } else if him {
                    let is_vid = matches!(st.content, PreviewContent::Video(_));
                    (
                        10_013usize,
                        st.btn_img_map_rect,
                        if st.img_view.minimap_on {
                            if is_vid {
                                if st.is_zh { "右上角鸟瞰窗口：开启（放大超出窗口时显示，按 Shift+M 切换）" } else { "Bird's-Eye Minimap: ON (top-right when zoomed, Shift+M)" }
                            } else if st.is_zh {
                                "右下角鸟瞰窗口：开启（放大超出窗口时显示，按 M 切换）"
                            } else {
                                "Bird's-Eye Minimap: ON (visible when zoomed past viewport, Key M)"
                            }
                        } else if is_vid {
                            if st.is_zh { "右上角鸟瞰窗口：关闭 (按 Shift+M 开启)" } else { "Bird's-Eye Minimap: OFF (Press Shift+M)" }
                        } else if st.is_zh {
                            "右下角鸟瞰窗口：关闭 (按 M 开启)"
                        } else {
                            "Bird's-Eye Minimap: OFF (Press M)"
                        },
                    )
                } else if hw {
                    (
                        10_001usize,
                        st.btn_wrap_rect,
                        if st.word_wrap {
                            if st.is_zh { "自动换行：开启（点击关闭）" } else { "Word Wrap: ON (click to disable)" }
                        } else if st.is_zh {
                            "自动换行：关闭（点击开启）"
                        } else {
                            "Word Wrap: OFF (click to enable)"
                        },
                    )
                } else if hh {
                    (
                        10_002usize,
                        st.btn_hover_rect,
                        if st.hover_full_line {
                            if st.is_zh { "悬停查看截断整行：开启" } else { "Hover full line on truncated rows: ON" }
                        } else if st.is_zh {
                            "悬停查看截断整行：关闭"
                        } else {
                            "Hover full line on truncated rows: OFF"
                        },
                    )
                } else if hm {
                    (
                        10_003usize,
                        st.btn_mode_rect,
                        if st.is_zh { "切换 内置 / 系统 Shell 预览" } else { "Switch Built-in / Shell preview" },
                    )
                } else if hf {
                    owned_tip = if st.is_zh {
                        format!("切换预览面板位置：左 / 下 / 右 ({})", st.sc_flip_dock)
                    } else {
                        format!("Cycle Preview Dock: Left / Bottom / Right ({})", st.sc_flip_dock)
                    };
                    (10_004usize, st.btn_flip_rect, owned_tip.as_str())
                } else {
                    owned_tip = if st.is_zh {
                        format!("关闭预览面板 ({})", st.sc_close_preview)
                    } else {
                        format!("Close Preview ({})", st.sc_close_preview)
                    };
                    (10_005usize, st.btn_close_rect, owned_tip.as_str())
                };
                show_pane_tip(st, tip_key, tip_txt, tip_rc.left, tip_rc.bottom + scale(4, st.dpi), false);
            } else if let Some(vbi) = new_vid_hot_btn {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                let r_b = st.vid_btn_rects[vbi];
                let (has_audio, is_playing, is_muted) = if let PreviewContent::Video(v) = &st.content {
                    (v.meta.has_audio, v.playing, v.muted)
                } else {
                    (false, false, true)
                };
                let tip_txt = match vbi {
                    0 => {
                        if st.is_zh { "回到第 1 帧 (Home)" } else { "Restart from Frame 1 (Home)" }
                    }
                    1 => {
                        if st.is_zh { "前一帧 (← / ,)" } else { "Previous Frame (← / ,)" }
                    }
                    2 => {
                        if is_playing {
                            if st.is_zh { "暂停 (Space)" } else { "Pause (Space)" }
                        } else if st.is_zh {
                            "播放 (Space)"
                        } else {
                            "Play (Space)"
                        }
                    }
                    3 => {
                        if st.is_zh { "后一帧 (→ / .)" } else { "Next Frame (→ / .)" }
                    }
                    4 => {
                        if st.is_zh {
                            "切换播放倍速 (0.5× / 1× / 1.5× / 2×)"
                        } else {
                            "Playback Speed (0.5× / 1× / 1.5× / 2×)"
                        }
                    }
                    5 => {
                        if !has_audio {
                            if st.is_zh { "当前视频无音轨" } else { "No Audio Track" }
                        } else if is_muted {
                            if st.is_zh { "开启声音 (M)" } else { "Unmute (M)" }
                        } else if st.is_zh {
                            "静音 (M)"
                        } else {
                            "Mute (M)"
                        }
                    }
                    _ => {
                        if st.is_zh {
                            "复制当前帧截图 (Ctrl+C)"
                        } else {
                            "Copy Current Frame (Ctrl+C)"
                        }
                    }
                };
                show_pane_tip(
                    st,
                    30_000 + vbi,
                    tip_txt,
                    r_b.left,
                    r_b.top - scale(26, st.dpi),
                    false,
                );
            } else if new_vid_hot_scrub {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                let tip = if let PreviewContent::Video(v) = &st.content {
                    let hns = scrub_x_to_hns(&st.vid_scrub_rc, pt.x, v.meta.duration_hns);
                    let tc = format_timecode(hns, true);
                    Some(if st.is_zh { format!("跳转到 {tc}") } else { format!("Seek to {tc}") })
                } else {
                    None
                };
                if let Some(t) = tip {
                    show_pane_tip(
                        st,
                        30_100 + ((pt.x / 8) as usize),
                        &t,
                        pt.x,
                        st.vid_scrub_rc.top - scale(24, st.dpi),
                        false,
                    );
                }
            } else if let PreviewContent::Video(v) = &st.content {
                if pt_in_rect(&st.img_view.minimap_rc, pt) {
                    SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                } else if pt_in_rect(&st.vid_hud_rc, pt) {
                    SetCursor(LoadCursorW(null_mut(), IDC_ARROW));
                } else if pt_in_rect(&st.vid_canvas_rc, pt) {
                    let cur_id = if st.img_view.is_loupe_active(&v.frame.image, &canvas_rc) {
                        IDC_CROSS_ID as *const u16
                    } else if st.img_view.is_pannable(&v.frame.image, &canvas_rc) {
                        IDC_SIZEALL_ID as *const u16
                    } else {
                        IDC_HAND
                    };
                    SetCursor(LoadCursorW(null_mut(), cur_id));
                } else {
                    SetCursor(LoadCursorW(null_mut(), IDC_ARROW));
                }
                hide_pane_tip(st);
            } else if let PreviewContent::Image(im) = &st.content {
                if pt_in_rect(&st.img_view.minimap_rc, pt) {
                    SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                } else if pt_in_rect(&canvas_rc, pt) {
                    let cur_id = if st.img_view.is_loupe_active(im, &canvas_rc) {
                        IDC_CROSS_ID as *const u16
                    } else if st.img_view.is_pannable(im, &canvas_rc) {
                        IDC_SIZEALL_ID as *const u16
                    } else {
                        IDC_ARROW
                    };
                    SetCursor(LoadCursorW(null_mut(), cur_id));
                } else {
                    SetCursor(LoadCursorW(null_mut(), IDC_ARROW));
                }
                hide_pane_tip(st);
            } else if let Some(((_, _), vis_idx)) = hit_test_code_pos(st, pt, false) {
                SetCursor(LoadCursorW(null_mut(), IDC_IBEAM_ID as *const u16));
                if !st.word_wrap && st.hover_full_line {
                    let tip_data = match (&st.content, st.visual_rows.get(vis_idx)) {
                        (PreviewContent::Code { plain_lines, .. }, Some(vrow)) if vrow.overflowed => {
                            plain_lines
                                .get(vrow.line_idx)
                                .map(|s| (20_000usize.saturating_add(vrow.line_idx), s.clone()))
                        }
                        _ => None,
                    };
                    if let Some((key, full_line)) = tip_data {
                        show_pane_tip(
                            st,
                            key,
                            &full_line,
                            pt.x + scale(12, st.dpi),
                            pt.y + scale(18, st.dpi),
                            true,
                        );
                    } else {
                        hide_pane_tip(st);
                    }
                } else {
                    hide_pane_tip(st);
                }
            } else {
                SetCursor(LoadCursorW(null_mut(), IDC_ARROW));
                hide_pane_tip(st);
            }

            if hw != st.hot_wrap
                || hh != st.hot_hover
                || hm != st.hot_mode
                || hf != st.hot_flip
                || hc != st.hot_close
                || hil != st.hot_img_loupe
                || hrot_ccw != st.hot_img_rot_ccw
                || hrot_cw != st.hot_img_rot_cw
                || hi1 != st.hot_img_1to1
                || hif != st.hot_img_fit
                || him != st.hot_img_map
                || img_hover_changed
                || new_vid_hot_btn != st.vid_hot_btn
                || new_vid_hot_scrub != st.vid_hot_scrub
                || (entered_vid && matches!(st.content, PreviewContent::Video(_)))
            {
                st.hot_wrap = hw;
                st.hot_hover = hh;
                st.hot_mode = hm;
                st.hot_flip = hf;
                st.hot_close = hc;
                st.hot_img_loupe = hil;
                st.hot_img_rot_ccw = hrot_ccw;
                st.hot_img_rot_cw = hrot_cw;
                st.hot_img_1to1 = hi1;
                st.hot_img_fit = hif;
                st.hot_img_map = him;
                st.vid_hot_btn = new_vid_hot_btn;
                st.vid_hot_scrub = new_vid_hot_scrub;
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_MOUSELEAVE => {
            let Ok(mut st) = rc.try_borrow_mut() else {
                return 0;
            };
            if st.destroyed {
                return 0;
            }
            let st = &mut *st;
            st.tracking_mouse = false;
            let left_vid = st.vid_mouse_inside;
            st.vid_mouse_inside = false;
            let had_img_hover = !st.img_view.panning
                && !st.img_view.minimap_dragging
                && st.img_view.hover_pt.take().is_some();
            hide_pane_tip(st);
            if st.hot_wrap
                || st.hot_hover
                || st.hot_mode
                || st.hot_flip
                || st.hot_close
                || st.hot_img_loupe
                || st.hot_img_rot_ccw
                || st.hot_img_rot_cw
                || st.hot_img_1to1
                || st.hot_img_fit
                || st.hot_img_map
                || had_img_hover
                || st.vid_hot_btn.is_some()
                || st.vid_hot_scrub
                || (left_vid && matches!(st.content, PreviewContent::Video(_)))
            {
                st.hot_wrap = false;
                st.hot_hover = false;
                st.hot_mode = false;
                st.hot_flip = false;
                st.hot_close = false;
                st.hot_img_loupe = false;
                st.hot_img_rot_ccw = false;
                st.hot_img_rot_cw = false;
                st.hot_img_1to1 = false;
                st.hot_img_fit = false;
                st.hot_img_map = false;
                st.vid_hot_btn = None;
                st.vid_hot_scrub = false;
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_CAPTURECHANGED_MSG => {
            let Ok(mut st) = rc.try_borrow_mut() else {
                return 0;
            };
            if st.destroyed {
                return 0;
            }
            st.img_view.panning = false;
            st.img_view.minimap_dragging = false;
            st.vid_pan_moved = false;
            st.vid_scrubbing = false;
            st.sel_dragging = false;
            0
        }
        WM_LBUTTONDOWN => {
            if rc.try_borrow().is_ok_and(|s| s.destroyed) {
                return 0;
            }
            SetFocus(hwnd);
            let Ok(mut st_ref) = rc.try_borrow_mut() else {
                return 0;
            };
            if st_ref.destroyed {
                return 0;
            }
            hide_pane_tip(&mut st_ref);
            let pt = POINT {
                x: (lparam as i16) as i32,
                y: ((lparam >> 16) as i16) as i32,
            };
            if pt_in_rect(&st_ref.btn_wrap_rect, pt)
                || pt_in_rect(&st_ref.btn_hover_rect, pt)
                || pt_in_rect(&st_ref.btn_mode_rect, pt)
                || pt_in_rect(&st_ref.btn_flip_rect, pt)
                || pt_in_rect(&st_ref.btn_close_rect, pt)
                || pt_in_rect(&st_ref.btn_img_loupe_rect, pt)
                || pt_in_rect(&st_ref.btn_img_rot_ccw_rect, pt)
                || pt_in_rect(&st_ref.btn_img_rot_cw_rect, pt)
                || pt_in_rect(&st_ref.btn_img_1to1_rect, pt)
                || pt_in_rect(&st_ref.btn_img_fit_rect, pt)
                || pt_in_rect(&st_ref.btn_img_map_rect, pt)
            {
                return 0;
            }
            let canvas_rc = st_ref.img_view.canvas_rc;
            let minimap_rc = st_ref.img_view.minimap_rc;
            let mut need_capture: Option<*const u16> = None;
            {
                let st = &mut *st_ref;
                if let PreviewContent::Image(im) = &st.content {
                    if pt_in_rect(&minimap_rc, pt) {
                        st.img_view.inspected_px = None;
                        st.img_view.minimap_dragging = true;
                        st.img_view.pan_to_minimap_pt(pt, im, &canvas_rc);
                        need_capture = Some(IDC_HAND);
                    } else if pt_in_rect(&canvas_rc, pt) && st.img_view.is_pannable(im, &canvas_rc) {
                        st.img_view.inspected_px = None;
                        st.img_view.begin_pan(pt, im, &canvas_rc);
                        need_capture = Some(IDC_SIZEALL_ID as *const u16);
                    }
                }
            }
            if let Some(cur_id) = need_capture {
                drop(st_ref);
                SetCapture(hwnd);
                SetCursor(LoadCursorW(null_mut(), cur_id));
                InvalidateRect(hwnd, null(), 0);
                return 0;
            }
            if let PreviewContent::Video(v) = &st_ref.content {
                if pt_in_rect(&st_ref.vid_scrub_rc, pt) {
                    let hns = scrub_x_to_hns(&st_ref.vid_scrub_rc, pt.x, v.meta.duration_hns);
                    let st = &mut *st_ref;
                    st.vid_scrubbing = true;
                    st.vid_scrub_preview_hns = Some(hns);
                    st.vid_last_scrub_send = Instant::now();
                    st.video_ctrl.seek_hns(hns);
                    drop(st_ref);
                    SetCapture(hwnd);
                    InvalidateRect(hwnd, null(), 0);
                    return 0;
                }
                for r_b in &st_ref.vid_btn_rects {
                    if pt_in_rect(r_b, pt) {
                        return 0;
                    }
                }
                if pt_in_rect(&st_ref.vid_hud_rc, pt) {
                    return 0;
                }
                let frame = Arc::clone(&v.frame);
                if pt_in_rect(&minimap_rc, pt) {
                    let st = &mut *st_ref;
                    st.img_view.inspected_px = None;
                    st.img_view.minimap_dragging = true;
                    st.img_view.pan_to_minimap_pt(pt, &frame.image, &canvas_rc);
                    drop(st_ref);
                    SetCapture(hwnd);
                    SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                    InvalidateRect(hwnd, null(), 0);
                    return 0;
                }
                if pt_in_rect(&st_ref.vid_canvas_rc, pt) {
                    if st_ref.img_view.is_pannable(&frame.image, &canvas_rc) {
                        let st = &mut *st_ref;
                        st.img_view.inspected_px = None;
                        st.img_view.begin_pan(pt, &frame.image, &canvas_rc);
                        st.vid_pan_moved = false;
                        drop(st_ref);
                        SetCapture(hwnd);
                        SetCursor(LoadCursorW(null_mut(), IDC_SIZEALL_ID as *const u16));
                        InvalidateRect(hwnd, null(), 0);
                        return 0;
                    }
                    trigger_video_btn(&mut st_ref, 2);
                    st_ref.vid_last_play_click = Some(Instant::now());
                    return 0;
                }
            }
            if let Some((pos, _)) = hit_test_code_pos(&st_ref, pt, false) {
                st_ref.sel_anchor = Some(pos);
                st_ref.sel_caret = Some(pos);
                st_ref.sel_dragging = true;
                drop(st_ref);
                SetCapture(hwnd);
                InvalidateRect(hwnd, null(), 0);
            } else if st_ref.sel_anchor.is_some() || st_ref.sel_caret.is_some() {
                st_ref.sel_anchor = None;
                st_ref.sel_caret = None;
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_LBUTTONDBLCLK => {
            let Ok(mut st) = rc.try_borrow_mut() else {
                return 0;
            };
            if st.destroyed {
                return 0;
            }
            let st = &mut *st;
            let pt = POINT {
                x: (lparam as i16) as i32,
                y: ((lparam >> 16) as i16) as i32,
            };
            let canvas_rc = st.img_view.canvas_rc;
            let minimap_rc = st.img_view.minimap_rc;
            if let PreviewContent::Image(im) = &st.content {
                if pt_in_rect(&canvas_rc, pt) && !pt_in_rect(&minimap_rc, pt) {
                    st.img_view.toggle_fit_or_1to1(Some(pt), im, &canvas_rc);
                    InvalidateRect(hwnd, null(), 0);
                    return 0;
                }
            } else if let PreviewContent::Video(v) = &st.content {
                if pt_in_rect(&canvas_rc, pt)
                    && !pt_in_rect(&minimap_rc, pt)
                    && !pt_in_rect(&st.vid_hud_rc, pt)
                {
                    let frame = Arc::clone(&v.frame);
                    st.img_view.toggle_fit_or_1to1(Some(pt), &frame.image, &canvas_rc);
                    if st
                        .vid_last_play_click
                        .take()
                        .is_some_and(|t| t.elapsed() < Duration::from_millis(550))
                    {
                        trigger_video_btn(st, 2);
                    }
                    InvalidateRect(hwnd, null(), 0);
                    return 0;
                }
            }
            if let Some(((lno, col), _)) = hit_test_code_pos(st, pt, false) {
                if let PreviewContent::Code { plain_lines, .. } = &st.content {
                    if let Some(line) = plain_lines.get(lno) {
                        let (ws, we) = word_bounds_at(line, col);
                        st.sel_anchor = Some((lno, ws));
                        st.sel_caret = Some((lno, we));
                        st.sel_dragging = false;
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let Ok(mut st_ref) = rc.try_borrow_mut() else {
                return 0;
            };
            if st_ref.destroyed {
                return 0;
            }
            if st_ref.img_view.minimap_dragging || st_ref.img_view.panning {
                let pt = POINT {
                    x: (lparam as i16) as i32,
                    y: ((lparam >> 16) as i16) as i32,
                };
                let was_vid_click = matches!(st_ref.content, PreviewContent::Video(_))
                    && st_ref.img_view.panning
                    && !st_ref.vid_pan_moved;
                st_ref.img_view.minimap_dragging = false;
                st_ref.img_view.panning = false;
                st_ref.vid_pan_moved = false;
                drop(st_ref);
                ReleaseCapture();
                let Ok(mut st_ref) = rc.try_borrow_mut() else {
                    return 0;
                };
                if st_ref.destroyed {
                    return 0;
                }
                if was_vid_click {
                    trigger_video_btn(&mut st_ref, 2);
                    st_ref.vid_last_play_click = Some(Instant::now());
                }
                st_ref.img_view.hover_pt = if pt_in_rect(&st_ref.img_view.canvas_rc, pt)
                    && !pt_in_rect(&st_ref.vid_hud_rc, pt)
                    && !pt_in_rect(&st_ref.img_view.minimap_rc, pt)
                {
                    Some(pt)
                } else {
                    None
                };
                InvalidateRect(hwnd, null(), 0);
                return 0;
            }
            if st_ref.vid_scrubbing {
                let pt = POINT {
                    x: (lparam as i16) as i32,
                    y: ((lparam >> 16) as i16) as i32,
                };
                st_ref.vid_scrubbing = false;
                drop(st_ref);
                ReleaseCapture();
                let Ok(mut st_ref) = rc.try_borrow_mut() else {
                    return 0;
                };
                if st_ref.destroyed {
                    return 0;
                }
                let mut cr: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut cr);
                st_ref.vid_mouse_inside = pt_in_rect(&cr, pt);
                if let PreviewContent::Video(v) = &st_ref.content {
                    let hns = scrub_x_to_hns(&st_ref.vid_scrub_rc, pt.x, v.meta.duration_hns);
                    st_ref.vid_scrub_preview_hns = None;
                    st_ref.video_ctrl.seek_hns(hns);
                    InvalidateRect(hwnd, null(), 0);
                }
                return 0;
            }
            if st_ref.sel_dragging {
                st_ref.sel_dragging = false;
                drop(st_ref);
                ReleaseCapture();
                st_ref = match rc.try_borrow_mut() {
                    Ok(s) if !s.destroyed => s,
                    _ => return 0,
                };
            }
            let st = &mut *st_ref;
            let pt = POINT {
                x: (lparam as i16) as i32,
                y: ((lparam >> 16) as i16) as i32,
            };
            if pt_in_rect(&st.btn_close_rect, pt) {
                PostMessageW(st.owner, WM_COMMAND, st.close_cmd_id, 0);
            } else if pt_in_rect(&st.btn_flip_rect, pt) {
                PostMessageW(st.owner, WM_COMMAND, st.flip_side_cmd_id, 0);
            } else if pt_in_rect(&st.btn_wrap_rect, pt) {
                st.word_wrap = !st.word_wrap;
                hide_pane_tip(st);
                rebuild_visual_rows(st);
                sync_pane_scrollbar(st);
                InvalidateRect(hwnd, null(), 0);
                let flags = (st.word_wrap as usize) | ((st.hover_full_line as usize) << 1);
                PostMessageW(st.owner, WM_PREVIEW_OPTS_CHANGED, flags, 0);
            } else if pt_in_rect(&st.btn_hover_rect, pt) {
                st.hover_full_line = !st.hover_full_line;
                if !st.hover_full_line {
                    hide_pane_tip(st);
                }
                InvalidateRect(hwnd, null(), 0);
                let flags = (st.word_wrap as usize) | ((st.hover_full_line as usize) << 1);
                PostMessageW(st.owner, WM_PREVIEW_OPTS_CHANGED, flags, 0);
            } else if pt_in_rect(&st.btn_mode_rect, pt) {
                st.mode_override = match &st.content {
                    PreviewContent::ShellActive { .. } => PreviewModeOverride::ForceBuiltin,
                    _ => PreviewModeOverride::ForceShell,
                };
                if let Some(p) = st.current_path.clone() {
                    let is_dir = st.current_is_dir;
                    let sz = st.current_size;
                    let mt = st.current_mtime;
                    let shell_on = st.cfg_shell_enabled;
                    let max_kb = st.cfg_max_text_kb;
                    drop(st_ref);
                    start_preview_load(rc, &p, (is_dir, sz, mt), shell_on, max_kb, true);
                }
            } else if pt_in_rect(&st.btn_img_loupe_rect, pt) {
                let canvas_rc = st.img_view.canvas_rc;
                if let Some(im) = visual_image(&st.content) {
                    st.img_view.toggle_loupe(im, &canvas_rc);
                    InvalidateRect(hwnd, null(), 0);
                }
            } else if pt_in_rect(&st.btn_img_rot_ccw_rect, pt) {
                let canvas_rc = st.img_view.canvas_rc;
                if let Some(im) = visual_image(&st.content) {
                    st.img_view.rotate_ccw(im, &canvas_rc);
                    InvalidateRect(hwnd, null(), 0);
                }
            } else if pt_in_rect(&st.btn_img_rot_cw_rect, pt) {
                let canvas_rc = st.img_view.canvas_rc;
                if let Some(im) = visual_image(&st.content) {
                    st.img_view.rotate_cw(im, &canvas_rc);
                    InvalidateRect(hwnd, null(), 0);
                }
            } else if pt_in_rect(&st.btn_img_1to1_rect, pt) {
                let canvas_rc = st.img_view.canvas_rc;
                if let Some(im) = visual_image(&st.content) {
                    st.img_view.set_1to1(None, im, &canvas_rc);
                    InvalidateRect(hwnd, null(), 0);
                }
            } else if pt_in_rect(&st.btn_img_fit_rect, pt) {
                if let Some(im) = visual_image(&st.content) {
                    st.img_view.set_fit(im);
                    InvalidateRect(hwnd, null(), 0);
                }
            } else if pt_in_rect(&st.btn_img_map_rect, pt) {
                st.img_view.minimap_on = !st.img_view.minimap_on;
                InvalidateRect(hwnd, null(), 0);
            } else if matches!(st.content, PreviewContent::Video(_)) {
                for (idx, r_b) in st.vid_btn_rects.iter().enumerate() {
                    if pt_in_rect(r_b, pt) {
                        trigger_video_btn(st, idx);
                        break;
                    }
                }
            }
            0
        }
        WM_MBUTTONUP_MSG => {
            let Ok(mut st) = rc.try_borrow_mut() else {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            };
            if st.destroyed {
                return 0;
            }
            let st = &mut *st;
            let pt = POINT {
                x: (lparam as i16) as i32,
                y: ((lparam >> 16) as i16) as i32,
            };
            let canvas_rc = st.img_view.canvas_rc;
            if let Some(im) = visual_image(&st.content) {
                if pt_in_rect(&canvas_rc, pt)
                    && !pt_in_rect(&st.vid_hud_rc, pt)
                    && !pt_in_rect(&st.img_view.minimap_rc, pt)
                {
                    st.img_view.inspected_px = None;
                    st.img_view.toggle_loupe(im, &canvas_rc);
                    st.img_view.hover_pt = Some(pt);
                    InvalidateRect(hwnd, null(), 0);
                    return 0;
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_RBUTTONUP => {
            let is_img = {
                let Ok(mut st) = rc.try_borrow_mut() else {
                    return 0;
                };
                if st.destroyed {
                    return 0;
                }
                hide_pane_tip(&mut st);
                matches!(st.content, PreviewContent::Image(_) | PreviewContent::Video(_))
            };
            let pt = POINT {
                x: (lparam as i16) as i32,
                y: ((lparam >> 16) as i16) as i32,
            };
            if is_img {
                show_image_context_menu(rc, pt);
            } else {
                show_code_context_menu(rc);
            }
            0
        }
        WM_KEYDOWN => {
            let Ok(mut st) = rc.try_borrow_mut() else {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            };
            if st.destroyed {
                return 0;
            }
            let st = &mut *st;
            let vk = wparam as u32;
            let ctrl = (GetKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
            let shift = (GetKeyState(0x10) as u16 & 0x8000) != 0;
            let alt = (GetKeyState(VK_MENU as i32) as u16 & 0x8000) != 0;
            if !alt && handle_video_key_inner(st, vk as u16, ctrl, shift) {
                return 0;
            }
            if !alt && handle_image_key_inner(st, vk as u16, ctrl, shift) {
                return 0;
            }
            if ctrl && !alt {
                if vk == b'C' as u32 {
                    copy_selection_inner(st);
                    return 0;
                }
                if vk == b'A' as u32 {
                    if let PreviewContent::Code { plain_lines, .. } = &st.content {
                        if !plain_lines.is_empty() {
                            let last = plain_lines.len() - 1;
                            let end_col = plain_lines[last].chars().count();
                            st.sel_anchor = Some((0, 0));
                            st.sel_caret = Some((last, end_col));
                            InvalidateRect(hwnd, null(), 0);
                        }
                    }
                    return 0;
                }
            }
            if vk == 0x1B && (st.sel_anchor.is_some() || st.sel_caret.is_some()) {
                st.sel_anchor = None;
                st.sel_caret = None;
                InvalidateRect(hwnd, null(), 0);
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEWHEEL => {
            let Ok(mut st) = rc.try_borrow_mut() else {
                return 0;
            };
            if st.destroyed {
                return 0;
            }
            let st = &mut *st;
            hide_pane_tip(st);
            let delta = ((wparam >> 16) as i16) as i32;
            let canvas_rc = st.img_view.canvas_rc;
            if let Some(im) = visual_image(&st.content) {
                let mut pt = POINT {
                    x: (lparam as i16) as i32,
                    y: ((lparam >> 16) as i16) as i32,
                };
                ScreenToClient(hwnd, &mut pt);
                let anchor = if pt_in_rect(&canvas_rc, pt) {
                    pt
                } else {
                    POINT {
                        x: (canvas_rc.left + canvas_rc.right) / 2,
                        y: (canvas_rc.top + canvas_rc.bottom) / 2,
                    }
                };
                st.img_view.inspected_px = None;
                st.img_view.zoom_at_point(anchor, delta, im, &canvas_rc);
                st.img_view.hover_pt = if pt_in_rect(&canvas_rc, pt)
                    && !pt_in_rect(&st.vid_hud_rc, pt)
                    && !pt_in_rect(&st.img_view.minimap_rc, pt)
                {
                    Some(pt)
                } else {
                    None
                };
                InvalidateRect(hwnd, null(), 0);
                return 0;
            }
            let step = (delta / 40).abs().max(1) as usize * 3;
            if delta < 0 {
                st.scroll_line = (st.scroll_line + step).min(st.max_scroll);
            } else {
                st.scroll_line = st.scroll_line.saturating_sub(step);
            }
            sync_pane_scrollbar(st);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_VSCROLL => {
            let Ok(mut st) = rc.try_borrow_mut() else {
                return 0;
            };
            if st.destroyed {
                return 0;
            }
            let st = &mut *st;
            hide_pane_tip(st);
            let code = (wparam & 0xFFFF) as i32;
            let mut si: SCROLLINFO = std::mem::zeroed();
            si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
            si.fMask = SIF_ALL;
            GetScrollInfo(hwnd, SB_VERT, &mut si);
            match code {
                c if c == SB_LINEUP => st.scroll_line = st.scroll_line.saturating_sub(1),
                c if c == SB_LINEDOWN => st.scroll_line = (st.scroll_line + 1).min(st.max_scroll),
                c if c == SB_PAGEUP => {
                    st.scroll_line = st.scroll_line.saturating_sub(si.nPage.max(1) as usize);
                }
                c if c == SB_PAGEDOWN => {
                    st.scroll_line = (st.scroll_line + si.nPage.max(1) as usize).min(st.max_scroll);
                }
                c if c == SB_TOP => st.scroll_line = 0,
                c if c == SB_BOTTOM => st.scroll_line = st.max_scroll,
                c if c == SB_THUMBTRACK || c == SB_THUMBPOSITION => {
                    st.scroll_line = (si.nTrackPos.max(0) as usize).min(st.max_scroll);
                }
                _ => {}
            }
            sync_pane_scrollbar(st);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_TIMER => {
            let Ok(mut st) = rc.try_borrow_mut() else {
                return 0;
            };
            if st.destroyed {
                return 0;
            }
            let st = &mut *st;
            if wparam == TIMER_VID_FLASH {
                let _ = KillTimer(hwnd, TIMER_VID_FLASH);
                if let PreviewContent::Video(v) = &mut st.content {
                    v.copied_flash_until = None;
                    InvalidateRect(hwnd, null(), 0);
                }
            } else if wparam == TIMER_IMG_FLASH {
                let _ = KillTimer(hwnd, TIMER_IMG_FLASH);
                st.img_view.copied_flash_until = None;
                st.img_view.copied_flash_text = None;
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_KILLFOCUS_PANE => {
            let Ok(mut st) = rc.try_borrow_mut() else {
                return 0;
            };
            if st.destroyed {
                return 0;
            }
            let st = &mut *st;
            hide_pane_tip(st);
            let mut dirty = false;
            if !st.img_view.panning
                && !st.img_view.minimap_dragging
                && !is_cursor_inside_pane(hwnd)
                && st.img_view.hover_pt.take().is_some()
            {
                dirty = true;
            }
            if !st.vid_scrubbing && !is_cursor_inside_pane(hwnd) && st.vid_mouse_inside {
                st.vid_mouse_inside = false;
                st.vid_hot_btn = None;
                st.vid_hot_scrub = false;
                st.tracking_mouse = false;
                dirty = true;
            }
            if dirty {
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_DESTROY => {
            let old_mgr = if let Ok(mut st) = rc.try_borrow_mut() {
                st.shell_pending_gen = None;
                st.shell_active_gen = None;
                st.shell_mgr.take()
            } else {
                None
            };
            if let Some(mgr) = old_mgr {
                mgr.shutdown_fast(Duration::from_millis(150));
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = KillTimer(hwnd, TIMER_VID_FLASH);
            let _ = KillTimer(hwnd, TIMER_IMG_FLASH);
            let (old_mgr, tip_hwnd) = if let Ok(mut st_ref) = rc.try_borrow_mut() {
                let st = &mut *st_ref;
                st.destroyed = true;
                st.video_ctrl.shutdown();
                st.img_view.clear_buffers();
                release_back_buffer(st);
                for f in [
                    &mut st.font_ui,
                    &mut st.font_bold,
                    &mut st.font_micro,
                    &mut st.font_mono,
                ] {
                    if !f.is_null() {
                        DeleteObject(*f as _);
                        *f = null_mut();
                    }
                }
                st.shell_pending_gen = None;
                st.shell_active_gen = None;
                let mgr = st.shell_mgr.take();
                let tip = st.hwnd_tip;
                st.hwnd_tip = null_mut();
                st.hwnd = null_mut();
                st.hwnd_shell_host = null_mut();
                (mgr, tip)
            } else {
                (None, null_mut())
            };
            if let Some(mgr) = old_mgr {
                mgr.shutdown_fast(Duration::from_millis(100));
            }
            if !tip_hwnd.is_null() {
                DestroyWindow(tip_hwnd);
            }
            drop(Rc::from_raw(user_ptr));
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn is_cursor_inside_pane(hwnd: HWND) -> bool {
    if hwnd.is_null() || IsWindowVisible(hwnd) == 0 {
        return false;
    }
    let mut pt = POINT { x: 0, y: 0 };
    if GetCursorPos(&mut pt) == 0 {
        return false;
    }
    if ScreenToClient(hwnd, &mut pt) == 0 {
        return false;
    }
    let mut cr: RECT = std::mem::zeroed();
    if GetClientRect(hwnd, &mut cr) == 0 {
        return false;
    }
    pt_in_rect(&cr, pt)
}

unsafe fn dispatch_builtin_preview(st: &mut PaneState, gen: u64) {
    let Some(path) = st.current_path.clone() else {
        return;
    };
    let is_dir = st.current_is_dir;
    let size = st.current_size;
    let max_text_kb = st.cfg_max_text_kb;
    let kind = classify_preview_kind(&path, is_dir);
    let b = pane_body_rect(st);
    let max_dim = ((b.right - b.left).max(b.bottom - b.top).clamp(256, 1280)) as u32;
    st.content = PreviewContent::Loading;
    sync_pane_scrollbar(st);
    InvalidateRect(st.hwnd, null(), 0);

    if kind == PreviewKind::Video {
        st.video_ctrl.open(
            gen,
            path,
            3840,
            st.vid_muted,
            st.vid_speed,
        );
        return;
    }

    let _ = st.tx.send(PreviewWorkerMsg::Load(PreviewWorkerReq {
        gen,
        path,
        is_dir,
        size,
        max_dim,
        max_text_kb,
        shell_available: st.shell_available,
    }));
}

unsafe fn start_preview_load(
    rc: &Rc<RefCell<PaneState>>,
    path: &Path,
    meta: (bool, u64, i64),
    shell_enabled: bool,
    max_text_kb: usize,
    force_reload: bool,
) {
    let (is_dir, size, mtime) = meta;
    let clsid = if !is_dir {
        lookup_preview_handler_clsid_string(path)
    } else {
        None
    };

    let Ok(mut st_ref) = rc.try_borrow_mut() else {
        return;
    };
    let st = &mut *st_ref;
    if st.destroyed {
        return;
    }
    st.cfg_shell_enabled = shell_enabled;
    st.cfg_max_text_kb = max_text_kb;

    if !force_reload && st.current_path.as_deref() == Some(path) && st.current_is_dir == is_dir {
        return;
    }

    hide_pane_tip(st);
    st.video_ctrl.close();
    st.vid_scrubbing = false;
    st.vid_scrub_preview_hns = None;
    st.vid_hot_btn = None;
    st.vid_hot_scrub = false;
    st.vid_mouse_inside = is_cursor_inside_pane(st.hwnd);
    st.visual_rows.clear();
    st.sel_anchor = None;
    st.sel_caret = None;
    st.sel_dragging = false;
    st.img_view.reset_for_new_image();

    let prev_shell_busy =
        st.shell_active_gen.take().is_some() || st.shell_pending_gen.take().is_some();
    st.shell_notice = None;
    if !force_reload {
        st.mode_override = PreviewModeOverride::Auto;
    }
    st.current_path = Some(path.to_path_buf());
    st.current_is_dir = is_dir;
    st.current_size = size;
    st.current_mtime = mtime;
    st.scroll_line = 0;

    let gen = st.gen_slot.fetch_add(1, Ordering::AcqRel) + 1;
    let kind = classify_preview_kind(path, is_dir);
    st.shell_available = clsid.is_some();

    let try_shell = match st.mode_override {
        PreviewModeOverride::ForceShell => clsid.is_some(),
        PreviewModeOverride::ForceBuiltin => false,
        PreviewModeOverride::Auto => shell_enabled && kind == PreviewKind::ShellDoc && clsid.is_some(),
    };
    let hwnd_sh = st.hwnd_shell_host;
    if !hwnd_sh.is_null() {
        ShowWindowAsync(hwnd_sh, SW_HIDE);
    }

    if try_shell {
        if let Some(cid) = clsid {
            let force_retry = st.mode_override == PreviewModeOverride::ForceShell;
            if !force_retry && st.clsid_breaker.is_open(&cid, Instant::now()) {
                if prev_shell_busy {
                    if let Some(mgr) = &st.shell_mgr {
                        mgr.request_unload(gen);
                    }
                }
                st.shell_notice = Some(st.txt_shell_circuit_open.clone());
            } else {
                let b = pane_body_rect(st);
                let bw = (b.right - b.left).max(1);
                let bh = (b.bottom - b.top).max(1);
                if !hwnd_sh.is_null() {
                    SetWindowPos(
                        hwnd_sh,
                        null_mut(),
                        b.left,
                        b.top,
                        bw,
                        bh,
                        SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                    );
                }
                st.shell_prev_focus = if GetForegroundWindow() == st.owner {
                    GetFocus()
                } else {
                    null_mut()
                };
                st.shell_pending_gen = Some(gen);
                st.content = PreviewContent::Loading;
                sync_pane_scrollbar(st);
                InvalidateRect(st.hwnd, null(), 0);
                if let Some(mgr) = &st.shell_mgr {
                    mgr.request_load(gen, hwnd_sh, bw, bh, path.to_path_buf(), cid);
                }
                return;
            }
        }
    } else if prev_shell_busy {
        if let Some(mgr) = &st.shell_mgr {
            mgr.request_unload(gen);
        }
    }

    dispatch_builtin_preview(st, gen);
}

pub struct PreviewPane {
    state: Rc<RefCell<PaneState>>,
}

impl PreviewPane {
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        parent: HWND,
        id_child: usize,
        close_cmd_id: usize,
        flip_side_cmd_id: usize,
        word_wrap: bool,
        hover_full_line: bool,
        dark: bool,
        dpi: u32,
        i18n: &I18n,
        flip_shortcut: &str,
        close_shortcut: &str,
    ) -> Option<Self> {
        unsafe {
            let hinst = GetModuleHandleW(null());
            REG_PREVIEW_CLS.call_once(|| {
                let cls1 = wide(CLS_PREVIEW_PANE);
                let wc1 = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
                    lpfnWndProc: Some(preview_pane_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: null_mut(),
                    hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                    hbrBackground: null_mut(),
                    lpszMenuName: null(),
                    lpszClassName: cls1.as_ptr(),
                    hIconSm: null_mut(),
                };
                RegisterClassExW(&wc1);

                let cls2 = wide(CLS_SHELL_HOST);
                let wc2 = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfnWndProc: Some(shell_host_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: null_mut(),
                    hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                    hbrBackground: null_mut(),
                    lpszMenuName: null(),
                    lpszClassName: cls2.as_ptr(),
                    hIconSm: null_mut(),
                };
                RegisterClassExW(&wc2);
            });

            let gen_slot = Arc::new(AtomicU64::new(0));
            let tx = spawn_preview_worker(parent, Arc::clone(&gen_slot));
            let video_ctrl = VideoController::new(parent);
            let pal = ThemePalette::for_mode(dark, Default::default());
            let zero_rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            let rc = Rc::new(RefCell::new(PaneState {
                owner: parent,
                hwnd: null_mut(),
                hwnd_shell_host: null_mut(),
                hwnd_tip: null_mut(),
                destroyed: false,
                close_cmd_id,
                flip_side_cmd_id,
                dark,
                dpi,
                pal,
                font_ui: create_ui_font(dpi),
                font_bold: create_ui_font_bold(dpi),
                font_micro: create_micro_font_bold(dpi),
                font_mono: create_mono_font(dpi),
                line_height: scale(16, dpi),
                scroll_line: 0,
                max_scroll: 0,
                current_path: None,
                current_is_dir: false,
                current_size: 0,
                current_mtime: 0,
                mode_override: PreviewModeOverride::Auto,
                shell_available: false,
                shell_mgr: None,
                shell_pending_gen: None,
                shell_active_gen: None,
                shell_prev_focus: null_mut(),
                shell_notice: None,
                clsid_breaker: ClsidCircuitBreaker::default(),
                content: PreviewContent::Empty,
                visual_rows: Vec::new(),
                word_wrap,
                hover_full_line,
                hovered_tip_key: None,
                sel_anchor: None,
                sel_caret: None,
                sel_dragging: false,
                btn_wrap_rect: zero_rc,
                btn_hover_rect: zero_rc,
                btn_mode_rect: zero_rc,
                btn_flip_rect: zero_rc,
                btn_close_rect: zero_rc,
                btn_img_loupe_rect: zero_rc,
                btn_img_rot_ccw_rect: zero_rc,
                btn_img_rot_cw_rect: zero_rc,
                btn_img_1to1_rect: zero_rc,
                btn_img_fit_rect: zero_rc,
                btn_img_map_rect: zero_rc,
                hot_wrap: false,
                hot_hover: false,
                hot_mode: false,
                hot_flip: false,
                hot_close: false,
                hot_img_loupe: false,
                hot_img_rot_ccw: false,
                hot_img_rot_cw: false,
                hot_img_1to1: false,
                hot_img_fit: false,
                hot_img_map: false,
                tracking_mouse: false,
                img_view: ImageViewState::default(),
                txt_empty: i18n.t("preview.empty").to_string(),
                txt_loading: i18n.t("preview.loading").to_string(),
                txt_truncated: i18n.t("preview.truncated").to_string(),
                txt_shell_lbl: i18n.t("preview.btn.shell").to_string(),
                txt_builtin_lbl: i18n.t("preview.btn.builtin").to_string(),
                txt_folder_lbl: i18n.t("preview.folder").to_string(),
                txt_shell_loading: i18n.t("preview.shell.loading").to_string(),
                txt_shell_timeout: i18n.t("preview.shell.timeout").to_string(),
                txt_shell_crashed: i18n.t("preview.shell.crashed").to_string(),
                txt_shell_circuit_open: i18n.t("preview.shell.circuit_open").to_string(),
                is_zh: i18n.lang_code().starts_with("zh"),
                sc_flip_dock: flip_shortcut.to_string(),
                sc_close_preview: close_shortcut.to_string(),
                cfg_shell_enabled: true,
                cfg_max_text_kb: 128,
                gen_slot,
                tx,
                video_ctrl,
                vid_muted: true,
                vid_speed: 1.0,
                vid_canvas_rc: zero_rc,
                vid_hud_rc: zero_rc,
                vid_scrub_rc: zero_rc,
                vid_btn_rects: [zero_rc; 7],
                vid_hot_btn: None,
                vid_hot_scrub: false,
                vid_mouse_inside: false,
                vid_scrubbing: false,
                vid_last_scrub_send: Instant::now(),
                vid_scrub_preview_hns: None,
                vid_pan_moved: false,
                vid_last_play_click: None,
                bb_dc: null_mut(),
                bb_bmp: null_mut(),
                bb_old: null_mut(),
                bb_w: 0,
                bb_h: 0,
            }));
            let mut init_rc = Some(Rc::clone(&rc));
            let cls = wide(CLS_PREVIEW_PANE);
            let hwnd = CreateWindowExW(
                0,
                cls.as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS | WS_VSCROLL,
                0,
                0,
                320,
                400,
                parent,
                id_child as HMENU,
                hinst,
                (&mut init_rc as *mut Option<Rc<RefCell<PaneState>>>) as *const c_void,
            );
            if hwnd.is_null() {
                drop(init_rc);
                return None;
            }
            if let Some(unused_rc) = init_rc.take() {
                drop(unused_rc);
                let _ = DestroyWindow(hwnd);
                return None;
            }
            apply_control_theme(hwnd, dark);

            let tip_cls = TOOLTIPS_CLASSW;
            let htip = CreateWindowExW(
                WS_EX_TOPMOST,
                tip_cls,
                null(),
                WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX,
                0,
                0,
                0,
                0,
                hwnd,
                null_mut(),
                hinst,
                null(),
            );
            if !htip.is_null() {
                let mut empty_txt = wide("");
                let mut ti: TTTOOLINFOW = std::mem::zeroed();
                ti.cbSize = std::mem::size_of::<TTTOOLINFOW>() as u32;
                ti.uFlags = TTF_TRACK | TTF_ABSOLUTE;
                ti.hwnd = hwnd;
                ti.uId = 1;
                ti.lpszText = empty_txt.as_mut_ptr();
                SendMessageW(htip, TTM_ADDTOOLW, 0, &ti as *const _ as LPARAM);
                SendMessageW(htip, TTM_SETMAXTIPWIDTH, 0, scale(540, dpi) as LPARAM);
                apply_control_theme(htip, dark);
            }

            let cls_host = wide(CLS_SHELL_HOST);
            let hhost = CreateWindowExW(
                0,
                cls_host.as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                scale(36, dpi),
                320,
                360,
                hwnd,
                null_mut(),
                hinst,
                null(),
            );
            if !hhost.is_null() {
                SetWindowLongPtrW(hhost, GWLP_USERDATA, if dark { 1 } else { 0 });
            }
            if let Ok(mut st) = rc.try_borrow_mut() {
                if st.destroyed {
                    drop(st);
                    if !htip.is_null() {
                        DestroyWindow(htip);
                    }
                    return None;
                }
                st.hwnd = hwnd;
                st.hwnd_tip = htip;
                st.hwnd_shell_host = hhost;
                st.shell_mgr = Some(ShellPreviewManager::new(hwnd));
            }
            Some(Self { state: rc })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.state
            .try_borrow()
            .ok()
            .filter(|st| !st.destroyed)
            .map_or(null_mut(), |st| st.hwnd)
    }

    pub fn set_text_opts(&mut self, word_wrap: bool, hover_full_line: bool) {
        unsafe {
            let Ok(mut st) = self.state.try_borrow_mut() else {
                return;
            };
            if st.destroyed {
                return;
            }
            let wrap_changed = st.word_wrap != word_wrap;
            st.word_wrap = word_wrap;
            st.hover_full_line = hover_full_line;
            if !hover_full_line {
                hide_pane_tip(&mut st);
            }
            if wrap_changed && matches!(st.content, PreviewContent::Code { .. }) {
                rebuild_visual_rows(&mut st);
                sync_pane_scrollbar(&mut st);
            }
            InvalidateRect(st.hwnd, null(), 0);
        }
    }

    pub fn copy_selection_to_clipboard(&self) -> bool {
        unsafe {
            let Ok(st) = self.state.try_borrow() else {
                return false;
            };
            if st.destroyed {
                return false;
            }
            copy_selection_inner(&st)
        }
    }

    pub fn select_all(&mut self) {
        unsafe {
            let Ok(mut st) = self.state.try_borrow_mut() else {
                return;
            };
            if st.destroyed {
                return;
            }
            if let PreviewContent::Code { plain_lines, .. } = &st.content {
                if !plain_lines.is_empty() {
                    let last = plain_lines.len() - 1;
                    let end_col = plain_lines[last].chars().count();
                    st.sel_anchor = Some((0, 0));
                    st.sel_caret = Some((last, end_col));
                    InvalidateRect(st.hwnd, null(), 0);
                }
            }
        }
    }

    pub fn clear_selection(&mut self) {
        unsafe {
            let Ok(mut st) = self.state.try_borrow_mut() else {
                return;
            };
            if st.destroyed {
                return;
            }
            if st.sel_anchor.is_some() || st.sel_caret.is_some() {
                st.sel_anchor = None;
                st.sel_caret = None;
                InvalidateRect(st.hwnd, null(), 0);
            }
        }
    }

    pub fn hide_tooltip(&self) {
        if let Ok(mut st) = self.state.try_borrow_mut() {
            if !st.destroyed {
                unsafe {
                    hide_pane_tip(&mut st);
                }
            }
        }
    }

    pub fn update_theme(&mut self, dark: bool, dpi: u32, i18n: &I18n) {
        unsafe {
            let (hwnd, hwnd_tip, hwnd_shell_host, old_fonts) = {
                let Ok(mut st) = self.state.try_borrow_mut() else {
                    return;
                };
                if st.destroyed {
                    return;
                }
                hide_pane_tip(&mut st);
                let new_ui = create_ui_font(dpi);
                let new_bold = create_ui_font_bold(dpi);
                let new_micro = create_micro_font_bold(dpi);
                let new_mono = create_mono_font(dpi);
                if !st.hwnd_tip.is_null() && !new_ui.is_null() {
                    SendMessageW(st.hwnd_tip, WM_SETFONT, new_ui as WPARAM, 0);
                }
                let old_fonts = [st.font_ui, st.font_bold, st.font_micro, st.font_mono];
                st.font_ui = new_ui;
                st.font_bold = new_bold;
                st.font_micro = new_micro;
                st.font_mono = new_mono;
                st.dark = dark;
                st.dpi = dpi;
                st.pal = ThemePalette::for_mode(dark, Default::default());
                st.line_height = scale(16, dpi);
                st.txt_empty = i18n.t("preview.empty").to_string();
                st.txt_loading = i18n.t("preview.loading").to_string();
                st.txt_truncated = i18n.t("preview.truncated").to_string();
                st.txt_shell_lbl = i18n.t("preview.btn.shell").to_string();
                st.txt_builtin_lbl = i18n.t("preview.btn.builtin").to_string();
                st.txt_folder_lbl = i18n.t("preview.folder").to_string();
                st.txt_shell_loading = i18n.t("preview.shell.loading").to_string();
                st.txt_shell_timeout = i18n.t("preview.shell.timeout").to_string();
                st.txt_shell_crashed = i18n.t("preview.shell.crashed").to_string();
                st.txt_shell_circuit_open = i18n.t("preview.shell.circuit_open").to_string();
                st.is_zh = i18n.lang_code().starts_with("zh");
                if matches!(st.content, PreviewContent::Code { .. }) {
                    rebuild_visual_rows(&mut st);
                }
                (st.hwnd, st.hwnd_tip, st.hwnd_shell_host, old_fonts)
            };
            if !hwnd_shell_host.is_null() {
                SetWindowLongPtrW(hwnd_shell_host, GWLP_USERDATA, if dark { 1 } else { 0 });
                InvalidateRect(hwnd_shell_host, null(), 1);
            }

            if !hwnd.is_null() {
                apply_control_theme(hwnd, dark);
            }
            if !hwnd_tip.is_null() {
                apply_control_theme(hwnd_tip, dark);
                SendMessageW(hwnd_tip, TTM_SETMAXTIPWIDTH, 0, scale(540, dpi) as LPARAM);
            }
            for f in old_fonts {
                if !f.is_null() {
                    DeleteObject(f as _);
                }
            }
            if let Ok(mut st) = self.state.try_borrow_mut() {
                if !st.destroyed {
                    sync_pane_scrollbar(&mut st);
                    InvalidateRect(st.hwnd, null(), 0);
                }
            }
        }
    }

    pub fn request_preview(
        &mut self,
        path: &Path,
        is_dir: bool,
        size: u64,
        mtime: i64,
        cfg: &AppConfig,
        force_reload: bool,
    ) {
        unsafe {
            start_preview_load(
                &self.state,
                path,
                (is_dir, size, mtime),
                cfg.preview_shell_handler,
                cfg.preview_max_text_kb,
                force_reload,
            );
        }
    }

    pub fn apply_worker_result(&mut self, res: PreviewWorkerResult) {
        unsafe {
            let (hwnd_sh, hwnd_pane) = {
                let Ok(mut st) = self.state.try_borrow_mut() else {
                    return;
                };
                if st.destroyed {
                    return;
                }
                if res.gen != st.gen_slot.load(Ordering::Acquire) {
                    return;
                }
                if st.current_path.as_deref() != Some(res.path.as_path()) {
                    return;
                }
                hide_pane_tip(&mut st);
                st.sel_anchor = None;
                st.sel_caret = None;
                st.sel_dragging = false;
                st.shell_available = res.shell_available;
                st.content = res.content;
                st.img_view.reset_for_new_image();
                if matches!(st.content, PreviewContent::Image(_)) {
                    let mut pt = POINT { x: 0, y: 0 };
                    if GetCursorPos(&mut pt) != 0 && ScreenToClient(st.hwnd, &mut pt) != 0 {
                        let mut cr: RECT = std::mem::zeroed();
                        if GetClientRect(st.hwnd, &mut cr) != 0 && pt_in_rect(&cr, pt) {
                            st.img_view.hover_pt = Some(pt);
                        }
                    }
                }
                st.scroll_line = 0;
                rebuild_visual_rows(&mut st);
                sync_pane_scrollbar(&mut st);
                (st.hwnd_shell_host, st.hwnd)
            };
            if !hwnd_sh.is_null() {
                ShowWindowAsync(hwnd_sh, SW_HIDE);
            }
            if !hwnd_pane.is_null() {
                InvalidateRect(hwnd_pane, null(), 0);
            }
        }
    }

    pub fn unload_and_clear(&mut self) {
        unsafe {
            let hwnd_sh = {
                let Ok(mut st) = self.state.try_borrow_mut() else {
                    return;
                };
                if st.destroyed {
                    return;
                }
                if !st.hwnd.is_null() {
                    let _ = KillTimer(st.hwnd, TIMER_VID_FLASH);
                    let _ = KillTimer(st.hwnd, TIMER_IMG_FLASH);
                }
                let next_gen = st.gen_slot.fetch_add(1, Ordering::AcqRel) + 1;
                st.video_ctrl.close();
                st.img_view.clear_buffers();
                st.vid_scrubbing = false;
                st.vid_scrub_preview_hns = None;
                st.vid_hot_btn = None;
                st.vid_hot_scrub = false;
                st.vid_mouse_inside = is_cursor_inside_pane(st.hwnd);
                let had_shell =
                    st.shell_active_gen.take().is_some() || st.shell_pending_gen.take().is_some();
                st.shell_notice = None;
                if had_shell {
                    if let Some(mgr) = &st.shell_mgr {
                        mgr.request_unload(next_gen);
                    }
                }
                hide_pane_tip(&mut st);
                st.current_path = None;
                st.shell_available = false;
                st.scroll_line = 0;
                st.visual_rows.clear();
                st.visual_rows.shrink_to_fit();
                st.sel_anchor = None;
                st.sel_caret = None;
                st.sel_dragging = false;
                st.content = PreviewContent::Empty;
                release_back_buffer(&mut st);
                st.hwnd_shell_host
            };
            if !hwnd_sh.is_null() {
                ShowWindowAsync(hwnd_sh, SW_HIDE);
            }
            if let Ok(mut st) = self.state.try_borrow_mut() {
                if !st.destroyed {
                    sync_pane_scrollbar(&mut st);
                    InvalidateRect(st.hwnd, null(), 0);
                }
            }
        }
    }

    pub fn unload_and_shutdown(&mut self) {
        self.unload_and_clear();
        if let Ok(mut st) = self.state.try_borrow_mut() {
            if !st.destroyed {
                st.video_ctrl.shutdown();
                if let Some(mgr) = &st.shell_mgr {
                    mgr.shutdown_async();
                }
                let _ = st.tx.send(PreviewWorkerMsg::Reclaim);
            }
        }
    }

    pub fn reclaim_idle(&mut self, unload_preview: bool) {
        if unload_preview {
            self.unload_and_shutdown();
            return;
        }
        if let Ok(mut st) = self.state.try_borrow_mut() {
            if st.destroyed {
                return;
            }
            match &st.content {
                PreviewContent::Video(v) => {
                    if !v.playing {
                        st.video_ctrl.trim_idle_history();
                    }
                }
                _ => {
                    st.video_ctrl.shutdown();
                }
            }
            let _ = st.tx.send(PreviewWorkerMsg::Reclaim);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.state
            .try_borrow()
            .ok()
            .filter(|st| !st.destroyed)
            .is_some_and(|st| matches!(st.content, PreviewContent::Empty))
    }

    pub fn update_shortcuts(&mut self, flip_shortcut: &str, close_shortcut: &str, is_zh: bool) {
        if let Ok(mut st) = self.state.try_borrow_mut() {
            if !st.destroyed {
                st.sc_flip_dock = flip_shortcut.to_string();
                st.sc_close_preview = close_shortcut.to_string();
                st.is_zh = is_zh;
            }
        }
    }

    pub fn on_main_deactivate(&mut self) {
        unsafe {
            let Ok(mut st) = self.state.try_borrow_mut() else {
                return;
            };
            if st.destroyed {
                return;
            }
            hide_pane_tip(&mut st);
            let mut dirty = false;
            if !st.img_view.panning
                && !st.img_view.minimap_dragging
                && st.img_view.hover_pt.take().is_some()
            {
                dirty = true;
            }
            if !st.vid_scrubbing && (st.vid_mouse_inside || st.vid_hot_btn.is_some() || st.vid_hot_scrub) {
                st.vid_mouse_inside = false;
                st.vid_hot_btn = None;
                st.vid_hot_scrub = false;
                st.tracking_mouse = false;
                dirty = true;
            }
            if dirty {
                InvalidateRect(st.hwnd, null(), 0);
            }
        }
    }

    pub fn is_video_active(&self) -> bool {
        self.state
            .try_borrow()
            .ok()
            .filter(|st| !st.destroyed)
            .is_some_and(|st| matches!(st.content, PreviewContent::Video(_)))
    }

    pub fn handle_video_key(&mut self, vk: u16, ctrl: bool, shift: bool) -> bool {
        unsafe {
            let Ok(mut st) = self.state.try_borrow_mut() else {
                return false;
            };
            if st.destroyed {
                return false;
            }
            handle_video_key_inner(&mut st, vk, ctrl, shift)
        }
    }

    pub fn is_image_active(&self) -> bool {
        self.state
            .try_borrow()
            .ok()
            .filter(|st| !st.destroyed)
            .is_some_and(|st| matches!(st.content, PreviewContent::Image(_)))
    }

    pub fn is_previewing_path(&self, path: &Path) -> bool {
        let target = lighthing_core::overlay::normalize_win_path(&path.to_string_lossy());
        if target.is_empty() {
            return false;
        }
        self.state
            .try_borrow()
            .ok()
            .filter(|st| !st.destroyed)
            .and_then(|st| st.current_path.as_ref().map(|p| p.to_string_lossy().into_owned()))
            .is_some_and(|cur| {
                let cur_norm = lighthing_core::overlay::normalize_win_path(&cur);
                cur_norm.eq_ignore_ascii_case(&target)
            })
    }

    pub fn handle_image_key(&mut self, vk: u16, ctrl: bool, shift: bool) -> bool {
        unsafe {
            let Ok(mut st) = self.state.try_borrow_mut() else {
                return false;
            };
            if st.destroyed {
                return false;
            }
            handle_image_key_inner(&mut st, vk, ctrl, shift)
        }
    }

    pub fn apply_video_event(&mut self, ev: VideoEvent) {
        unsafe {
            let Ok(mut st) = self.state.try_borrow_mut() else {
                return;
            };
            if st.destroyed {
                return;
            }
            let cur_gen = st.gen_slot.load(Ordering::Acquire);
            match ev {
                VideoEvent::Opened {
                    gen,
                    path,
                    meta,
                    frame,
                    muted,
                    speed,
                } => {
                    if gen != cur_gen || st.current_path.as_deref() != Some(path.as_path()) {
                        return;
                    }
                    st.img_view.reset_for_new_image();
                    st.img_view.loupe_mode = LoupeMode::ForceOff;
                    st.vid_pan_moved = false;
                    st.vid_last_play_click = None;
                    st.content = PreviewContent::Video(VideoViewState {
                        meta,
                        frame,
                        playing: false,
                        muted,
                        speed,
                        eof: false,
                        copied_flash_until: None,
                    });
                    sync_pane_scrollbar(&mut st);
                    InvalidateRect(st.hwnd, null(), 0);
                }
                VideoEvent::Frame {
                    gen,
                    frame,
                    playing,
                    eof,
                } => {
                    if gen != cur_gen {
                        return;
                    }
                    if let PreviewContent::Video(v) = &mut st.content {
                        v.frame = frame;
                        v.playing = playing;
                        v.eof = eof;
                        InvalidateRect(st.hwnd, null(), 0);
                    }
                }
                VideoEvent::State {
                    gen,
                    playing,
                    muted,
                    speed,
                    eof,
                } => {
                    if gen != cur_gen {
                        return;
                    }
                    if let PreviewContent::Video(v) = &mut st.content {
                        v.playing = playing;
                        v.muted = muted;
                        v.speed = speed;
                        v.eof = eof;
                        InvalidateRect(st.hwnd, null(), 0);
                    }
                }
                VideoEvent::DecodeFailed { gen, path } => {
                    if gen != cur_gen || st.current_path.as_deref() != Some(path.as_path()) {
                        return;
                    }
                    let b = pane_body_rect(&st);
                    let max_dim = ((b.right - b.left).max(b.bottom - b.top).clamp(256, 1280)) as u32;
                    let _ = st.tx.send(PreviewWorkerMsg::Load(PreviewWorkerReq {
                        gen,
                        path,
                        is_dir: st.current_is_dir,
                        size: st.current_size,
                        max_dim,
                        max_text_kb: st.cfg_max_text_kb,
                        shell_available: st.shell_available,
                    }));
                }
                VideoEvent::WorkerStopped => {
                    lighthing_core::trim_process_heap();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_kind_classification() {
        assert_eq!(classify_preview_kind(Path::new(r"C:\foo\bar"), true), PreviewKind::Folder);
        assert_eq!(classify_preview_kind(Path::new(r"C:\a.PNG"), false), PreviewKind::Image);
        assert_eq!(classify_preview_kind(Path::new(r"C:\clip.mp4"), false), PreviewKind::Video);
        assert_eq!(classify_preview_kind(Path::new(r"C:\clip.mkv"), false), PreviewKind::Video);
        assert_eq!(
            classify_preview_kind(Path::new(r"C:\top.sv"), false),
            PreviewKind::Code(CodeLang::Verilog)
        );
        assert_eq!(
            classify_preview_kind(Path::new(r"C:\main.rs"), false),
            PreviewKind::Code(CodeLang::Rust)
        );
        assert_eq!(
            classify_preview_kind(Path::new(r"C:\app.ts"), false),
            PreviewKind::Code(CodeLang::JsTs)
        );
        assert_eq!(
            classify_preview_kind(Path::new(r"C:\spec.pdf"), false),
            PreviewKind::ShellDoc
        );
        assert_eq!(
            classify_preview_kind(Path::new(r"C:\icon.svg"), false),
            PreviewKind::ShellDoc
        );
    }

    #[test]
    fn text_decoding_utf8_utf16_gbk_and_binary() {
        assert_eq!(
            decode_text_bytes(b"hello world"),
            Some((String::from("hello world"), "UTF-8"))
        );
        assert_eq!(
            decode_text_bytes(b"\xEF\xBB\xBFabc"),
            Some((String::from("abc"), "UTF-8 BOM"))
        );
        // UTF-16 LE BOM + "AB"
        assert_eq!(
            decode_text_bytes(&[0xFF, 0xFE, b'A', 0x00, b'B', 0x00]),
            Some((String::from("AB"), "UTF-16 LE"))
        );
        // Binary null bytes rejected
        assert_eq!(decode_text_bytes(b"ELF\x00\x01\x02\x03"), None);
    }

    #[test]
    fn syntax_highlight_tokens() {
        let src = "// comment\npub fn add(x: u32) -> u32 {\n    let msg = \"ok\";\n    return 42;\n}\n";
        let (lines, total) = highlight_code_lines(src, CodeLang::Rust);
        assert_eq!(total, 5);
        assert_eq!(lines[0][0].0, TokenKind::Comment);
        assert!(lines[1].iter().any(|(k, s)| *k == TokenKind::Keyword && s == "fn"));
        assert!(lines[1].iter().any(|(k, s)| *k == TokenKind::TypeName && s == "u32"));
        assert!(lines[2].iter().any(|(k, s)| *k == TokenKind::StringLit && s == "\"ok\""));
        assert!(lines[3].iter().any(|(k, s)| *k == TokenKind::Number && s == "42"));

        let vsrc = "`timescale 1ns/1ps\nmodule top(input logic clk);\n  localparam N = 8'hFF;\nendmodule\n";
        let (vlines, _) = highlight_code_lines(vsrc, CodeLang::Verilog);
        assert!(vlines[0].iter().any(|(k, _)| *k == TokenKind::Preproc));
        assert!(vlines[1].iter().any(|(k, s)| *k == TokenKind::Keyword && s == "module"));
        assert!(vlines[2].iter().any(|(k, s)| *k == TokenKind::Number && s == "8'hFF"));
    }

    #[test]
    fn wrap_and_selection_extraction() {
        let lines = vec![
            String::from("alpha beta gamma delta"),
            String::from("second line"),
            String::from("third"),
        ];
        let toks = lines
            .iter()
            .map(|l| vec![(TokenKind::Normal, l.clone())])
            .collect::<Vec<_>>();
        let nowrap = build_visual_code_rows_with(&toks, &lines, 80, false, |s| s.chars().count() as i32 * 8);
        assert_eq!(nowrap.len(), 3);
        assert!(nowrap[0].overflowed);
        assert!(!nowrap[2].overflowed);

        let wrapped = build_visual_code_rows_with(&toks, &lines, 80, true, |s| s.chars().count() as i32 * 8);
        assert!(wrapped.len() > 3);
        assert_eq!(wrapped[0].line_idx, 0);
        assert!(wrapped[0].is_first_wrap);
        assert_eq!(wrapped[1].line_idx, 0);
        assert!(!wrapped[1].is_first_wrap);

        // Selection across reversed drag endpoints and multiple lines
        let single = extract_code_selection_text(&lines, (0, 10), (0, 6));
        assert_eq!(single, "beta");
        let multi = extract_code_selection_text(&lines, (0, 17), (2, 3));
        assert_eq!(multi, "delta\r\nsecond line\r\nthi");
        assert_eq!(word_bounds_at("foo_bar(baz)", 4), (0, 7));
    }
}
