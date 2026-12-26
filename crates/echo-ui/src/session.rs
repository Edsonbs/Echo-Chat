//! Persistent local session storage (`%LOCALAPPDATA%\EchoChat\session.json`),
//! instant-boot workspace snapshot cache (`workspace_cache.json`),
//! and local image cache directories for profile avatars and downloaded inline media.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;

use echo_net::protocol::{MensajeDto, ParticipanteDto, UsuarioDto, WorkspaceSnapshotDto};
use serde::{Deserialize, Serialize};

/// Default official Echo Chat production server URL (hardcoded so users never have to type a server URL).
pub const DEFAULT_SERVER_URL: &str = "https://echo.codeddy.xyz";

/// Saved client session persisted on disk so the user stays signed in across restarts
/// with zero login-screen flash on launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSession {
    /// Configured `echo-server` base URL (`https://echo.tudominio.com` or `http://127.0.0.1:8080`).
    pub server_url: String,
    /// Opaque 256-bit bearer token validated asynchronously on startup via `/api/v1/auth/me`.
    pub token: String,
    /// Cached authenticated user ID.
    pub user_id: String,
    /// Cached authenticated user profile so Frame 0 renders the real workspace immediately.
    #[serde(default)]
    pub cached_user: Option<UsuarioDto>,
    /// Server-held 256-bit per-account secret (`64` hex chars) used exclusively to encrypt/decrypt
    /// this account's `.echobackup` archives (cached locally so offline export/import also works).
    #[serde(default)]
    pub backup_key_hex: Option<String>,
}

/// Lightweight local cache of the last synced workspace & active chat so cold start displays
/// real conversations on Frame 0 while live online sync completes in the background.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceCacheSnapshot {
    /// Last synced workspace metadata snapshot (`conversations`, `friends`, `calendar`, etc.).
    #[serde(default)]
    pub snapshot: Option<WorkspaceSnapshotDto>,
    /// Last active conversation ID.
    #[serde(default)]
    pub active_conv_id: String,
    /// Cached messages for `active_conv_id`.
    #[serde(default)]
    pub active_messages: Vec<MensajeDto>,
    /// Cached participants for `active_conv_id`.
    #[serde(default)]
    pub active_participants: Vec<ParticipanteDto>,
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

/// Returns the local inline-media (images & voice notes) cache directory.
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

/// Returns the local custom sound files directory (`%LOCALAPPDATA%\EchoChat\sounds`).
#[must_use]
pub fn custom_sounds_dir() -> PathBuf {
    let dir = app_data_dir().join("sounds");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Per-remote-user call audio preferences persisted across calls and app restarts.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PeerAudioPref {
    /// Remote user voice volume percentage (`0.0..=200.0`, default `100.0`).
    #[serde(default = "default_mic_volume_pct")]
    pub voice_volume_pct: f32,
    /// Whether this remote user is muted locally ("Silenciar para mí").
    #[serde(default)]
    pub voice_muted: bool,
    /// Remote user screen-share stream audio volume percentage (`0.0..=200.0`, default `100.0`).
    #[serde(default = "default_mic_volume_pct")]
    pub stream_volume_pct: f32,
    /// Whether this remote user's screen-share stream audio is muted.
    #[serde(default)]
    pub stream_muted: bool,
}

impl Default for PeerAudioPref {
    fn default() -> Self {
        Self {
            voice_volume_pct: default_mic_volume_pct(),
            voice_muted: false,
            stream_volume_pct: default_mic_volume_pct(),
            stream_muted: false,
        }
    }
}

/// Saved local audio preferences persisted across restarts (`%LOCALAPPDATA%\EchoChat\audio_prefs.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioPrefs {
    /// Local user microphone transmit volume percentage (`0.0..=200.0`, default `100.0`).
    #[serde(default = "default_mic_volume_pct")]
    pub mic_volume_pct: f32,
    /// Whether intelligent neural noise suppression (RNNoise GRU) is enabled (`true` by default).
    #[serde(default = "default_noise_suppression_enabled")]
    pub noise_suppression_enabled: bool,
    /// Whether microphone input sensitivity is determined automatically (`true` by default, Discord-style).
    #[serde(default = "default_input_sensitivity_auto")]
    pub input_sensitivity_auto: bool,
    /// Manual microphone input sensitivity threshold in dBFS (`-100.0..=0.0`, default `-60.0`).
    #[serde(default = "default_input_sensitivity_db")]
    pub input_sensitivity_db: f32,
    /// Saved per-user call voice & screen-share audio settings (`user_id -> PeerAudioPref`).
    #[serde(default)]
    pub peer_prefs: HashMap<String, PeerAudioPref>,
    /// When `true`, silences all application UI/call-event sounds (ringtone, notifications,
    /// call join/leave, mute/deafen) without affecting live call voices.
    #[serde(default)]
    pub app_sounds_muted: bool,
    /// Whether native Windows desktop notifications are enabled (`true` by default).
    #[serde(default = "default_windows_notifications_enabled")]
    pub windows_notifications_enabled: bool,
    /// User-selected custom sound file paths keyed by `AppSoundKind::storage_key()`.
    #[serde(default)]
    pub custom_sound_paths: HashMap<String, String>,
    /// Selected UI language (`Es` / `En`), persisted from first launch / auth screen.
    #[serde(default)]
    pub language: crate::i18n::AppLanguage,
    /// Global UI & text accessibility scale factor (`0.85..=1.45`, default `1.0`).
    #[serde(default = "default_ui_scale_factor")]
    pub ui_scale_factor: f32,
}

const fn default_ui_scale_factor() -> f32 {
    1.0
}

const fn default_mic_volume_pct() -> f32 {
    100.0
}

const fn default_noise_suppression_enabled() -> bool {
    true
}

const fn default_input_sensitivity_auto() -> bool {
    true
}

const fn default_input_sensitivity_db() -> f32 {
    -60.0
}

const fn default_windows_notifications_enabled() -> bool {
    true
}

impl Default for AudioPrefs {
    fn default() -> Self {
        Self {
            mic_volume_pct: default_mic_volume_pct(),
            noise_suppression_enabled: default_noise_suppression_enabled(),
            input_sensitivity_auto: default_input_sensitivity_auto(),
            input_sensitivity_db: default_input_sensitivity_db(),
            peer_prefs: HashMap::new(),
            app_sounds_muted: false,
            windows_notifications_enabled: default_windows_notifications_enabled(),
            custom_sound_paths: HashMap::new(),
            language: crate::i18n::AppLanguage::Es,
            ui_scale_factor: default_ui_scale_factor(),
        }
    }
}

static AUDIO_PREFS_WRITE_LOCK: Mutex<()> = Mutex::new(());

fn session_file_path() -> PathBuf {
    app_data_dir().join("session.json")
}

fn workspace_cache_file_path() -> PathBuf {
    app_data_dir().join("workspace_cache.json")
}

fn audio_prefs_file_path() -> PathBuf {
    app_data_dir().join("audio_prefs.json")
}

/// Loads persisted local & per-user call audio preferences, falling back to defaults cleanly.
#[must_use]
pub fn load_audio_prefs() -> AudioPrefs {
    let Ok(raw) = std::fs::read_to_string(audio_prefs_file_path()) else {
        return AudioPrefs::default();
    };
    let mut prefs: AudioPrefs = serde_json::from_str(&raw).unwrap_or_default();
    if !prefs.mic_volume_pct.is_finite() {
        prefs.mic_volume_pct = 100.0;
    } else {
        prefs.mic_volume_pct = prefs.mic_volume_pct.clamp(0.0, 200.0);
    }
    if !prefs.ui_scale_factor.is_finite() {
        prefs.ui_scale_factor = 1.0;
    } else {
        prefs.ui_scale_factor = prefs.ui_scale_factor.clamp(0.85, 1.45);
    }
    for p in prefs.peer_prefs.values_mut() {
        p.voice_volume_pct = if p.voice_volume_pct.is_finite() {
            p.voice_volume_pct.clamp(0.0, 200.0)
        } else {
            100.0
        };
        p.stream_volume_pct = if p.stream_volume_pct.is_finite() {
            p.stream_volume_pct.clamp(0.0, 200.0)
        } else {
            100.0
        };
    }
    prefs
}

/// Persists local & per-user audio preferences atomically on a background thread (zero UI stutter).
pub fn save_audio_prefs_async(prefs: AudioPrefs) {
    let _ = std::thread::Builder::new()
        .name("echo-audio-prefs".to_owned())
        .spawn(move || {
            let _guard = AUDIO_PREFS_WRITE_LOCK.lock();
            if let Ok(json) = serde_json::to_string_pretty(&prefs) {
                let target = audio_prefs_file_path();
                let tmp = target.with_extension("json.tmp");
                if std::fs::write(&tmp, &json).is_ok() {
                    if std::fs::rename(&tmp, &target).is_err() {
                        let _ = std::fs::write(&target, json);
                        let _ = std::fs::remove_file(&tmp);
                    }
                }
            }
        });
}

/// Loads the persisted session from disk, if present and valid JSON.
#[must_use]
pub fn load_saved_session() -> Option<SavedSession> {
    let raw = std::fs::read_to_string(session_file_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Persists the active session token, server URL, and cached user profile to disk.
pub fn save_session(session: &SavedSession) {
    if let Ok(json) = serde_json::to_string_pretty(session) {
        let _ = std::fs::write(session_file_path(), json);
    }
}

/// Deletes the saved session file on disk (called on Logout or revoked session).
pub fn clear_saved_session() {
    let _ = std::fs::remove_file(session_file_path());
}

/// Loads the cached workspace snapshot for instant zero-flash startup, if available.
#[must_use]
pub fn load_workspace_cache() -> Option<WorkspaceCacheSnapshot> {
    let raw = std::fs::read_to_string(workspace_cache_file_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Updates the cached workspace snapshot on a detached background thread (zero UI stall).
pub fn save_workspace_cache_snapshot_async(snapshot: WorkspaceSnapshotDto) {
    let _ = std::thread::Builder::new()
        .name("echo-ws-cache".to_owned())
        .spawn(move || {
            let mut cache = load_workspace_cache().unwrap_or_default();
            cache.snapshot = Some(snapshot);
            if let Ok(json) = serde_json::to_string(&cache) {
                let _ = std::fs::write(workspace_cache_file_path(), json);
            }
        });
}

/// Updates the cached active conversation messages/participants on a detached background thread.
pub fn save_workspace_cache_active_conv_async(
    conv_id: String,
    messages: Vec<MensajeDto>,
    participants: Vec<ParticipanteDto>,
) {
    let _ = std::thread::Builder::new()
        .name("echo-conv-cache".to_owned())
        .spawn(move || {
            let mut cache = load_workspace_cache().unwrap_or_default();
            cache.active_conv_id = conv_id;
            // Keep the most recent 80 messages cached for fast cold-start rendering
            let start = messages.len().saturating_sub(80);
            cache.active_messages = messages[start..].to_vec();
            cache.active_participants = participants;
            if let Ok(json) = serde_json::to_string(&cache) {
                let _ = std::fs::write(workspace_cache_file_path(), json);
            }
        });
}

/// Cached hardware enumeration persisted on disk (`hardware_cache.json`) so subsequent app
/// launches populate GPU, monitors, codecs, webcams, microphones, and outputs on Frame 0 in `<1 ms`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CachedHardwareProbe {
    /// Detected GPU adapter name.
    #[serde(default)]
    pub gpu_adapter_name: Option<String>,
    /// Supported hardware video encoder options (`AV1`, `H.265 (HEVC)`, `H.264`).
    #[serde(default)]
    pub available_codecs: Vec<String>,
    /// Connected OS monitors `(index, name, width, height, refresh_rate_hz, is_primary)`.
    #[serde(default)]
    pub monitors: Vec<(usize, String, u32, u32, u32, bool)>,
    /// Connected webcams `(index, name)`.
    #[serde(default)]
    pub webcams: Vec<(u32, String)>,
    /// Available capture microphones `(name, is_default)`.
    #[serde(default)]
    pub microphones: Vec<(String, bool)>,
    /// Available audio outputs `(name, is_default)`.
    #[serde(default)]
    pub audio_outputs: Vec<(String, bool)>,
}

/// Startup files pre-read in parallel while `wgpu` / `winit` initializes the GPU device and window.
#[derive(Debug, Clone)]
pub struct PrewarmedStartupData {
    /// Loaded saved session (`session.json`), if present.
    pub saved_session: Option<SavedSession>,
    /// Loaded workspace snapshot cache (`workspace_cache.json`), if present.
    pub workspace_cache: Option<WorkspaceCacheSnapshot>,
    /// Loaded audio & notification preferences (`audio_prefs.json`).
    pub audio_prefs: AudioPrefs,
    /// Loaded hardware probe cache (`hardware_cache.json`), if present.
    pub hardware_cache: Option<CachedHardwareProbe>,
}

static PREWARM_HANDLE: OnceLock<Mutex<Option<JoinHandle<PrewarmedStartupData>>>> = OnceLock::new();

fn hardware_cache_file_path() -> PathBuf {
    app_data_dir().join("hardware_cache.json")
}

/// Loads the persisted hardware probe cache from disk, if present.
#[must_use]
pub fn load_hardware_cache() -> Option<CachedHardwareProbe> {
    let raw = std::fs::read_to_string(hardware_cache_file_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Persists the hardware probe cache atomically on a background thread (zero UI stall).
pub fn save_hardware_cache_async(cache: CachedHardwareProbe) {
    let _ = std::thread::Builder::new()
        .name("echo-hw-cache".to_owned())
        .spawn(move || {
            if let Ok(json) = serde_json::to_string(&cache) {
                let target = hardware_cache_file_path();
                let tmp = target.with_extension("json.tmp");
                if std::fs::write(&tmp, &json).is_ok() {
                    if std::fs::rename(&tmp, &target).is_err() {
                        let _ = std::fs::write(&target, json);
                        let _ = std::fs::remove_file(&tmp);
                    }
                }
            }
        });
}

/// Kicks off parallel background pre-warming of the TLS/HTTP client pool and all local startup
/// JSON caches at the very beginning of `main()`, overlapping completely with GPU/window init.
pub fn prewarm_startup_caches() {
    let _ = std::thread::Builder::new()
        .name("echo-tls-prewarm".to_owned())
        .spawn(echo_net::client::prewarm_http_client);

    let cell = PREWARM_HANDLE.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cell.lock() {
        if guard.is_none() {
            if let Ok(handle) = std::thread::Builder::new()
                .name("echo-boot-prewarm".to_owned())
                .spawn(|| PrewarmedStartupData {
                    saved_session: load_saved_session(),
                    workspace_cache: load_workspace_cache(),
                    audio_prefs: load_audio_prefs(),
                    hardware_cache: load_hardware_cache(),
                })
            {
                *guard = Some(handle);
            }
        }
    }
}

/// Consumes the pre-warmed startup cache bundle (or loads synchronously if not pre-warmed, e.g. in tests).
#[must_use]
pub fn take_prewarmed_startup_data() -> PrewarmedStartupData {
    if let Some(cell) = PREWARM_HANDLE.get() {
        if let Ok(mut guard) = cell.lock() {
            if let Some(handle) = guard.take() {
                if let Ok(data) = handle.join() {
                    return data;
                }
            }
        }
    }
    PrewarmedStartupData {
        saved_session: load_saved_session(),
        workspace_cache: load_workspace_cache(),
        audio_prefs: load_audio_prefs(),
        hardware_cache: load_hardware_cache(),
    }
}

/// Deletes the local workspace snapshot cache on disk (called on Logout or revoked session).
pub fn clear_workspace_cache() {
    let _ = std::fs::remove_file(workspace_cache_file_path());
}
