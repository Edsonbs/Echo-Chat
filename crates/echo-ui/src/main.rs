//! Binary entrypoint for the **Echo Chat** native desktop client (`echo-chat`).
//!
//! Initializes structured `tracing` telemetry and boots the `wgpu`-accelerated
//! `iced` Elm/MVU event loop with zero `WebView` overhead.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

use echo_ui::app::EchoApp;
use iced::{window, Size};
use tracing::info;
use tracing_subscriber::EnvFilter;

fn main() -> iced::Result {
    // Unlock native high-refresh-rate presentation (60 / 144 / 240 / 360 / 500+ Hz) across all
    // GPUs and backends (Vulkan, DirectX 12, Metal) via `AutoNoVsync` (`Immediate -> Mailbox -> Fifo`
    // automatic fallback — never panics on drivers lacking `Mailbox`, tear-free under desktop DWM
    // compositing, and 0% GPU/CPU at idle because frames are only requested during animations).
    if std::env::var_os("ICED_PRESENT_MODE").is_none() {
        std::env::set_var("ICED_PRESENT_MODE", "no_vsync");
    }

    // Record any unexpected panic cleanly to `%LOCALAPPDATA%/EchoChat/crash.log` alongside stderr.
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let base_dir = std::env::var_os("LOCALAPPDATA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let log_dir = base_dir.join("EchoChat");
        let _ = std::fs::create_dir_all(&log_dir);
        let _ = std::fs::write(log_dir.join("crash.log"), format!("{info}\n"));
        prev_hook(info);
    }));

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .init();

    info!(
        renderer = "wgpu (DirectX 12 / Vulkan / Metal)",
        theme = "Acoustic Resonance",
        version = echo_ui::updater::CURRENT_VERSION,
        "Starting Echo native desktop client"
    );

    // Pre-warm TLS root certificates & local JSON caches on background threads at t=0ms so they
    // complete completely in parallel with wgpu/DirectX 12 device creation and window creation!
    echo_ui::session::prewarm_startup_caches();

    // Clean up any `.old.exe` binary or interrupted `.part` staging files from prior updates
    // asynchronously in the background without blocking startup.
    echo_ui::updater::spawn_startup_cleanup();

    // Load cached decoded RGBA window icon in <0.1 ms on 2nd+ launch (avoids PNG decode on boot).
    let app_window_icon = load_cached_window_icon();

    iced::application(EchoApp::title, EchoApp::update, EchoApp::view)
        .subscription(EchoApp::subscription)
        .theme(EchoApp::theme)
        .window(window::Settings {
            size: Size::new(1440.0, 900.0),
            min_size: Some(Size::new(360.0, 540.0)),
            resizable: true,
            icon: app_window_icon,
            ..window::Settings::default()
        })
        .antialiasing(true)
        .run_with(EchoApp::new)
}

fn load_cached_window_icon() -> Option<window::Icon> {
    const MAGIC: &[u8; 4] = b"EIC1";
    let cache_path = echo_ui::session::app_data_dir()
        .join("cache")
        .join("app_icon.rgba");
    if let Ok(bytes) = std::fs::read(&cache_path) {
        if bytes.len() > 12 && &bytes[0..4] == MAGIC {
            let w = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
            let h = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
            let expected = (w as usize).saturating_mul(h as usize).saturating_mul(4);
            if bytes.len() == 12 + expected {
                if let Ok(icon) = window::icon::from_rgba(bytes[12..].to_vec(), w, h) {
                    return Some(icon);
                }
            }
        }
    }
    let img = image::load_from_memory(echo_ui::APP_ICON_PNG).ok()?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let raw = rgba.into_raw();
    let mut cache_bytes = Vec::with_capacity(12 + raw.len());
    cache_bytes.extend_from_slice(MAGIC);
    cache_bytes.extend_from_slice(&w.to_le_bytes());
    cache_bytes.extend_from_slice(&h.to_le_bytes());
    cache_bytes.extend_from_slice(&raw);
    let _ = std::fs::create_dir_all(cache_path.parent().unwrap_or(std::path::Path::new(".")));
    let _ = std::fs::write(&cache_path, cache_bytes);
    window::icon::from_rgba(raw, w, h).ok()
}
