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

    // Clean up any `.old.exe` binary or interrupted `.part` staging files from prior updates
    // asynchronously in the background without blocking startup.
    echo_ui::updater::spawn_startup_cleanup();

    iced::application(EchoApp::title, EchoApp::update, EchoApp::view)
        .subscription(EchoApp::subscription)
        .theme(EchoApp::theme)
        .window(window::Settings {
            size: Size::new(1440.0, 900.0),
            min_size: Some(Size::new(360.0, 540.0)),
            resizable: true,
            ..window::Settings::default()
        })
        .antialiasing(true)
        .run_with(EchoApp::new)
}
