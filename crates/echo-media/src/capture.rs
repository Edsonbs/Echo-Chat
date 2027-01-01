//! Native OS webcam enumeration & capture (`nokhwa`), strictly Zero-Copy GPU hardware screen share
//! capture + AV1/HEVC/H.264 encoding (`echo-hwcodec` DXGI Desktop Duplication + GPU Cursor Shader +
//! D3D11 VideoProcessor + Media Foundation Hardware MFTs for AMD AMF, NVIDIA NVENC, Intel QSV),
//! automatic P2P codec capability negotiation, and zero-drop background hardware video decoding.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use echo_hwcodec::{
    align_encode_dimensions, detect_gpu_hardware_info, dismiss_incoming_call_notification,
    drain_desktop_notification_actions, drain_windows_ime_commits, enable_windows_emoji_ime,
    enumerate_monitors, local_decoder_capability_mask, negotiate_common_codec,
    pack_wire_video_frame, pack_wire_video_frame_ex, parse_wire_video_frame,
    quality_vs_speed_for_fps, show_desktop_notification, show_desktop_notification_rich,
    show_incoming_call_notification, sleep_precise, supported_codec_options,
    update_windows_ime_caret_position, DesktopNotificationAction, GpuHardwareInfo, GpuVendor,
    MonitorDisplayInfo, PreviewRequest, VideoCodecId, CODEC_CAP_AV1, CODEC_CAP_H264,
    CODEC_CAP_HEVC, MAX_STREAM_BITRATE_MBPS,
};
use echo_hwcodec::{HwEncodedPacket, HwScreenPipeline, HwVideoDecoder};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, RgbaImage};
use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::{ApiBackend, CameraIndex, RequestedFormat, RequestedFormatType};
use nokhwa::Camera;
use tracing::{info, warn};

/// Callback type invoked directly from the hardware encoder thread as soon as a compressed
/// wire video packet is ready for E2EE P2P UDP transmission (zero UI-thread latency!).
pub type EncodedPacketSink = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// Callback queried by the screen encoder worker to check whether any remote peer is actively watching.
/// When this returns `false`, hardware video encoding & upload are skipped completely to save GPU & bandwidth!
pub type WatchersCheckFn = Arc<dyn Fn() -> bool + Send + Sync>;

/// Callback returning the common hardware-decoder capability bitmask (`CODEC_CAP_*`) across ALL
/// active remote viewers so AV1 streams automatically step down to HEVC/H.264 when a viewer lacks AV1 HW decode.
pub type WatcherCapsFn = Arc<dyn Fn() -> u8 + Send + Sync>;

/// Callback invoked by the remote video decoder when it needs a fresh IDR keyframe (`failed_codec = 0`)
/// or needs the broadcaster to step down from an unsupported codec (`failed_codec = codec as u8`).
pub type PliRequestSink = Arc<dyn Fn(&str, u8) + Send + Sync>;

/// Detected hardware webcam available on the host OS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebcamDeviceInfo {
    /// Zero-based OS camera index.
    pub index: u32,
    /// Friendly camera device name.
    pub name: String,
}

/// Captured webcam frame ready for local GPU preview (`rgba`) and direct P2P UDP send (`jpeg`).
#[derive(Debug, Clone)]
pub struct CapturedVideoFrame {
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Packed `RGBA8` pixels for `iced::widget::image::Handle::from_rgba`.
    pub rgba: Vec<u8>,
    /// Encoded frame bytes for encrypted P2P UDP transmission.
    pub jpeg: Vec<u8>,
}

/// Queries the OS for attached webcams without opening any camera stream.
#[must_use]
pub fn list_available_webcams() -> Vec<WebcamDeviceInfo> {
    let Ok(devices) = nokhwa::query(ApiBackend::Auto) else {
        return Vec::new();
    };
    devices
        .into_iter()
        .enumerate()
        .map(|(i, info)| {
            let idx = match info.index() {
                CameraIndex::Index(n) => *n,
                CameraIndex::String(_) => u32::try_from(i).unwrap_or(0),
            };
            WebcamDeviceInfo {
                index: idx,
                name: info.human_name(),
            }
        })
        .collect()
}

/// Enumerates all connected desktop monitors with their exact native resolution and refresh rate (Hz).
#[must_use]
pub fn list_available_monitors() -> Vec<MonitorDisplayInfo> {
    let dxgi = enumerate_monitors();
    if !dxgi.is_empty() {
        return dxgi;
    }

    if let Ok(mut monitors) = xcap::Monitor::all() {
        monitors.sort_by_key(|m| (!m.is_primary(), m.x(), m.y()));
        let mapped: Vec<MonitorDisplayInfo> = monitors
            .into_iter()
            .enumerate()
            .filter_map(|(idx, m)| {
                let w = m.width();
                let h = m.height();
                if w == 0 || h == 0 {
                    return None;
                }
                Some(MonitorDisplayInfo {
                    index: idx,
                    name: format!("Monitor {}", idx + 1),
                    device_name: m.name().to_owned(),
                    width: w,
                    height: h,
                    refresh_rate_hz: 60,
                    is_primary: m.is_primary() || idx == 0,
                })
            })
            .collect();
        if !mapped.is_empty() {
            return mapped;
        }
    }

    vec![MonitorDisplayInfo {
        index: 0,
        name: "Monitor 1".to_owned(),
        device_name: "DISPLAY1".to_owned(),
        width: 1920,
        height: 1080,
        refresh_rate_hz: 60,
        is_primary: true,
    }]
}

/// Detects the primary OS monitor's native width and height (prefers zero-stall DXGI, falls back to `xcap`).
#[must_use]
pub fn detect_primary_monitor_resolution() -> Option<(u32, u32)> {
    if let Some(first) = list_available_monitors().into_iter().next() {
        if first.width > 0 && first.height > 0 {
            return Some((first.width, first.height));
        }
    }
    None
}

/// Decodes a remote P2P JPEG frame safely into `(width, height, rgba_bytes)`.
#[must_use]
pub fn decode_jpeg_to_rgba(jpeg_bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let img = image::load_from_memory(jpeg_bytes).ok()?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Some((w, h, rgba.into_raw()))
}

/// Background worker capturing crisp HD frames from a user-selected webcam.
pub struct WebcamCaptureHandle {
    running: Arc<AtomicBool>,
    latest: Arc<Mutex<Option<CapturedVideoFrame>>>,
}

impl WebcamCaptureHandle {
    /// Opens camera `camera_index` and begins capturing crisp HD frames on a dedicated background thread.
    ///
    /// # Errors
    ///
    /// Returns an error if the worker thread cannot be spawned.
    pub fn start(camera_index: u32) -> Result<Self, String> {
        let running = Arc::new(AtomicBool::new(true));
        let latest = Arc::new(Mutex::new(None));
        let r_clone = Arc::clone(&running);
        let l_clone = Arc::clone(&latest);

        std::thread::Builder::new()
            .name(format!("echo-webcam-{camera_index}"))
            .spawn(move || webcam_worker_loop(camera_index, &r_clone, &l_clone))
            .map_err(|e| format!("No se pudo iniciar hilo de webcam: {e}"))?;

        Ok(Self { running, latest })
    }

    /// Takes the most recent captured webcam frame, if a new one is ready.
    #[must_use]
    pub fn take_latest_frame(&self) -> Option<CapturedVideoFrame> {
        self.latest.lock().ok().and_then(|mut g| g.take())
    }

    /// Stops webcam capture and releases the OS camera device.
    pub fn stop(&self) {
        self.running.store(false, Ordering::Relaxed);
    }
}

impl Drop for WebcamCaptureHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn webcam_worker_loop(
    camera_index: u32,
    running: &AtomicBool,
    latest: &Mutex<Option<CapturedVideoFrame>>,
) {
    let requested =
        RequestedFormat::new::<RgbFormat>(RequestedFormatType::AbsoluteHighestFrameRate);
    let Ok(mut camera) = Camera::new(CameraIndex::Index(camera_index), requested) else {
        warn!(camera_index, "Could not initialize selected webcam");
        return;
    };
    if let Err(err) = camera.open_stream() {
        warn!(camera_index, error = %err, "Could not open webcam stream");
        return;
    }
    info!(camera_index, "HD webcam stream opened");

    let frame_interval = Duration::from_millis(33);
    while running.load(Ordering::Relaxed) {
        let tick_start = Instant::now();
        if let Ok(buf) = camera.frame() {
            if let Ok(rgb) = buf.decode_image::<RgbFormat>() {
                let dyn_img = DynamicImage::ImageRgb8(rgb);
                let resized = if dyn_img.width() > 1280 || dyn_img.height() > 720 {
                    dyn_img.resize(1280, 720, FilterType::Triangle)
                } else {
                    dyn_img
                };
                if let Some(frame) = encode_dynamic_frame(&resized, 82) {
                    if let Ok(mut guard) = latest.lock() {
                        *guard = Some(frame);
                    }
                }
            }
        }
        if let Some(rem) = frame_interval.checked_sub(tick_start.elapsed()) {
            sleep_precise(rem);
        }
    }

    let _ = camera.stop_stream();
    info!(camera_index, "Webcam stream stopped and released");
}

const PREVIEW_MODE_OFF: u32 = 0;
const PREVIEW_MODE_TILE: u32 = 1;
const PREVIEW_MODE_FULLSCREEN: u32 = 2;

/// Live screen-share capture & hardware encoder telemetry for the optional technical overlay.
#[derive(Debug, Clone, Default)]
pub struct ScreenCaptureTelemetry {
    /// Exact hardware-aligned encoded width in pixels (e.g. `3392` or `3440`).
    pub encoded_width: u32,
    /// Exact hardware-aligned encoded height in pixels (e.g. `1408` or `1440`).
    pub encoded_height: u32,
    /// Desktop frames captured per second (DXGI).
    pub capture_fps: u32,
    /// Frames encoded & emitted per second by the GPU ASIC.
    pub encoded_fps: u32,
    /// Exponentially smoothed hardware encode time per frame in milliseconds.
    pub avg_encode_ms: f32,
    /// Active hardware backend & codec label (e.g. `"HW GPU AMD AMF/VCN • AV1 (Zero-Copy VRAM)"`).
    pub backend_label: String,
}

/// Live remote video decoder telemetry per broadcaster user ID.
#[derive(Debug, Clone, Default)]
pub struct RemoteDecodeTelemetry {
    /// Decoded video width in pixels.
    pub width: u32,
    /// Decoded video height in pixels.
    pub height: u32,
    /// Active incoming codec display name (`"AV1"`, `"H.265 (HEVC)"`, `"H.264"`).
    pub codec_name: String,
    /// `true` when decoding on dedicated GPU D3D11/DXVA hardware; `false` for CPU software fallback.
    pub is_hardware_decode: bool,
    /// Live decoded frames per second.
    pub decoded_fps: u32,
}

/// Callback invoked when the hardware encoder swaps/resets so P2P can clear stale TX NACK cache.
pub type StreamResetSink = Arc<dyn Fn() + Send + Sync>;

/// Callback queried once per second by the screen encoder worker to adapt live bitrate (Mbps)
/// smoothly under network congestion (e.g. voice-first AIMD backoff) without rebuilding the MFT.
pub type CongestionBitrateFn = Arc<dyn Fn(u32) -> u32 + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
struct LiveScreenConfig {
    monitor_index: usize,
    target_w: u32,
    target_h: u32,
    fps: u32,
    bitrate_mbps: u32,
    preferred_codec: VideoCodecId,
}

/// Zero-copy GPU-accelerated screen capture & hardware AV1/HEVC/H.264 encoder pipeline
/// (`DXGI Desktop Duplication` -> `GPU Cursor Shader` -> `D3D11 VideoProcessor` -> `AMD AMF / NVIDIA NVENC / Intel QSV`),
/// with Discord-style single-thread live reconfiguration (zero overlapping DXGI/NVENC sessions)
/// and automatic live P2P codec negotiation when viewers lack hardware AV1 decoding.
pub struct ScreenCaptureHandle {
    running: Arc<AtomicBool>,
    live_config: Arc<Mutex<LiveScreenConfig>>,
    config_rev: Arc<AtomicU64>,
    latest_preview: Arc<Mutex<Option<(u32, u32, Vec<u8>)>>>,
    packet_sink: Arc<Mutex<Option<EncodedPacketSink>>>,
    preview_sink: Arc<Mutex<Option<EncodedPacketSink>>>,
    has_watchers: Arc<Mutex<Option<WatchersCheckFn>>>,
    watcher_caps: Arc<Mutex<Option<WatcherCapsFn>>>,
    stream_reset_sink: Arc<Mutex<Option<StreamResetSink>>>,
    congestion_bitrate_fn: Arc<Mutex<Option<CongestionBitrateFn>>>,
    measured_fps: Arc<AtomicU32>,
    capture_fps: Arc<AtomicU32>,
    encoded_fps: Arc<AtomicU32>,
    avg_encode_ms_x100: Arc<AtomicU32>,
    preview_mode: Arc<AtomicU32>,
    force_keyframe: Arc<AtomicBool>,
    force_remote_preview: Arc<AtomicBool>,
    backend_label: Arc<Mutex<String>>,
    encoded_dims: Arc<Mutex<(u32, u32)>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl ScreenCaptureHandle {
    /// Starts capturing the selected monitor using strictly Zero-Copy GPU hardware acceleration,
    /// honoring resolution, FPS (`24..=120`), bitrate (`6..=32 Mbps`), and preferred codec with
    /// automatic codec capability negotiation for remote viewers.
    ///
    /// # Errors
    ///
    /// Returns an error if the worker thread cannot be spawned.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        monitor_index: usize,
        target_w: u32,
        target_h: u32,
        fps: u32,
        bitrate_mbps: u32,
        preferred_codec: &str,
        initial_sink: Option<EncodedPacketSink>,
        initial_preview_sink: Option<EncodedPacketSink>,
        initial_watchers_check: Option<WatchersCheckFn>,
        initial_watcher_caps: Option<WatcherCapsFn>,
    ) -> Result<Self, String> {
        let running = Arc::new(AtomicBool::new(true));
        let clamped_fps = fps.clamp(24, 120);
        let codec_id = VideoCodecId::from_name(preferred_codec);
        let live_config = Arc::new(Mutex::new(LiveScreenConfig {
            monitor_index,
            target_w,
            target_h,
            fps: clamped_fps,
            bitrate_mbps: bitrate_mbps.clamp(2, MAX_STREAM_BITRATE_MBPS),
            preferred_codec: codec_id,
        }));
        let config_rev = Arc::new(AtomicU64::new(0));
        let latest_preview = Arc::new(Mutex::new(None));
        let packet_sink = Arc::new(Mutex::new(initial_sink));
        let preview_sink = Arc::new(Mutex::new(initial_preview_sink));
        let has_watchers = Arc::new(Mutex::new(initial_watchers_check));
        let watcher_caps = Arc::new(Mutex::new(initial_watcher_caps));
        let stream_reset_sink: Arc<Mutex<Option<StreamResetSink>>> = Arc::new(Mutex::new(None));
        let congestion_bitrate_fn: Arc<Mutex<Option<CongestionBitrateFn>>> =
            Arc::new(Mutex::new(None));
        let measured_fps = Arc::new(AtomicU32::new(clamped_fps));
        let capture_fps = Arc::new(AtomicU32::new(0));
        let encoded_fps = Arc::new(AtomicU32::new(0));
        let avg_encode_ms_x100 = Arc::new(AtomicU32::new(0));
        let preview_mode = Arc::new(AtomicU32::new(PREVIEW_MODE_TILE));
        let force_keyframe = Arc::new(AtomicBool::new(true));
        let force_remote_preview = Arc::new(AtomicBool::new(true));
        let backend_label = Arc::new(Mutex::new(format!(
            "Iniciando ({})...",
            codec_id.display_name()
        )));
        let encoded_dims = Arc::new(Mutex::new((target_w, target_h)));

        let r_c = Arc::clone(&running);
        let cfg_c = Arc::clone(&live_config);
        let rev_c = Arc::clone(&config_rev);
        let p_c = Arc::clone(&latest_preview);
        let s_c = Arc::clone(&packet_sink);
        let ps_c = Arc::clone(&preview_sink);
        let w_c = Arc::clone(&has_watchers);
        let wc_c = Arc::clone(&watcher_caps);
        let sr_c = Arc::clone(&stream_reset_sink);
        let cb_c = Arc::clone(&congestion_bitrate_fn);
        let fps_c = Arc::clone(&measured_fps);
        let cfps_c = Arc::clone(&capture_fps);
        let efps_c = Arc::clone(&encoded_fps);
        let ems_c = Arc::clone(&avg_encode_ms_x100);
        let pm_c = Arc::clone(&preview_mode);
        let kf_c = Arc::clone(&force_keyframe);
        let frp_c = Arc::clone(&force_remote_preview);
        let lbl_c = Arc::clone(&backend_label);
        let dims_c = Arc::clone(&encoded_dims);

        let worker_handle = std::thread::Builder::new()
            .name("echo-hw-screen".to_owned())
            .spawn(move || {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_screen_share_worker(
                        &cfg_c,
                        &rev_c,
                        &r_c,
                        &p_c,
                        &s_c,
                        &ps_c,
                        &w_c,
                        &wc_c,
                        &sr_c,
                        &cb_c,
                        &fps_c,
                        &cfps_c,
                        &efps_c,
                        &ems_c,
                        &pm_c,
                        &kf_c,
                        &frp_c,
                        &lbl_c,
                        &dims_c,
                    );
                }));
                if res.is_err() {
                    warn!("Screen share worker caught an unexpected panic safely without crashing app");
                    r_c.store(false, Ordering::Relaxed);
                }
            })
            .map_err(|e| format!("No se pudo iniciar hilo de captura de pantalla: {e}"))?;

        Ok(Self {
            running,
            live_config,
            config_rev,
            latest_preview,
            packet_sink,
            preview_sink,
            has_watchers,
            watcher_caps,
            stream_reset_sink,
            congestion_bitrate_fn,
            measured_fps,
            capture_fps,
            encoded_fps,
            avg_encode_ms_x100,
            preview_mode,
            force_keyframe,
            force_remote_preview,
            backend_label,
            encoded_dims,
            worker: Mutex::new(Some(worker_handle)),
        })
    }

    /// Updates screen-share resolution, FPS, bitrate, codec, or monitor **live in-place** on the
    /// single dedicated GPU capture thread — NEVER spawns overlapping threads or overlapping NVENC/DXGI sessions!
    pub fn update_config(
        &self,
        monitor_index: usize,
        target_w: u32,
        target_h: u32,
        fps: u32,
        bitrate_mbps: u32,
        preferred_codec: &str,
    ) {
        let next = LiveScreenConfig {
            monitor_index,
            target_w,
            target_h,
            fps: fps.clamp(24, 120),
            bitrate_mbps: bitrate_mbps.clamp(2, MAX_STREAM_BITRATE_MBPS),
            preferred_codec: VideoCodecId::from_name(preferred_codec),
        };
        let mut changed = false;
        if let Ok(mut g) = self.live_config.lock() {
            if *g != next {
                *g = next;
                changed = true;
            }
        }
        if changed {
            self.config_rev.fetch_add(1, Ordering::Release);
            self.force_keyframe.store(true, Ordering::Relaxed);
        }
    }

    /// Wires a callback invoked whenever the encoder resets/rebuilds so P2P clears stale TX NACK cache.
    pub fn set_stream_reset_callback(&self, cb: Option<StreamResetSink>) {
        if let Ok(mut g) = self.stream_reset_sink.lock() {
            *g = cb;
        }
    }

    /// Wires a live congestion-control bitrate callback queried once per second so the hardware
    /// encoder smoothly backs off under router/ISP loss without tearing down the MFT or forcing IDRs.
    pub fn set_congestion_bitrate_fn(&self, cb: Option<CongestionBitrateFn>) {
        if let Ok(mut g) = self.congestion_bitrate_fn.lock() {
            *g = cb;
        }
    }

    /// Updates whether Echo needs a local UI preview (`Off` when gaming/unfocused = 0% preview cost!).
    pub fn set_preview_mode(&self, req: PreviewRequest) {
        let code = match req {
            PreviewRequest::Off => PREVIEW_MODE_OFF,
            PreviewRequest::Tile { .. } => PREVIEW_MODE_TILE,
            PreviewRequest::Fullscreen { .. } => PREVIEW_MODE_FULLSCREEN,
        };
        self.preview_mode.store(code, Ordering::Relaxed);
    }

    /// Attaches or detaches the live E2EE P2P packet sink directly on the encoder thread.
    pub fn set_packet_sink(&self, sink: Option<EncodedPacketSink>) {
        if let Ok(mut g) = self.packet_sink.lock() {
            *g = sink;
        }
        self.force_keyframe.store(true, Ordering::Relaxed);
    }

    /// Attaches or detaches the lightweight remote preview thumbnail sink, watchers check, & codec caps callback.
    pub fn set_preview_transport(
        &self,
        preview_sink: Option<EncodedPacketSink>,
        watchers_check: Option<WatchersCheckFn>,
        watcher_caps: Option<WatcherCapsFn>,
    ) {
        if let Ok(mut g) = self.preview_sink.lock() {
            *g = preview_sink;
        }
        if let Ok(mut g) = self.has_watchers.lock() {
            *g = watchers_check;
        }
        if let Ok(mut g) = self.watcher_caps.lock() {
            *g = watcher_caps;
        }
        self.force_remote_preview.store(true, Ordering::Relaxed);
    }

    /// Requests an immediate keyframe (IDR) on the next encoded frame (e.g. on PLI or new viewer).
    pub fn request_keyframe(&self) {
        self.force_keyframe.store(true, Ordering::Relaxed);
    }

    /// Returns a lock-free `Arc<AtomicBool>` handle so P2P RX can trigger an immediate IDR keyframe
    /// directly from `echo-p2p-rx` without waiting for the UI thread!
    #[must_use]
    pub fn keyframe_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.force_keyframe)
    }

    /// Requests an immediate lightweight preview JPEG refresh for newly joined call peers.
    pub fn request_preview_refresh(&self) {
        self.force_remote_preview.store(true, Ordering::Relaxed);
    }

    /// Takes the latest lightweight GPU-scaled local preview frame, if ready.
    #[must_use]
    pub fn take_latest_preview(&self) -> Option<(u32, u32, Vec<u8>)> {
        self.latest_preview.lock().ok().and_then(|mut g| g.take())
    }

    /// Returns the live measured encoding/capture framerate in FPS.
    #[must_use]
    pub fn measured_fps(&self) -> u32 {
        self.measured_fps.load(Ordering::Relaxed)
    }

    /// Returns the active GPU hardware backend badge.
    #[must_use]
    pub fn active_backend_label(&self) -> String {
        self.backend_label
            .lock()
            .map_or_else(|_| "HW GPU".to_owned(), |g| g.clone())
    }

    /// Returns the actual encoded resolution `(width, height)`.
    #[must_use]
    pub fn encoded_dimensions(&self) -> (u32, u32) {
        self.encoded_dims
            .lock()
            .map_or((1920, 1080), |g| *g)
    }

    /// Returns a live snapshot of capture FPS, encoded FPS, encode time (ms), and aligned dimensions.
    #[must_use]
    pub fn telemetry(&self) -> ScreenCaptureTelemetry {
        let (w, h) = self.encoded_dimensions();
        ScreenCaptureTelemetry {
            encoded_width: w,
            encoded_height: h,
            capture_fps: self.capture_fps.load(Ordering::Relaxed),
            encoded_fps: self.encoded_fps.load(Ordering::Relaxed),
            avg_encode_ms: self.avg_encode_ms_x100.load(Ordering::Relaxed) as f32 / 100.0,
            backend_label: self.active_backend_label(),
        }
    }

    /// Signals the worker thread to stop and waits synchronously for clean DXGI/NVENC/AMF teardown
    /// so starting a new capture session immediately afterward NEVER collides with a dying thread.
    pub fn stop(&self) {
        self.running.store(false, Ordering::Release);
        if let Ok(mut g) = self.worker.lock() {
            if let Some(jh) = g.take() {
                let _ = jh.join();
            }
        }
    }
}

impl Drop for ScreenCaptureHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn encode_rgba_preview_jpeg(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || rgba.len() < (width as usize) * (height as usize) * 4 {
        return None;
    }
    let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for px in rgba.chunks_exact(4) {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    let mut jpeg = Vec::with_capacity(48_000);
    let mut cursor = Cursor::new(&mut jpeg);
    let mut enc = JpegEncoder::new_with_quality(&mut cursor, 72);
    enc.encode(&rgb, width, height, image::ExtendedColorType::Rgb8)
        .ok()?;
    Some(jpeg)
}

const REMOTE_PREVIEW_REFRESH_INTERVAL: Duration = Duration::from_secs(300);

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn run_screen_share_worker(
    live_config: &Mutex<LiveScreenConfig>,
    config_rev: &AtomicU64,
    running: &AtomicBool,
    latest_preview: &Mutex<Option<(u32, u32, Vec<u8>)>>,
    packet_sink: &Mutex<Option<EncodedPacketSink>>,
    preview_sink: &Mutex<Option<EncodedPacketSink>>,
    has_watchers: &Mutex<Option<WatchersCheckFn>>,
    watcher_caps: &Mutex<Option<WatcherCapsFn>>,
    stream_reset_sink: &Mutex<Option<StreamResetSink>>,
    congestion_bitrate_fn: &Mutex<Option<CongestionBitrateFn>>,
    measured_fps: &AtomicU32,
    capture_fps: &AtomicU32,
    encoded_fps: &AtomicU32,
    avg_encode_ms_x100: &AtomicU32,
    preview_mode: &AtomicU32,
    force_keyframe: &AtomicBool,
    force_remote_preview: &AtomicBool,
    backend_label: &Mutex<String>,
    encoded_dims: &Mutex<(u32, u32)>,
) {
    let read_cfg = || -> LiveScreenConfig {
        live_config
            .lock()
            .map_or_else(
                |_| LiveScreenConfig {
                    monitor_index: 0,
                    target_w: 1920,
                    target_h: 1080,
                    fps: 60,
                    bitrate_mbps: 12,
                    preferred_codec: VideoCodecId::H264,
                },
                |g| g.clone(),
            )
    };
    let notify_stream_reset = || {
        if let Ok(g) = stream_reset_sink.lock() {
            if let Some(ref cb) = *g {
                cb();
            }
        }
    };
    let query_effective_codec = |preferred: VideoCodecId| -> VideoCodecId {
        let common_caps = watcher_caps
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .map_or(0xFF, |f| f());
        negotiate_common_codec(preferred, common_caps)
    };

    let mut applied_rev = config_rev.load(Ordering::Acquire);
    let mut cfg = read_cfg();

    // Outer loop allows seamless live switching between Hardware GPU <-> CPU(Software) and
    // clean automatic self-healing if a monitor is switched or GPU driver resets (TDR).
    while running.load(Ordering::Acquire) {
        if cfg.preferred_codec == VideoCodecId::Jpeg {
            if let Ok(mut g) = backend_label.lock() {
                *g = "CPU (Software)".to_owned();
            }
            notify_stream_reset();
            cpu_fallback_screen_loop(
                &cfg,
                config_rev,
                applied_rev,
                running,
                latest_preview,
                packet_sink,
                preview_sink,
                has_watchers,
                measured_fps,
                preview_mode,
                force_remote_preview,
            );
            applied_rev = config_rev.load(Ordering::Acquire);
            cfg = read_cfg();
            continue;
        }

        let mut active_requested_codec = query_effective_codec(cfg.preferred_codec);
        let init_res = HwScreenPipeline::new(
            cfg.monitor_index,
            cfg.target_w,
            cfg.target_h,
            cfg.fps,
            cfg.bitrate_mbps,
            active_requested_codec,
        );

        let Ok(mut hw_pipe) = init_res else {
            if let Err(hw_err) = init_res {
                warn!(error = %hw_err, "Hardware DXGI/MF pipeline unavailable; falling back to optimized CPU capture");
            }
            if let Ok(mut g) = backend_label.lock() {
                *g = "CPU (Software)".to_owned();
            }
            notify_stream_reset();
            cpu_fallback_screen_loop(
                &cfg,
                config_rev,
                applied_rev,
                running,
                latest_preview,
                packet_sink,
                preview_sink,
                has_watchers,
                measured_fps,
                preview_mode,
                force_remote_preview,
            );
            applied_rev = config_rev.load(Ordering::Acquire);
            cfg = read_cfg();
            continue;
        };

        let update_badges = |pipe: &HwScreenPipeline,
                             req_codec: VideoCodecId,
                             cur_cfg: &LiveScreenConfig| {
            let base = pipe.active_backend_label();
            let label = if req_codec != cur_cfg.preferred_codec {
                format!("{base} • Auto-compat")
            } else {
                base.to_owned()
            };
            let dims = pipe.encoded_dimensions();
            if let Ok(mut g) = backend_label.lock() {
                *g = label.clone();
            }
            if let Ok(mut g) = encoded_dims.lock() {
                *g = dims;
            }
            info!(
                backend = %label,
                width = dims.0,
                height = dims.1,
                fps = cur_cfg.fps,
                bitrate_mbps = cur_cfg.bitrate_mbps,
                "Active strictly Zero-Copy GPU screen share pipeline configured"
            );
        };

        notify_stream_reset();
        update_badges(&hw_pipe, active_requested_codec, &cfg);

        let mut frame_period = Duration::from_nanos(1_000_000_000 / u64::from(cfg.fps.max(1)));
        let mut next_deadline = Instant::now();
        let mut fps_window = Instant::now();
        let mut frames_this_sec = 0_u32;
        let mut active_motion_ticks = 0_u32;
        let mut last_preview_at = Instant::now() - Duration::from_secs(1);
        let mut last_remote_preview_at: Option<Instant> = None;
        let mut pending_stream_reset = true;
        let mut consecutive_step_errors = 0_u32;
        let mut need_full_reopen = false;
        let mut applied_live_bitrate_mbps = cfg.bitrate_mbps;

        while running.load(Ordering::Acquire) {
            // 1. Check for Discord-style live user config changes (FPS, bitrate, res, codec, monitor)
            //    strictly serialized on THIS single thread — ZERO overlapping DXGI/NVENC sessions!
            let latest_rev = config_rev.load(Ordering::Acquire);
            if latest_rev != applied_rev {
                let next_cfg = read_cfg();
                applied_rev = latest_rev;

                // Switching to CPU mode or changing physical monitor requires dropping old DXGI first!
                if next_cfg.preferred_codec == VideoCodecId::Jpeg
                    || next_cfg.monitor_index != cfg.monitor_index
                {
                    info!(
                        old_mon = cfg.monitor_index,
                        new_mon = next_cfg.monitor_index,
                        new_codec = next_cfg.preferred_codec.display_name(),
                        "Switching monitor or backend cleanly (releasing old DXGI/MFT first)"
                    );
                    cfg = next_cfg;
                    need_full_reopen = true;
                    break;
                }

                let desired_codec = query_effective_codec(next_cfg.preferred_codec);
                // Always perform a single clean GPU-fenced in-place encoder rebuild on commit so
                // bitrate, FPS, QualityVsSpeed preset, resolution, and codec ALL take real effect
                // on every vendor driver (NVENC / AMF / QSV) without ever being silently ignored!
                notify_stream_reset();
                match hw_pipe.reconfigure_encoder_in_place(
                    next_cfg.target_w,
                    next_cfg.target_h,
                    next_cfg.fps,
                    next_cfg.bitrate_mbps,
                    desired_codec,
                ) {
                    Ok(()) => {
                        cfg = next_cfg;
                        applied_live_bitrate_mbps = cfg.bitrate_mbps;
                        active_requested_codec = desired_codec;
                        frame_period =
                            Duration::from_nanos(1_000_000_000 / u64::from(cfg.fps.max(1)));
                        next_deadline = Instant::now();
                        pending_stream_reset = true;
                        hw_pipe.request_keyframe();
                        update_badges(&hw_pipe, active_requested_codec, &cfg);
                    }
                    Err(err) => {
                        warn!(error = %err, "In-place encoder reconfig failed; triggering clean full reopen");
                        cfg = next_cfg;
                        need_full_reopen = true;
                        break;
                    }
                }
            }

            let watchers_active = has_watchers
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .is_some_and(|check| check());

            // 2. Automatic P2P codec capability negotiation (e.g. RTX 2060 joins AV1 stream):
            //    Uses safe in-place single-session encoder swap (ZERO overlapping DXGI/MFT!)
            if watchers_active {
                let desired_codec = query_effective_codec(cfg.preferred_codec);
                if desired_codec != active_requested_codec {
                    info!(
                        from = active_requested_codec.display_name(),
                        to = desired_codec.display_name(),
                        "Hot-switching hardware screen encoder in-place to match viewers' GPU decode caps"
                    );
                    notify_stream_reset();
                    match hw_pipe.reconfigure_encoder_in_place(
                        cfg.target_w,
                        cfg.target_h,
                        cfg.fps,
                        cfg.bitrate_mbps,
                        desired_codec,
                    ) {
                        Ok(()) => {
                            active_requested_codec = desired_codec;
                            applied_live_bitrate_mbps = cfg.bitrate_mbps;
                            pending_stream_reset = true;
                            hw_pipe.request_keyframe();
                            update_badges(&hw_pipe, active_requested_codec, &cfg);
                            next_deadline = Instant::now();
                        }
                        Err(err) => {
                            warn!(error = %err, "In-place codec hot-switch failed; reopening pipeline cleanly");
                            need_full_reopen = true;
                            break;
                        }
                    }
                }
            }

            if force_keyframe.swap(false, Ordering::Relaxed) {
                hw_pipe.request_keyframe();
            }

            let preview_sink_opt = preview_sink.lock().ok().and_then(|g| g.clone());
            let want_remote_preview = preview_sink_opt.is_some()
                && (last_remote_preview_at.is_none()
                    || force_remote_preview.load(Ordering::Relaxed)
                    || last_remote_preview_at
                        .is_some_and(|t| t.elapsed() >= REMOTE_PREVIEW_REFRESH_INTERVAL));

            let pmode = preview_mode.load(Ordering::Relaxed);
            let mut preview_req = match pmode {
                PREVIEW_MODE_TILE => {
                    if last_preview_at.elapsed() >= Duration::from_millis(42) {
                        last_preview_at = Instant::now();
                        PreviewRequest::Tile { max_w: 640 }
                    } else {
                        PreviewRequest::Off
                    }
                }
                PREVIEW_MODE_FULLSCREEN => {
                    if last_preview_at.elapsed() >= Duration::from_millis(16) {
                        last_preview_at = Instant::now();
                        PreviewRequest::Fullscreen {
                            max_w: cfg.target_w.max(1920),
                        }
                    } else {
                        PreviewRequest::Off
                    }
                }
                _ => PreviewRequest::Off,
            };
            if want_remote_preview && matches!(preview_req, PreviewRequest::Off) {
                preview_req = PreviewRequest::Tile { max_w: 800 };
            }

            let sink_opt = packet_sink.lock().ok().and_then(|g| g.clone());
            let encode_now = watchers_active && sink_opt.is_some();

            // Brief DXGI wait keeps fresh desktop updates snappy while exact frame pacing below
            // strictly enforces 24 / 30 / 60 / 90 / 120 FPS to ±0.5 FPS!
            // At 24/30 FPS (33–42 ms frame budget), a slightly longer 6 ms wait catches fresh
            // cinema/video presents cleanly without risking an entire missed frame period.
            let wait_ms = if cfg.fps <= 30 {
                6
            } else if cfg.fps >= 90 {
                1
            } else {
                2
            };

            match hw_pipe.capture_and_encode_step(wait_ms, encode_now, preview_req) {
                Ok(step) => {
                    consecutive_step_errors = 0;
                    if step.desktop_updated {
                        active_motion_ticks += 1;
                    }
                    if let Some(prev) = step.preview {
                        if want_remote_preview {
                            if let Some(ref psink) = preview_sink_opt {
                                if let Some(jpeg) =
                                    encode_rgba_preview_jpeg(prev.width, prev.height, &prev.rgba)
                                {
                                    psink(&jpeg);
                                    last_remote_preview_at = Some(Instant::now());
                                    force_remote_preview.store(false, Ordering::Relaxed);
                                }
                            }
                        }
                        if pmode != PREVIEW_MODE_OFF {
                            if let Ok(mut g) = latest_preview.lock() {
                                *g = Some((prev.width, prev.height, prev.rgba));
                            }
                        }
                    }

                    if !step.encoded_packets.is_empty() {
                        for pkt in step.encoded_packets {
                            // Immediately after an encoder reset/reconfig, gate stray pre-IDR P-frames
                            // and flag the first clean IDR with `stream_reset = true` so receivers flush DPB!
                            if pending_stream_reset && !pkt.is_keyframe {
                                continue;
                            }
                            let mark_reset = pending_stream_reset && pkt.is_keyframe;
                            if mark_reset {
                                pending_stream_reset = false;
                            }
                            frames_this_sec += 1;
                            if let Some(ref sink) = sink_opt {
                                let wire = pack_wire_video_frame_ex(&pkt, mark_reset);
                                sink(&wire);
                            }
                        }
                    }
                }
                Err(err) => {
                    consecutive_step_errors = consecutive_step_errors.saturating_add(1);
                    warn!(
                        error = %err,
                        consecutive = consecutive_step_errors,
                        "Hardware capture/encode step failed transiently"
                    );
                    if consecutive_step_errors >= 3 {
                        warn!("Rebuilding hardware screen pipeline cleanly after repeated GPU errors");
                        need_full_reopen = true;
                        break;
                    }
                    sleep_precise(Duration::from_millis(16));
                }
            }

            if fps_window.elapsed() >= Duration::from_secs(1) {
                let reported = if encode_now {
                    if active_motion_ticks >= 4 {
                        frames_this_sec
                    } else {
                        // Static desktop power-saving heartbeat active
                        cfg.fps
                    }
                } else {
                    cfg.fps
                };
                measured_fps.store(reported, Ordering::Relaxed);
                capture_fps.store(active_motion_ticks, Ordering::Relaxed);
                encoded_fps.store(frames_this_sec, Ordering::Relaxed);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let enc_ms_x100 =
                    (hw_pipe.avg_encode_ms().clamp(0.0, 999.9) * 100.0).round() as u32;
                avg_encode_ms_x100.store(enc_ms_x100, Ordering::Relaxed);
                frames_this_sec = 0;
                active_motion_ticks = 0;
                fps_window = Instant::now();

                // Voice-first AIMD live bitrate adaptation (zero MFT rebuild, zero forced IDR!)
                if encode_now {
                    let eff_br = congestion_bitrate_fn
                        .lock()
                        .ok()
                        .and_then(|g| g.clone())
                        .map_or(cfg.bitrate_mbps, |cb| cb(cfg.bitrate_mbps));
                    if eff_br != applied_live_bitrate_mbps
                        && hw_pipe.set_live_bitrate_fast(eff_br).is_ok()
                    {
                        applied_live_bitrate_mbps = eff_br;
                    }
                }
            }

            // Exact sub-millisecond Waitable-Timer FPS pacing:
            // Loops in <= 8 ms interruptible slices UNTIL `Instant::now() >= next_deadline` so
            // 24 / 30 / 60 / 90 / 120 FPS are strictly enforced. NEVER break early on
            // `force_keyframe` (doing so turned repeated PLIs into a 200+ FPS / 200+ Mbps IDR storm!);
            // the requested IDR is cleanly emitted on the very next scheduled frame tick!
            next_deadline += frame_period;
            let now_after = Instant::now();
            if next_deadline + frame_period < now_after {
                next_deadline = now_after;
            } else {
                while running.load(Ordering::Acquire) {
                    if config_rev.load(Ordering::Acquire) != applied_rev {
                        next_deadline = Instant::now();
                        break;
                    }
                    let cur = Instant::now();
                    let Some(rem) = next_deadline.checked_duration_since(cur) else {
                        break;
                    };
                    if rem <= Duration::from_micros(350) {
                        break;
                    }
                    let sleep_slice = (rem - Duration::from_micros(200)).min(Duration::from_millis(8));
                    sleep_precise(sleep_slice);
                }
            }
        }

        // Explicitly drop old `HwScreenPipeline` (runs `IMFShutdown` + DXGI release) strictly BEFORE
        // opening any replacement monitor/backend session!
        drop(hw_pipe);
        if need_full_reopen && running.load(Ordering::Acquire) {
            sleep_precise(Duration::from_millis(25));
        }
    }
    info!("Stopped zero-copy GPU screen share loop cleanly");
}

/// Optimized CPU fallback ONLY used on non-Windows OSes or when user selects `CPU (Software)`.
/// Exits cleanly as soon as `config_rev` changes so live reconfiguration works identically.
#[allow(clippy::too_many_arguments)]
fn cpu_fallback_screen_loop(
    cfg: &LiveScreenConfig,
    config_rev: &AtomicU64,
    applied_rev: u64,
    running: &AtomicBool,
    latest_preview: &Mutex<Option<(u32, u32, Vec<u8>)>>,
    packet_sink: &Mutex<Option<EncodedPacketSink>>,
    preview_sink: &Mutex<Option<EncodedPacketSink>>,
    has_watchers: &Mutex<Option<WatchersCheckFn>>,
    measured_fps: &AtomicU32,
    preview_mode: &AtomicU32,
    force_remote_preview: &AtomicBool,
) {
    let Ok(mut monitors) = xcap::Monitor::all() else {
        sleep_precise(Duration::from_millis(150));
        return;
    };
    monitors.sort_by_key(|m| (!m.is_primary(), m.x(), m.y()));
    let chosen_idx = if cfg.monitor_index < monitors.len() {
        cfg.monitor_index
    } else {
        0
    };
    let Some(monitor) = monitors.into_iter().nth(chosen_idx) else {
        sleep_precise(Duration::from_millis(150));
        return;
    };

    let mon_w = monitor.width().max(640);
    let mon_h = monitor.height().max(360);
    let req_w = cfg.target_w.clamp(640, mon_w);
    let req_h = cfg.target_h.clamp(360, mon_h);
    let interval = Duration::from_nanos(1_000_000_000 / u64::from(cfg.fps.min(60).max(1)));
    let jpeg_q = u8::try_from((58 + cfg.bitrate_mbps * 2).clamp(60, 88)).unwrap_or(76);

    let mut fps_window = Instant::now();
    let mut frames_this_sec = 0_u32;
    let mut last_remote_preview_at: Option<Instant> = None;

    while running.load(Ordering::Acquire) && config_rev.load(Ordering::Acquire) == applied_rev {
        let tick = Instant::now();
        let watchers_active = has_watchers
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .is_some_and(|check| check());
        let pmode = preview_mode.load(Ordering::Relaxed);
        let preview_sink_opt = preview_sink.lock().ok().and_then(|g| g.clone());
        let want_remote_preview = preview_sink_opt.is_some()
            && (last_remote_preview_at.is_none()
                || force_remote_preview.load(Ordering::Relaxed)
                || last_remote_preview_at
                    .is_some_and(|t| t.elapsed() >= REMOTE_PREVIEW_REFRESH_INTERVAL));

        if watchers_active || pmode != PREVIEW_MODE_OFF || want_remote_preview {
            if let Ok(raw_img) = monitor.capture_image() {
                let (nw, nh) = raw_img.dimensions();
                let final_rgba: RgbaImage = if nw == req_w && nh == req_h {
                    raw_img
                } else {
                    DynamicImage::ImageRgba8(raw_img)
                        .resize_exact(req_w, req_h, FilterType::Nearest)
                        .to_rgba8()
                };

                let (fw, fh) = final_rgba.dimensions();
                if want_remote_preview {
                    if let Some(ref psink) = preview_sink_opt {
                        let preview_img = if fw > 800 {
                            let ph = ((u64::from(fh) * 800) / u64::from(fw.max(1))) as u32;
                            DynamicImage::ImageRgba8(final_rgba.clone())
                                .resize_exact(800, ph.max(90), FilterType::Triangle)
                                .to_rgba8()
                        } else {
                            final_rgba.clone()
                        };
                        let (pw, ph) = preview_img.dimensions();
                        if let Some(jpeg) = encode_rgba_preview_jpeg(pw, ph, preview_img.as_raw()) {
                            psink(&jpeg);
                            last_remote_preview_at = Some(Instant::now());
                            force_remote_preview.store(false, Ordering::Relaxed);
                        }
                    }
                }

                if watchers_active {
                    let sink_opt = packet_sink.lock().ok().and_then(|g| g.clone());
                    if let Some(sink) = sink_opt {
                        let raw = final_rgba.as_raw();
                        let mut rgb = Vec::with_capacity((raw.len() / 4) * 3);
                        for px in raw.chunks_exact(4) {
                            rgb.push(px[0]);
                            rgb.push(px[1]);
                            rgb.push(px[2]);
                        }
                        let mut jpeg = Vec::with_capacity(96_000);
                        let mut cursor = Cursor::new(&mut jpeg);
                        let mut enc = JpegEncoder::new_with_quality(&mut cursor, jpeg_q);
                        if enc
                            .encode(&rgb, fw, fh, image::ExtendedColorType::Rgb8)
                            .is_ok()
                        {
                            let pkt = HwEncodedPacket {
                                codec: VideoCodecId::Jpeg,
                                width: fw,
                                height: fh,
                                is_keyframe: true,
                                data: jpeg,
                            };
                            let wire = pack_wire_video_frame(&pkt);
                            sink(&wire);
                        }
                    }
                }

                if pmode != PREVIEW_MODE_OFF {
                    if let Ok(mut g) = latest_preview.lock() {
                        *g = Some((fw, fh, final_rgba.into_raw()));
                    }
                }

                frames_this_sec += 1;
                if fps_window.elapsed() >= Duration::from_secs(1) {
                    measured_fps.store(frames_this_sec, Ordering::Relaxed);
                    frames_this_sec = 0;
                    fps_window = Instant::now();
                }
            }
        }
        if let Some(rem) = interval.checked_sub(tick.elapsed()) {
            sleep_precise(rem.min(Duration::from_millis(16)));
        }
    }
}

/// Decoded remote video frame ready for zero-copy `iced_image::Handle` creation on UI thread.
#[derive(Debug, Clone)]
pub struct DecodedRemoteFrame {
    /// Remote sender user ID.
    pub user_id: String,
    /// `true` for screen share, `false` for webcam.
    pub is_screen: bool,
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Packed `RGBA8` pixels.
    pub rgba: Vec<u8>,
}

struct WebcamDecodeJob {
    user_id: String,
    wire_bytes: Vec<u8>,
}

struct ScreenStreamWorker {
    tx: mpsc::SyncSender<Vec<u8>>,
    max_out_width: Arc<AtomicU32>,
    awaiting_kf: Arc<AtomicBool>,
    last_overflow_pli: Mutex<Option<Instant>>,
}

struct DecoderEntry {
    decoder: HwVideoDecoder,
    expected_w: u32,
    expected_h: u32,
}

/// Parallel per-stream background hardware video decoder manager (`AV1`/`HEVC`/`H.264` + webcam JPEG).
///
/// Spawns **one independent OS thread + D3D11/DXVA hardware decoder per active remote screen stream**,
/// guaranteeing watching 2–5 simultaneous 120 FPS streams NEVER degrades any stream's frame rate,
/// with adaptive GPU mosaic scaling, throttled PLI recovery, and a silent-stall codec fallback watchdog.
#[derive(Clone)]
pub struct RemoteVideoDecoderHandle {
    screen_workers: Arc<Mutex<HashMap<String, ScreenStreamWorker>>>,
    desired_max_widths: Arc<Mutex<HashMap<String, u32>>>,
    webcam_tx: mpsc::SyncSender<WebcamDecodeJob>,
    latest_outputs: Arc<Mutex<HashMap<(String, bool), DecodedRemoteFrame>>>,
    stream_stats: Arc<Mutex<HashMap<String, RemoteDecodeTelemetry>>>,
    pli_sink: Arc<Mutex<Option<PliRequestSink>>>,
}

impl RemoteVideoDecoderHandle {
    /// Initializes the parallel remote hardware video decoder manager and spawns the webcam worker.
    #[must_use]
    pub fn spawn() -> Self {
        let (webcam_tx, webcam_rx) = mpsc::sync_channel::<WebcamDecodeJob>(16);
        let latest_outputs = Arc::new(Mutex::new(HashMap::new()));
        let stream_stats = Arc::new(Mutex::new(HashMap::new()));
        let pli_sink: Arc<Mutex<Option<PliRequestSink>>> = Arc::new(Mutex::new(None));

        let cam_out = Arc::clone(&latest_outputs);
        let _ = std::thread::Builder::new()
            .name("echo-cam-decode".to_owned())
            .spawn(move || {
                while let Ok(job) = webcam_rx.recv() {
                    let Some(parsed) = parse_wire_video_frame(&job.wire_bytes) else {
                        continue;
                    };
                    if let Some((w, h, rgba)) = decode_jpeg_to_rgba(parsed.payload) {
                        if let Ok(mut guard) = cam_out.lock() {
                            guard.insert(
                                (job.user_id.clone(), false),
                                DecodedRemoteFrame {
                                    user_id: job.user_id,
                                    is_screen: false,
                                    width: w,
                                    height: h,
                                    rgba,
                                },
                            );
                        }
                    }
                }
            });

        Self {
            screen_workers: Arc::new(Mutex::new(HashMap::new())),
            desired_max_widths: Arc::new(Mutex::new(HashMap::new())),
            webcam_tx,
            latest_outputs,
            stream_stats,
            pli_sink,
        }
    }

    /// Sets the adaptive GPU output width cap for `user_id`'s screen stream:
    /// - `0` = native full resolution (fullscreen viewer)
    /// - `1280` = mosaic tile (1–2 active streams)
    /// - `960` = multi-stream mosaic tile (3+ active streams)
    pub fn set_stream_max_width(&self, user_id: &str, max_width: u32) {
        if let Ok(mut widths) = self.desired_max_widths.lock() {
            widths.insert(user_id.to_owned(), max_width);
        }
        if let Ok(workers) = self.screen_workers.lock() {
            if let Some(worker) = workers.get(user_id) {
                worker.max_out_width.store(max_width, Ordering::Relaxed);
            }
        }
    }

    /// Returns live decode telemetry (`codec`, `HW vs SW`, `decoded_fps`, resolution) for `user_id`'s screen share.
    #[must_use]
    pub fn stream_telemetry(&self, user_id: &str) -> Option<RemoteDecodeTelemetry> {
        self.stream_stats
            .lock()
            .ok()
            .and_then(|g| g.get(user_id).cloned())
    }

    /// Returns a snapshot of live decode telemetry for all active remote screen-share streams.
    #[must_use]
    pub fn all_stream_telemetry(&self) -> HashMap<String, RemoteDecodeTelemetry> {
        self.stream_stats
            .lock()
            .map_or_else(|_| HashMap::new(), |g| g.clone())
    }

    /// Wires a direct PLI callback into `P2pMediaSession::send_screen_pli` so decoder stalls or
    /// unsupported codecs trigger immediate IDR / codec step-down from the broadcaster.
    pub fn set_pli_sink(&self, sink: Option<PliRequestSink>) {
        if let Ok(mut g) = self.pli_sink.lock() {
            *g = sink;
        }
    }

    /// Lazily spawns a dedicated OS thread & hardware decoder for `user_id`'s screen stream, or
    /// returns the existing worker's channel handle.
    fn get_or_spawn_screen_worker(
        &self,
        user_id: &str,
    ) -> Option<(mpsc::SyncSender<Vec<u8>>, Arc<AtomicBool>, bool)> {
        let mut workers = self.screen_workers.lock().ok()?;
        if let Some(existing) = workers.get(user_id) {
            return Some((
                existing.tx.clone(),
                Arc::clone(&existing.awaiting_kf),
                false,
            ));
        }

        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(24);
        let initial_max_w = self
            .desired_max_widths
            .lock()
            .ok()
            .and_then(|m| m.get(user_id).copied())
            .unwrap_or(0);
        let max_out_width = Arc::new(AtomicU32::new(initial_max_w));
        let awaiting_kf = Arc::new(AtomicBool::new(false));

        let uid_thread = user_id.to_owned();
        let out_c = Arc::clone(&self.latest_outputs);
        let stats_c = Arc::clone(&self.stream_stats);
        let pli_c = Arc::clone(&self.pli_sink);
        let mw_c = Arc::clone(&max_out_width);
        let akf_c = Arc::clone(&awaiting_kf);

        let short_uid: String = user_id.chars().take(10).collect();
        let _ = std::thread::Builder::new()
            .name(format!("echo-hw-dec-{short_uid}"))
            .spawn(move || {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    screen_stream_decoder_loop(
                        &uid_thread,
                        &rx,
                        &out_c,
                        &stats_c,
                        &pli_c,
                        &mw_c,
                        &akf_c,
                    );
                }));
                if res.is_err() {
                    warn!("Per-stream remote video decoder caught unexpected panic safely");
                }
            });

        let tx_ret = tx.clone();
        let akf_ret = Arc::clone(&awaiting_kf);
        workers.insert(
            user_id.to_owned(),
            ScreenStreamWorker {
                tx,
                max_out_width,
                awaiting_kf,
                last_overflow_pli: Mutex::new(None),
            },
        );
        Some((tx_ret, akf_ret, true))
    }

    /// Enqueues an incoming remote wire video packet onto that stream's dedicated hardware decoder
    /// thread without blocking `echo-p2p-rx`.
    pub fn submit_packet(&self, user_id: String, is_screen: bool, wire_bytes: Vec<u8>) {
        if !is_screen {
            let _ = self.webcam_tx.try_send(WebcamDecodeJob {
                user_id,
                wire_bytes,
            });
            return;
        }

        let Some((tx, awaiting_kf, _)) = self.get_or_spawn_screen_worker(&user_id) else {
            return;
        };

        if awaiting_kf.load(Ordering::Acquire) {
            let is_kf = parse_wire_video_frame(&wire_bytes).is_some_and(|p| p.is_keyframe);
            if is_kf {
                awaiting_kf.store(false, Ordering::Release);
            } else {
                return;
            }
        }

        if tx.try_send(wire_bytes).is_err() {
            awaiting_kf.store(true, Ordering::Release);
            // Throttle overflow PLI to at most once every 600 ms per stream (zero PLI storms!)
            let should_pli = self
                .screen_workers
                .lock()
                .ok()
                .and_then(|workers| {
                    workers.get(&user_id).map(|w| {
                        if let Ok(mut last) = w.last_overflow_pli.lock() {
                            let ok = last.map_or(true, |t| t.elapsed() >= Duration::from_millis(600));
                            if ok {
                                *last = Some(Instant::now());
                            }
                            ok
                        } else {
                            false
                        }
                    })
                })
                .unwrap_or(false);
            if should_pli {
                if let Ok(g) = self.pli_sink.lock() {
                    if let Some(ref sink) = *g {
                        sink(&user_id, 0);
                    }
                }
            }
        }
    }

    /// Drains the latest decoded RGBA frame per `(user_id, is_screen)` stream.
    #[must_use]
    pub fn drain_decoded(&self) -> Vec<DecodedRemoteFrame> {
        let Ok(mut guard) = self.latest_outputs.lock() else {
            return Vec::new();
        };
        guard.drain().map(|(_, f)| f).collect()
    }

    /// Cleanly shuts down and frees the dedicated hardware decoder thread & DXVA/VRAM resources
    /// for `user_id`'s screen stream when stopping or restarting viewing.
    pub fn reset_screen_stream(&self, user_id: &str) {
        if let Ok(mut workers) = self.screen_workers.lock() {
            // Dropping the worker's SyncSender unblocks `rx.recv()` and cleanly exits its thread!
            workers.remove(user_id);
        }
        if let Ok(mut widths) = self.desired_max_widths.lock() {
            widths.remove(user_id);
        }
        if let Ok(mut out) = self.latest_outputs.lock() {
            out.remove(&(user_id.to_owned(), true));
        }
        if let Ok(mut stats) = self.stream_stats.lock() {
            stats.remove(user_id);
        }
    }
}

impl std::fmt::Debug for RemoteVideoDecoderHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteVideoDecoderHandle(..)")
    }
}

fn screen_stream_decoder_loop(
    user_id: &str,
    rx: &mpsc::Receiver<Vec<u8>>,
    outputs: &Mutex<HashMap<(String, bool), DecodedRemoteFrame>>,
    stream_stats: &Mutex<HashMap<String, RemoteDecodeTelemetry>>,
    pli_sink: &Mutex<Option<PliRequestSink>>,
    max_out_width: &AtomicU32,
    awaiting_kf: &AtomicBool,
) {
    let mut decoder_entry: Option<DecoderEntry> = None;
    let mut last_pli_at: Option<Instant> = None;
    let mut consecutive_decode_fails: u32 = 0;
    let mut packets_since_last_frame: u32 = 0;
    let mut first_unproduced_at: Option<Instant> = None;
    let mut fps_window = Instant::now();
    let mut fps_frames: u32 = 0;
    let mut fps_last: u32 = 0;

    let mut emit_pli = |failed_codec_id: u8, min_interval_ms: u64| {
        let should = failed_codec_id != 0
            || last_pli_at.map_or(true, |t| t.elapsed() >= Duration::from_millis(min_interval_ms));
        if should {
            last_pli_at = Some(Instant::now());
            if let Ok(g) = pli_sink.lock() {
                if let Some(ref sink) = *g {
                    sink(user_id, failed_codec_id);
                }
            }
        }
    };

    while let Ok(wire_bytes) = rx.recv() {
        let Some(parsed) = parse_wire_video_frame(&wire_bytes) else {
            continue;
        };

        let mut is_hw_dec = false;
        let decoded_opt = match parsed.codec {
            VideoCodecId::Jpeg => decode_jpeg_to_rgba(parsed.payload),
            VideoCodecId::H264 | VideoCodecId::Hevc | VideoCodecId::Av1 => {
                let w = parsed.width.max(640);
                let h = parsed.height.max(360);
                let needs_new = decoder_entry.as_ref().map_or(true, |entry| {
                    entry.decoder.codec() != parsed.codec
                        || (parsed.is_keyframe
                            && (entry.expected_w != w || entry.expected_h != h))
                });
                if needs_new {
                    if !parsed.is_keyframe {
                        awaiting_kf.store(true, Ordering::Release);
                        emit_pli(0, 500);
                        continue;
                    }
                    // Explicitly shut down & release old DXVA decoder MFT strictly BEFORE opening replacement!
                    decoder_entry = None;
                    packets_since_last_frame = 0;
                    first_unproduced_at = None;
                    match HwVideoDecoder::new(parsed.codec, w, h) {
                        Ok(d) => {
                            decoder_entry = Some(DecoderEntry {
                                decoder: d,
                                expected_w: w,
                                expected_h: h,
                            });
                        }
                        Err(err) => {
                            warn!(
                                user = %user_id,
                                codec = parsed.codec.display_name(),
                                error = %err,
                                "Failed to init remote video decoder; requesting codec step-down via PLI"
                            );
                            emit_pli(parsed.codec as u8, 1000);
                        }
                    }
                } else if parsed.stream_reset && parsed.is_keyframe {
                    // Broadcaster cleanly live-reconfigured FPS/bitrate/encoder at the same codec & resolution:
                    // flush stale DPB reference frames BEFORE feeding the fresh IDR so ZERO artifacts appear!
                    if let Some(ref mut entry) = decoder_entry {
                        entry.decoder.flush_for_discontinuity();
                    }
                }

                let mut decode_failed = false;
                let max_w = max_out_width.load(Ordering::Relaxed);
                let decoded = decoder_entry
                    .as_mut()
                    .and_then(|entry| {
                        is_hw_dec = entry.decoder.is_hardware_accelerated();
                        match entry.decoder.decode_packet_scaled(parsed.payload, max_w) {
                            Ok(frame_opt) => frame_opt,
                            Err(err) => {
                                warn!(
                                    user = %user_id,
                                    codec = parsed.codec.display_name(),
                                    error = %err,
                                    "Remote video decoder hit stream error; gating P-frames & requesting IDR"
                                );
                                decode_failed = true;
                                None
                            }
                        }
                    })
                    .map(|(dw, dh, rgba)| {
                        // Only crop macroblock padding when decoding at native resolution (`max_w == 0`).
                        let target_w = if max_w == 0 && parsed.width >= 64 && parsed.width < dw {
                            parsed.width
                        } else {
                            dw
                        };
                        let target_h = if max_w == 0 && parsed.height >= 64 && parsed.height < dh {
                            parsed.height
                        } else {
                            dh
                        };
                        if target_w == dw && target_h == dh {
                            (dw, dh, rgba)
                        } else {
                            let cropped = crop_rgba(
                                &rgba,
                                dw as usize,
                                dh as usize,
                                target_w as usize,
                                target_h as usize,
                            );
                            (target_w, target_h, cropped)
                        }
                    });

                if decode_failed {
                    consecutive_decode_fails = consecutive_decode_fails.saturating_add(1);
                    let step_down_codec = if consecutive_decode_fails >= 3
                        && matches!(parsed.codec, VideoCodecId::Av1 | VideoCodecId::Hevc)
                    {
                        warn!(
                            user = %user_id,
                            codec = parsed.codec.display_name(),
                            "Repeated runtime decode failures; stepping broadcaster down to compatible codec"
                        );
                        consecutive_decode_fails = 0;
                        decoder_entry = None;
                        parsed.codec as u8
                    } else {
                        0
                    };
                    awaiting_kf.store(true, Ordering::Release);
                    emit_pli(step_down_codec, 500);
                } else if decoded.is_none() && decoder_entry.is_some() {
                    // Silent-stall watchdog: catches broken/unlicensed Windows Store AV1/HEVC MFTs
                    // that return `Ok(None)` forever without throwing an explicit error!
                    packets_since_last_frame = packets_since_last_frame.saturating_add(1);
                    let since = *first_unproduced_at.get_or_insert_with(Instant::now);
                    if packets_since_last_frame >= 15
                        && since.elapsed() >= Duration::from_millis(2_200)
                    {
                        packets_since_last_frame = 0;
                        first_unproduced_at = None;
                        if matches!(parsed.codec, VideoCodecId::Av1 | VideoCodecId::Hevc) {
                            warn!(
                                user = %user_id,
                                codec = parsed.codec.display_name(),
                                "Remote decoder silently stalled (0 frames produced); stepping broadcaster down via PLI"
                            );
                            decoder_entry = None;
                            awaiting_kf.store(true, Ordering::Release);
                            emit_pli(parsed.codec as u8, 500);
                        } else {
                            warn!(
                                user = %user_id,
                                codec = parsed.codec.display_name(),
                                "H.264 decoder stalled silently; recreating decoder & requesting IDR"
                            );
                            decoder_entry = None;
                            awaiting_kf.store(true, Ordering::Release);
                            emit_pli(0, 500);
                        }
                    }
                }
                decoded
            }
        };

        if let Some((w, h, rgba)) = decoded_opt {
            consecutive_decode_fails = 0;
            packets_since_last_frame = 0;
            first_unproduced_at = None;

            fps_frames = fps_frames.saturating_add(1);
            if fps_window.elapsed() >= Duration::from_secs(1) {
                fps_last = fps_frames;
                fps_frames = 0;
                fps_window = Instant::now();
            }
            let live_fps = if fps_last > 0 { fps_last } else { fps_frames };
            let reported_w = if parsed.width >= 64 { parsed.width } else { w };
            let reported_h = if parsed.height >= 64 { parsed.height } else { h };
            if let Ok(mut st) = stream_stats.lock() {
                st.insert(
                    user_id.to_owned(),
                    RemoteDecodeTelemetry {
                        width: reported_w,
                        height: reported_h,
                        codec_name: parsed.codec.display_name().to_owned(),
                        is_hardware_decode: is_hw_dec,
                        decoded_fps: live_fps,
                    },
                );
            }
            if let Ok(mut guard) = outputs.lock() {
                guard.insert(
                    (user_id.to_owned(), true),
                    DecodedRemoteFrame {
                        user_id: user_id.to_owned(),
                        is_screen: true,
                        width: w,
                        height: h,
                        rgba,
                    },
                );
            }
        }
    }
}

fn crop_rgba(src: &[u8], src_w: usize, src_h: usize, dst_w: usize, dst_h: usize) -> Vec<u8> {
    let cw = dst_w.min(src_w);
    let ch = dst_h.min(src_h);
    let mut out = vec![255_u8; cw * ch * 4];
    let src_stride = src_w * 4;
    let dst_stride = cw * 4;
    for y in 0..ch {
        let s0 = y * src_stride;
        let d0 = y * dst_stride;
        if s0 + dst_stride <= src.len() {
            out[d0..d0 + dst_stride].copy_from_slice(&src[s0..s0 + dst_stride]);
        }
    }
    out
}

fn encode_dynamic_frame(img: &DynamicImage, jpeg_quality: u8) -> Option<CapturedVideoFrame> {
    let rgba_img = img.to_rgba8();
    let (w, h) = rgba_img.dimensions();
    let rgb_img = img.to_rgb8();

    let mut jpeg = Vec::with_capacity(65_536);
    let mut cursor = Cursor::new(&mut jpeg);
    let mut encoder = JpegEncoder::new_with_quality(&mut cursor, jpeg_quality);
    encoder.encode_image(&rgb_img).ok()?;

    Some(CapturedVideoFrame {
        width: w,
        height: h,
        rgba: rgba_img.into_raw(),
        jpeg,
    })
}
