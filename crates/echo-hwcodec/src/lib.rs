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
mod win_dxgi_mf;
#[cfg(target_os = "windows")]
mod win_ime;
#[cfg(target_os = "windows")]
mod win_notify;

/// Wire-protocol magic byte distinguishing Echo hardware-coded video frames from raw legacy JPEGs.
pub const ECHO_VIDEO_MAGIC: u8 = 0xEC;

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

/// Summary of the primary GPU adapter and available hardware video encoders.
#[derive(Debug, Clone)]
pub struct GpuHardwareInfo {
    /// Real DXGI adapter description (e.g. `"AMD Radeon RX 7900 XT"`).
    pub adapter_name: String,
    /// Detected GPU vendor.
    pub vendor: GpuVendor,
    /// Hardware video encoders reported by Windows Media Foundation on this GPU.
    pub supported_hw_encoders: Vec<VideoCodecId>,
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
    let mut out = Vec::with_capacity(7 + pkt.data.len());
    out.push(ECHO_VIDEO_MAGIC);
    out.push(pkt.codec as u8);
    out.push(u8::from(pkt.is_keyframe));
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
        let width = u32::from(u16::from_le_bytes([bytes[3], bytes[4]]));
        let height = u32::from(u16::from_le_bytes([bytes[5], bytes[6]]));
        return Some(ParsedWireVideoFrame {
            codec,
            is_keyframe,
            width,
            height,
            payload: &bytes[7..],
        });
    }
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        return Some(ParsedWireVideoFrame {
            codec: VideoCodecId::Jpeg,
            is_keyframe: true,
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

/// Shows a native Windows desktop notification via `Shell_NotifyIconW`. No-op on non-Windows.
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

    /// Feeds one compressed bitstream packet and returns the latest decoded `(width, height, rgba8)` frame, if ready.
    ///
    /// # Errors
    ///
    /// Returns an error if the decoder enters an unrecoverable state.
    pub fn decode_packet(&mut self, data: &[u8]) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
        #[cfg(target_os = "windows")]
        {
            self.inner.decode_packet(data)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = data;
            Ok(None)
        }
    }
}
