//! Native OS webcam enumeration & capture (`nokhwa`), zero-copy GPU hardware screen share
//! capture + AV1/HEVC/H.264 encoding (`echo-hwcodec` DXGI Desktop Duplication + D3D11 VideoProcessor
//! + Media Foundation Hardware MFTs for AMD AMF, NVIDIA NVENC, Intel QSV), and background hardware
//! video decoding for remote P2P streams.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

pub use echo_hwcodec::{
    detect_gpu_hardware_info, drain_windows_ime_commits, enable_windows_emoji_ime,
    enumerate_monitors, pack_wire_video_frame, parse_wire_video_frame, show_desktop_notification,
    supported_codec_options, update_windows_ime_caret_position, GpuHardwareInfo, GpuVendor,
    MonitorDisplayInfo, PreviewRequest, VideoCodecId,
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
///
/// Uses zero-stall DXGI + Win32 `EnumDisplaySettingsW` on Windows, falling back to `xcap` on other OSes.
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

    let frame_interval = Duration::from_millis(33); // 30 FPS crisp HD webcam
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
            std::thread::sleep(rem);
        }
    }

    let _ = camera.stop_stream();
    info!(camera_index, "Webcam stream stopped and released");
}

/// Preview intensity mode stored in an `AtomicU32`:
/// - `0` = Off (Echo hidden/unfocused behind a game -> 0% preview CPU/GPU overhead!)
/// - `1` = Tile (Lightweight GPU-downscaled preview for call room tile at max 24 FPS)
/// - `2` = Fullscreen (Crisp GPU-scaled preview for fullscreen self-view)
const PREVIEW_MODE_OFF: u32 = 0;
const PREVIEW_MODE_TILE: u32 = 1;
const PREVIEW_MODE_FULLSCREEN: u32 = 2;

/// Zero-copy GPU-accelerated screen capture & hardware AV1/HEVC/H.264 encoder pipeline
/// (`DXGI Desktop Duplication` -> `D3D11 VideoProcessor` -> `AMD AMF / NVIDIA NVENC / Intel QSV`),
/// with automatic graceful fallback to optimized CPU encoding only if no GPU encoder is available.
pub struct ScreenCaptureHandle {
    running: Arc<AtomicBool>,
    latest_preview: Arc<Mutex<Option<(u32, u32, Vec<u8>)>>>,
    packet_sink: Arc<Mutex<Option<EncodedPacketSink>>>,
    preview_sink: Arc<Mutex<Option<EncodedPacketSink>>>,
    has_watchers: Arc<Mutex<Option<WatchersCheckFn>>>,
    measured_fps: Arc<AtomicU32>,
    preview_mode: Arc<AtomicU32>,
    force_keyframe: Arc<AtomicBool>,
    force_remote_preview: Arc<AtomicBool>,
    backend_label: Arc<Mutex<String>>,
    encoded_dims: Arc<Mutex<(u32, u32)>>,
}

impl ScreenCaptureHandle {
    /// Starts capturing the selected monitor using zero-copy GPU hardware acceleration (`DXGI + HW MFT`),
    /// honoring the user's exact monitor, resolution, FPS (`24..=120`), bitrate (`6..=32 Mbps`), and codec (`AV1`/`H.265 (HEVC)`/`H.264`/`CPU (Software)`).
    ///
    /// Live hardware encoding & network transmission are gated by `has_watchers` so zero GPU/bandwidth
    /// is wasted while nobody is actively watching, while `preview_sink` emits a lightweight JPEG preview
    /// on start (and every 5 minutes) for remote peers' blurred opt-in tile.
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
    ) -> Result<Self, String> {
        let running = Arc::new(AtomicBool::new(true));
        let latest_preview = Arc::new(Mutex::new(None));
        let packet_sink = Arc::new(Mutex::new(initial_sink));
        let preview_sink = Arc::new(Mutex::new(initial_preview_sink));
        let has_watchers = Arc::new(Mutex::new(initial_watchers_check));
        let clamped_fps = fps.clamp(24, 120);
        let measured_fps = Arc::new(AtomicU32::new(clamped_fps));
        let preview_mode = Arc::new(AtomicU32::new(PREVIEW_MODE_TILE));
        let force_keyframe = Arc::new(AtomicBool::new(true));
        let force_remote_preview = Arc::new(AtomicBool::new(true));
        let codec_id = VideoCodecId::from_name(preferred_codec);
        let backend_label = Arc::new(Mutex::new(format!(
            "Iniciando ({})...",
            codec_id.display_name()
        )));
        let encoded_dims = Arc::new(Mutex::new((target_w, target_h)));

        let r_c = Arc::clone(&running);
        let p_c = Arc::clone(&latest_preview);
        let s_c = Arc::clone(&packet_sink);
        let ps_c = Arc::clone(&preview_sink);
        let w_c = Arc::clone(&has_watchers);
        let fps_c = Arc::clone(&measured_fps);
        let pm_c = Arc::clone(&preview_mode);
        let kf_c = Arc::clone(&force_keyframe);
        let frp_c = Arc::clone(&force_remote_preview);
        let lbl_c = Arc::clone(&backend_label);
        let dims_c = Arc::clone(&encoded_dims);

        std::thread::Builder::new()
            .name("echo-hw-screen".to_owned())
            .spawn(move || {
                run_screen_share_worker(
                    monitor_index,
                    target_w,
                    target_h,
                    clamped_fps,
                    bitrate_mbps,
                    codec_id,
                    &r_c,
                    &p_c,
                    &s_c,
                    &ps_c,
                    &w_c,
                    &fps_c,
                    &pm_c,
                    &kf_c,
                    &frp_c,
                    &lbl_c,
                    &dims_c,
                );
            })
            .map_err(|e| format!("No se pudo iniciar hilo de captura de pantalla: {e}"))?;

        Ok(Self {
            running,
            latest_preview,
            packet_sink,
            preview_sink,
            has_watchers,
            measured_fps,
            preview_mode,
            force_keyframe,
            force_remote_preview,
            backend_label,
            encoded_dims,
        })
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

    /// Attaches or detaches the lightweight remote preview thumbnail sink & active-watchers check.
    pub fn set_preview_transport(
        &self,
        preview_sink: Option<EncodedPacketSink>,
        watchers_check: Option<WatchersCheckFn>,
    ) {
        if let Ok(mut g) = self.preview_sink.lock() {
            *g = preview_sink;
        }
        if let Ok(mut g) = self.has_watchers.lock() {
            *g = watchers_check;
        }
        self.force_remote_preview.store(true, Ordering::Relaxed);
    }

    /// Requests an immediate keyframe (IDR) on the next encoded frame (e.g. when a peer starts watching).
    pub fn request_keyframe(&self) {
        self.force_keyframe.store(true, Ordering::Relaxed);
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

    /// Returns the active GPU hardware backend badge (e.g. `"HW GPU AMD AMF/VCN • AV1 (Zero-Copy VRAM)"`).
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

    /// Stops screen capture and hardware encoder cleanly.
    pub fn stop(&self) {
        self.running.store(false, Ordering::Relaxed);
    }
}

impl Drop for ScreenCaptureHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Encodes an RGBA preview frame into a crisp, lightweight JPEG thumbnail (`quality = 72`, ~35-70 KB)
/// for broadcasting to call peers who have not yet clicked the Eye icon to watch live.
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

#[allow(clippy::too_many_arguments)]
fn run_screen_share_worker(
    monitor_index: usize,
    target_w: u32,
    target_h: u32,
    target_fps: u32,
    bitrate_mbps: u32,
    preferred_codec: VideoCodecId,
    running: &AtomicBool,
    latest_preview: &Mutex<Option<(u32, u32, Vec<u8>)>>,
    packet_sink: &Mutex<Option<EncodedPacketSink>>,
    preview_sink: &Mutex<Option<EncodedPacketSink>>,
    has_watchers: &Mutex<Option<WatchersCheckFn>>,
    measured_fps: &AtomicU32,
    preview_mode: &AtomicU32,
    force_keyframe: &AtomicBool,
    force_remote_preview: &AtomicBool,
    backend_label: &Mutex<String>,
    encoded_dims: &Mutex<(u32, u32)>,
) {
    if preferred_codec == VideoCodecId::Jpeg {
        if let Ok(mut g) = backend_label.lock() {
            *g = "CPU (Software)".to_owned();
        }
        cpu_fallback_screen_loop(
            monitor_index,
            target_w,
            target_h,
            target_fps,
            bitrate_mbps,
            running,
            latest_preview,
            packet_sink,
            preview_sink,
            has_watchers,
            measured_fps,
            preview_mode,
            force_remote_preview,
        );
        return;
    }

    match HwScreenPipeline::new(
        monitor_index,
        target_w,
        target_h,
        target_fps,
        bitrate_mbps,
        preferred_codec,
    ) {
        Ok(mut hw_pipe) => {
            let label = hw_pipe.active_backend_label().to_owned();
            let dims = hw_pipe.encoded_dimensions();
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
                fps = target_fps,
                bitrate_mbps,
                "Active zero-copy GPU screen share loop started"
            );

            let frame_period = Duration::from_nanos(1_000_000_000 / u64::from(target_fps));
            let mut next_deadline = Instant::now();
            let mut fps_window = Instant::now();
            let mut frames_this_sec = 0_u32;
            let mut last_preview_at = Instant::now() - Duration::from_secs(1);
            let mut last_remote_preview_at: Option<Instant> = None;

            while running.load(Ordering::Relaxed) {
                if force_keyframe.swap(false, Ordering::Relaxed) {
                    hw_pipe.request_keyframe();
                }

                let watchers_active = has_watchers
                    .lock()
                    .ok()
                    .and_then(|g| g.clone())
                    .is_some_and(|check| check());

                let preview_sink_opt = preview_sink.lock().ok().and_then(|g| g.clone());
                let want_remote_preview = preview_sink_opt.is_some()
                    && (last_remote_preview_at.is_none()
                        || force_remote_preview.load(Ordering::Relaxed)
                        || last_remote_preview_at
                            .is_some_and(|t| t.elapsed() >= REMOTE_PREVIEW_REFRESH_INTERVAL));

                // Decide if Echo UI actually needs a local preview frame right now.
                // When Echo is unfocused (e.g. a fullscreen game in foreground), preview_mode == OFF -> ZERO readback!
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
                                max_w: target_w.max(1920),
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

                // Wait just enough inside DXGI AcquireNextFrame without overshooting our frame deadline
                let now = Instant::now();
                let wait_ms = next_deadline
                    .checked_duration_since(now)
                    .map_or(0, |d| u32::try_from(d.as_millis()).unwrap_or(8).min(8));

                if let Ok(step) = hw_pipe.capture_and_encode_step(wait_ms, encode_now, preview_req)
                {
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
                            frames_this_sec += 1;
                            if let Some(ref sink) = sink_opt {
                                let wire = pack_wire_video_frame(&pkt);
                                sink(&wire);
                            }
                        }
                    } else if !encode_now && step.desktop_updated {
                        frames_this_sec += 1;
                    }
                }

                if fps_window.elapsed() >= Duration::from_secs(1) {
                    measured_fps.store(
                        if encode_now {
                            frames_this_sec
                        } else {
                            target_fps
                        },
                        Ordering::Relaxed,
                    );
                    frames_this_sec = 0;
                    fps_window = Instant::now();
                }

                // High-precision frame pacing (sleep coarse, yield fine)
                next_deadline += frame_period;
                let now_after = Instant::now();
                if next_deadline + frame_period < now_after {
                    // Resync if we fell behind (e.g. UAC / display switch)
                    next_deadline = now_after;
                } else if let Some(rem) = next_deadline.checked_duration_since(now_after) {
                    if rem > Duration::from_millis(2) {
                        std::thread::sleep(rem - Duration::from_millis(1));
                    }
                    while Instant::now() < next_deadline && running.load(Ordering::Relaxed) {
                        std::thread::yield_now();
                    }
                }
            }
            info!("Stopped zero-copy GPU screen share loop");
        }
        Err(hw_err) => {
            warn!(error = %hw_err, "Hardware DXGI/MF pipeline unavailable; falling back to optimized CPU capture");
            if let Ok(mut g) = backend_label.lock() {
                *g = "CPU (Software)".to_owned();
            }
            cpu_fallback_screen_loop(
                monitor_index,
                target_w,
                target_h,
                target_fps,
                bitrate_mbps,
                running,
                latest_preview,
                packet_sink,
                preview_sink,
                has_watchers,
                measured_fps,
                preview_mode,
                force_remote_preview,
            );
        }
    }
}

/// Optimized CPU fallback ONLY used on non-Windows OSes or systems without DXGI/MediaFoundation.
#[allow(clippy::too_many_arguments)]
fn cpu_fallback_screen_loop(
    monitor_index: usize,
    target_w: u32,
    target_h: u32,
    target_fps: u32,
    bitrate_mbps: u32,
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
        return;
    };
    monitors.sort_by_key(|m| (!m.is_primary(), m.x(), m.y()));
    let chosen_idx = if monitor_index < monitors.len() {
        monitor_index
    } else {
        0
    };
    let Some(monitor) = monitors.into_iter().nth(chosen_idx) else {
        return;
    };

    let mon_w = monitor.width().max(640);
    let mon_h = monitor.height().max(360);
    let req_w = target_w.clamp(640, mon_w);
    let req_h = target_h.clamp(360, mon_h);
    let interval = Duration::from_nanos(1_000_000_000 / u64::from(target_fps.min(60)));
    let jpeg_q = u8::try_from((58 + bitrate_mbps * 2).clamp(60, 88)).unwrap_or(76);

    let mut fps_window = Instant::now();
    let mut frames_this_sec = 0_u32;
    let mut last_remote_preview_at: Option<Instant> = None;

    while running.load(Ordering::Relaxed) {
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
                        if enc.encode(&rgb, fw, fh, image::ExtendedColorType::Rgb8).is_ok() {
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
            std::thread::sleep(rem);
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

struct DecodeJob {
    user_id: String,
    is_screen: bool,
    wire_bytes: Vec<u8>,
}

/// Dedicated background worker decoding incoming remote P2P hardware video streams (`AV1`/`HEVC`/`H.264`)
/// and webcam JPEGs completely off the UI thread so the UI never stutters.
pub struct RemoteVideoDecoderHandle {
    tx: mpsc::SyncSender<DecodeJob>,
    latest_outputs: Arc<Mutex<HashMap<(String, bool), DecodedRemoteFrame>>>,
}

impl RemoteVideoDecoderHandle {
    /// Spawns the background hardware video decoder worker thread.
    #[must_use]
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::sync_channel::<DecodeJob>(8);
        let latest_outputs = Arc::new(Mutex::new(HashMap::new()));
        let out_c = Arc::clone(&latest_outputs);

        let _ = std::thread::Builder::new()
            .name("echo-hw-decode".to_owned())
            .spawn(move || remote_decoder_worker_loop(&rx, &out_c));

        Self { tx, latest_outputs }
    }

    /// Enqueues an incoming remote wire video packet without ever blocking the caller.
    pub fn submit_packet(&self, user_id: String, is_screen: bool, wire_bytes: Vec<u8>) {
        let _ = self.tx.try_send(DecodeJob {
            user_id,
            is_screen,
            wire_bytes,
        });
    }

    /// Drains the latest decoded RGBA frame per `(user_id, is_screen)` stream.
    #[must_use]
    pub fn drain_decoded(&self) -> Vec<DecodedRemoteFrame> {
        let Ok(mut guard) = self.latest_outputs.lock() else {
            return Vec::new();
        };
        guard.drain().map(|(_, f)| f).collect()
    }
}

impl std::fmt::Debug for RemoteVideoDecoderHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteVideoDecoderHandle(..)")
    }
}

fn remote_decoder_worker_loop(
    rx: &mpsc::Receiver<DecodeJob>,
    outputs: &Mutex<HashMap<(String, bool), DecodedRemoteFrame>>,
) {
    let mut decoders: HashMap<String, HwVideoDecoder> = HashMap::new();

    while let Ok(job) = rx.recv() {
        let Some(parsed) = parse_wire_video_frame(&job.wire_bytes) else {
            continue;
        };

        let decoded_opt = match parsed.codec {
            VideoCodecId::Jpeg => decode_jpeg_to_rgba(parsed.payload),
            VideoCodecId::H264 | VideoCodecId::Hevc | VideoCodecId::Av1 => {
                let needs_new = decoders
                    .get(&job.user_id)
                    .map_or(true, |d| d.codec() != parsed.codec);
                if needs_new {
                    let w = parsed.width.max(640);
                    let h = parsed.height.max(360);
                    match HwVideoDecoder::new(parsed.codec, w, h) {
                        Ok(d) => {
                            decoders.insert(job.user_id.clone(), d);
                        }
                        Err(err) => {
                            warn!(user = %job.user_id, codec = parsed.codec.display_name(), error = %err, "Failed to init remote HW decoder");
                        }
                    }
                }
                decoders
                    .get_mut(&job.user_id)
                    .and_then(|dec| dec.decode_packet(parsed.payload).ok().flatten())
                    .map(|(dw, dh, rgba)| {
                        // Crop macroblock alignment padding (e.g. 3456 -> 3440) if needed
                        let target_w = if parsed.width >= 64 && parsed.width < dw {
                            parsed.width
                        } else {
                            dw
                        };
                        let target_h = if parsed.height >= 64 && parsed.height < dh {
                            parsed.height
                        } else {
                            dh
                        };
                        if target_w == dw && target_h == dh {
                            (dw, dh, rgba)
                        } else {
                            let cropped = crop_rgba(&rgba, dw as usize, dh as usize, target_w as usize, target_h as usize);
                            (target_w, target_h, cropped)
                        }
                    })
            }
        };

        if let Some((w, h, rgba)) = decoded_opt {
            if let Ok(mut guard) = outputs.lock() {
                guard.insert(
                    (job.user_id.clone(), job.is_screen),
                    DecodedRemoteFrame {
                        user_id: job.user_id,
                        is_screen: job.is_screen,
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
