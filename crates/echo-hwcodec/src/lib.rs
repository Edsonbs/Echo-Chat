//! Zero-copy GPU-accelerated screen capture, scaling, color conversion, and hardware video
//! encoding/decoding for Echo Chat.
//!
//! On Windows, this crate uses:
//! - **DXGI Desktop Duplication (`IDXGIOutputDuplication`)** for zero-DWM-stall, zero-cursor-stutter
//!   capture at up to 120+ FPS while gaming.
//! - **Direct3D 11 Video Processor (`ID3D11VideoProcessor`)** for 100% GPU VRAM BGRA -> NV12 color
//!   conversion and scaling.
//! - **Windows Media Foundation Hardware MFTs (`MFT_ENUM_FLAG_HARDWARE` + `IMFDXGIDeviceManager`)**
//!   for vendor-agnostic GPU ASIC encoding & decoding across **AMD AMF/VCN**, **NVIDIA NVENC**,
//!   and **Intel Quick Sync Video** (`AV1`, `HEVC`, `H.264`).
//!
//! All Win32 COM calls are strictly encapsulated inside `win_dxgi_mf` so callers use a 100% safe Rust API.

#[cfg(target_os = "windows")]
mod win_audio_decode;
#[cfg(target_os = "windows")]
mod win_audio_loopback;
#[cfg(target_os = "windows")]
mod win_dxgi_mf;
#[cfg(target_os = "windows")]
mod win_ime;
#[cfg(target_os = "windows")]
mod win_notify;

/// Callback invoked whenever a block of filtered desktop/game Float32 interleaved PCM frames
/// (`samples`, `channels`, `sample_rate_hz`) is ready for screen-share audio encoding.
pub type DesktopAudioFrameSink = Box<dyn FnMut(&[f32], usize, u32) + Send>;

/// Maximum supported video streaming bitrate in Mbps (`100 Mbps` studio/cinema tier).
pub const MAX_STREAM_BITRATE_MBPS: u32 = 100;

/// Maps target streaming framerate (`24..=120 FPS`) to an optimal Windows Media Foundation
/// `CODECAPI_AVEncCommonQualityVsSpeed` value (`0 = max speed`, `100 = max quality`):
/// - **120 FPS**: `5` — ultra-fast real-time ASIC preset (zero frame drops, minimum GPU overhead)
/// - **90 FPS**: `16` — fast preset with extra motion-estimation budget
/// - **60 FPS**: `28` — balanced-quality real-time preset (crisp text & gameplay, >200 FPS headroom)
/// - **30 FPS**: `50` — high-quality real-time RDO preset (fits cleanly inside 33.3 ms @ 3440×1440)
/// - **24 FPS**: `70` — cinema high-quality preset (fits cleanly inside 41.6 ms @ 3440×1440)
#[must_use]
pub const fn quality_vs_speed_for_fps(fps: u32) -> u32 {
    if fps >= 110 {
        5
    } else if fps >= 80 {
        16
    } else if fps >= 50 {
        28
    } else if fps >= 28 {
        50
    } else {
        70
    }
}

/// Wire-protocol magic byte distinguishing Echo hardware-coded video frames from raw legacy JPEGs.
pub const ECHO_VIDEO_MAGIC: u8 = 0xEC;

/// Capability bitmask flag: peer supports hardware (or fast native) H.264 decoding.
pub const CODEC_CAP_H264: u8 = 1 << 0;
/// Capability bitmask flag: peer supports hardware HEVC (H.265) decoding.
pub const CODEC_CAP_HEVC: u8 = 1 << 1;
/// Capability bitmask flag: peer supports hardware AV1 decoding (RX 7000+, RTX 30+, Intel Arc).
pub const CODEC_CAP_AV1: u8 = 1 << 2;

/// Returns the exact visible capture/output dimensions `(visible_w, visible_h)` clamped to the
/// monitor's native resolution and rounded only to NV12-safe even pixels (`multiple of 2`), so
/// every standard resolution (`3440×1440`, `2560×1440`, `1920×1080`, `1280×720`) is preserved 1:1.
#[must_use]
pub fn align_encode_dimensions(
    target_w: u32,
    target_h: u32,
    native_w: u32,
    native_h: u32,
    _codec: VideoCodecId,
) -> (u32, u32) {
    let max_w = (native_w.max(640)) & !1;
    let max_h = (native_h.max(360)) & !1;
    let vis_w = (target_w.clamp(640, max_w)) & !1;
    let vis_h = (target_h.clamp(360, max_h)) & !1;
    (vis_w.max(640), vis_h.max(360))
}

/// Computes the padded GPU encoder surface dimensions `(surface_w, surface_h) >= (visible_w, visible_h)`
/// rounded **up** to the hardware ASIC's superblock/macroblock boundary:
/// - **AV1**: rounded up to **64×64** superblocks (`3440×1440 -> 3456×1472`, `1920×1080 -> 1920×1088`),
///   preventing AMD VCN4 (`amfrt64.dll`) access violations while keeping **100% 1:1 native pixels**
///   inside `(0, 0, visible_w, visible_h)` with zero downscaling and zero cropping!
/// - **H.264 / H.265 (HEVC)**: rounded up to **8×8** (`3440×1440 -> 3440×1440`, `1920×1080 -> 1920×1080`).
/// - **JPEG**: exact even dimensions (`multiple of 2`).
#[must_use]
pub const fn padded_surface_dimensions(
    visible_w: u32,
    visible_h: u32,
    codec: VideoCodecId,
) -> (u32, u32) {
    let align: u32 = match codec {
        VideoCodecId::Av1 => 64,
        VideoCodecId::H264 | VideoCodecId::Hevc => 8,
        VideoCodecId::Jpeg => 2,
    };
    let sw = visible_w.div_ceil(align) * align;
    let sh = visible_h.div_ceil(align) * align;
    (sw, sh)
}

/// Sleeps with sub-millisecond precision without CPU busy-spinning or changing the global OS timer tick.
///
/// Uses Windows `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION` on Windows 10/11 (eliminating 15.6 ms desktop
/// sleep overshoot while keeping CPU usage near 0%), falling back to `std::thread::sleep` elsewhere.
pub fn sleep_precise(duration: std::time::Duration) {
    if duration.is_zero() {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        win_dxgi_mf::sleep_precise(duration);
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::thread::sleep(duration);
    }
}

/// Supported video codecs for P2P real-time screen sharing & video transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum VideoCodecId {
    /// H.264 / AVC Annex-B bitstream (universal AMD AMF / NVIDIA NVENC / Intel QSV / SW fallback).
    H264 = 1,
    /// HEVC / H.265 Annex-B bitstream (high efficiency on AMD AMF / NVIDIA NVENC / Intel QSV).
    Hevc = 2,
    /// AV1 OBU bitstream (next-gen hardware encoder on RX 7000+, RTX 40+, Intel Arc).
    Av1 = 3,
    /// Fallback JPEG frame (used by webcams or ultra-legacy fallback).
    Jpeg = 4,
}

impl VideoCodecId {
    /// Parses a codec identifier byte from the Echo P2P video wire header.
    #[must_use]
    pub const fn from_wire(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(Self::H264),
            2 => Some(Self::Hevc),
            3 => Some(Self::Av1),
            4 => Some(Self::Jpeg),
            _ => None,
        }
    }

    /// Parses a UI codec label (`"AV1"`, `"H.265 (HEVC)"`, `"HEVC"`, `"H.264"`, `"CPU"`) into a codec ID.
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        let up = name.trim().to_ascii_uppercase();
        if up.contains("CPU") || up.contains("SOFT") || up.contains("JPEG") {
            Self::Jpeg
        } else if up.contains("AV1") {
            Self::Av1
        } else if up.contains("HEVC") || up.contains("265") {
            Self::Hevc
        } else if up.contains("264") || up.contains("AVC") {
            Self::H264
        } else {
            Self::Hevc
        }
    }

    /// Returns a concise human-readable codec name (`"AV1"`, `"H.265 (HEVC)"`, `"H.264"`, `"CPU"`).
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "H.265 (HEVC)",
            Self::Av1 => "AV1",
            Self::Jpeg => "CPU (Software)",
        }
    }

    /// Returns the P2P hardware-decoder capability bit for this codec.
    #[must_use]
    pub const fn capability_bit(self) -> u8 {
        match self {
            Self::H264 => CODEC_CAP_H264,
            Self::Hevc => CODEC_CAP_HEVC,
            Self::Av1 => CODEC_CAP_AV1,
            Self::Jpeg => 0,
        }
    }
}

/// Negotiates the highest hardware-decodable codec supported by ALL active viewers.
///
/// For example, if the broadcaster prefers `AV1` (RX 7900 XT) and a viewer on an `RTX 2060`
/// (which lacks hardware AV1 decode) joins, this automatically steps down to `HEVC` (or `H.264`),
/// giving every viewer crisp hardware decoding with ~1% CPU instead of choking in software decode.
#[must_use]
pub const fn negotiate_common_codec(
    preferred: VideoCodecId,
    common_viewer_caps: u8,
) -> VideoCodecId {
    match preferred {
        VideoCodecId::Av1 => {
            if (common_viewer_caps & CODEC_CAP_AV1) != 0 {
                VideoCodecId::Av1
            } else if (common_viewer_caps & CODEC_CAP_HEVC) != 0 {
                VideoCodecId::Hevc
            } else {
                VideoCodecId::H264
            }
        }
        VideoCodecId::Hevc => {
            if (common_viewer_caps & CODEC_CAP_HEVC) != 0 {
                VideoCodecId::Hevc
            } else {
                VideoCodecId::H264
            }
        }
        VideoCodecId::H264 => VideoCodecId::H264,
        VideoCodecId::Jpeg => VideoCodecId::Jpeg,
    }
}

/// Returns this machine's hardware-decoder capability bitmask (`CODEC_CAP_H264 | ...`) for P2P negotiation.
#[must_use]
pub fn local_decoder_capability_mask() -> u8 {
    let mut mask = CODEC_CAP_H264;
    if let Some(info) = detect_gpu_hardware_info() {
        for codec in info.supported_hw_decoders {
            mask |= codec.capability_bit();
        }
    }
    mask
}

/// Detected physical monitor connected to the desktop with exact native resolution & refresh rate (Hz).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorDisplayInfo {
    /// Zero-based sequential display index (`0` = Monitor 1, `1` = Monitor 2, ...).
    pub index: usize,
    /// Human-friendly display label (`"Monitor 1"`, `"Monitor 2"`, ...).
    pub name: String,
    /// OS display device identifier (e.g. `\\.\DISPLAY1`).
    pub device_name: String,
    /// Native horizontal resolution in pixels.
    pub width: u32,
    /// Native vertical resolution in pixels.
    pub height: u32,
    /// Active desktop refresh rate in Hz (e.g. `60`, `75`, `120`, `144`, `240`).
    pub refresh_rate_hz: u32,
    /// `true` if this monitor is the primary desktop display.
    pub is_primary: bool,
}

/// Returns the list of codec dropdown labels strictly supported by this machine's detected GPU hardware,
/// or `["CPU (Software)"]` when no hardware video encoder is available.
#[must_use]
pub fn supported_codec_options(hw: Option<&GpuHardwareInfo>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(info) = hw {
        for &codec in &info.supported_hw_encoders {
            let label = codec.display_name().to_owned();
            if !out.contains(&label) {
                out.push(label);
            }
        }
    }
    if out.is_empty() {
        out.push(VideoCodecId::Jpeg.display_name().to_owned());
    }
    out
}

/// Detected primary GPU vendor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuVendor {
    /// AMD Radeon (AMF / VCN).
    Amd,
    /// NVIDIA GeForce / RTX (NVENC).
    Nvidia,
    /// Intel Arc / Iris / UHD (Quick Sync Video).
    Intel,
    /// Other or software adapter.
    Other,
}

impl GpuVendor {
    /// Friendly hardware acceleration engine name for UI telemetry.
    #[must_use]
    pub const fn hw_engine_name(self) -> &'static str {
        match self {
            Self::Amd => "AMD AMF/VCN",
            Self::Nvidia => "NVIDIA NVENC",
            Self::Intel => "Intel QSV",
            Self::Other => "GPU HW MFT",
        }
    }
}

/// Summary of the primary GPU adapter and available hardware video encoders & decoders.
#[derive(Debug, Clone)]
pub struct GpuHardwareInfo {
    /// Real DXGI adapter description (e.g. `"AMD Radeon RX 7900 XT"`).
    pub adapter_name: String,
    /// Detected GPU vendor.
    pub vendor: GpuVendor,
    /// Hardware video encoders reported by Windows Media Foundation on this GPU.
    pub supported_hw_encoders: Vec<VideoCodecId>,
    /// Hardware video decoders verified via D3D11 DXVA decoder profiles + installed Media Foundation MFTs.
    pub supported_hw_decoders: Vec<VideoCodecId>,
    /// Primary monitor native width in pixels.
    pub primary_width: u32,
    /// Primary monitor native height in pixels.
    pub primary_height: u32,
}

/// Controls whether and at what resolution the GPU produces a local RGBA preview for Echo's UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewRequest {
    /// Zero preview readback! Used when Echo is unfocused/behind a game or on Chat tab (0% overhead).
    Off,
    /// Lightweight GPU-downscaled preview for the small call-room tile (e.g. `max_w = 640`).
    Tile {
        /// Maximum width in pixels.
        max_w: u32,
    },
    /// Crisp GPU-scaled preview when the user explicitly opens their own screen in fullscreen.
    Fullscreen {
        /// Maximum width in pixels.
        max_w: u32,
    },
}

/// Hardware-encoded video packet ready for E2EE P2P UDP transmission.
#[derive(Debug, Clone)]
pub struct HwEncodedPacket {
    /// Active hardware (or fallback) codec used to produce `data`.
    pub codec: VideoCodecId,
    /// Encoded video width in pixels.
    pub width: u32,
    /// Encoded video height in pixels.
    pub height: u32,
    /// `true` if this packet is an IDR / CleanPoint keyframe (self-decodable).
    pub is_keyframe: bool,
    /// Compressed bitstream bytes (`AV1 OBU`, `HEVC Annex-B`, `H.264 Annex-B`).
    pub data: Vec<u8>,
}

/// Lightweight RGBA preview frame produced by GPU downscaling for local UI display.
#[derive(Debug, Clone)]
pub struct PreviewRgbaFrame {
    /// Preview width in pixels.
    pub width: u32,
    /// Preview height in pixels.
    pub height: u32,
    /// Packed `RGBA8` pixels.
    pub rgba: Vec<u8>,
}

/// Result of a single capture + hardware-encode step.
#[derive(Debug, Clone, Default)]
pub struct CaptureStepOutput {
    /// `true` if a new desktop surface was acquired from DXGI during this step.
    pub desktop_updated: bool,
    /// Zero or more compressed hardware bitstream packets produced by the GPU encoder.
    pub encoded_packets: Vec<HwEncodedPacket>,
    /// Optional local RGBA preview (only populated when requested by `PreviewRequest`).
    pub preview: Option<PreviewRgbaFrame>,
}

/// Packs an `HwEncodedPacket` into the compact 7-byte Echo P2P video wire format.
#[must_use]
pub fn pack_wire_video_frame(pkt: &HwEncodedPacket) -> Vec<u8> {
    pack_wire_video_frame_ex(pkt, false)
}

/// Packs an `HwEncodedPacket` into the compact 7-byte Echo P2P video wire format,
/// optionally setting bit 1 (`stream_reset`) so receivers flush stale DPB reference frames
/// cleanly before decoding a post-reconfiguration IDR keyframe.
#[must_use]
pub fn pack_wire_video_frame_ex(pkt: &HwEncodedPacket, stream_reset: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + pkt.data.len());
    out.push(ECHO_VIDEO_MAGIC);
    out.push(pkt.codec as u8);
    let flags = u8::from(pkt.is_keyframe) | (u8::from(stream_reset) << 1);
    out.push(flags);
    #[allow(clippy::cast_possible_truncation)]
    let w16 = pkt.width.min(u32::from(u16::MAX)) as u16;
    #[allow(clippy::cast_possible_truncation)]
    let h16 = pkt.height.min(u32::from(u16::MAX)) as u16;
    out.extend_from_slice(&w16.to_le_bytes());
    out.extend_from_slice(&h16.to_le_bytes());
    out.extend_from_slice(&pkt.data);
    out
}

/// Parsed Echo P2P wire video frame header + payload slice.
#[derive(Debug, Clone, Copy)]
pub struct ParsedWireVideoFrame<'a> {
    /// Video codec of `payload`.
    pub codec: VideoCodecId,
    /// Whether this packet is a keyframe.
    pub is_keyframe: bool,
    /// `true` if the broadcaster just reconfigured/restarted the encoder and receivers
    /// should flush their decoder reference buffer before decoding this IDR.
    pub stream_reset: bool,
    /// Video width in pixels.
    pub width: u32,
    /// Video height in pixels.
    pub height: u32,
    /// Compressed bitstream bytes.
    pub payload: &'a [u8],
}

/// Unpacks an incoming Echo P2P video buffer. Supports both new hardware-coded frames (`0xEC`)
/// and backwards-compatible raw JPEG frames (`0xFF 0xD8`).
#[must_use]
pub fn parse_wire_video_frame(bytes: &[u8]) -> Option<ParsedWireVideoFrame<'_>> {
    if bytes.len() >= 8 && bytes[0] == ECHO_VIDEO_MAGIC {
        let codec = VideoCodecId::from_wire(bytes[1])?;
        let is_keyframe = (bytes[2] & 1) != 0;
        let stream_reset = (bytes[2] & 2) != 0;
        let width = u32::from(u16::from_le_bytes([bytes[3], bytes[4]]));
        let height = u32::from(u16::from_le_bytes([bytes[5], bytes[6]]));
        return Some(ParsedWireVideoFrame {
            codec,
            is_keyframe,
            stream_reset,
            width,
            height,
            payload: &bytes[7..],
        });
    }
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        return Some(ParsedWireVideoFrame {
            codec: VideoCodecId::Jpeg,
            is_keyframe: true,
            stream_reset: false,
            width: 0,
            height: 0,
            payload: bytes,
        });
    }
    None
}

/// Enables native Windows IMM32 / TSF (`Win + .` Emoji Panel arrow navigation + Enter + click)
/// on Echo's main window handle (`raw_hwnd`). No-op on non-Windows platforms.
pub fn enable_windows_emoji_ime(raw_hwnd: u64) {
    #[cfg(target_os = "windows")]
    {
        win_ime::enable_windows_emoji_ime(raw_hwnd);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = raw_hwnd;
    }
}

/// Updates the invisible Win32 caret / IMM anchor near the chat composer bar.
pub fn update_windows_ime_caret_position(raw_hwnd: u64, x_px: i32, y_px: i32) {
    #[cfg(target_os = "windows")]
    {
        win_ime::update_windows_ime_caret_position(raw_hwnd, x_px, y_px);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (raw_hwnd, x_px, y_px);
    }
}

/// Drains Unicode emoji / IME strings committed from the Windows `Win + .` Emoji Panel.
#[must_use]
pub fn drain_windows_ime_commits() -> Vec<String> {
    #[cfg(target_os = "windows")]
    {
        win_ime::drain_windows_ime_commits()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

/// Interactive action triggered by a user clicking a native Windows toast notification or button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopNotificationAction {
    /// User clicked **Aceptar** on an incoming-call notification.
    AcceptCall {
        /// Call session ID to accept.
        call_id: String,
        /// Conversation ID of the call.
        conv_id: String,
    },
    /// User clicked **Rechazar** on an incoming-call notification.
    RejectCall {
        /// Call session ID to reject.
        call_id: String,
        /// Conversation ID of the call.
        conv_id: String,
    },
    /// User clicked a message/call notification body to jump to the conversation.
    OpenConversation {
        /// Conversation ID to focus.
        conv_id: String,
    },
}

/// Shows a native Windows desktop notification. No-op on non-Windows.
pub fn show_desktop_notification(title: &str, body: &str) {
    #[cfg(target_os = "windows")]
    {
        win_notify::show_desktop_notification(title, body);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (title, body);
    }
}

/// Shows a rich native Windows 10/11 toast notification with circular user/group avatar image.
pub fn show_desktop_notification_rich(
    title: &str,
    body: &str,
    avatar_path: Option<&std::path::Path>,
    conv_id: Option<&str>,
) {
    #[cfg(target_os = "windows")]
    {
        win_notify::show_desktop_notification_rich(title, body, avatar_path, conv_id);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (title, body, avatar_path, conv_id);
    }
}

/// Shows an interactive Windows 10/11 incoming-call toast notification with circular caller/group
/// avatar and **Aceptar** / **Rechazar** action buttons.
pub fn show_incoming_call_notification(
    title: &str,
    body: &str,
    avatar_path: Option<&std::path::Path>,
    call_id: &str,
    conv_id: &str,
) {
    #[cfg(target_os = "windows")]
    {
        win_notify::show_incoming_call_notification(title, body, avatar_path, call_id, conv_id);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (title, body, avatar_path, call_id, conv_id);
    }
}

/// Dismisses any currently displayed Windows incoming-call toast notification.
pub fn dismiss_incoming_call_notification() {
    #[cfg(target_os = "windows")]
    {
        win_notify::dismiss_incoming_call_notification();
    }
}

/// Drains pending interactive desktop notification actions (`AcceptCall`, `RejectCall`, `OpenConversation`).
#[must_use]
pub fn drain_desktop_notification_actions() -> Vec<DesktopNotificationAction> {
    #[cfg(target_os = "windows")]
    {
        win_notify::drain_desktop_notification_actions()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

/// Decodes a user-selected custom audio file (`.mp3`, `.wav`, `.m4a`, `.flac`, `.ogg`, `.wma`)
/// into stereo `f32` PCM (`(sample_rate_hz, left, right)`) via Windows Media Foundation.
///
/// # Errors
/// Returns an error if the file does not exist or its audio format cannot be decoded.
pub fn decode_audio_file_stereo_f32(
    path: &std::path::Path,
) -> Result<(u32, Vec<f32>, Vec<f32>), String> {
    #[cfg(target_os = "windows")]
    {
        win_audio_decode::decode_audio_file_stereo_f32(path)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
        Err("Decodificador de audio nativo disponible solo en Windows.".to_owned())
    }
}

/// Detects the primary GPU adapter and available hardware video encoders on this machine.
#[must_use]
pub fn detect_gpu_hardware_info() -> Option<GpuHardwareInfo> {
    #[cfg(target_os = "windows")]
    {
        win_dxgi_mf::detect_gpu_hardware_info()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Enumerates all desktop-attached monitors with exact native resolution and refresh rate (Hz).
#[must_use]
pub fn enumerate_monitors() -> Vec<MonitorDisplayInfo> {
    #[cfg(target_os = "windows")]
    {
        win_dxgi_mf::enumerate_monitors()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

/// Zero-copy DXGI Desktop Duplication + D3D11 Video Processor + Hardware Media Foundation Encoder pipeline.
pub struct HwScreenPipeline {
    #[cfg(target_os = "windows")]
    inner: win_dxgi_mf::WinHwScreenPipeline,
    #[cfg(not(target_os = "windows"))]
    _unsupported: (),
}

impl HwScreenPipeline {
    /// Initializes a hardware-accelerated screen capture + encode pipeline on `monitor_index`
    /// honoring the requested resolution, FPS, bitrate, and preferred codec.
    ///
    /// # Errors
    ///
    /// Returns a human-readable error if DXGI / D3D11 / Media Foundation cannot initialize on this OS.
    pub fn new(
        monitor_index: usize,
        target_w: u32,
        target_h: u32,
        fps: u32,
        bitrate_mbps: u32,
        preferred_codec: VideoCodecId,
    ) -> Result<Self, String> {
        #[cfg(target_os = "windows")]
        {
            let inner = win_dxgi_mf::WinHwScreenPipeline::new(
                monitor_index,
                target_w,
                target_h,
                fps,
                bitrate_mbps,
                preferred_codec,
            )?;
            Ok(Self { inner })
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (monitor_index, target_w, target_h, fps, bitrate_mbps, preferred_codec);
            Err("La aceleración por hardware DXGI/MediaFoundation solo está disponible en Windows.".to_owned())
        }
    }

    /// Returns a human-readable badge describing the active GPU backend & encoder MFT.
    #[must_use]
    pub fn active_backend_label(&self) -> &str {
        #[cfg(target_os = "windows")]
        {
            self.inner.active_backend_label()
        }
        #[cfg(not(target_os = "windows"))]
        {
            "CPU Fallback"
        }
    }

    /// Returns `true` if encoding is running on dedicated GPU hardware (AMF / NVENC / QSV).
    #[must_use]
    pub fn is_hardware_accelerated(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.inner.is_hardware_accelerated()
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    /// Returns the actual codec active in the hardware encoder.
    #[must_use]
    pub fn active_codec(&self) -> VideoCodecId {
        #[cfg(target_os = "windows")]
        {
            self.inner.active_codec()
        }
        #[cfg(not(target_os = "windows"))]
        {
            VideoCodecId::Jpeg
        }
    }

    /// Returns the even-aligned `(width, height)` currently being encoded.
    #[must_use]
    pub fn encoded_dimensions(&self) -> (u32, u32) {
        #[cfg(target_os = "windows")]
        {
            self.inner.encoded_dimensions()
        }
        #[cfg(not(target_os = "windows"))]
        {
            (0, 0)
        }
    }

    /// Requests an immediate IDR / CleanPoint keyframe on the next encoded frame.
    pub fn request_keyframe(&mut self) {
        #[cfg(target_os = "windows")]
        {
            self.inner.request_keyframe();
        }
    }

    /// Updates target bitrate in-place via `ICodecAPI` with zero DXGI/MFT teardown (falls back
    /// transparently to clean single-session encoder rebuild if the GPU driver rejects dynamic updates).
    ///
    /// # Errors
    ///
    /// Returns an error if the driver fails both live update and fallback encoder rebuild.
    pub fn reconfigure_bitrate_live(&mut self, bitrate_mbps: u32) -> Result<(), String> {
        #[cfg(target_os = "windows")]
        {
            self.inner.reconfigure_bitrate_live(bitrate_mbps)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = bitrate_mbps;
            Ok(())
        }
    }

    /// Lightweight in-place `ICodecAPI` bitrate adjustment (zero MFT rebuild, zero forced IDR)
    /// used by automatic P2P congestion control to protect call voice during transient link saturation.
    ///
    /// # Errors
    ///
    /// Returns an error if the active encoder MFT rejects dynamic `ICodecAPI` updates.
    pub fn set_live_bitrate_fast(&mut self, bitrate_mbps: u32) -> Result<(), String> {
        #[cfg(target_os = "windows")]
        {
            self.inner.set_live_bitrate_fast(bitrate_mbps)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = bitrate_mbps;
            Ok(())
        }
    }

    /// Cleanly shuts down and rebuilds ONLY the hardware encoder (and NV12 scaler if dimensions changed)
    /// on the existing D3D11 device & DXGI Desktop Duplication session — ZERO overlapping GPU sessions!
    ///
    /// # Errors
    ///
    /// Returns an error if the new encoder/scaler cannot be initialized.
    pub fn reconfigure_encoder_in_place(
        &mut self,
        target_w: u32,
        target_h: u32,
        fps: u32,
        bitrate_mbps: u32,
        preferred_codec: VideoCodecId,
    ) -> Result<(), String> {
        #[cfg(target_os = "windows")]
        {
            self.inner.reconfigure_encoder_in_place(
                target_w,
                target_h,
                fps,
                bitrate_mbps,
                preferred_codec,
            )
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (target_w, target_h, fps, bitrate_mbps, preferred_codec);
            Ok(())
        }
    }

    /// Returns the exponentially smoothed hardware encode time per frame in milliseconds.
    #[must_use]
    pub fn avg_encode_ms(&self) -> f32 {
        #[cfg(target_os = "windows")]
        {
            self.inner.avg_encode_ms()
        }
        #[cfg(not(target_os = "windows"))]
        {
            0.0
        }
    }

    /// Acquires the latest DXGI desktop frame (zero DWM stall), converts/scales on GPU to NV12,
    /// feeds the hardware encoder ASIC in VRAM, and optionally produces a lightweight local preview.
    ///
    /// # Errors
    ///
    /// Returns an error if an unrecoverable D3D11/MFT device failure occurs.
    pub fn capture_and_encode_step(
        &mut self,
        acquire_timeout_ms: u32,
        encode_now: bool,
        preview_req: PreviewRequest,
    ) -> Result<CaptureStepOutput, String> {
        #[cfg(target_os = "windows")]
        {
            self.inner
                .capture_and_encode_step(acquire_timeout_ms, encode_now, preview_req)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (acquire_timeout_ms, encode_now, preview_req);
            Err("No soportado fuera de Windows".to_owned())
        }
    }
}

/// Hardware-accelerated Media Foundation video decoder (`AV1` / `HEVC` / `H.264`) for remote P2P streams.
pub struct HwVideoDecoder {
    #[cfg(target_os = "windows")]
    inner: win_dxgi_mf::WinHwVideoDecoder,
    #[cfg(not(target_os = "windows"))]
    _unsupported: (),
}

impl HwVideoDecoder {
    /// Creates a hardware-accelerated (with SW MFT fallback) decoder for `codec` and initial dimensions.
    ///
    /// # Errors
    ///
    /// Returns an error if no compatible decoder MFT can be initialized.
    pub fn new(codec: VideoCodecId, width: u32, height: u32) -> Result<Self, String> {
        #[cfg(target_os = "windows")]
        {
            let inner = win_dxgi_mf::WinHwVideoDecoder::new(codec, width, height)?;
            Ok(Self { inner })
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (codec, width, height);
            Err("Decodificador MediaFoundation solo disponible en Windows".to_owned())
        }
    }

    /// Returns the codec this decoder instance was initialized for.
    #[must_use]
    pub fn codec(&self) -> VideoCodecId {
        #[cfg(target_os = "windows")]
        {
            self.inner.codec()
        }
        #[cfg(not(target_os = "windows"))]
        {
            VideoCodecId::Jpeg
        }
    }

    /// Returns `true` if this decoder is actively decoding on GPU D3D11/DXVA hardware
    /// (as opposed to CPU software Media Foundation fallback).
    #[must_use]
    pub fn is_hardware_accelerated(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.inner.is_hardware_accelerated()
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    /// Flushes stale reference pictures when the broadcaster signals a stream discontinuity / live reset.
    pub fn flush_for_discontinuity(&mut self) {
        #[cfg(target_os = "windows")]
        {
            self.inner.flush_for_discontinuity();
        }
    }

    /// Feeds one compressed bitstream packet and returns the latest decoded `(width, height, rgba8)` frame, if ready.
    ///
    /// # Errors
    ///
    /// Returns an error if the decoder enters an unrecoverable state.
    pub fn decode_packet(&mut self, data: &[u8]) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
        self.decode_packet_scaled(data, 0)
    }

    /// Feeds one compressed bitstream packet and returns the latest decoded `(width, height, rgba8)` frame,
    /// optionally GPU-downscaling in VRAM via `ID3D11VideoProcessor` to `max_out_width` (when `> 0`)
    /// so watching 2–5+ simultaneous 1440p120 streams uses a fraction of PCIe bandwidth & RAM!
    /// Pass `0` for full 1:1 native stream resolution (fullscreen / zoomed viewing).
    ///
    /// # Errors
    ///
    /// Returns an error if the decoder enters an unrecoverable state.
    pub fn decode_packet_scaled(
        &mut self,
        data: &[u8],
        max_out_width: u32,
    ) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
        #[cfg(target_os = "windows")]
        {
            self.inner.decode_packet_scaled(data, max_out_width)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (data, max_out_width);
            Ok(None)
        }
    }
}

/// Safe RAII handle to a Windows 10 (2004+) / Windows 11 WASAPI Process Loopback capture worker
/// that records desktop & game audio while strictly excluding Echo Chat itself and dynamically
/// cancelling Discord (`Discord.exe`, `DiscordPTB.exe`, `DiscordCanary.exe`, `DiscordDevelopment.exe`).
pub struct FilteredDesktopAudioCapture {
    #[cfg(target_os = "windows")]
    inner: win_audio_loopback::FilteredDesktopAudioCapture,
}

impl FilteredDesktopAudioCapture {
    /// Starts process-filtered desktop/game audio capture, invoking `sink` every 10 ms with
    /// interleaved Float32 PCM frames strictly excluding Echo Chat and Discord.
    ///
    /// # Errors
    ///
    /// Returns an error on non-Windows platforms or Windows versions older than 10 (build 19041/20348)
    /// so callers can fall back gracefully to standard endpoint loopback.
    pub fn start(sink: DesktopAudioFrameSink) -> Result<Self, String> {
        #[cfg(target_os = "windows")]
        {
            Ok(Self {
                inner: win_audio_loopback::FilteredDesktopAudioCapture::start(sink)?,
            })
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = sink;
            Err("WASAPI Process Loopback solo está disponible en Windows 10/11.".to_owned())
        }
    }

    /// Active capture sample rate in Hz (`48_000`).
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        #[cfg(target_os = "windows")]
        {
            self.inner.sample_rate()
        }
        #[cfg(not(target_os = "windows"))]
        {
            48_000
        }
    }

    /// Active capture channel count (`2` Stereo or `6`/`8` surround).
    #[must_use]
    pub const fn channels(&self) -> usize {
        #[cfg(target_os = "windows")]
        {
            self.inner.channels()
        }
        #[cfg(not(target_os = "windows"))]
        {
            2
        }
    }
}

#[cfg(test)]
mod codec_negotiation_tests {
    use super::*;

    #[test]
    fn negotiates_av1_to_hevc_for_rtx2060_and_h264_for_legacy_gpus() {
        let rx7800_caps = CODEC_CAP_H264 | CODEC_CAP_HEVC | CODEC_CAP_AV1;
        let rtx2060_caps = CODEC_CAP_H264 | CODEC_CAP_HEVC;
        let legacy_caps = CODEC_CAP_H264;

        // RX 7900 XT -> RX 7800 XT: stays on AV1 HW!
        assert_eq!(
            negotiate_common_codec(VideoCodecId::Av1, rx7800_caps),
            VideoCodecId::Av1
        );
        // RX 7900 XT -> RX 7800 XT + RTX 2060: auto-negotiates down to HEVC HW!
        assert_eq!(
            negotiate_common_codec(VideoCodecId::Av1, rx7800_caps & rtx2060_caps),
            VideoCodecId::Hevc
        );
        // Any legacy GPU without HEVC HW: auto-negotiates down to H.264 HW!
        assert_eq!(
            negotiate_common_codec(VideoCodecId::Av1, rtx2060_caps & legacy_caps),
            VideoCodecId::H264
        );
        assert_eq!(
            negotiate_common_codec(VideoCodecId::Hevc, legacy_caps),
            VideoCodecId::H264
        );
    }

    #[test]
    fn quality_vs_speed_scales_monotonically_faster_at_higher_fps() {
        let q24 = quality_vs_speed_for_fps(24);
        let q30 = quality_vs_speed_for_fps(30);
        let q60 = quality_vs_speed_for_fps(60);
        let q90 = quality_vs_speed_for_fps(90);
        let q120 = quality_vs_speed_for_fps(120);
        assert!(q24 > q30 && q30 > q60 && q60 > q90 && q90 > q120);
        assert!(q120 <= 10, "120 FPS preset must be ultra-fast");
        assert!(q24 >= 70, "24 FPS preset must prioritize superior visual quality");
    }
}
