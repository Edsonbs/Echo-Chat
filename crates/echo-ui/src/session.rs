//! Persistent local session storage (`%LOCALAPPDATA%\EchoChat\session.json`)
//! and local image cache directories for profile avatars and downloaded attachments.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Default official Echo Chat production server URL (hardcoded so users never have to type a server URL).
pub const DEFAULT_SERVER_URL: &str = "https://echo.codeddy.xyz";

/// Saved client session persisted on disk so the user stays signed in across restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSession {
    /// Configured `echo-server` base URL (`https://echo.tudominio.com` or `http://127.0.0.1:8080`).
    pub server_url: String,
    /// Opaque 256-bit bearer token validated on startup via `/api/v1/auth/me`.
    pub token: String,
    /// Cached authenticated user ID.
    pub user_id: String,
}

/// Returns the application data root directory (`%LOCALAPPDATA%\EchoChat` on Windows).
#[must_use]
pub fn app_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_DATA_HOME"))
        .or_else(|| std::env::var_os("HOME"))
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    let dir = base.join("EchoChat");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Returns the local avatar PNG cache directory.
#[must_use]
pub fn avatar_cache_dir() -> PathBuf {
    let dir = app_data_dir().join("cache").join("avatars");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Returns the local attachment download cache directory.
#[must_use]
pub fn attachment_cache_dir() -> PathBuf {
    let dir = app_data_dir().join("cache").join("attachments");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Returns the local social link thumbnail cache directory (`YouTube`, `Instagram`, `TikTok`, `X`).
#[must_use]
pub fn unfurl_cache_dir() -> PathBuf {
    let dir = app_data_dir().join("cache").join("unfurl");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn session_file_path() -> PathBuf {
    app_data_dir().join("session.json")
}

/// Loads the persisted session from disk, if present and valid JSON.
#[must_use]
pub fn load_saved_session() -> Option<SavedSession> {
    let raw = std::fs::read_to_string(session_file_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Persists the active session token and server URL to disk.
pub fn save_session(session: &SavedSession) {
    if let Ok(json) = serde_json::to_string_pretty(session) {
        let _ = std::fs::write(session_file_path(), json);
    }
}

/// Deletes the saved session file on disk (called on Logout or revoked session).
pub fn clear_saved_session() {
    let _ = std::fs::remove_file(session_file_path());
}
