use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::core::{GUID, PCWSTR, PSTR};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Media::Audio::{
    waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutReset, waveOutUnprepareHeader,
    waveOutWrite, CALLBACK_NULL, HWAVEOUT, WAVEFORMATEX, WAVEHDR, WAVE_FORMAT_PCM, WAVE_MAPPER,
    WHDR_DONE,
};
use windows_sys::Win32::System::Com::{
    CoFreeUnusedLibrariesEx, CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::preview::DecodedImage;
use crate::theme::wide;

pub const WM_VIDEO_EVENT: u32 = WM_APP + 20;

const MF_SDK_VERSION: u32 = 0x0002;
const MF_API_VERSION: u32 = 0x0070;
const MF_VERSION: u32 = (MF_SDK_VERSION << 16) | MF_API_VERSION;
const MFSTARTUP_NOSOCKET: u32 = 0x1;

const MF_SOURCE_READER_FIRST_AUDIO_STREAM: u32 = 0xFFFF_FFFD;
const MF_SOURCE_READER_FIRST_VIDEO_STREAM: u32 = 0xFFFF_FFFC;
const MF_SOURCE_READER_ALL_STREAMS: u32 = 0xFFFF_FFFE;
const MF_SOURCE_READER_ANY_STREAM: u32 = 0xFFFF_FFFE;
const MF_SOURCE_READER_MEDIASOURCE: u32 = 0xFFFF_FFFF;

const MF_SOURCE_READERF_ERROR: u32 = 0x1;
const MF_SOURCE_READERF_ENDOFSTREAM: u32 = 0x2;
const MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED: u32 = 0x20;

const MAX_HISTORY_FRAMES: usize = 20;
const MAX_HISTORY_BYTES: usize = 64 * 1024 * 1024;

const GUID_NULL: GUID = GUID::from_u128(0);
const IID_IMF2DBUFFER: GUID = GUID::from_u128(0x7dc9d5f9_9ed9_44ec_9bbf_0600bb589fbb);

const MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING: GUID =
    GUID::from_u128(0xfb394f3d_ccf1_42ee_bbb3_f9b845d5681d);
const MF_MT_MAJOR_TYPE: GUID = GUID::from_u128(0x48eba18e_f8c9_4687_bf11_0a74c9f96a8f);
const MF_MT_SUBTYPE: GUID = GUID::from_u128(0xf7e34c9a_42e8_4714_b74b_cb29d72c35e5);
const MF_MT_FRAME_SIZE: GUID = GUID::from_u128(0x1652c33d_d6b2_4012_b834_72030849a37d);
const MF_MT_FRAME_RATE: GUID = GUID::from_u128(0xc459a2e8_3d2c_4e44_b132_fee5156c7bb0);
const MF_MT_DEFAULT_STRIDE: GUID = GUID::from_u128(0x644b4e48_1e02_4516_b0eb_c01ca9d49ac6);
const MF_MT_VIDEO_ROTATION: GUID = GUID::from_u128(0xc380465d_2271_428c_9b83_ecea3b4a85c1);
const MF_MT_AUDIO_NUM_CHANNELS: GUID = GUID::from_u128(0x37e48bf5_645e_4c5b_89de_ada9e29b696a);
const MF_MT_AUDIO_SAMPLES_PER_SECOND: GUID =
    GUID::from_u128(0x5faeeae7_0290_4c31_9e8a_c534f68d9dba);
const MF_MT_AUDIO_AVG_BYTES_PER_SECOND: GUID =
    GUID::from_u128(0x1aab75c8_cfef_451c_ab95_ac034b8e1731);
const MF_MT_AUDIO_BLOCK_ALIGNMENT: GUID =
    GUID::from_u128(0x322de230_9eeb_43bd_ab7a_ff412251541d);
const MF_MT_AUDIO_BITS_PER_SAMPLE: GUID =
    GUID::from_u128(0xf2deb57f_40fa_4764_aa33_ed4f2d1ff669);
const MF_PD_DURATION: GUID = GUID::from_u128(0x6c990d33_bb8e_477a_8598_0d5d96fcd88a);

const MF_MEDIA_TYPE_VIDEO: GUID = GUID::from_u128(0x73646976_0000_0010_8000_00aa00389b71);
const MF_MEDIA_TYPE_AUDIO: GUID = GUID::from_u128(0x73647561_0000_0010_8000_00aa00389b71);
const MF_VIDEO_FORMAT_RGB32: GUID = GUID::from_u128(0x00000016_0000_0010_8000_00aa00389b71);
const MF_AUDIO_FORMAT_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);

#[link(name = "ole32")]
extern "system" {
    fn PropVariantClear(pvar: *mut PropVariant) -> i32;
}

#[repr(C)]
struct PropVariant {
    vt: u16,
    r1: u16,
    r2: u16,
    r3: u16,
    val: i64,
    pad: u64,
}

impl PropVariant {
    const fn empty() -> Self {
        Self {
            vt: 0,
            r1: 0,
            r2: 0,
            r3: 0,
            val: 0,
            pad: 0,
        }
    }

    const fn i64(v: i64) -> Self {
        Self {
            vt: 20, // VT_I8
            r1: 0,
            r2: 0,
            r3: 0,
            val: v,
            pad: 0,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self.vt {
            20 | 21 => Some(self.val),
            _ => None,
        }
    }
}

impl Drop for PropVariant {
    fn drop(&mut self) {
        if self.vt != 0 {
            unsafe {
                let _ = PropVariantClear(self);
            }
        }
    }
}

#[repr(C)]
struct IUnknownVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct IMFAttributesVtbl {
    base: IUnknownVtbl,
    _get_item: *const c_void,
    _get_item_type: *const c_void,
    _compare_item: *const c_void,
    _compare: *const c_void,
    get_uint32: unsafe extern "system" fn(*mut c_void, *const GUID, *mut u32) -> i32,
    get_uint64: unsafe extern "system" fn(*mut c_void, *const GUID, *mut u64) -> i32,
    _get_double: *const c_void,
    get_guid: unsafe extern "system" fn(*mut c_void, *const GUID, *mut GUID) -> i32,
    _get_str_len: *const c_void,
    _get_str: *const c_void,
    _get_alloc_str: *const c_void,
    _get_blob_size: *const c_void,
    _get_blob: *const c_void,
    _get_alloc_blob: *const c_void,
    _get_unknown: *const c_void,
    _set_item: *const c_void,
    _delete_item: *const c_void,
    _delete_all: *const c_void,
    set_uint32: unsafe extern "system" fn(*mut c_void, *const GUID, u32) -> i32,
    _set_uint64: *const c_void,
    _set_double: *const c_void,
    set_guid: unsafe extern "system" fn(*mut c_void, *const GUID, *const GUID) -> i32,
    _set_str: *const c_void,
    _set_blob: *const c_void,
    _set_unknown: *const c_void,
    _lock_store: *const c_void,
    _unlock_store: *const c_void,
    _get_count: *const c_void,
    _get_item_by_idx: *const c_void,
    _copy_all: *const c_void,
}

#[repr(C)]
struct IMFMediaBufferVtbl {
    base: IUnknownVtbl,
    lock: unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32) -> i32,
    unlock: unsafe extern "system" fn(*mut c_void) -> i32,
    _get_current_len: *const c_void,
    _set_current_len: *const c_void,
}

#[repr(C)]
struct IMF2DBufferVtbl {
    base: IUnknownVtbl,
    lock_2d: unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut i32) -> i32,
    unlock_2d: unsafe extern "system" fn(*mut c_void) -> i32,
    _get_scanline0_and_pitch: *const c_void,
    _is_contiguous_format: *const c_void,
    get_contiguous_length: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
}

#[repr(C)]
struct IMFSampleVtbl {
    attrs: IMFAttributesVtbl,
    _get_flags: *const c_void,
    _set_flags: *const c_void,
    _get_sample_time: *const c_void,
    _set_sample_time: *const c_void,
    _get_sample_duration: *const c_void,
    _set_sample_duration: *const c_void,
    _get_buffer_count: *const c_void,
    _get_buffer_by_index: *const c_void,
    convert_to_contiguous_buffer: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
}

#[repr(C)]
struct IMFSourceReaderVtbl {
    base: IUnknownVtbl,
    _get_stream_selection: *const c_void,
    set_stream_selection: unsafe extern "system" fn(*mut c_void, u32, i32) -> i32,
    get_native_media_type:
        unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32,
    get_current_media_type: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32,
    set_current_media_type:
        unsafe extern "system" fn(*mut c_void, u32, *mut u32, *mut c_void) -> i32,
    set_current_position:
        unsafe extern "system" fn(*mut c_void, *const GUID, *const PropVariant) -> i32,
    read_sample: unsafe extern "system" fn(
        *mut c_void,
        u32,
        u32,
        *mut u32,
        *mut u32,
        *mut i64,
        *mut *mut c_void,
    ) -> i32,
    flush: unsafe extern "system" fn(*mut c_void, u32) -> i32,
    _get_service_for_stream: *const c_void,
    get_presentation_attribute:
        unsafe extern "system" fn(*mut c_void, u32, *const GUID, *mut PropVariant) -> i32,
}

#[repr(C)]
struct ComObj<V> {
    vtbl: *const V,
}

struct ComPtr<V> {
    raw: *mut c_void,
    _marker: std::marker::PhantomData<V>,
}

impl<V> ComPtr<V> {
    unsafe fn from_raw(raw: *mut c_void) -> Option<Self> {
        if raw.is_null() {
            None
        } else {
            Some(Self {
                raw,
                _marker: std::marker::PhantomData,
            })
        }
    }

    #[inline]
    unsafe fn vtbl(&self) -> &V {
        &*(*(self.raw as *const ComObj<V>)).vtbl
    }
}

impl<V> Drop for ComPtr<V> {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                let unk = &*(self.raw as *const ComObj<IUnknownVtbl>);
                ((*unk.vtbl).release)(self.raw);
            }
            self.raw = null_mut();
        }
    }
}

type FnMFStartup = unsafe extern "system" fn(u32, u32) -> i32;
type FnMFShutdown = unsafe extern "system" fn() -> i32;
type FnMFCreateAttributes = unsafe extern "system" fn(*mut *mut c_void, u32) -> i32;
type FnMFCreateMediaType = unsafe extern "system" fn(*mut *mut c_void) -> i32;
type FnMFCreateSourceReaderFromURL =
    unsafe extern "system" fn(PCWSTR, *mut c_void, *mut *mut c_void) -> i32;

struct MfApi {
    mf_startup: FnMFStartup,
    mf_shutdown: FnMFShutdown,
    mf_create_attributes: FnMFCreateAttributes,
    mf_create_media_type: FnMFCreateMediaType,
    mf_create_source_reader_from_url: FnMFCreateSourceReaderFromURL,
}

static MF_API: OnceLock<Option<MfApi>> = OnceLock::new();

fn load_mf_api() -> Option<&'static MfApi> {
    MF_API
        .get_or_init(|| unsafe {
            let plat = LoadLibraryW(wide("mfplat.dll").as_ptr());
            let rw = LoadLibraryW(wide("mfreadwrite.dll").as_ptr());
            if plat.is_null() || rw.is_null() {
                return None;
            }
            let p_start = GetProcAddress(plat, c"MFStartup".as_ptr() as *const u8);
            let p_shut = GetProcAddress(plat, c"MFShutdown".as_ptr() as *const u8);
            let p_attr = GetProcAddress(plat, c"MFCreateAttributes".as_ptr() as *const u8);
            let p_mt = GetProcAddress(plat, c"MFCreateMediaType".as_ptr() as *const u8);
            let p_sr = GetProcAddress(rw, c"MFCreateSourceReaderFromURL".as_ptr() as *const u8);
            match (p_start, p_shut, p_attr, p_mt, p_sr) {
                (Some(f1), Some(f2), Some(f3), Some(f4), Some(f5)) => Some(MfApi {
                    mf_startup: std::mem::transmute::<unsafe extern "system" fn() -> isize, FnMFStartup>(f1),
                    mf_shutdown: std::mem::transmute::<unsafe extern "system" fn() -> isize, FnMFShutdown>(f2),
                    mf_create_attributes: std::mem::transmute::<unsafe extern "system" fn() -> isize, FnMFCreateAttributes>(f3),
                    mf_create_media_type: std::mem::transmute::<unsafe extern "system" fn() -> isize, FnMFCreateMediaType>(f4),
                    mf_create_source_reader_from_url: std::mem::transmute::<unsafe extern "system" fn() -> isize, FnMFCreateSourceReaderFromURL>(f5),
                }),
                _ => None,
            }
        })
        .as_ref()
}

#[derive(Clone, Debug)]
pub struct VideoMeta {
    pub orig_width: u32,
    pub orig_height: u32,
    pub duration_hns: i64,
    pub fps_num: u32,
    pub fps_den: u32,
    pub has_audio: bool,
}

impl VideoMeta {
    pub fn fps(&self) -> f64 {
        if self.fps_num > 0 && self.fps_den > 0 {
            (self.fps_num as f64 / self.fps_den as f64).clamp(1.0, 240.0)
        } else {
            30.0
        }
    }

    pub fn frame_dur_hns(&self) -> i64 {
        ((10_000_000.0 / self.fps()).round() as i64).clamp(40_000, 10_000_000)
    }
}

#[derive(Clone, Debug)]
pub struct DecodedVideoFrame {
    pub pts_hns: i64,
    pub frame_index: u64,
    pub image: DecodedImage,
}

#[derive(Clone, Debug)]
pub enum VideoEvent {
    Opened {
        gen: u64,
        path: PathBuf,
        meta: VideoMeta,
        frame: Arc<DecodedVideoFrame>,
        muted: bool,
        speed: f32,
    },
    Frame {
        gen: u64,
        frame: Arc<DecodedVideoFrame>,
        playing: bool,
        eof: bool,
    },
    State {
        gen: u64,
        playing: bool,
        muted: bool,
        speed: f32,
        eof: bool,
    },
    DecodeFailed {
        gen: u64,
        path: PathBuf,
    },
    WorkerStopped,
}

enum VideoCmd {
    Open {
        gen: u64,
        path: PathBuf,
        max_dim: u32,
        muted: bool,
        speed: f32,
    },
    SetPlaying(bool),
    StepNext,
    StepPrev,
    SeekToHns(i64),
    SetMuted(bool),
    SetSpeed(f32),
    TrimIdleHistory,
    Close,
    Shutdown,
}

pub struct VideoController {
    owner: HWND,
    tx: Option<mpsc::Sender<VideoCmd>>,
    alive: Option<Arc<AtomicBool>>,
}

impl VideoController {
    pub fn new(owner: HWND) -> Self {
        Self {
            owner,
            tx: None,
            alive: None,
        }
    }

    #[cfg(test)]
    pub fn is_spawned(&self) -> bool {
        self.tx.is_some()
            && self
                .alive
                .as_ref()
                .is_some_and(|a| a.load(Ordering::Acquire))
    }

    fn ensure_worker(&mut self) -> Option<&mpsc::Sender<VideoCmd>> {
        let stale = self
            .alive
            .as_ref()
            .is_some_and(|a| !a.load(Ordering::Acquire));
        if stale {
            self.tx = None;
            self.alive = None;
        }
        if self.tx.is_none() {
            let (tx, rx) = mpsc::channel::<VideoCmd>();
            let alive = Arc::new(AtomicBool::new(true));
            let alive_bg = Arc::clone(&alive);
            let owner_val = self.owner as isize;
            if thread::Builder::new()
                .name(String::from("lighthing-video"))
                .spawn(move || video_worker_loop(owner_val as HWND, rx, alive_bg))
                .is_ok()
            {
                self.tx = Some(tx);
                self.alive = Some(alive);
            } else {
                return None;
            }
        }
        self.tx.as_ref()
    }

    pub fn open(&mut self, gen: u64, path: PathBuf, max_dim: u32, muted: bool, speed: f32) {
        let cmd = VideoCmd::Open {
            gen,
            path,
            max_dim: max_dim.clamp(320, 3840),
            muted,
            speed,
        };
        let Some(tx) = self.ensure_worker() else {
            return;
        };
        if let Err(mpsc::SendError(retry_cmd)) = tx.send(cmd) {
            self.tx = None;
            self.alive = None;
            if let Some(tx2) = self.ensure_worker() {
                let _ = tx2.send(retry_cmd);
            }
        }
    }

    pub fn set_playing(&self, playing: bool) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(VideoCmd::SetPlaying(playing));
        }
    }

    pub fn step_next(&self) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(VideoCmd::StepNext);
        }
    }

    pub fn step_prev(&self) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(VideoCmd::StepPrev);
        }
    }

    pub fn seek_hns(&self, hns: i64) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(VideoCmd::SeekToHns(hns));
        }
    }

    pub fn set_muted(&self, muted: bool) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(VideoCmd::SetMuted(muted));
        }
    }

    pub fn set_speed(&self, speed: f32) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(VideoCmd::SetSpeed(speed));
        }
    }

    pub fn trim_idle_history(&self) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(VideoCmd::TrimIdleHistory);
        }
    }

    pub fn close(&self) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(VideoCmd::Close);
        }
    }

    pub fn shutdown(&mut self) {
        self.alive = None;
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(VideoCmd::Shutdown);
        }
    }
}

pub fn format_timecode(hns: i64, include_centis: bool) -> String {
    let total_ms = (hns.max(0) / 10_000) as u64;
    let total_sec = total_ms / 1000;
    let hours = total_sec / 3600;
    let mins = (total_sec % 3600) / 60;
    let secs = total_sec % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else if include_centis {
        let cs = (total_ms % 1000) / 10;
        format!("{mins:02}:{secs:02}.{cs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

struct AudioFormatInfo {
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
}

struct QueuedWaveChunk {
    hdr: *mut WAVEHDR,
    data: *mut [u8],
}

struct WaveOutAudio {
    hwo: HWAVEOUT,
    fmt: AudioFormatInfo,
    queue: VecDeque<QueuedWaveChunk>,
}

impl WaveOutAudio {
    fn open(fmt: &AudioFormatInfo) -> Option<Self> {
        let channels = fmt.channels.clamp(1, 2);
        let rate = fmt.sample_rate.clamp(8000, 192000);
        let bits = if fmt.bits_per_sample == 8 { 8 } else { 16 };
        let block_align = channels * (bits / 8);
        let wfx = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: channels,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * block_align as u32,
            nBlockAlign: block_align,
            wBitsPerSample: bits,
            cbSize: 0,
        };
        let mut hwo: HWAVEOUT = null_mut();
        let res = unsafe {
            waveOutOpen(&mut hwo, WAVE_MAPPER, &wfx, 0, 0, CALLBACK_NULL)
        };
        if res != 0 || hwo.is_null() {
            return None;
        }
        Some(Self {
            hwo,
            fmt: AudioFormatInfo {
                channels,
                sample_rate: rate,
                bits_per_sample: bits,
            },
            queue: VecDeque::new(),
        })
    }

    unsafe fn free_chunk(chunk: QueuedWaveChunk) {
        drop(Box::from_raw(chunk.hdr));
        drop(Box::from_raw(chunk.data));
    }

    fn drain_done(&mut self) {
        while let Some(front) = self.queue.front() {
            let flags = unsafe {
                AtomicU32::from_ptr(std::ptr::addr_of_mut!((*front.hdr).dwFlags))
                    .load(Ordering::Acquire)
            };
            if (flags & WHDR_DONE) == 0 {
                break;
            }
            let unprep = unsafe {
                waveOutUnprepareHeader(
                    self.hwo,
                    front.hdr,
                    std::mem::size_of::<WAVEHDR>() as u32,
                )
            };
            if unprep != 0 {
                break;
            }
            if let Some(item) = self.queue.pop_front() {
                unsafe { Self::free_chunk(item) };
            }
        }
    }

    fn write_pcm(&mut self, bytes: &[u8], speed: f32) {
        if bytes.is_empty() || self.hwo.is_null() {
            return;
        }
        self.drain_done();
        if self.queue.len() >= 24 {
            return;
        }
        let mut payload = if self.fmt.bits_per_sample == 16 && (speed - 1.0).abs() > 0.05 {
            resample_pcm16(bytes, self.fmt.channels as usize, speed)
        } else {
            bytes.to_vec()
        };
        let block_align = ((self.fmt.channels as usize).max(1)
            * ((self.fmt.bits_per_sample as usize / 8).max(1)))
        .max(1);
        let aligned_len = (payload.len() / block_align) * block_align;
        payload.truncate(aligned_len);
        if payload.is_empty() {
            return;
        }
        let len = match u32::try_from(payload.len()) {
            Ok(v) => v,
            Err(_) => return,
        };
        let data_raw = Box::into_raw(payload.into_boxed_slice());
        let data_ptr = data_raw as *mut u8;
        let hdr_raw = Box::into_raw(Box::new(WAVEHDR {
            lpData: data_ptr as PSTR,
            dwBufferLength: len,
            dwBytesRecorded: 0,
            dwUser: 0,
            dwFlags: 0,
            dwLoops: 0,
            lpNext: null_mut(),
            reserved: 0,
        }));
        unsafe {
            if waveOutPrepareHeader(self.hwo, hdr_raw, std::mem::size_of::<WAVEHDR>() as u32) == 0
            {
                if waveOutWrite(self.hwo, hdr_raw, std::mem::size_of::<WAVEHDR>() as u32) == 0 {
                    self.queue.push_back(QueuedWaveChunk {
                        hdr: hdr_raw,
                        data: data_raw,
                    });
                } else {
                    let _ = waveOutUnprepareHeader(
                        self.hwo,
                        hdr_raw,
                        std::mem::size_of::<WAVEHDR>() as u32,
                    );
                    Self::free_chunk(QueuedWaveChunk {
                        hdr: hdr_raw,
                        data: data_raw,
                    });
                }
            } else {
                Self::free_chunk(QueuedWaveChunk {
                    hdr: hdr_raw,
                    data: data_raw,
                });
            }
        }
    }

    fn reset(&mut self) -> bool {
        if self.hwo.is_null() {
            return true;
        }
        unsafe {
            let _ = waveOutReset(self.hwo);
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        while !self.queue.is_empty() {
            let mut drained_any = false;
            while let Some(front) = self.queue.front() {
                let flags = unsafe {
                    AtomicU32::from_ptr(std::ptr::addr_of_mut!((*front.hdr).dwFlags))
                        .load(Ordering::Acquire)
                };
                if (flags & WHDR_DONE) == 0 {
                    break;
                }
                let unprep = unsafe {
                    waveOutUnprepareHeader(
                        self.hwo,
                        front.hdr,
                        std::mem::size_of::<WAVEHDR>() as u32,
                    )
                };
                if unprep == 0 {
                    if let Some(item) = self.queue.pop_front() {
                        unsafe { Self::free_chunk(item) };
                    }
                    drained_any = true;
                } else {
                    break;
                }
            }
            if self.queue.is_empty() || Instant::now() >= deadline {
                break;
            }
            if !drained_any {
                thread::sleep(Duration::from_millis(2));
            }
        }
        // If a hung audio driver still holds buffers after timeout, leak them rather than UAF.
        let all_drained = self.queue.is_empty();
        self.queue.clear();
        all_drained
    }
}

impl Drop for WaveOutAudio {
    fn drop(&mut self) {
        let all_drained = self.reset();
        if all_drained && !self.hwo.is_null() {
            unsafe {
                let _ = waveOutClose(self.hwo);
            }
        }
        self.hwo = null_mut();
    }
}

fn resample_pcm16(input: &[u8], channels: usize, speed: f32) -> Vec<u8> {
    let ch = channels.max(1);
    let frame_bytes = ch * 2;
    let in_frames = input.len() / frame_bytes;
    if in_frames < 2 || speed <= 0.1 {
        return Vec::new();
    }
    let out_frames = ((in_frames as f64 / speed as f64).round() as usize).max(1);
    let mut out = Vec::with_capacity(out_frames * frame_bytes);
    for oi in 0..out_frames {
        let src_pos = (oi as f64 * speed as f64).min((in_frames - 1) as f64);
        let i0 = src_pos.floor() as usize;
        let i1 = (i0 + 1).min(in_frames - 1);
        let frac = (src_pos - i0 as f64) as f32;
        for c in 0..ch {
            let off0 = (i0 * ch + c) * 2;
            let off1 = (i1 * ch + c) * 2;
            let s0 = i16::from_le_bytes([input[off0], input[off0 + 1]]) as f32;
            let s1 = i16::from_le_bytes([input[off1], input[off1 + 1]]) as f32;
            let v = (s0 + (s1 - s0) * frac).round().clamp(-32768.0, 32767.0) as i16;
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    out
}

/// # Safety
/// `scan0` must remain valid and readable across `src_h` rows separated by signed byte stride
/// `pitch`, with at least `src_w * 4` valid bytes per row.
pub unsafe fn scale_and_rotate_bgra(
    scan0: *const u8,
    pitch: i32,
    src_w: u32,
    src_h: u32,
    max_dim: u32,
    rotation_cw: u32,
) -> Option<DecodedImage> {
    let min_row_bytes = (src_w as u64).checked_mul(4)?;
    if scan0.is_null()
        || src_w == 0
        || src_h == 0
        || pitch == 0
        || pitch == i32::MIN
        || (pitch.unsigned_abs() as u64) < min_row_bytes
    {
        return None;
    }
    let rot = match rotation_cw {
        90 | 180 | 270 => rotation_cw,
        _ => 0,
    };
    let (orig_w, orig_h) = if rot == 90 || rot == 270 {
        (src_h, src_w)
    } else {
        (src_w, src_h)
    };
    let longest = orig_w.max(orig_h).max(1);
    let scale = if longest > max_dim.max(64) {
        max_dim.max(64) as f64 / longest as f64
    } else {
        1.0
    };
    let dst_w = ((orig_w as f64 * scale).round() as usize).clamp(1, max_dim.max(64) as usize);
    let dst_h = ((orig_h as f64 * scale).round() as usize).clamp(1, max_dim.max(64) as usize);
    let (unrot_w, unrot_h) = if rot == 90 || rot == 270 {
        (dst_h, dst_w)
    } else {
        (dst_w, dst_h)
    };

    let mut out = vec![0u8; dst_w * dst_h * 4];
    let pitch_isize = pitch as isize;
    let sw_usize = src_w as usize;
    let sh_usize = src_h as usize;

    if dst_w == orig_w as usize && dst_h == orig_h as usize {
        // Lossless 1:1 native copy (zero integer division)
        if rot == 0 {
            for dy in 0..dst_h {
                let out_row = dy * dst_w * 4;
                let row_ptr = unsafe { scan0.offset(dy as isize * pitch_isize) };
                for dx in 0..dst_w {
                    let (b, g, r) = unsafe {
                        let px = row_ptr.add(dx * 4);
                        (*px, *px.add(1), *px.add(2))
                    };
                    let di = out_row + dx * 4;
                    out[di] = b;
                    out[di + 1] = g;
                    out[di + 2] = r;
                    out[di + 3] = 255;
                }
            }
        } else {
            for dy in 0..dst_h {
                let out_row = dy * dst_w * 4;
                for dx in 0..dst_w {
                    let (sx, sy) = match rot {
                        90 => (dy, sh_usize - 1 - dx),
                        180 => (sw_usize - 1 - dx, sh_usize - 1 - dy),
                        _ => (sw_usize - 1 - dy, dx),
                    };
                    let (b, g, r) = unsafe {
                        let row_ptr = scan0.offset(sy as isize * pitch_isize);
                        let px = row_ptr.add(sx * 4);
                        (*px, *px.add(1), *px.add(2))
                    };
                    let di = out_row + dx * 4;
                    out[di] = b;
                    out[di + 1] = g;
                    out[di + 2] = r;
                    out[di + 3] = 255;
                }
            }
        }
    } else {
        // Exact integer box/area averaging when downscaling >max_dim videos so thin strokes survive
        for dy in 0..dst_h {
            let out_row = dy * dst_w * 4;
            for dx in 0..dst_w {
                let (ux, uy) = match rot {
                    90 => (dy, unrot_h - 1 - dx),
                    180 => (unrot_w - 1 - dx, unrot_h - 1 - dy),
                    270 => (unrot_w - 1 - dy, dx),
                    _ => (dx, dy),
                };
                let sx0 = (ux * sw_usize) / unrot_w.max(1);
                let sx1 = (((ux + 1) * sw_usize) / unrot_w.max(1))
                    .max(sx0 + 1)
                    .min(sw_usize);
                let sy0 = (uy * sh_usize) / unrot_h.max(1);
                let sy1 = (((uy + 1) * sh_usize) / unrot_h.max(1))
                    .max(sy0 + 1)
                    .min(sh_usize);
                let mut sum_b = 0u64;
                let mut sum_g = 0u64;
                let mut sum_r = 0u64;
                let mut cnt = 0u64;
                for sy in sy0..sy1 {
                    let row_ptr = unsafe { scan0.offset(sy as isize * pitch_isize) };
                    for sx in sx0..sx1 {
                        unsafe {
                            let px = row_ptr.add(sx * 4);
                            sum_b += *px as u64;
                            sum_g += *px.add(1) as u64;
                            sum_r += *px.add(2) as u64;
                        }
                        cnt += 1;
                    }
                }
                let half = cnt / 2;
                let di = out_row + dx * 4;
                out[di] = ((sum_b + half) / cnt) as u8;
                out[di + 1] = ((sum_g + half) / cnt) as u8;
                out[di + 2] = ((sum_r + half) / cnt) as u8;
                out[di + 3] = 255;
            }
        }
    }

    Some(DecodedImage {
        width: dst_w as i32,
        height: dst_h as i32,
        orig_width: orig_w,
        orig_height: orig_h,
        has_alpha: false,
        bgra: out,
        source_label: String::from("Media Foundation"),
    })
}

struct MfVideoDecoder {
    reader: ComPtr<IMFSourceReaderVtbl>,
    meta: VideoMeta,
    src_w: u32,
    src_h: u32,
    default_stride: i32,
    rotation_cw: u32,
    audio_fmt: Option<AudioFormatInfo>,
    audio_enabled: bool,
    max_dim: u32,
}

impl MfVideoDecoder {
    fn open(path: &Path, max_dim: u32) -> Option<Self> {
        let mf = load_mf_api()?;
        unsafe {
            let mut raw_attrs: *mut c_void = null_mut();
            if (mf.mf_create_attributes)(&mut raw_attrs, 1) < 0 {
                return None;
            }
            let attrs = ComPtr::<IMFAttributesVtbl>::from_raw(raw_attrs)?;
            let _ = (attrs.vtbl().set_uint32)(
                attrs.raw,
                &MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
                1,
            );

            let wpath = wide(&path.to_string_lossy());
            let mut raw_reader: *mut c_void = null_mut();
            if (mf.mf_create_source_reader_from_url)(wpath.as_ptr(), attrs.raw, &mut raw_reader) < 0
            {
                return None;
            }
            let reader = ComPtr::<IMFSourceReaderVtbl>::from_raw(raw_reader)?;

            let rotation_cw = read_video_rotation(&reader);

            let _ = (reader.vtbl().set_stream_selection)(
                reader.raw,
                MF_SOURCE_READER_ALL_STREAMS,
                0,
            );
            let _ = (reader.vtbl().set_stream_selection)(
                reader.raw,
                MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                1,
            );

            // Configure RGB32 output on first video stream
            let mut raw_vmt: *mut c_void = null_mut();
            if (mf.mf_create_media_type)(&mut raw_vmt) < 0 {
                return None;
            }
            let vmt = ComPtr::<IMFAttributesVtbl>::from_raw(raw_vmt)?;
            if (vmt.vtbl().set_guid)(vmt.raw, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO) < 0 {
                return None;
            }
            if (vmt.vtbl().set_guid)(vmt.raw, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_RGB32) < 0 {
                return None;
            }
            if (reader.vtbl().set_current_media_type)(
                reader.raw,
                MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                null_mut(),
                vmt.raw,
            ) < 0
            {
                return None;
            }

            let (src_w, src_h, fps_num, fps_den, default_stride) = read_video_type_info(&reader)?;
            if src_w == 0 || src_h == 0 {
                return None;
            }

            let mut pv_dur = PropVariant::empty();
            let duration_hns = if (reader.vtbl().get_presentation_attribute)(
                reader.raw,
                MF_SOURCE_READER_MEDIASOURCE,
                &MF_PD_DURATION,
                &mut pv_dur,
            ) >= 0
            {
                pv_dur.as_i64().unwrap_or(0).max(0)
            } else {
                0
            };

            let audio_fmt = configure_audio_pcm(mf, &reader);
            // Default muted: deselect audio stream until user unmutes during playback
            let _ = (reader.vtbl().set_stream_selection)(
                reader.raw,
                MF_SOURCE_READER_FIRST_AUDIO_STREAM,
                0,
            );

            let (orig_width, orig_height) = if rotation_cw == 90 || rotation_cw == 270 {
                (src_h, src_w)
            } else {
                (src_w, src_h)
            };

            Some(Self {
                reader,
                meta: VideoMeta {
                    orig_width,
                    orig_height,
                    duration_hns,
                    fps_num,
                    fps_den,
                    has_audio: audio_fmt.is_some(),
                },
                src_w,
                src_h,
                default_stride,
                rotation_cw,
                audio_fmt,
                audio_enabled: false,
                max_dim,
            })
        }
    }

    fn set_audio_selected(&mut self, enable: bool) {
        if self.audio_fmt.is_none() || self.audio_enabled == enable {
            return;
        }
        unsafe {
            let hr = (self.reader.vtbl().set_stream_selection)(
                self.reader.raw,
                MF_SOURCE_READER_FIRST_AUDIO_STREAM,
                i32::from(enable),
            );
            if hr >= 0 {
                self.audio_enabled = enable;
            }
        }
    }

    fn seek_hns(&mut self, pos_hns: i64) -> bool {
        let pv = PropVariant::i64(pos_hns.max(0));
        unsafe {
            let hr = (self.reader.vtbl().set_current_position)(self.reader.raw, &GUID_NULL, &pv);
            let _ = (self.reader.vtbl().flush)(self.reader.raw, MF_SOURCE_READER_ALL_STREAMS);
            hr >= 0
        }
    }

    fn read_next_sample(&mut self, any_stream: bool) -> ReadSampleOutcome {
        let stream_req = if any_stream && self.audio_enabled {
            MF_SOURCE_READER_ANY_STREAM
        } else {
            MF_SOURCE_READER_FIRST_VIDEO_STREAM
        };
        let mut actual_stream = 0u32;
        let mut flags = 0u32;
        let mut pts_hns = 0i64;
        let mut raw_sample: *mut c_void = null_mut();
        let hr = unsafe {
            (self.reader.vtbl().read_sample)(
                self.reader.raw,
                stream_req,
                0,
                &mut actual_stream,
                &mut flags,
                &mut pts_hns,
                &mut raw_sample,
            )
        };
        if hr < 0 || (flags & MF_SOURCE_READERF_ERROR) != 0 {
            return ReadSampleOutcome::Error;
        }
        if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED) != 0 {
            if let Some((w, h, _fn, _fd, stride)) = unsafe { read_video_type_info(&self.reader) } {
                self.src_w = w;
                self.src_h = h;
                self.default_stride = stride;
                let (ow, oh) = if self.rotation_cw == 90 || self.rotation_cw == 270 {
                    (h, w)
                } else {
                    (w, h)
                };
                self.meta.orig_width = ow;
                self.meta.orig_height = oh;
            }
        }
        let sample = unsafe { ComPtr::<IMFSampleVtbl>::from_raw(raw_sample) };
        if (flags & MF_SOURCE_READERF_ENDOFSTREAM) != 0 && sample.is_none() {
            return ReadSampleOutcome::Eof;
        }
        let Some(smp) = sample else {
            return ReadSampleOutcome::EmptyTick;
        };

        let major = if any_stream && self.audio_enabled {
            unsafe { classify_stream_major(&self.reader, actual_stream) }
        } else {
            StreamMajor::Video
        };

        match major {
            StreamMajor::Video => match unsafe {
                extract_sample_image(
                    &smp,
                    self.src_w,
                    self.src_h,
                    self.default_stride,
                    self.rotation_cw,
                    self.max_dim,
                )
            } {
                Some(img) => ReadSampleOutcome::Video(pts_hns.max(0), img),
                None => ReadSampleOutcome::EmptyTick,
            },
            StreamMajor::Audio => match unsafe { extract_audio_pcm(&smp) } {
                Some(bytes) => ReadSampleOutcome::Audio(bytes),
                None => ReadSampleOutcome::EmptyTick,
            },
            StreamMajor::Other => ReadSampleOutcome::EmptyTick,
        }
    }
}

enum StreamMajor {
    Video,
    Audio,
    Other,
}

enum ReadSampleOutcome {
    Video(i64, DecodedImage),
    Audio(Vec<u8>),
    EmptyTick,
    Eof,
    Error,
}

unsafe fn read_video_rotation(reader: &ComPtr<IMFSourceReaderVtbl>) -> u32 {
    let mut raw_nat: *mut c_void = null_mut();
    if (reader.vtbl().get_native_media_type)(
        reader.raw,
        MF_SOURCE_READER_FIRST_VIDEO_STREAM,
        0,
        &mut raw_nat,
    ) >= 0
    {
        if let Some(mt) = ComPtr::<IMFAttributesVtbl>::from_raw(raw_nat) {
            let mut rot = 0u32;
            if (mt.vtbl().get_uint32)(mt.raw, &MF_MT_VIDEO_ROTATION, &mut rot) >= 0 {
                return rot;
            }
        }
    }
    0
}

unsafe fn read_video_type_info(
    reader: &ComPtr<IMFSourceReaderVtbl>,
) -> Option<(u32, u32, u32, u32, i32)> {
    let mut raw_mt: *mut c_void = null_mut();
    if (reader.vtbl().get_current_media_type)(
        reader.raw,
        MF_SOURCE_READER_FIRST_VIDEO_STREAM,
        &mut raw_mt,
    ) < 0
    {
        return None;
    }
    let mt = ComPtr::<IMFAttributesVtbl>::from_raw(raw_mt)?;
    let mut sz = 0u64;
    if (mt.vtbl().get_uint64)(mt.raw, &MF_MT_FRAME_SIZE, &mut sz) < 0 {
        return None;
    }
    let w = (sz >> 32) as u32;
    let h = (sz & 0xFFFF_FFFF) as u32;
    if w == 0 || h == 0 || w > 16384 || h > 16384 {
        return None;
    }

    let mut fps_u64 = 0u64;
    let (fps_num, fps_den) = if (mt.vtbl().get_uint64)(mt.raw, &MF_MT_FRAME_RATE, &mut fps_u64)
        >= 0
    {
        let n = (fps_u64 >> 32) as u32;
        let d = (fps_u64 & 0xFFFF_FFFF) as u32;
        if n > 0 && d > 0 { (n, d) } else { (30, 1) }
    } else {
        (30, 1)
    };

    let mut stride_u32 = 0u32;
    let default_stride = if (mt.vtbl().get_uint32)(mt.raw, &MF_MT_DEFAULT_STRIDE, &mut stride_u32)
        >= 0
    {
        stride_u32 as i32
    } else {
        (w as i32) * 4
    };
    Some((w, h, fps_num, fps_den, default_stride))
}

unsafe fn classify_stream_major(reader: &ComPtr<IMFSourceReaderVtbl>, stream_idx: u32) -> StreamMajor {
    let mut raw_mt: *mut c_void = null_mut();
    if (reader.vtbl().get_current_media_type)(reader.raw, stream_idx, &mut raw_mt) < 0 {
        return StreamMajor::Other;
    }
    let Some(mt) = ComPtr::<IMFAttributesVtbl>::from_raw(raw_mt) else {
        return StreamMajor::Other;
    };
    let guid_eq = |a: GUID, b: GUID| {
        a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
    };
    let mut major = GUID_NULL;
    if (mt.vtbl().get_guid)(mt.raw, &MF_MT_MAJOR_TYPE, &mut major) >= 0 {
        if guid_eq(major, MF_MEDIA_TYPE_VIDEO) {
            return StreamMajor::Video;
        }
        if guid_eq(major, MF_MEDIA_TYPE_AUDIO) {
            return StreamMajor::Audio;
        }
    }
    StreamMajor::Other
}

unsafe fn configure_audio_pcm(
    mf: &MfApi,
    reader: &ComPtr<IMFSourceReaderVtbl>,
) -> Option<AudioFormatInfo> {
    let mut raw_nat: *mut c_void = null_mut();
    if (reader.vtbl().get_native_media_type)(
        reader.raw,
        MF_SOURCE_READER_FIRST_AUDIO_STREAM,
        0,
        &mut raw_nat,
    ) < 0
    {
        return None;
    }
    let nat = ComPtr::<IMFAttributesVtbl>::from_raw(raw_nat)?;
    let mut ch = 2u32;
    let _ = (nat.vtbl().get_uint32)(nat.raw, &MF_MT_AUDIO_NUM_CHANNELS, &mut ch);
    let ch = ch.clamp(1, 2);
    let mut rate = 44100u32;
    let _ = (nat.vtbl().get_uint32)(nat.raw, &MF_MT_AUDIO_SAMPLES_PER_SECOND, &mut rate);
    let rate = rate.clamp(8000, 192000);

    let mut raw_amt: *mut c_void = null_mut();
    if (mf.mf_create_media_type)(&mut raw_amt) < 0 {
        return None;
    }
    let amt = ComPtr::<IMFAttributesVtbl>::from_raw(raw_amt)?;
    let bits = 16u32;
    let align = ch * 2;
    let avg_bytes = rate * align;
    let _ = (amt.vtbl().set_guid)(amt.raw, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO);
    let _ = (amt.vtbl().set_guid)(amt.raw, &MF_MT_SUBTYPE, &MF_AUDIO_FORMAT_PCM);
    let _ = (amt.vtbl().set_uint32)(amt.raw, &MF_MT_AUDIO_NUM_CHANNELS, ch);
    let _ = (amt.vtbl().set_uint32)(amt.raw, &MF_MT_AUDIO_SAMPLES_PER_SECOND, rate);
    let _ = (amt.vtbl().set_uint32)(amt.raw, &MF_MT_AUDIO_BITS_PER_SAMPLE, bits);
    let _ = (amt.vtbl().set_uint32)(amt.raw, &MF_MT_AUDIO_BLOCK_ALIGNMENT, align);
    let _ = (amt.vtbl().set_uint32)(amt.raw, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND, avg_bytes);
    if (reader.vtbl().set_current_media_type)(
        reader.raw,
        MF_SOURCE_READER_FIRST_AUDIO_STREAM,
        null_mut(),
        amt.raw,
    ) < 0
    {
        return None;
    }
    Some(AudioFormatInfo {
        channels: ch as u16,
        sample_rate: rate,
        bits_per_sample: 16,
    })
}

unsafe fn extract_sample_image(
    sample: &ComPtr<IMFSampleVtbl>,
    src_w: u32,
    src_h: u32,
    default_stride: i32,
    rotation_cw: u32,
    max_dim: u32,
) -> Option<DecodedImage> {
    let mut raw_buf: *mut c_void = null_mut();
    if (sample.vtbl().convert_to_contiguous_buffer)(sample.raw, &mut raw_buf) < 0 {
        return None;
    }
    let buf = ComPtr::<IMFMediaBufferVtbl>::from_raw(raw_buf)?;

    let min_row = (src_w as usize).checked_mul(4)?;
    let needed_total = min_row.checked_mul(src_h as usize)?;

    let mut raw_2d: *mut c_void = null_mut();
    if (buf.vtbl().base.query_interface)(buf.raw, &IID_IMF2DBUFFER, &mut raw_2d) >= 0 {
        if let Some(b2d) = ComPtr::<IMF2DBufferVtbl>::from_raw(raw_2d) {
            let mut contig_len = 0u32;
            let len_ok = (b2d.vtbl().get_contiguous_length)(b2d.raw, &mut contig_len) >= 0
                && (contig_len as usize) >= needed_total;
            if len_ok {
                let mut scan0: *mut u8 = null_mut();
                let mut pitch = 0i32;
                if (b2d.vtbl().lock_2d)(b2d.raw, &mut scan0, &mut pitch) >= 0 {
                    let img = if !scan0.is_null()
                        && pitch != i32::MIN
                        && (pitch.unsigned_abs() as usize) >= min_row
                    {
                        scale_and_rotate_bgra(scan0, pitch, src_w, src_h, max_dim, rotation_cw)
                    } else {
                        None
                    };
                    let _ = (b2d.vtbl().unlock_2d)(b2d.raw);
                    if img.is_some() {
                        return img;
                    }
                }
            }
        }
    }

    let mut ptr: *mut u8 = null_mut();
    let mut cur_len = 0u32;
    if (buf.vtbl().lock)(buf.raw, &mut ptr, null_mut(), &mut cur_len) >= 0 {
        let abs_stride = (default_stride.unsigned_abs() as usize).max(min_row);
        let img = if !ptr.is_null()
            && abs_stride <= i32::MAX as usize
            && abs_stride
                .checked_mul(src_h as usize)
                .is_some_and(|need| (cur_len as usize) >= need)
        {
            let scan0 = if default_stride < 0 {
                ptr.add((src_h as usize - 1) * abs_stride)
            } else {
                ptr
            };
            let pitch = if default_stride < 0 {
                -(abs_stride as i32)
            } else {
                abs_stride as i32
            };
            scale_and_rotate_bgra(scan0, pitch, src_w, src_h, max_dim, rotation_cw)
        } else {
            None
        };
        let _ = (buf.vtbl().unlock)(buf.raw);
        return img;
    }
    None
}

unsafe fn extract_audio_pcm(sample: &ComPtr<IMFSampleVtbl>) -> Option<Vec<u8>> {
    let mut raw_buf: *mut c_void = null_mut();
    if (sample.vtbl().convert_to_contiguous_buffer)(sample.raw, &mut raw_buf) < 0 {
        return None;
    }
    let buf = ComPtr::<IMFMediaBufferVtbl>::from_raw(raw_buf)?;
    let mut ptr: *mut u8 = null_mut();
    let mut cur_len = 0u32;
    if (buf.vtbl().lock)(buf.raw, &mut ptr, null_mut(), &mut cur_len) >= 0 {
        let bytes = if !ptr.is_null() && cur_len > 0 {
            Some(std::slice::from_raw_parts(ptr, cur_len as usize).to_vec())
        } else {
            None
        };
        let _ = (buf.vtbl().unlock)(buf.raw);
        return bytes;
    }
    None
}

fn post_video_event(owner: HWND, ev: VideoEvent) {
    if owner.is_null() {
        return;
    }
    let boxed = Box::into_raw(Box::new(ev));
    let ok = unsafe { PostMessageW(owner, WM_VIDEO_EVENT, 0, boxed as isize) };
    if ok == 0 {
        unsafe {
            drop(Box::from_raw(boxed));
        }
    }
}

struct ActiveVideoSession {
    gen: u64,
    decoder: MfVideoDecoder,
    history: VecDeque<Arc<DecodedVideoFrame>>,
    hist_pos: usize,
    playing: bool,
    muted: bool,
    speed: f32,
    eof: bool,
    audio_out: Option<WaveOutAudio>,
    play_anchor: Option<(Instant, i64)>,
}

fn enforce_history_budget(
    history: &mut VecDeque<Arc<DecodedVideoFrame>>,
    max_frames: usize,
    max_bytes: usize,
) {
    let mut total_bytes: usize = history.iter().map(|f| f.image.bgra.len()).sum();
    while history.len() > 2 && (history.len() > max_frames || total_bytes > max_bytes) {
        if let Some(front) = history.pop_front() {
            total_bytes = total_bytes.saturating_sub(front.image.bgra.len());
        } else {
            break;
        }
    }
}

impl ActiveVideoSession {
    fn cur_frame(&self) -> Option<Arc<DecodedVideoFrame>> {
        self.history.get(self.hist_pos).cloned()
    }

    fn push_history(&mut self, frame: Arc<DecodedVideoFrame>) {
        if self.hist_pos + 1 < self.history.len() {
            self.history.truncate(self.hist_pos + 1);
        }
        self.history.push_back(frame);
        enforce_history_budget(&mut self.history, MAX_HISTORY_FRAMES, MAX_HISTORY_BYTES);
        self.hist_pos = self.history.len() - 1;
    }

    fn trim_to_current_frame(&mut self) {
        if self.playing {
            return;
        }
        let cur = self.cur_frame();
        self.history.clear();
        self.history.shrink_to_fit();
        if let Some(f) = cur {
            self.history.push_back(f);
        }
        self.hist_pos = 0;
        self.audio_out = None;
        self.decoder.set_audio_selected(false);
    }

    fn stop_playback(&mut self) {
        self.playing = false;
        self.play_anchor = None;
        self.audio_out = None;
        self.decoder.set_audio_selected(false);
    }

    fn step_next(&mut self, owner: HWND) {
        self.stop_playback();
        if self.hist_pos + 1 < self.history.len() {
            self.hist_pos += 1;
            if let Some(frame) = self.cur_frame() {
                self.eof = false;
                post_video_event(
                    owner,
                    VideoEvent::Frame {
                        gen: self.gen,
                        frame,
                        playing: false,
                        eof: false,
                    },
                );
            }
            return;
        }
        for _ in 0..256 {
            match self.decoder.read_next_sample(false) {
                ReadSampleOutcome::Video(pts, img) => {
                    let next_idx = self.cur_frame().map_or(0, |f| f.frame_index + 1);
                    let frame = Arc::new(DecodedVideoFrame {
                        pts_hns: pts,
                        frame_index: next_idx,
                        image: img,
                    });
                    self.push_history(Arc::clone(&frame));
                    self.eof = false;
                    post_video_event(
                        owner,
                        VideoEvent::Frame {
                            gen: self.gen,
                            frame,
                            playing: false,
                            eof: false,
                        },
                    );
                    return;
                }
                ReadSampleOutcome::EmptyTick => continue,
                ReadSampleOutcome::Audio(_) => continue,
                ReadSampleOutcome::Eof | ReadSampleOutcome::Error => break,
            }
        }
        self.eof = true;
        post_video_event(
            owner,
            VideoEvent::State {
                gen: self.gen,
                playing: false,
                muted: self.muted,
                speed: self.speed,
                eof: true,
            },
        );
    }

    fn step_prev(&mut self, owner: HWND) {
        self.stop_playback();
        self.eof = false;
        if self.hist_pos > 0 {
            self.hist_pos -= 1;
            if let Some(frame) = self.cur_frame() {
                post_video_event(
                    owner,
                    VideoEvent::Frame {
                        gen: self.gen,
                        frame,
                        playing: false,
                        eof: false,
                    },
                );
            }
            return;
        }
        let Some(cur) = self.cur_frame() else {
            return;
        };
        if cur.pts_hns <= 0 {
            post_video_event(
                owner,
                VideoEvent::State {
                    gen: self.gen,
                    playing: false,
                    muted: self.muted,
                    speed: self.speed,
                    eof: false,
                },
            );
            return;
        }

        let cur_pts = cur.pts_hns;
        let frame_dur = self.decoder.meta.frame_dur_hns();
        let threshold = cur_pts - (frame_dur / 4).max(1_000);
        let windows = [20_000_000i64, 60_000_000i64, cur_pts];

        for win in windows {
            let seek_pos = (cur_pts - win).max(0);
            if !self.decoder.seek_hns(seek_pos) {
                continue;
            }
            let mut collected: VecDeque<(i64, DecodedImage)> = VecDeque::with_capacity(MAX_HISTORY_FRAMES);
            let mut collected_bytes: usize = 0;
            let mut at_or_after: Option<(i64, DecodedImage)> = None;
            for _ in 0..360 {
                match self.decoder.read_next_sample(false) {
                    ReadSampleOutcome::Video(pts, img) => {
                        if pts < threshold {
                            let img_bytes = img.bgra.len();
                            while !collected.is_empty()
                                && (collected.len() >= MAX_HISTORY_FRAMES - 1
                                    || collected_bytes.saturating_add(img_bytes) > MAX_HISTORY_BYTES)
                            {
                                if let Some((_, front)) = collected.pop_front() {
                                    collected_bytes = collected_bytes.saturating_sub(front.bgra.len());
                                }
                            }
                            collected_bytes = collected_bytes.saturating_add(img_bytes);
                            collected.push_back((pts, img));
                        } else {
                            at_or_after = Some((pts, img));
                            break;
                        }
                    }
                    ReadSampleOutcome::EmptyTick | ReadSampleOutcome::Audio(_) => continue,
                    ReadSampleOutcome::Eof | ReadSampleOutcome::Error => break,
                }
            }
            if !collected.is_empty() {
                let target_idx = cur.frame_index.saturating_sub(1);
                let base_idx = target_idx.saturating_sub((collected.len() - 1) as u64);
                let mut new_hist = VecDeque::with_capacity(MAX_HISTORY_FRAMES);
                for (i, (pts, img)) in collected.into_iter().enumerate() {
                    new_hist.push_back(Arc::new(DecodedVideoFrame {
                        pts_hns: pts,
                        frame_index: base_idx + i as u64,
                        image: img,
                    }));
                }
                let show_pos = new_hist.len() - 1;
                if let Some((after_pts, after_img)) = at_or_after {
                    new_hist.push_back(Arc::new(DecodedVideoFrame {
                        pts_hns: after_pts,
                        frame_index: cur.frame_index,
                        image: after_img,
                    }));
                }
                self.history = new_hist;
                self.hist_pos = show_pos;
                if let Some(frame) = self.cur_frame() {
                    post_video_event(
                        owner,
                        VideoEvent::Frame {
                            gen: self.gen,
                            frame,
                            playing: false,
                            eof: false,
                        },
                    );
                }
                return;
            }
            if seek_pos == 0 {
                break;
            }
        }
    }

    fn seek_to_hns(&mut self, owner: HWND, target_hns: i64, keep_playing: bool) {
        let clamped = if self.decoder.meta.duration_hns > 0 {
            target_hns.clamp(0, self.decoder.meta.duration_hns)
        } else {
            target_hns.max(0)
        };
        if let Some(a) = self.audio_out.as_mut() {
            a.reset();
        }
        let want_audio = keep_playing && !self.muted && self.decoder.meta.has_audio;
        self.decoder.set_audio_selected(want_audio);
        let _ = self.decoder.seek_hns(clamped);

        let frame_dur = self.decoder.meta.frame_dur_hns();
        let mut landed: Option<(i64, DecodedImage)> = None;
        for _ in 0..160 {
            match self.decoder.read_next_sample(false) {
                ReadSampleOutcome::Video(pts, img) => {
                    landed = Some((pts, img));
                    if pts >= clamped - frame_dur / 2 {
                        break;
                    }
                }
                ReadSampleOutcome::EmptyTick | ReadSampleOutcome::Audio(_) => continue,
                ReadSampleOutcome::Eof | ReadSampleOutcome::Error => break,
            }
        }
        if let Some((pts, img)) = landed {
            let est_idx = (pts.max(0) as f64 / frame_dur.max(1) as f64).round() as u64;
            let frame = Arc::new(DecodedVideoFrame {
                pts_hns: pts,
                frame_index: est_idx,
                image: img,
            });
            self.history.clear();
            self.history.push_back(Arc::clone(&frame));
            self.hist_pos = 0;
            self.eof = false;
            self.play_anchor = if keep_playing {
                Some((Instant::now(), pts))
            } else {
                None
            };
            post_video_event(
                owner,
                VideoEvent::Frame {
                    gen: self.gen,
                    frame,
                    playing: self.playing,
                    eof: false,
                },
            );
        }
    }
}

fn video_worker_loop(owner: HWND, rx: mpsc::Receiver<VideoCmd>, alive: Arc<AtomicBool>) {
    const IDLE_SHUTDOWN_WAIT: Duration = Duration::from_secs(5);
    let co_ok = unsafe { CoInitializeEx(null(), COINIT_MULTITHREADED as u32) >= 0 };
    let mf_ok = co_ok
        && load_mf_api()
            .is_some_and(|mf| unsafe { (mf.mf_startup)(MF_VERSION, MFSTARTUP_NOSOCKET) >= 0 });

    struct WorkerShutdownGuard {
        mf_ok: bool,
        co_ok: bool,
        alive: Arc<AtomicBool>,
        owner: HWND,
    }
    impl Drop for WorkerShutdownGuard {
        fn drop(&mut self) {
            if self.mf_ok {
                if let Some(mf) = load_mf_api() {
                    unsafe {
                        (mf.mf_shutdown)();
                    }
                }
            }
            if self.co_ok {
                unsafe {
                    CoFreeUnusedLibrariesEx(0, 0);
                    CoUninitialize();
                }
            }
            self.alive.store(false, Ordering::Release);
            lighthing_core::trim_process_heap();
            post_video_event(self.owner, VideoEvent::WorkerStopped);
        }
    }
    let _worker_guard = WorkerShutdownGuard {
        mf_ok,
        co_ok,
        alive,
        owner,
    };

    let mut session: Option<ActiveVideoSession> = None;

    'outer: loop {
        // Blocking receive when paused, timed idle wait when closed so MF shuts down cleanly,
        // or decode + paced wait when playing.
        let cmd = match session.as_mut() {
            None => match rx.recv_timeout(IDLE_SHUTDOWN_WAIT) {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {
                    break 'outer
                }
            },
            Some(s) if s.playing => {
                let want_audio = !s.muted && s.decoder.meta.has_audio;
                if want_audio && s.audio_out.is_none() {
                    if let Some(afmt) = &s.decoder.audio_fmt {
                        s.audio_out = WaveOutAudio::open(afmt);
                    }
                    s.decoder.set_audio_selected(true);
                    if let Some(cur) = s.cur_frame() {
                        s.decoder.seek_hns(cur.pts_hns);
                    }
                } else if !want_audio && s.audio_out.is_some() {
                    s.audio_out = None;
                    s.decoder.set_audio_selected(false);
                }

                // If sitting behind cached frames (after StepPrev), advance cache first
                if s.hist_pos + 1 < s.history.len() {
                    let next_frame = s.history[s.hist_pos + 1].clone();
                    let wait = compute_frame_wait(&mut s.play_anchor, next_frame.pts_hns, s.speed);
                    if !wait.is_zero() {
                        match rx.recv_timeout(wait) {
                            Ok(c) => Some(c),
                            Err(RecvTimeoutError::Timeout) => {
                                s.hist_pos += 1;
                                post_video_event(
                                    owner,
                                    VideoEvent::Frame {
                                        gen: s.gen,
                                        frame: next_frame,
                                        playing: true,
                                        eof: false,
                                    },
                                );
                                continue;
                            }
                            Err(RecvTimeoutError::Disconnected) => break 'outer,
                        }
                    } else {
                        s.hist_pos += 1;
                        post_video_event(
                            owner,
                            VideoEvent::Frame {
                                gen: s.gen,
                                frame: next_frame,
                                playing: true,
                                eof: false,
                            },
                        );
                        continue;
                    }
                } else {
                    let mut got_cmd = None;
                    loop {
                        if let Ok(c) = rx.try_recv() {
                            got_cmd = Some(c);
                            break;
                        }
                        match s.decoder.read_next_sample(want_audio) {
                            ReadSampleOutcome::Audio(bytes) => {
                                if let Some(a) = s.audio_out.as_mut() {
                                    a.write_pcm(&bytes, s.speed);
                                }
                            }
                            ReadSampleOutcome::Video(pts, img) => {
                                let wait = compute_frame_wait(&mut s.play_anchor, pts, s.speed);
                                if !wait.is_zero() {
                                    match rx.recv_timeout(wait) {
                                        Ok(c) => {
                                            got_cmd = Some(c);
                                            break;
                                        }
                                        Err(RecvTimeoutError::Timeout) => {}
                                        Err(RecvTimeoutError::Disconnected) => break 'outer,
                                    }
                                }
                                let next_idx = s.cur_frame().map_or(0, |f| f.frame_index + 1);
                                let frame = Arc::new(DecodedVideoFrame {
                                    pts_hns: pts,
                                    frame_index: next_idx,
                                    image: img,
                                });
                                s.push_history(Arc::clone(&frame));
                                s.eof = false;
                                post_video_event(
                                    owner,
                                    VideoEvent::Frame {
                                        gen: s.gen,
                                        frame,
                                        playing: true,
                                        eof: false,
                                    },
                                );
                                break;
                            }
                            ReadSampleOutcome::EmptyTick => continue,
                            ReadSampleOutcome::Eof | ReadSampleOutcome::Error => {
                                s.stop_playback();
                                s.eof = true;
                                post_video_event(
                                    owner,
                                    VideoEvent::State {
                                        gen: s.gen,
                                        playing: false,
                                        muted: s.muted,
                                        speed: s.speed,
                                        eof: true,
                                    },
                                );
                                break;
                            }
                        }
                    }
                    got_cmd
                }
            }
            _ => match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => break 'outer,
            },
        };

        let Some(mut cmd) = cmd else {
            continue;
        };

        // Drain queued commands keeping latest Open/Close or applying step/seek in sequence
        'cmd_loop: loop {
            match cmd {
                VideoCmd::Shutdown => break 'outer,
                VideoCmd::TrimIdleHistory => {
                    if let Some(s) = session.as_mut() {
                        s.trim_to_current_frame();
                        lighthing_core::trim_process_heap();
                    }
                }
                VideoCmd::Close => {
                    session = None;
                    unsafe {
                        CoFreeUnusedLibrariesEx(10_000, 0);
                    }
                    lighthing_core::trim_process_heap();
                }
                VideoCmd::Open {
                    gen,
                    path,
                    max_dim,
                    muted,
                    speed,
                } => {
                    session = None;
                    if !mf_ok {
                        post_video_event(owner, VideoEvent::DecodeFailed { gen, path });
                    } else if let Some(mut decoder) = MfVideoDecoder::open(&path, max_dim) {
                        let mut first: Option<(i64, DecodedImage)> = None;
                        for _ in 0..32 {
                            match decoder.read_next_sample(false) {
                                ReadSampleOutcome::Video(pts, img) => {
                                    first = Some((pts, img));
                                    break;
                                }
                                ReadSampleOutcome::EmptyTick => continue,
                                _ => break,
                            }
                        }
                        if let Some((pts, img)) = first {
                            let meta = decoder.meta.clone();
                            let frame = Arc::new(DecodedVideoFrame {
                                pts_hns: pts,
                                frame_index: 0,
                                image: img,
                            });
                            let mut history = VecDeque::with_capacity(MAX_HISTORY_FRAMES);
                            history.push_back(Arc::clone(&frame));
                            session = Some(ActiveVideoSession {
                                gen,
                                decoder,
                                history,
                                hist_pos: 0,
                                playing: false,
                                muted,
                                speed: speed.clamp(0.25, 4.0),
                                eof: false,
                                audio_out: None,
                                play_anchor: None,
                            });
                            post_video_event(
                                owner,
                                VideoEvent::Opened {
                                    gen,
                                    path,
                                    meta,
                                    frame,
                                    muted,
                                    speed: speed.clamp(0.25, 4.0),
                                },
                            );
                        } else {
                            post_video_event(owner, VideoEvent::DecodeFailed { gen, path });
                        }
                    } else {
                        post_video_event(owner, VideoEvent::DecodeFailed { gen, path });
                    }
                }
                VideoCmd::SetPlaying(play) => {
                    if let Some(s) = session.as_mut() {
                        if play {
                            if s.eof {
                                s.seek_to_hns(owner, 0, true);
                            }
                            s.playing = true;
                            let pts = s.cur_frame().map_or(0, |f| f.pts_hns);
                            s.play_anchor = Some((Instant::now(), pts));
                        } else {
                            s.stop_playback();
                        }
                        post_video_event(
                            owner,
                            VideoEvent::State {
                                gen: s.gen,
                                playing: s.playing,
                                muted: s.muted,
                                speed: s.speed,
                                eof: s.eof,
                            },
                        );
                    }
                }
                VideoCmd::StepNext => {
                    if let Some(s) = session.as_mut() {
                        s.step_next(owner);
                    }
                }
                VideoCmd::StepPrev => {
                    if let Some(s) = session.as_mut() {
                        s.step_prev(owner);
                    }
                }
                VideoCmd::SeekToHns(hns) => {
                    if let Some(s) = session.as_mut() {
                        let keep_play = s.playing;
                        s.seek_to_hns(owner, hns, keep_play);
                    }
                }
                VideoCmd::SetMuted(m) => {
                    if let Some(s) = session.as_mut() {
                        s.muted = m;
                        if m {
                            s.audio_out = None;
                            s.decoder.set_audio_selected(false);
                        } else if s.playing && s.decoder.meta.has_audio {
                            let cur_pts = s.cur_frame().map_or(0, |f| f.pts_hns);
                            if let Some(afmt) = &s.decoder.audio_fmt {
                                s.audio_out = WaveOutAudio::open(afmt);
                            }
                            s.decoder.set_audio_selected(true);
                            s.decoder.seek_hns(cur_pts);
                            s.play_anchor = Some((Instant::now(), cur_pts));
                        }
                        post_video_event(
                            owner,
                            VideoEvent::State {
                                gen: s.gen,
                                playing: s.playing,
                                muted: s.muted,
                                speed: s.speed,
                                eof: s.eof,
                            },
                        );
                    }
                }
                VideoCmd::SetSpeed(sp) => {
                    if let Some(s) = session.as_mut() {
                        s.speed = sp.clamp(0.25, 4.0);
                        let pts = s.cur_frame().map_or(0, |f| f.pts_hns);
                        if s.playing {
                            s.play_anchor = Some((Instant::now(), pts));
                        }
                        if let Some(a) = s.audio_out.as_mut() {
                            a.reset();
                        }
                        post_video_event(
                            owner,
                            VideoEvent::State {
                                gen: s.gen,
                                playing: s.playing,
                                muted: s.muted,
                                speed: s.speed,
                                eof: s.eof,
                            },
                        );
                    }
                }
            }
            match rx.try_recv() {
                Ok(next) => cmd = next,
                Err(_) => break 'cmd_loop,
            }
        }
    }

    drop(session);
}

fn compute_frame_wait(anchor: &mut Option<(Instant, i64)>, pts_hns: i64, speed: f32) -> Duration {
    let now = Instant::now();
    let Some((t0, pts0)) = *anchor else {
        *anchor = Some((now, pts_hns));
        return Duration::ZERO;
    };
    let delta_hns = pts_hns - pts0;
    if delta_hns <= 0 {
        return Duration::ZERO;
    }
    let target_us = ((delta_hns as f64 / 10.0) / (speed.max(0.25) as f64)) as u64;
    let target = Duration::from_micros(target_us);
    let elapsed = now.duration_since(t0);
    if target > elapsed {
        (target - elapsed).min(Duration::from_millis(200))
    } else {
        Duration::ZERO
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn propvariant_size_and_format_time() {
        assert_eq!(std::mem::size_of::<PropVariant>(), 24);
        assert_eq!(PropVariant::i64(42).as_i64(), Some(42));
        assert_eq!(format_timecode(0, true), "00:00.00");
        assert_eq!(format_timecode(41_200_000, true), "00:04.12");
        assert_eq!(format_timecode(36_610_000_000, false), "1:01:01");
    }

    #[test]
    fn scale_and_rotate_bgra_orientations() {
        // 2x2 image: [Red, Green; Blue, White] in BGRA
        let src: [u8; 16] = [
            0, 0, 255, 0, // (0,0) Red
            0, 255, 0, 0, // (1,0) Green
            255, 0, 0, 0, // (0,1) Blue
            255, 255, 255, 0, // (1,1) White
        ];
        let r90 = unsafe { scale_and_rotate_bgra(src.as_ptr(), 8, 2, 2, 100, 90) }.unwrap();
        assert_eq!((r90.width, r90.height), (2, 2));
        // CW 90: (0,0) becomes old (0,1) Blue; (1,0) becomes old (0,0) Red
        assert_eq!(&r90.bgra[0..4], &[255, 0, 0, 255]);
        assert_eq!(&r90.bgra[4..8], &[0, 0, 255, 255]);

        let r180 = unsafe { scale_and_rotate_bgra(src.as_ptr(), 8, 2, 2, 100, 180) }.unwrap();
        // CW 180: (0,0) becomes old (1,1) White
        assert_eq!(&r180.bgra[0..4], &[255, 255, 255, 255]);

        let r270 = unsafe { scale_and_rotate_bgra(src.as_ptr(), 8, 2, 2, 100, 270) }.unwrap();
        // CW 270: (0,0) becomes old (1,0) Green
        assert_eq!(&r270.bgra[0..4], &[0, 255, 0, 255]);
    }

    #[test]
    fn scale_and_rotate_bgra_native_and_area_downscale_preserves_thin_strokes() {
        // 1) Exact 1:1 native copy preserves every pixel identically
        let mut src_1x1 = [0u8; 4 * 2 * 4];
        for i in 0..(4 * 2) {
            src_1x1[i * 4] = (i * 19) as u8;
            src_1x1[i * 4 + 1] = (i * 37) as u8;
            src_1x1[i * 4 + 2] = (i * 53) as u8;
            src_1x1[i * 4 + 3] = 0;
        }
        let native = unsafe { scale_and_rotate_bgra(src_1x1.as_ptr(), 16, 4, 2, 3840, 0) }.unwrap();
        assert_eq!((native.width, native.height), (4, 2));
        for i in 0..(4 * 2) {
            assert_eq!(&native.bgra[i * 4..i * 4 + 3], &src_1x1[i * 4..i * 4 + 3]);
            assert_eq!(native.bgra[i * 4 + 3], 255);
        }

        // 2) Downscaling 256x64 to max_dim=64 (4x shrink): a 1px bright white stroke at x=2 (middle of
        //    first 4-col bucket) would be dropped by nearest-neighbor at sx=0, but area averaging keeps it > 0.
        let (w, h) = (256usize, 64usize);
        let mut src = vec![0u8; w * h * 4];
        for y in 0..h {
            let idx = (y * w + 2) * 4;
            src[idx] = 255;
            src[idx + 1] = 255;
            src[idx + 2] = 255;
        }
        let ds = unsafe { scale_and_rotate_bgra(src.as_ptr(), (w * 4) as i32, w as u32, h as u32, 64, 0) }.unwrap();
        assert_eq!((ds.width, ds.height), (64, 16));
        for y in 0..16 {
            let di = (y * 64) * 4;
            assert!(ds.bgra[di] >= 60, "expected averaged bright stroke at row {y}, got {}", ds.bgra[di]);
            assert!(ds.bgra[di + 1] >= 60);
            assert!(ds.bgra[di + 2] >= 60);
            assert_eq!(ds.bgra[di + 3], 255);
        }
        // Adjacent unaffected bucket (x=1) remains black
        assert_eq!(ds.bgra[4], 0);
    }

    #[test]
    fn pcm16_speed_resampler_and_mf_com_init() {
        // 4 stereo frames -> 2x speed halves length
        let pcm: [u8; 16] = [0, 0, 0, 0, 100, 0, 100, 0, 200, 0, 200, 0, 44, 1, 44, 1];
        let fast = resample_pcm16(&pcm, 2, 2.0);
        assert_eq!(fast.len(), 8);

        // Verify native Media Foundation DLLs & COM vtables work cleanly on Windows
        let mf = load_mf_api().expect("mfplat.dll & mfreadwrite.dll should load");
        unsafe {
            let _ = CoInitializeEx(null(), COINIT_MULTITHREADED as u32);
            assert!((mf.mf_startup)(MF_VERSION, MFSTARTUP_NOSOCKET) >= 0);
            let mut raw_attr: *mut c_void = null_mut();
            assert!((mf.mf_create_attributes)(&mut raw_attr, 1) >= 0);
            let attr = ComPtr::<IMFAttributesVtbl>::from_raw(raw_attr).unwrap();
            assert!((attr.vtbl().set_uint32)(attr.raw, &MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1) >= 0);
            let mut got = 0u32;
            assert!((attr.vtbl().get_uint32)(attr.raw, &MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, &mut got) >= 0);
            assert_eq!(got, 1);
            drop(attr);
            let _ = (mf.mf_shutdown)();
            CoUninitialize();
        }
    }

    #[test]
    fn real_mp4_decode_and_seek_when_env_set() {
        let Ok(path_str) = std::env::var("LIGHTHING_TEST_VIDEO") else {
            return;
        };
        let path = Path::new(&path_str);
        assert!(path.is_file(), "LIGHTHING_TEST_VIDEO not found: {path_str}");
        let mf = load_mf_api().expect("MF API unavailable");
        unsafe {
            let _ = CoInitializeEx(null(), COINIT_MULTITHREADED as u32);
            assert!((mf.mf_startup)(MF_VERSION, MFSTARTUP_NOSOCKET) >= 0);
        }
        let mut dec = MfVideoDecoder::open(path, 960).expect("MfVideoDecoder::open failed");
        assert!(dec.meta.orig_width > 0 && dec.meta.orig_height > 0);
        let mut frames = Vec::new();
        for _ in 0..32 {
            match dec.read_next_sample(false) {
                ReadSampleOutcome::Video(pts, img) => {
                    assert!(img.width > 0 && img.height > 0 && !img.bgra.is_empty());
                    frames.push(pts);
                    if frames.len() >= 5 {
                        break;
                    }
                }
                ReadSampleOutcome::EmptyTick | ReadSampleOutcome::Audio(_) => continue,
                ReadSampleOutcome::Eof | ReadSampleOutcome::Error => break,
            }
        }
        assert!(frames.len() >= 2, "expected >=2 decoded frames, got {}", frames.len());
        let seek_target = (dec.meta.duration_hns / 2).max(0);
        assert!(dec.seek_hns(seek_target), "seek_hns failed");
        let mut after_seek = None;
        for _ in 0..64 {
            match dec.read_next_sample(false) {
                ReadSampleOutcome::Video(pts, img) => {
                    assert!(!img.bgra.is_empty());
                    after_seek = Some(pts);
                    break;
                }
                ReadSampleOutcome::EmptyTick | ReadSampleOutcome::Audio(_) => continue,
                ReadSampleOutcome::Eof | ReadSampleOutcome::Error => break,
            }
        }
        assert!(after_seek.is_some(), "expected decoded frame after seek_hns({seek_target})");
        eprintln!(
            "REAL_MP4_OK {}x{} dur={}ms first_pts={:?} seek_target={} landed={:?}",
            dec.meta.orig_width,
            dec.meta.orig_height,
            dec.meta.duration_hns / 10_000,
            frames,
            seek_target,
            after_seek
        );
        drop(dec);
        unsafe {
            let _ = (mf.mf_shutdown)();
            CoUninitialize();
        }
    }

    #[test]
    fn video_controller_lazy_and_history_byte_budget() {
        let mut ctrl = VideoController::new(null_mut());
        assert!(!ctrl.is_spawned());
        ctrl.close();
        ctrl.trim_idle_history();
        ctrl.set_playing(false);
        ctrl.shutdown();
        assert!(!ctrl.is_spawned());

        // Open on a non-existent path ensures worker spawns & shuts down cleanly when requested.
        ctrl.open(1, PathBuf::from(r"C:\__nonexistent_lighthing_test__.mp4"), 320, true, 1.0);
        assert!(ctrl.is_spawned());
        ctrl.shutdown();
        assert!(!ctrl.is_spawned());

        let mk_frame = |idx: u64, bytes: usize| {
            Arc::new(DecodedVideoFrame {
                pts_hns: (idx as i64) * 333_333,
                frame_index: idx,
                image: DecodedImage {
                    width: 64,
                    height: 64,
                    orig_width: 64,
                    orig_height: 64,
                    has_alpha: false,
                    bgra: vec![0u8; bytes],
                    source_label: String::from("test"),
                },
            })
        };

        let mut hist = VecDeque::new();
        for i in 0..8u64 {
            hist.push_back(mk_frame(i, 1024));
        }
        enforce_history_budget(&mut hist, 10, 3500);
        let total: usize = hist.iter().map(|f| f.image.bgra.len()).sum();
        assert!(total <= 3500 && hist.len() == 3, "got len={} bytes={total}", hist.len());
        assert_eq!(hist.front().unwrap().frame_index, 5);

        // Even if 2 frames exceed budget, at least 2 frames are preserved for StepPrev.
        let mut big = VecDeque::new();
        big.push_back(mk_frame(0, 5000));
        big.push_back(mk_frame(1, 5000));
        enforce_history_budget(&mut big, 10, 1000);
        assert_eq!(big.len(), 2);
    }
}
