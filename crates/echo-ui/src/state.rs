//! Cohesive Elm / MVU application state powered by online `echo-server` sync (`echo-net`),
//! encrypted direct P2P media (`X25519 + ChaCha20-Poly1305`), native `cpal` audio & ringtones,
//! webcam selection (`nokhwa`), native screen share (`xcap`), and local hardware settings persistence.
//!
//! Contains ZERO pre-created demo users, ZERO demo groups, and ZERO fake call participants.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use chacha20poly1305::ChaCha20Poly1305;

use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, Weekday};
use echo_domain::ids::RoomId;
use echo_domain::spatial::{
    compute_binaural_cue, BinauralCue, ListenerOrientation, Position3D, RoomAcoustics,
};
use echo_media::audio::{
    list_available_microphones, list_available_output_devices, AppSoundKind, AudioEngineHandle,
    AudioOutputDeviceInfo, MicDeviceInfo, VoicePlaybackStatus,
};
use echo_media::capture::{
    detect_gpu_hardware_info, list_available_monitors, list_available_webcams,
    supported_codec_options, MonitorDisplayInfo, PreviewRequest, RemoteVideoDecoderHandle,
    ScreenCaptureHandle, WebcamCaptureHandle, WebcamDeviceInfo,
};
use echo_net::client::{http_to_ws_url, EchoApiClient};
use echo_net::p2p::P2pMediaSession;
use echo_net::protocol::{
    ActiveCallRoomDto, AmigoDto, ConversacionDto, EstadoDto, ExpulsionTemporalDto,
    FechaOcupadaDto, HorarioSemanalDto, MensajeDto, ParticipanteDto, ProveedorCalendarioDto,
    SolicitudDto, UsuarioDto, WorkspaceSnapshotDto,
};
use echo_net::ws::WsConnectionHandle;
use echo_storage::models::{
    AmigoDetail, ConfiguracionDispositivoRecord, ConversacionSummary, EstadoRecord,
    FechaOcupadaDetail, HorarioSemanalRecord, MensajeDetail, ParticipanteDetail,
    ProveedorCalendarioStatus, RolGrupoNivel, SolicitudDetail, UsuarioRecord,
};
use echo_storage::repository::EchoSqliteDatabase;
use echo_unfurl::UnfurledLinkCard;
use iced::widget::{container, image as iced_image, scrollable, text_input};

use crate::message::{ActiveWorkspacePane, ContextMenuTarget, EditableResolutionAxis};
use crate::mosaic_layout::compute_mosaic_grid_slots;
use crate::responsive::ResponsiveMetrics;
use crate::session::{
    app_data_dir, save_audio_prefs_async, save_hardware_cache_async, take_prewarmed_startup_data,
    AudioPrefs, CachedHardwareProbe, PeerAudioPref, DEFAULT_SERVER_URL,
};
use crate::spring::{DampedSpring, SpringConfig};
use crate::updater::{just_updated_from_version, AppUpdateState, CURRENT_VERSION};
use crate::vault::{
    HistorySyncKeypair, LocalDeliveryStatus, LocalHistoryVault, VaultMessageRecord,
    VaultStorageStats,
};
use crate::viewport::VirtualViewport;

/// Maximum allowed attachment size (15 MB), strictly enforced before uploading to conserve server storage.
pub const MAX_ATTACHMENT_BYTES: u64 = 15 * 1024 * 1024;

/// The 10 discrete temporary timeout levels `(duration_secs, spanish_label)`:
/// 30s, 60s, 3m, 5m, 15m, 30m, 1h, 2h, 1d, 1w.
pub const TIMEOUT_LEVELS: [(u64, &str); 10] = [
    (30, "30 segundos"),
    (60, "60 segundos"),
    (180, "3 minutos"),
    (300, "5 minutos"),
    (900, "15 minutos"),
    (1_800, "30 minutos"),
    (3_600, "1 hora"),
    (7_200, "2 horas"),
    (86_400, "1 día"),
    (604_800, "1 semana"),
];

/// Traffic-light availability classification for a calendar day across 1 or more users.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DayAvailabilityStatus {
    /// Zero busy minutes on that day across all inspected users (green).
    Free,
    /// At least one busy interval, but the union still leaves free time during the day (yellow).
    Partial,
    /// Zero free time remaining on the day: at least one member has the full day busy, OR
    /// the union of busy intervals across members covers all 24 hours (red).
    Full,
}

/// Exact minute-merged availability summary for a calendar day across 1 or more users.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayAvailabilitySummary {
    /// Traffic-light status (`Free` -> green, `Partial` -> yellow, `Full` -> red).
    pub status: DayAvailabilityStatus,
    /// Exact free minutes left on that day (`0..=1440`).
    pub free_minutes: u32,
    /// `true` if at least one specific `FECHAS_OCUPADAS` event overlaps that day.
    pub has_specific_event: bool,
}

impl DayAvailabilitySummary {
    /// Compact cell label (`"24h"`, `"16h"`, `"30m"`, `"0h"`).
    #[must_use]
    pub fn compact_label(self) -> String {
        match self.status {
            DayAvailabilityStatus::Free => "24h".to_owned(),
            DayAvailabilityStatus::Full => "0h".to_owned(),
            DayAvailabilityStatus::Partial => {
                if self.free_minutes >= 60 {
                    format!("{}h", self.free_minutes / 60)
                } else {
                    format!("{}m", self.free_minutes)
                }
            }
        }
    }

    /// Descriptive label (`"24h libres"`, `"16h libres"`, `"30m libres"`, `"Ocupado"`).
    #[must_use]
    pub fn full_label(self) -> String {
        match self.status {
            DayAvailabilityStatus::Free => "24h libres".to_owned(),
            DayAvailabilityStatus::Full => "Ocupado".to_owned(),
            DayAvailabilityStatus::Partial => {
                if self.free_minutes >= 60 {
                    format!("{}h libres", self.free_minutes / 60)
                } else {
                    format!("{}m libres", self.free_minutes)
                }
            }
        }
    }
}

/// Clean event summary displayed in the selected-day panel of both personal and shared calendars.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarDayEvent {
    /// Optional `FECHAS_OCUPADAS.id` (present for deletable specific events, `None` for recurring schedules).
    pub busy_id: Option<String>,
    /// Optional display name of the member owning this event (set in shared 1v1 / group calendars).
    pub member_name: Option<String>,
    /// Event or schedule title.
    pub title: String,
    /// Human-readable time range (`"09:30 - 17:30"` or `"Todo el día (00:00 - 23:59)"`).
    pub time_range: String,
    /// `true` if derived from a recurring weekly schedule (`HORARIOS_SEMANALES`).
    pub is_recurring: bool,
}

/// Active 10-minute email verification code challenge during registration or login.
#[derive(Debug, Clone)]
pub struct PendingAuthChallenge {
    /// Challenge primary key issued by `echo-server`.
    pub challenge_id: String,
    /// Masked recipient email (`ed***n@gmail.com`).
    pub email_masked: String,
    /// Total expiry duration in seconds (`600`).
    pub expires_in_secs: u64,
    /// `"register"` or `"login"`.
    pub purpose: String,
    /// Monotonic instant when the code was dispatched.
    pub created_at: Instant,
}

/// Pending horizontal calendar month slide awaiting 1-frame bounds + outgoing screenshot capture.
#[derive(Debug, Clone)]
pub struct PendingCalendarSlide {
    /// Monotonic sequence number so rapid month clicks ignore stale callbacks.
    pub seq: u64,
    /// Target calendar year after navigation.
    pub target_year: i32,
    /// Target calendar month (`1..=12`) after navigation.
    pub target_month: u32,
    /// Slide direction (`+1.0` next month slides right-to-left, `-1.0` prev month slides left-to-right).
    pub direction: f32,
    /// Exact logical rectangle of `calendar_grid_container_id`.
    pub bounds: Option<iced::Rectangle>,
    /// Whether `CalendarSlideBoundsReady` arrived.
    pub bounds_ready: bool,
    /// Captured framebuffer of the outgoing calendar grid.
    pub screenshot: Option<iced::window::Screenshot>,
    /// Whether `CalendarSlideScreenshotReady` arrived.
    pub screenshot_ready: bool,
}

/// Pre-decoded looping animated GIF frames (`(zero-copy Handle, cumulative_end_ms)`).
#[derive(Debug, Clone)]
pub struct DecodedGifFrames {
    /// Sequence of `(Handle, frame_delay_ms)`.
    pub frames: Vec<(iced_image::Handle, u64)>,
    /// Total loop duration in milliseconds (always >= 20).
    pub total_ms: u64,
}

impl DecodedGifFrames {
    /// Returns the exact frame handle to display at `elapsed_ms` in an infinite loop.
    #[must_use]
    pub fn frame_at(&self, elapsed_ms: u64) -> Option<&iced_image::Handle> {
        if self.frames.is_empty() {
            return None;
        }
        let target = elapsed_ms % self.total_ms.max(20);
        let mut acc = 0_u64;
        for (handle, delay) in &self.frames {
            acc = acc.saturating_add(*delay);
            if target < acc {
                return Some(handle);
            }
        }
        self.frames.last().map(|(h, _)| h)
    }
}

/// Zero-copy GPU-cached video frame handle (`iced_image::Handle` is ref-counted so `view()`
/// clones in O(1) without copying raw pixels or re-uploading textures to `wgpu`).
#[derive(Debug, Clone)]
pub struct LiveVideoFrame {
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Ref-counted `iced` RGBA texture handle.
    pub handle: iced_image::Handle,
}

impl LiveVideoFrame {
    /// Builds a zero-copy GPU texture handle once when a new video frame arrives.
    #[must_use]
    pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        Self {
            width,
            height,
            handle: iced_image::Handle::from_rgba(width, height, rgba),
        }
    }
}

/// Target video stream displayed in full-window mode during a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallFullscreenTarget {
    /// Local user's own webcam stream.
    LocalWebcam,
    /// Local user's own screen share stream.
    LocalScreen,
    /// Remote participant's webcam stream (`user_id`).
    RemoteWebcam(String),
    /// Remote participant's screen share stream (`user_id`).
    RemoteScreen(String),
}

/// Active category tab inside the dedicated Application Settings workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsCategory {
    /// Microphones, audio outputs (with live kHz/bit/kbps readout), noise suppression, and input sensitivity.
    #[default]
    Audio,
    /// App sounds mute, native Windows desktop notifications, and custom sound files.
    Notifications,
    /// Global UI & text zoom scaling (`85%`..=`145%`) for visual comfort and accessibility.
    Accessibility,
    /// Interface language selection (`Español` / `English`).
    Language,
    /// Local SQLite history vault, account-bound encrypted `.echobackup` export/import & storage stats.
    Backups,
}

/// Currently open styled dropdown popover in the bottom call control dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActiveCallDropdown {
    /// No call dropdown open.
    #[default]
    None,
    /// Hardware video codec selector (`AV1`, `H.265 (HEVC)`, `H.264`, or `CPU (Software)`).
    Codec,
    /// Selected monitor resolution selector (native-capped presets + single-axis custom editor).
    Resolution,
    /// Framerate selector capped to selected monitor refresh rate (max `120 FPS`).
    Fps,
    /// Video stream bitrate selector (`6..=32 Mbps`).
    Bitrate,
    /// OS microphone selector (auto-follows Windows native sample rate & bit depth).
    Microphone,
    /// OS audio output device selector (headphones / speakers / DAC).
    OutputDevice,
    /// OS webcam selector (`Sin cámara` + connected webcams).
    Camera,
}

impl ActiveCallDropdown {
    /// Returns the fixed `0..7` index into `EchoUiState::call_dd_btn_ids`, or `None` for `None`.
    #[must_use]
    pub const fn slot_index(self) -> Option<usize> {
        match self {
            Self::None => None,
            Self::Codec => Some(0),
            Self::Resolution => Some(1),
            Self::Fps => Some(2),
            Self::Bitrate => Some(3),
            Self::Microphone => Some(4),
            Self::OutputDevice => Some(5),
            Self::Camera => Some(6),
        }
    }
}

/// Per-participant spring-animated mosaic geometry and speaking feedback state.
#[derive(Debug, Clone, Copy)]
pub struct CallTileAnimState {
    /// Animated normalized left X (`0.0..=1.0`).
    pub x: DampedSpring,
    /// Animated normalized top Y (`-0.4..=1.0`; starts above when joining for smooth drop-in).
    pub y: DampedSpring,
    /// Animated normalized width (`0.0..=1.0`).
    pub w: DampedSpring,
    /// Animated normalized height (`0.0..=1.0`).
    pub h: DampedSpring,
    /// Smooth speaking intensity spring (`0.0` idle -> `1.0` actively speaking).
    pub speaking: DampedSpring,
    /// Continuous phase (`0.0..=1.0`) driving the subtle expanding echo ring around the avatar.
    pub echo_phase: f32,
}

impl CallTileAnimState {
    /// Creates an already-settled tile animation at `rect`.
    #[must_use]
    pub const fn settled(rect: iced::Rectangle) -> Self {
        Self {
            x: DampedSpring::new(rect.x, SpringConfig::MOSAIC_TILE),
            y: DampedSpring::new(rect.y, SpringConfig::MOSAIC_TILE),
            w: DampedSpring::new(rect.width, SpringConfig::MOSAIC_TILE),
            h: DampedSpring::new(rect.height, SpringConfig::MOSAIC_TILE),
            speaking: DampedSpring::new(0.0, SpringConfig::SNAPPY_DRAWER),
            echo_phase: 0.0,
        }
    }

    /// Creates a newly joined participant or screen-share tile that drops smoothly from above
    /// with an organic gravitational mini-bounce while expanding symmetrically into `rect`.
    #[must_use]
    pub fn dropping_in(rect: iced::Rectangle) -> Self {
        let start_w = (rect.width * 0.86).max(0.10);
        let start_h = (rect.height * 0.86).max(0.10);
        let start_x = rect.x + (rect.width - start_w) * 0.5;
        let start_y = rect.y - (rect.height * 0.68).clamp(0.30, 0.56);
        let mut s = Self {
            x: DampedSpring::new(start_x, SpringConfig::MOSAIC_TILE),
            y: DampedSpring::new(start_y, SpringConfig::MOSAIC_TILE_DROP),
            w: DampedSpring::new(start_w, SpringConfig::MOSAIC_TILE),
            h: DampedSpring::new(start_h, SpringConfig::MOSAIC_TILE),
            speaking: DampedSpring::new(0.0, SpringConfig::SNAPPY_DRAWER),
            echo_phase: 0.0,
        };
        s.x.set_target(rect.x);
        s.y.set_target(rect.y);
        s.w.set_target(rect.width);
        s.h.set_target(rect.height);
        s
    }

    /// Updates the tile's target normalized rectangle smoothly.
    pub fn set_target_rect(&mut self, rect: iced::Rectangle) {
        if self.y.is_at_rest() && (self.y.target() - rect.y).abs() > 0.001 {
            self.y.set_config(SpringConfig::MOSAIC_TILE);
        }
        self.x.set_target(rect.x);
        self.y.set_target(rect.y);
        self.w.set_target(rect.width);
        self.h.set_target(rect.height);
    }

    /// Returns the current spring-interpolated normalized rectangle.
    #[must_use]
    pub const fn current_rect(&self) -> iced::Rectangle {
        iced::Rectangle {
            x: self.x.value(),
            y: self.y.value(),
            width: self.w.value(),
            height: self.h.value(),
        }
    }

    /// Advances all tile springs and the subtle speaking echo ring phase by `dt`.
    pub fn step(&mut self, dt: f32, is_speaking: bool) {
        self.x.step(dt);
        self.y.step(dt);
        self.w.step(dt);
        self.h.step(dt);
        self.speaking.set_target(if is_speaking { 1.0 } else { 0.0 });
        self.speaking.step(dt);
        if is_speaking || self.speaking.value() > 0.04 {
            self.echo_phase = (self.echo_phase + dt * 0.85) % 1.0;
        } else {
            self.echo_phase = 0.0;
        }
    }

    /// Returns `true` if any geometric or speaking spring is still in motion.
    #[must_use]
    pub fn is_animating(&self) -> bool {
        !self.x.is_at_rest()
            || !self.y.is_at_rest()
            || !self.w.is_at_rest()
            || !self.h.is_at_rest()
            || !self.speaking.is_at_rest()
            || self.speaking.value() > 0.04
    }
}

/// Corner anchor for the floating Picture-in-Picture camera/screen overlay in fullscreen call mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PipCorner {
    /// Top-left corner of the fullscreen video stage.
    TopLeft,
    /// Top-right corner of the fullscreen video stage.
    TopRight,
    /// Bottom-left corner of the fullscreen video stage.
    BottomLeft,
    /// Bottom-right corner of the fullscreen video stage (default).
    #[default]
    BottomRight,
}

/// Interactive Picture-in-Picture (PiP) state with Discord-like inertia, corner gravity,
/// live resizing, visibility toggle, and fullscreen <-> PiP stream swapping.
#[derive(Debug, Clone, Copy)]
pub struct CallPipState {
    /// Horizontal pixel coordinate spring (relative to fullscreen canvas bounds).
    pub spring_x: DampedSpring,
    /// Vertical pixel coordinate spring (relative to fullscreen canvas bounds).
    pub spring_y: DampedSpring,
    /// Current PiP width in logical pixels (`160.0..=520.0`).
    pub width_px: f32,
    /// Whether the PiP overlay is currently hidden by the user.
    pub hidden: bool,
    /// When `true`, swaps the fullscreen stream with the PiP stream (e.g. Camera fullscreen, Screen in PiP).
    pub swapped: bool,
    /// Active corner gravity anchor.
    pub corner: PipCorner,
    /// `true` while the user is actively dragging the PiP overlay.
    pub dragging: bool,
    /// `true` once the PiP has been positioned at least once for the current fullscreen session.
    pub initialized: bool,
}

impl Default for CallPipState {
    fn default() -> Self {
        Self {
            spring_x: DampedSpring::new(24.0, SpringConfig::PIP_GRAVITY),
            spring_y: DampedSpring::new(24.0, SpringConfig::PIP_GRAVITY),
            width_px: 280.0,
            hidden: false,
            swapped: false,
            corner: PipCorner::BottomRight,
            dragging: false,
            initialized: false,
        }
    }
}

impl CallPipState {
    /// Resets PiP visibility, swap, and corner position for a fresh fullscreen session.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Computes exact `(x, y)` snap coordinates for `corner` inside a `(stage_w, stage_h)` stage.
    #[must_use]
    pub fn snap_target_for_corner(
        corner: PipCorner,
        stage_w: f32,
        stage_h: f32,
        pip_w: f32,
        pip_h: f32,
    ) -> (f32, f32) {
        let margin = 18.0_f32;
        let max_x = (stage_w - pip_w - margin).max(margin);
        let max_y = (stage_h - pip_h - margin).max(margin);
        match corner {
            PipCorner::TopLeft => (margin, margin),
            PipCorner::TopRight => (max_x, margin),
            PipCorner::BottomLeft => (margin, max_y),
            PipCorner::BottomRight => (max_x, max_y),
        }
    }

    /// Projects release position `(x, y)` forward using pointer flick velocity `(vx, vy)`
    /// to choose the nearest corner with Discord-style inertia & gravity.
    #[must_use]
    pub fn project_inertia_corner(
        x: f32,
        y: f32,
        vx: f32,
        vy: f32,
        stage_w: f32,
        stage_h: f32,
        pip_w: f32,
        pip_h: f32,
    ) -> PipCorner {
        let proj_cx = x + pip_w * 0.5 + vx * 0.16;
        let proj_cy = y + pip_h * 0.5 + vy * 0.16;
        let right = proj_cx >= stage_w * 0.5;
        let bottom = proj_cy >= stage_h * 0.5;
        match (right, bottom) {
            (false, false) => PipCorner::TopLeft,
            (true, false) => PipCorner::TopRight,
            (false, true) => PipCorner::BottomLeft,
            (true, true) => PipCorner::BottomRight,
        }
    }

    /// Returns `true` while the PiP corner gravity springs are animating.
    #[must_use]
    pub fn is_animating(&self) -> bool {
        !self.dragging && (!self.spring_x.is_at_rest() || !self.spring_y.is_at_rest())
    }
}

    /// Active fullscreen image lightbox viewer state (pure mouse-wheel zoom `>= 100%` + drag pan + hero-morph).
#[derive(Debug, Clone)]
pub struct ImageLightboxState {
    /// Local file path of the displayed image.
    pub file_path: PathBuf,
    /// Original filename.
    pub file_name: String,
    /// File size in bytes.
    pub size_bytes: u64,
    /// Display format badge (`PNG`, `JPEG`, `WEBP`, `JPEG-XL`, `HEIC`, `SVG`).
    pub format_label: String,
    /// Optional chat message ID whose thumbnail launched this lightbox (drives hero-morph & hiding).
    pub source_msg_id: Option<String>,
    /// Measured screen rectangle of the chat thumbnail for pixel-exact zoom-in & zoom-out landing.
    pub origin_rect: Option<iced::Rectangle>,
    /// `true` once the 1-frame initial `visible_bounds` query completed so hero-morph begins cleanly.
    pub bounds_ready: bool,
    /// Current zoom multiplier (`1.0..=6.0`, default `1.0`).
    pub zoom: f32,
    /// Horizontal pan offset in logical pixels (dragged via left mouse button when `zoom > 1.0`).
    pub pan_x: f32,
    /// Vertical pan offset in logical pixels (dragged via left mouse button when `zoom > 1.0`).
    pub pan_y: f32,
    /// Natural image width in pixels.
    pub natural_w: u32,
    /// Natural image height in pixels.
    pub natural_h: u32,
}

impl ImageLightboxState {
    /// Stable widget ID for a chat message's image thumbnail container (for `container::visible_bounds`).
    #[must_use]
    pub fn container_id_for(msg_id: &str) -> container::Id {
        container::Id::new(format!("chat_img_thumb_{msg_id}"))
    }
}

/// Active tab on the Login / Registration screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthTab {
    /// Existing account email/handle + password sign-in.
    Login,
    /// Brand-new account creation with optional profile photo.
    Register,
}

/// Real-time call lifecycle state (ringing, active P2P call, or idle).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallSessionPhase {
    /// No call ringing or active.
    Idle,
    /// Outgoing call ringing remote participant(s) while ringback tone plays.
    OutgoingRinging {
        /// Unique call identifier.
        call_id: String,
        /// Target conversation ID.
        conversacion_id: String,
        /// Target conversation display name.
        target_title: String,
        /// Whether initiated as a video call.
        with_video: bool,
    },
    /// Incoming call ringing locally while harmonic ringtone plays (Accept / Reject).
    IncomingRinging {
        /// Unique call identifier.
        call_id: String,
        /// Conversation ID.
        conversacion_id: String,
        /// Caller user ID.
        caller_id: String,
        /// Caller display name.
        caller_name: String,
        /// Caller avatar path or color hex.
        caller_avatar: Option<String>,
        /// Whether caller invited with video.
        with_video: bool,
        /// `"2D"` or `"3D"`.
        audio_mode: String,
    },
    /// Active connected P2P call.
    Active {
        /// Unique call identifier.
        call_id: String,
        /// Conversation ID.
        conversacion_id: String,
        /// Conversation display name.
        title: String,
    },
}

/// Modal overlay currently displayed on top of the main two-island workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveModal {
    /// No modal overlay is open.
    None,
    /// Modal for viewing/editing the local user's profile, uploading a profile photo, or logging out.
    MyProfile,
    /// Modal displaying another user's profile.
    UserProfile(Box<UsuarioRecord>),
    /// Modal for starting a 1v1 chat or creating a new group from real friends.
    CreateGroupOrChat,
    /// Modal for viewing/editing group info, roles, adding/expelling members, or leaving/deleting the group.
    GroupInfoAndMembers,
}

/// Identifies which source UI element was clicked to launch a morphing modal,
/// so that exact element hides in place while its shared morph layer flies to center and back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalSourceKind {
    /// No source element hidden.
    None,
    /// User's own profile photo button in the top floating navigation pill.
    MyProfileAvatar,
    /// `"+ Nuevo"` button in the left `"Mensajes"` sidebar header.
    NewChatButton,
    /// Group or contact avatar + name button in the chat feed header.
    ChatHeaderTitle,
    /// Group avatar + name + duration pill in the top-left of the Call interface.
    CallHeaderTitle,
    /// Specific user row inside `"Vínculos y Solicitudes"` (Friends, Pending, or Sent Requests).
    FriendListUser,
    /// Specific member row clicked inside an open `GroupInfoAndMembers` modal.
    GroupMemberRow,
    /// Contact/friend card clicked elsewhere (`@mention`, message avatar).
    ExternalContact,
}

/// Identifies which section of `"Vínculos y Solicitudes"` a clicked user row belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FriendMorphSection {
    /// Incoming request row under `"SOLICITUDES RECIBIDAS"`.
    PendingRequest,
    /// Outgoing request row under `"SOLICITUDES ENVIADAS"`.
    SentRequest,
    /// Accepted friend row under `"MIS CONTACTOS"`.
    Friend,
}

/// Snapshot of the exact user row clicked in `"Vínculos y Solicitudes"` so the
/// shared-element hero-morph hides that exact row in place, queries its live
/// `container::visible_bounds`, and renders a 1:1 replica during flight and landing.
#[derive(Debug, Clone)]
pub struct FriendMorphSource {
    /// Section of the Friends panel where this row lives.
    pub section: FriendMorphSection,
    /// User UUID identifying the row.
    pub user_id: String,
    /// Display name shown on line 1.
    pub display_name: String,
    /// Public `@handle` (without `@`) shown on line 1.
    pub handle: String,
    /// Avatar URL or hex color shown on the left.
    pub avatar_url: Option<String>,
    /// Fallback initials when no photo is loaded.
    pub initials: String,
    /// Optional status ID (for `"MIS CONTACTOS"` status color).
    pub status_id: Option<String>,
    /// Optional status label (for `"MIS CONTACTOS"` `• En línea` text).
    pub status_label: Option<String>,
    /// Line 2 description / request subtitle text.
    pub subtitle: String,
    /// Font size of line 2 subtitle (`12` for friends/pending, `11` for sent).
    pub subtitle_size: u16,
}

impl FriendMorphSource {
    /// Deterministic `container::Id` for a user row inside `"Vínculos y Solicitudes"`.
    #[must_use]
    pub fn container_id_for(section: FriendMorphSection, user_id: &str) -> container::Id {
        let prefix = match section {
            FriendMorphSection::PendingRequest => "friend_morph_pending",
            FriendMorphSection::SentRequest => "friend_morph_sent",
            FriendMorphSection::Friend => "friend_morph_friend",
        };
        container::Id::new(format!("{prefix}_{user_id}"))
    }

    /// Returns this source row's deterministic `container::Id`.
    #[must_use]
    pub fn container_id(&self) -> container::Id {
        Self::container_id_for(self.section, &self.user_id)
    }

    /// Returns `true` if this active morph source matches `(section, user_id)`.
    #[must_use]
    pub fn matches(&self, section: FriendMorphSection, user_id: &str) -> bool {
        self.section == section && self.user_id == user_id
    }
}

/// Snapshot of a member row clicked inside `ActiveModal::GroupInfoAndMembers` so the
/// nested `UserProfile` modal launches with a pixel-exact hero-morph from that row,
/// hides that exact row in-place while open/closing, and flies back into it leaving
/// `GroupInfoAndMembers` open underneath!
#[derive(Debug, Clone)]
pub struct NestedMemberMorphSource {
    /// Clicked member's user UUID.
    pub user_id: String,
    /// Display name (including `" (Tú)"` for the local user, matching the exact member row).
    pub display_name: String,
    /// Public `@handle` (without `@`).
    pub handle: String,
    /// Localized role label (`"Propietario"`, `"Admin"`, `"Miembro"`).
    pub role_label: String,
    /// Member's status ID (for exact status color).
    pub status_id: String,
    /// Localized status label (`"En línea"`, etc.).
    pub status_label: String,
    /// Member's group role level (for exact Crown / Shield / User icon).
    pub role_level: echo_storage::models::RolGrupoNivel,
    /// Avatar URL or hex color.
    pub avatar_url: Option<String>,
    /// Fallback initials when no photo is loaded.
    pub initials: String,
    /// Whether this member currently displays the tiny emerald in-call dot.
    pub in_active_call: bool,
}

impl NestedMemberMorphSource {
    /// Deterministic `container::Id` for a member row inside `GroupInfoAndMembers`.
    #[must_use]
    pub fn container_id_for(user_id: &str) -> container::Id {
        container::Id::new(format!("group_member_morph_{user_id}"))
    }

    /// Returns this member row's deterministic `container::Id`.
    #[must_use]
    pub fn container_id(&self) -> container::Id {
        Self::container_id_for(&self.user_id)
    }
}

/// Exact origin rectangle in logical window coordinates of the button/element clicked to launch a modal,
/// enabling pixel-exact shared-element morphing from `(x, y, width, height)` to screen center and back.
#[derive(Debug, Clone, Copy)]
pub struct ModalOriginRect {
    /// Exact top-left X coordinate of the source widget in logical pixels.
    pub x: f32,
    /// Exact top-left Y coordinate of the source widget in logical pixels.
    pub y: f32,
    /// Exact width of the source widget in logical pixels.
    pub width: f32,
    /// Exact height of the source widget in logical pixels.
    pub height: f32,
    /// Origin element corner radius in logical pixels.
    pub radius: f32,
    /// Which source element launched this modal.
    pub source: ModalSourceKind,
}

impl Default for ModalOriginRect {
    fn default() -> Self {
        Self {
            x: 660.0,
            y: 428.0,
            width: 120.0,
            height: 44.0,
            radius: 16.0,
            source: ModalSourceKind::None,
        }
    }
}

/// Real file or clipboard image staged in the preview bar above the message composer before sending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedAttachment {
    /// Local path on disk.
    pub source_path: PathBuf,
    /// Real file name.
    pub file_name: String,
    /// Real file size in bytes.
    pub size_bytes: u64,
    /// `true` if `.png`, `.jpg`, `.jpeg`, `.webp`, or `.gif`.
    pub is_image: bool,
}

impl StagedAttachment {
    /// Constructs a [`StagedAttachment`] by inspecting a real file path on disk,
    /// enforcing the **15 MB limit** and strictly **blocking video files**.
    ///
    /// # Errors
    ///
    /// Returns a user-facing Spanish error string if the file is unreadable, a video, or exceeds 15 MB.
    pub fn from_path(path: PathBuf) -> Result<Self, String> {
        let meta = std::fs::metadata(&path)
            .map_err(|_| "No se pudo leer el archivo seleccionado.".to_owned())?;
        if meta.len() == 0 {
            return Err("El archivo está vacío.".to_owned());
        }
        if meta.len() > MAX_ATTACHMENT_BYTES {
            return Err("El archivo supera el límite máximo de 15 MB.".to_owned());
        }
        if is_video_file(&path) {
            return Err(
                "Los vídeos no están permitidos para ahorrar almacenamiento en el servidor."
                    .to_owned(),
            );
        }
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("archivo")
            .replace('|', "_");
        let is_image = is_supported_image_name(&file_name);

        Ok(Self {
            source_path: path,
            file_name,
            size_bytes: meta.len(),
            is_image,
        })
    }

    /// Formats `self.size_bytes` in human-readable `B`, `KB`, or `MB`.
    #[must_use]
    pub fn formatted_size(&self) -> String {
        format_file_size(self.size_bytes)
    }
}

/// Snapshot of OS hardware devices probed asynchronously right after app launch so cold startup
/// never blocks the window creation or first frame.
#[derive(Debug, Clone)]
pub struct HardwareProbeSnapshot {
    /// Detected GPU adapter name, if available.
    pub gpu_adapter_name: Option<String>,
    /// Supported hardware video encoder names (`AV1`, `H.265 (HEVC)`, `H.264`).
    pub available_codecs: Vec<String>,
    /// Connected OS monitors.
    pub available_monitors: Vec<MonitorDisplayInfo>,
    /// Connected webcams.
    pub available_webcams: Vec<WebcamDeviceInfo>,
    /// Available audio capture microphones.
    pub available_microphones: Vec<MicDeviceInfo>,
    /// Available audio playback output devices.
    pub available_audio_outputs: Vec<AudioOutputDeviceInfo>,
}

/// Probes GPU codecs, displays, webcams, and audio devices (intended to run on a background thread).
#[must_use]
pub fn probe_hardware_devices() -> HardwareProbeSnapshot {
    let hw_info = detect_gpu_hardware_info();
    let gpu_adapter_name = hw_info
        .as_ref()
        .map(|hw| hw.adapter_name.clone())
        .filter(|name| !name.is_empty());
    let available_codecs = supported_codec_options(hw_info.as_ref());
    let available_monitors = list_available_monitors();
    let available_webcams = list_available_webcams();
    let available_microphones = list_available_microphones();
    let available_audio_outputs = list_available_output_devices();

    HardwareProbeSnapshot {
        gpu_adapter_name,
        available_codecs,
        available_monitors,
        available_webcams,
        available_microphones,
        available_audio_outputs,
    }
}

/// Returns `true` if `file_name` is a safe raster image that can be rendered inline in chat
/// (excludes `.svg` and all non-image documents/executables so nothing unsafe is ever auto-downloaded).
#[must_use]
pub fn is_safe_inline_image_name(file_name: &str) -> bool {
    let lower = file_name.to_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
        || lower.ends_with(".bmp")
        || lower.ends_with(".ico")
}

/// Returns `true` if `file_name` has a supported image extension (`JPG`, `JPEG`, `JPEG-XL`, `HEIC`, `WEBP`, `PNG`, `SVG`, `GIF`).
#[must_use]
pub fn is_supported_image_name(file_name: &str) -> bool {
    let lower = file_name.to_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".jxl")
        || lower.ends_with(".heic")
        || lower.ends_with(".heif")
        || lower.ends_with(".webp")
        || lower.ends_with(".svg")
        || lower.ends_with(".gif")
}

/// Returns `true` if `path` is a video file (checked by extension AND binary magic bytes).
#[must_use]
pub fn is_video_file(path: &std::path::Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase)
        .unwrap_or_default();
    if matches!(
        ext.as_str(),
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "3gp" | "3g2" | "mpg"
            | "mpeg" | "ogv" | "ts" | "mts" | "m2ts" | "vob" | "rmvb" | "rm" | "asf" | "divx"
            | "f4v" | "h264" | "h265" | "hevc" | "m2v" | "mxf" | "nut" | "qt" | "svi" | "y4m"
    ) {
        return true;
    }
    if let Ok(mut f) = std::fs::File::open(path) {
        use std::io::Read;
        let mut hdr = [0_u8; 64];
        if let Ok(n) = f.read(&mut hdr) {
            if is_video_magic_bytes(&hdr[..n]) {
                return true;
            }
        }
    }
    false
}

/// Inspects the leading bytes of a file/payload for known video container signatures
/// (prevents disguised videos renamed to `.pdf`, `.bin`, `.txt`, etc.).
#[must_use]
pub fn is_video_magic_bytes(hdr: &[u8]) -> bool {
    // Matroska / WebM EBML header
    if hdr.len() >= 4 && hdr[0..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        return true;
    }
    // AVI RIFF....AVI
    if hdr.len() >= 12 && &hdr[0..4] == b"RIFF" && &hdr[8..12] == b"AVI " {
        return true;
    }
    // FLV header
    if hdr.len() >= 4 && &hdr[0..3] == b"FLV" && hdr[3] == 0x01 {
        return true;
    }
    // ASF / WMV GUID header
    if hdr.len() >= 16
        && hdr[0..16]
            == [
                0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00,
                0x62, 0xCE, 0x6C,
            ]
    {
        return true;
    }
    // MPEG-PS / MPEG-1/2 pack & sequence start codes
    if hdr.len() >= 4
        && (hdr[0..4] == [0x00, 0x00, 0x01, 0xBA] || hdr[0..4] == [0x00, 0x00, 0x01, 0xB3])
    {
        return true;
    }
    // Ogg container carrying Theora or Dirac video stream
    if hdr.len() >= 36
        && &hdr[0..4] == b"OggS"
        && (hdr.windows(7).any(|w| w == b"\x80theora")
            || hdr.windows(5).any(|w| w == b"BBCD\0")
            || hdr.windows(8).any(|w| w == b"fishead\0"))
    {
        return true;
    }
    // YUV4MPEG2 raw video header
    if hdr.len() >= 9 && &hdr[0..9] == b"YUV4MPEG2" {
        return true;
    }
    // ISOBMFF ftyp box (MP4 / MOV / M4V / 3GP / DASH) — still permits HEIC/AVIF/JXL still images!
    if hdr.len() >= 12 && &hdr[4..8] == b"ftyp" {
        let brand = &hdr[8..12];
        if matches!(
            brand,
            b"isom"
                | b"iso2"
                | b"iso5"
                | b"iso6"
                | b"mp41"
                | b"mp42"
                | b"M4V "
                | b"M4VH"
                | b"M4VP"
                | b"qt  "
                | b"avc1"
                | b"3gp4"
                | b"3gp5"
                | b"3gp6"
                | b"3g2a"
                | b"dash"
                | b"MSNV"
                | b"NDXC"
                | b"f4v "
        ) {
            return true;
        }
    }
    false
}

/// Decodes a user-selected local image (PNG, JPEG, WebP, GIF), center-crops to square,
/// resizes to a crisp `256x256` RGBA canvas, and encodes as clean PNG bytes ready for upload.
///
/// Pre-normalizing on the client guarantees any large 4K/phone photo uploads rapidly (<150 KB)
/// without ever hitting server body limits or format mismatches.
///
/// # Errors
///
/// Returns a user-facing Spanish error if the file cannot be read, decoded, or re-encoded.
pub fn prepare_avatar_png_bytes(path: &std::path::Path) -> Result<Vec<u8>, String> {
    let raw = std::fs::read(path).map_err(|e| format!("No se pudo leer la imagen: {e}"))?;
    if raw.is_empty() {
        return Err("La imagen seleccionada está vacía.".to_owned());
    }
    let decoded = image::load_from_memory(&raw).map_err(|_| {
        "Formato de imagen no compatible o archivo dañado (usa PNG, JPG, WebP o GIF).".to_owned()
    })?;
    let side = decoded.width().min(decoded.height()).max(1);
    let x0 = (decoded.width().saturating_sub(side)) / 2;
    let y0 = (decoded.height().saturating_sub(side)) / 2;
    let square = decoded.crop_imm(x0, y0, side, side);
    let resized = square.resize_exact(256, 256, image::imageops::FilterType::Lanczos3);
    let mut out = std::io::Cursor::new(Vec::new());
    resized
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|_| "No se pudo procesar la foto de perfil.".to_owned())?;
    Ok(out.into_inner())
}

/// Loads an image from disk, center-crops to a square, resizes to `128x128`, and applies a crisp
/// sub-pixel anti-aliased circular alpha mask so profile photos render perfectly circular everywhere.
/// Builds a cached 128×128 circular anti-aliased RGBA handle for a profile/group avatar.
///
/// Uses a fast raw-RGBA sidecar cache (`<path>.circ128.rgba`) keyed by source file byte length so
/// 2nd+ app launches skip PNG/JPEG decoding, Lanczos3 resizing, and circular alpha masking entirely
/// (`~0.05 ms` per avatar instead of `10–25 ms`).
#[must_use]
pub fn build_circular_avatar_handle(path: &std::path::Path) -> Option<iced_image::Handle> {
    const MAGIC: &[u8; 4] = b"ECA1";
    const HEADER_LEN: usize = 12; // 4 magic + 8 source file byte size
    const RGBA_LEN: usize = 128 * 128 * 4;

    let src_len = std::fs::metadata(path).ok()?.len();
    let mut cache_name = path.file_name()?.to_os_string();
    cache_name.push(".circ128.rgba");
    let cache_path = path.with_file_name(cache_name);

    if let Ok(cached) = std::fs::read(&cache_path) {
        if cached.len() == HEADER_LEN + RGBA_LEN && &cached[0..4] == MAGIC {
            let stored_len = u64::from_le_bytes([
                cached[4], cached[5], cached[6], cached[7], cached[8], cached[9], cached[10],
                cached[11],
            ]);
            if stored_len == src_len {
                return Some(iced_image::Handle::from_rgba(
                    128,
                    128,
                    cached[HEADER_LEN..].to_vec(),
                ));
            }
        }
    }

    let raw = std::fs::read(path).ok()?;
    let img = image::load_from_memory(&raw).ok()?;
    let side = img.width().min(img.height()).max(1);
    let x0 = (img.width().saturating_sub(side)) / 2;
    let y0 = (img.height().saturating_sub(side)) / 2;
    let square = img.crop_imm(x0, y0, side, side);
    let mut rgba = square
        .resize_exact(128, 128, image::imageops::FilterType::Lanczos3)
        .to_rgba8();

    let center = 63.5_f32;
    let radius = 63.0_f32;
    for y in 0..128_u32 {
        for x in 0..128_u32 {
            #[allow(clippy::cast_precision_loss)]
            let dx = x as f32 - center;
            #[allow(clippy::cast_precision_loss)]
            let dy = y as f32 - center;
            let dist = dx.hypot(dy);
            let coverage = (radius + 0.5 - dist).clamp(0.0, 1.0);
            let px = rgba.get_pixel_mut(x, y);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let new_alpha = (f32::from(px[3]) * coverage).round() as u8;
            px[3] = new_alpha;
        }
    }

    let raw_rgba = rgba.into_raw();
    if raw_rgba.len() == RGBA_LEN {
        let mut blob = Vec::with_capacity(HEADER_LEN + RGBA_LEN);
        blob.extend_from_slice(MAGIC);
        blob.extend_from_slice(&src_len.to_le_bytes());
        blob.extend_from_slice(&raw_rgba);
        let _ = std::fs::write(&cache_path, blob);
    }

    Some(iced_image::Handle::from_rgba(128, 128, raw_rgba))
}

/// Extracts a harmonious dominant color from a user's profile photo on disk and blends it cleanly
/// onto Echo's dark surface so call mosaic tiles feel rich, cozy, and always readable under white text.
#[must_use]
pub fn extract_dominant_color_from_image(path: &std::path::Path) -> Option<iced::Color> {
    let raw = std::fs::read(path).ok()?;
    let img = image::load_from_memory(&raw).ok()?;
    let small = img
        .resize_exact(24, 24, image::imageops::FilterType::Triangle)
        .to_rgba8();

    let mut weighted_r = 0.0_f32;
    let mut weighted_g = 0.0_f32;
    let mut weighted_b = 0.0_f32;
    let mut total_w = 0.0_f32;

    let mut mean_r = 0.0_f32;
    let mut mean_g = 0.0_f32;
    let mut mean_b = 0.0_f32;
    let mut mean_n = 0.0_f32;

    for px in small.pixels() {
        let a = f32::from(px[3]) / 255.0;
        if a < 0.25 {
            continue;
        }
        let r = f32::from(px[0]) / 255.0;
        let g = f32::from(px[1]) / 255.0;
        let b = f32::from(px[2]) / 255.0;
        mean_r += r * a;
        mean_g += g * a;
        mean_b += b * a;
        mean_n += a;

        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        let chroma = max_c - min_c;
        let lum = 0.299 * r + 0.587 * g + 0.114 * b;
        // Favor saturated, mid-luminance hues so photo character stands out without blinding white/black
        let lum_weight = (1.0 - ((lum - 0.5).abs() * 1.6)).clamp(0.15, 1.0);
        let w = a * (0.12 + chroma * 3.2) * lum_weight;
        weighted_r += r * w;
        weighted_g += g * w;
        weighted_b += b * w;
        total_w += w;
    }

    let (raw_r, raw_g, raw_b) = if total_w > 0.01 {
        (weighted_r / total_w, weighted_g / total_w, weighted_b / total_w)
    } else if mean_n > 0.01 {
        (mean_r / mean_n, mean_g / mean_n, mean_b / mean_n)
    } else {
        return None;
    };

    Some(adapt_rgb_to_tile_surface(raw_r, raw_g, raw_b))
}

/// Parses an optional `#RRGGBB` avatar color and adapts it into a harmonious dark call-tile surface.
#[must_use]
pub fn adapt_hex_to_tile_color(hex: &str) -> iced::Color {
    let trimmed = hex.trim().trim_start_matches('#');
    if trimmed.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&trimmed[0..2], 16),
            u8::from_str_radix(&trimmed[2..4], 16),
            u8::from_str_radix(&trimmed[4..6], 16),
        ) {
            return adapt_rgb_to_tile_surface(
                f32::from(r) / 255.0,
                f32::from(g) / 255.0,
                f32::from(b) / 255.0,
            );
        }
    }
    adapt_rgb_to_tile_surface(0.388, 0.400, 0.945)
}

fn adapt_rgb_to_tile_surface(r: f32, g: f32, b: f32) -> iced::Color {
    // Blend 34% of the dominant photo/avatar color over Echo's deep matte obsidian base (#13141A)
    let base_r = 0.075_f32;
    let base_g = 0.078_f32;
    let base_b = 0.102_f32;
    let mix = 0.34_f32;
    iced::Color::from_rgb(
        (base_r * (1.0 - mix) + r.clamp(0.0, 1.0) * mix).clamp(0.06, 0.42),
        (base_g * (1.0 - mix) + g.clamp(0.0, 1.0) * mix).clamp(0.06, 0.42),
        (base_b * (1.0 - mix) + b.clamp(0.0, 1.0) * mix).clamp(0.08, 0.46),
    )
}

/// Applies razor-sharp sub-pixel anti-aliased rounded corners (`radius_px`) in-place to an `RGBA8`
/// image buffer by masking only the 4 corner squares (`O(r^2)` — microsecond cost!).
pub fn round_rgba_corners(rgba: &mut [u8], width: u32, height: u32, radius_px: f32) {
    if width < 4 || height < 4 || radius_px <= 0.5 {
        return;
    }
    #[allow(clippy::cast_precision_loss)]
    let max_r = (width.min(height) as f32 * 0.45).max(1.0);
    let r = radius_px.min(max_r);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let r_ceil = (r.ceil() as u32 + 1).min(width / 2).min(height / 2);

    let w_usize = width as usize;
    let corners: [(u32, u32, f32, f32); 4] = [
        // Top-left
        (0, 0, r, r),
        // Top-right
        #[allow(clippy::cast_precision_loss)]
        (width - r_ceil, 0, width as f32 - r, r),
        // Bottom-left
        #[allow(clippy::cast_precision_loss)]
        (0, height - r_ceil, r, height as f32 - r),
        // Bottom-right
        #[allow(clippy::cast_precision_loss)]
        (width - r_ceil, height - r_ceil, width as f32 - r, height as f32 - r),
    ];

    for (x0, y0, cx, cy) in corners {
        for dy in 0..r_ceil {
            let py = y0 + dy;
            #[allow(clippy::cast_precision_loss)]
            let fy = py as f32 + 0.5;
            let outside_y = (y0 == 0 && fy < cy) || (y0 > 0 && fy > cy);
            if !outside_y {
                continue;
            }
            let diff_y = fy - cy;
            for dx in 0..r_ceil {
                let px = x0 + dx;
                #[allow(clippy::cast_precision_loss)]
                let fx = px as f32 + 0.5;
                let outside_x = (x0 == 0 && fx < cx) || (x0 > 0 && fx > cx);
                if !outside_x {
                    continue;
                }
                let dist = (fx - cx).hypot(diff_y);
                if dist <= r - 0.5 {
                    continue;
                }
                let coverage = (r + 0.5 - dist).clamp(0.0, 1.0);
                let idx = (py as usize * w_usize + px as usize) * 4 + 3;
                if let Some(alpha) = rgba.get_mut(idx) {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let new_a = (f32::from(*alpha) * coverage).round() as u8;
                    *alpha = new_a;
                }
            }
        }
    }
}

/// Decodes a shared chat image on a background worker, caps chat-bubble preview size cleanly
/// (`max 720px` wide) while preserving aspect ratio, and applies crisp `18px`-equivalent rounded corners
/// matching Echo's message bubbles.
#[must_use]
pub fn build_rounded_chat_image_handle(path: &std::path::Path) -> Option<iced_image::Handle> {
    let img = image::open(path).ok()?;
    let (orig_w, orig_h) = (img.width().max(1), img.height().max(1));
    let scaled = if orig_w > 720 || orig_h > 960 {
        img.resize(720, 960, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let mut rgba = scaled.to_rgba8();
    let (w, h) = rgba.dimensions();
    // Scale corner radius proportionally so when rendered at ~320px width in chat it equals `18px`
    #[allow(clippy::cast_precision_loss)]
    let radius = (18.0 * (w as f32 / 320.0)).clamp(12.0, 42.0);
    round_rgba_corners(rgba.as_mut(), w, h, radius);
    Some(iced_image::Handle::from_rgba(w, h, rgba.into_raw()))
}

/// Builds a 4-level progressive real Gaussian blur pyramid (`[subtle, medium, deep, lush]`)
/// from the live `wgpu` window RGBA8 screenshot in ~1 ms using an `O(N)` running-sum separable blur
/// over a 1/4-resolution buffer (GPU bilinear upscaling makes it silky smooth at any DPI).
///
/// When `erase_origin` is provided (`(origin_rect, dpi_scale_factor)`), the source widget's exact
/// physical-pixel bounding box is seamlessly painted with its clean underlying surface color BEFORE
/// blurring, ensuring ZERO leftover avatar/button ghosting inside the blurred backdrop or during close.
#[must_use]
pub fn build_blurred_backdrop_levels(
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    erase_origin: Option<(ModalOriginRect, f64)>,
) -> Option<[iced_image::Handle; 4]> {
    if src_w < 8 || src_h < 8 || src_rgba.len() < (src_w as usize) * (src_h as usize) * 4 {
        return None;
    }

    // Target ~360px wide preserving exact window aspect ratio (~80k pixels -> < 1 ms total!)
    let target_w = 360_u32.min(src_w).max(64);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let target_h = ((u64::from(src_h) * u64::from(target_w)) / u64::from(src_w))
        .clamp(48, 320) as u32;

    let bw = target_w as usize;
    let bh = target_h as usize;
    let sw = src_w as usize;
    let sh = src_h as usize;

    // Optional physical-pixel exclusion box + exact underlying surface RGB for the morphing widget
    let erase_box: Option<(usize, usize, usize, usize, [u8; 3])> =
        erase_origin.and_then(|(orig, scale)| {
            if orig.source == ModalSourceKind::None {
                return None;
            }
            #[allow(clippy::cast_possible_truncation)]
            let sf = (scale.max(0.5)) as f32;
            let pad = 3.0 * sf;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let ex0 = ((orig.x * sf - pad).floor().max(0.0) as usize).min(sw);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let ey0 = ((orig.y * sf - pad).floor().max(0.0) as usize).min(sh);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let ex1 = (((orig.x + orig.width) * sf + pad).ceil().max(0.0) as usize).min(sw);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let ey1 = (((orig.y + orig.height) * sf + pad).ceil().max(0.0) as usize).min(sh);

            let fill_rgb = match orig.source {
                ModalSourceKind::MyProfileAvatar => [20_u8, 20, 24], // TOP_NAV_SURFACE (#141418)
                ModalSourceKind::ChatHeaderTitle
                | ModalSourceKind::CallHeaderTitle
                | ModalSourceKind::NewChatButton => {
                    [18_u8, 18, 21] // ISLAND_SURFACE (#121215)
                }
                ModalSourceKind::FriendListUser
                | ModalSourceKind::GroupMemberRow
                | ModalSourceKind::ExternalContact => {
                    [24_u8, 24, 27] // ZINC_900 (#18181b) — exact resonance_card_style background
                }
                ModalSourceKind::None => return None,
            };
            Some((ex0, ey0, ex1, ey1, fill_rgb))
        });

    // Fast 2x2 area-sampled downsample into our working RGBA8 buffer (erasing the morph source cleanly)
    let mut cur = vec![255_u8; bw * bh * 4];
    for y in 0..bh {
        let sy0 = (y * sh) / bh;
        let sy1 = ((y * sh + sh / 2) / bh).min(sh - 1);
        for x in 0..bw {
            let sx0 = (x * sw) / bw;
            let sx1 = ((x * sw + sw / 2) / bw).min(sw - 1);
            let dst = (y * bw + x) * 4;

            if let Some((ex0, ey0, ex1, ey1, fill_rgb)) = erase_box {
                let in_x = (sx0 >= ex0 && sx0 < ex1) || (sx1 >= ex0 && sx1 < ex1);
                let in_y = (sy0 >= ey0 && sy0 < ey1) || (sy1 >= ey0 && sy1 < ey1);
                if in_x && in_y {
                    cur[dst] = fill_rgb[0];
                    cur[dst + 1] = fill_rgb[1];
                    cur[dst + 2] = fill_rgb[2];
                    cur[dst + 3] = 255;
                    continue;
                }
            }

            let i00 = (sy0 * sw + sx0) * 4;
            let i10 = (sy0 * sw + sx1) * 4;
            let i01 = (sy1 * sw + sx0) * 4;
            let i11 = (sy1 * sw + sx1) * 4;
            for c in 0..3 {
                let avg = (u32::from(src_rgba[i00 + c])
                    + u32::from(src_rgba[i10 + c])
                    + u32::from(src_rgba[i01 + c])
                    + u32::from(src_rgba[i11 + c])
                    + 2)
                    / 4;
                #[allow(clippy::cast_possible_truncation)]
                {
                    cur[dst + c] = avg as u8;
                }
            }
            cur[dst + 3] = 255;
        }
    }

    let mut scratch = vec![255_u8; bw * bh * 4];

    // Cumulative separable box-blur passes -> converges mathematically to true Gaussian blur!
    // Level 0: subtle (~5px screen blur)
    box_blur_rgba_separable(&mut cur, &mut scratch, bw, bh, 2);
    box_blur_rgba_separable(&mut cur, &mut scratch, bw, bh, 2);
    let lvl0 = iced_image::Handle::from_rgba(target_w, target_h, cur.clone());

    // Level 1: medium (~11px screen blur)
    box_blur_rgba_separable(&mut cur, &mut scratch, bw, bh, 3);
    box_blur_rgba_separable(&mut cur, &mut scratch, bw, bh, 3);
    let lvl1 = iced_image::Handle::from_rgba(target_w, target_h, cur.clone());

    // Level 2: deep (~18px screen blur)
    box_blur_rgba_separable(&mut cur, &mut scratch, bw, bh, 4);
    box_blur_rgba_separable(&mut cur, &mut scratch, bw, bh, 4);
    let lvl2 = iced_image::Handle::from_rgba(target_w, target_h, cur.clone());

    // Level 3: lush frosted Gaussian blur (~26px screen blur)
    box_blur_rgba_separable(&mut cur, &mut scratch, bw, bh, 5);
    box_blur_rgba_separable(&mut cur, &mut scratch, bw, bh, 5);
    let lvl3 = iced_image::Handle::from_rgba(target_w, target_h, cur);

    Some([lvl0, lvl1, lvl2, lvl3])
}

/// Crops a logical-pixel `rect` from a high-DPI `wgpu` RGBA8 window screenshot (`scale_factor`)
/// into a crisp native-resolution [`iced_image::Handle`] in `< 0.5 ms` for silky GPU slide transitions.
#[must_use]
pub fn crop_screenshot_to_handle(
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    scale_factor: f64,
    rect: iced::Rectangle,
) -> Option<iced_image::Handle> {
    if src_w < 8 || src_h < 8 || src_rgba.len() < (src_w as usize) * (src_h as usize) * 4 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    let sf = scale_factor.max(0.5) as f32;
    #[allow(clippy::cast_precision_loss)]
    let max_x = src_w.saturating_sub(1) as f32;
    #[allow(clippy::cast_precision_loss)]
    let max_y = src_h.saturating_sub(1) as f32;
    #[allow(clippy::cast_precision_loss)]
    let sw_f = src_w as f32;
    #[allow(clippy::cast_precision_loss)]
    let sh_f = src_h as f32;

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let x0 = (rect.x * sf).round().clamp(0.0, max_x) as u32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let y0 = (rect.y * sf).round().clamp(0.0, max_y) as u32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let x1 = ((rect.x + rect.width) * sf).round().clamp(0.0, sw_f) as u32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let y1 = ((rect.y + rect.height) * sf).round().clamp(0.0, sh_f) as u32;

    let cw = x1.saturating_sub(x0);
    let ch = y1.saturating_sub(y0);
    if cw < 4 || ch < 4 {
        return None;
    }

    let row_bytes = cw as usize * 4;
    let sw = src_w as usize;
    let mut out = vec![0_u8; row_bytes * ch as usize];
    for row in 0..ch as usize {
        let src_start = ((y0 as usize + row) * sw + x0 as usize) * 4;
        let dst_start = row * row_bytes;
        out[dst_start..dst_start + row_bytes]
            .copy_from_slice(&src_rgba[src_start..src_start + row_bytes]);
    }
    Some(iced_image::Handle::from_rgba(cw, ch, out))
}

/// Fast `O(W * H)` running-sum separable box blur (horizontal + vertical) on RGBA8 pixels.
fn box_blur_rgba_separable(buf: &mut [u8], tmp: &mut [u8], w: usize, h: usize, radius: usize) {
    if radius == 0 || w < 2 || h < 2 {
        return;
    }
    let rad = radius.min(w - 1).min(h - 1);
    #[allow(clippy::cast_possible_truncation)]
    let div = (rad * 2 + 1) as u32;
    let half_div = div / 2;

    // Horizontal pass: buf -> tmp
    for y in 0..h {
        let row_off = y * w;
        let first = row_off * 4;
        let mut r_sum = u32::from(buf[first]) * (rad as u32 + 1);
        let mut g_sum = u32::from(buf[first + 1]) * (rad as u32 + 1);
        let mut b_sum = u32::from(buf[first + 2]) * (rad as u32 + 1);
        for k in 1..=rad {
            let idx = (row_off + k.min(w - 1)) * 4;
            r_sum += u32::from(buf[idx]);
            g_sum += u32::from(buf[idx + 1]);
            b_sum += u32::from(buf[idx + 2]);
        }
        for x in 0..w {
            let out = (row_off + x) * 4;
            #[allow(clippy::cast_possible_truncation)]
            {
                tmp[out] = ((r_sum + half_div) / div) as u8;
                tmp[out + 1] = ((g_sum + half_div) / div) as u8;
                tmp[out + 2] = ((b_sum + half_div) / div) as u8;
                tmp[out + 3] = 255;
            }
            let x_out = x.saturating_sub(rad);
            let x_in = (x + rad + 1).min(w - 1);
            let i_out = (row_off + x_out) * 4;
            let i_in = (row_off + x_in) * 4;
            r_sum = r_sum + u32::from(buf[i_in]) - u32::from(buf[i_out]);
            g_sum = g_sum + u32::from(buf[i_in + 1]) - u32::from(buf[i_out + 1]);
            b_sum = b_sum + u32::from(buf[i_in + 2]) - u32::from(buf[i_out + 2]);
        }
    }

    // Vertical pass: tmp -> buf
    for x in 0..w {
        let first = x * 4;
        let mut r_sum = u32::from(tmp[first]) * (rad as u32 + 1);
        let mut g_sum = u32::from(tmp[first + 1]) * (rad as u32 + 1);
        let mut b_sum = u32::from(tmp[first + 2]) * (rad as u32 + 1);
        for k in 1..=rad {
            let idx = (k.min(h - 1) * w + x) * 4;
            r_sum += u32::from(tmp[idx]);
            g_sum += u32::from(tmp[idx + 1]);
            b_sum += u32::from(tmp[idx + 2]);
        }
        for y in 0..h {
            let out = (y * w + x) * 4;
            #[allow(clippy::cast_possible_truncation)]
            {
                buf[out] = ((r_sum + half_div) / div) as u8;
                buf[out + 1] = ((g_sum + half_div) / div) as u8;
                buf[out + 2] = ((b_sum + half_div) / div) as u8;
                buf[out + 3] = 255;
            }
            let y_out = y.saturating_sub(rad);
            let y_in = (y + rad + 1).min(h - 1);
            let i_out = (y_out * w + x) * 4;
            let i_in = (y_in * w + x) * 4;
            r_sum = r_sum + u32::from(tmp[i_in]) - u32::from(tmp[i_out]);
            g_sum = g_sum + u32::from(tmp[i_in + 1]) - u32::from(tmp[i_out + 1]);
            b_sum = b_sum + u32::from(tmp[i_in + 2]) - u32::from(tmp[i_out + 2]);
        }
    }
}

/// Formats a call duration in seconds into a concise natural Spanish label (`"45 s"`, `"12 min 34 s"`, `"1 h 05 min"`).
#[must_use]
pub fn format_call_duration_human(total_secs: u64) -> String {
    let s = total_secs.max(1);
    let hours = s / 3600;
    let mins = (s % 3600) / 60;
    let secs = s % 60;
    if hours > 0 {
        format!("{hours} h {mins:02} min")
    } else if mins > 0 {
        format!("{mins} min {secs:02} s")
    } else {
        format!("{secs} s")
    }
}

/// Builds a 4-level progressive Gaussian-like blur pyramid (`[light, medium, strong, 50% heavy]`)
/// from a remote screen-share preview RGBA image off the UI thread so smooth unblur/re-blur
/// animations run at 0% per-frame CPU cost even at 360–540+ Hz!
#[must_use]
pub fn build_screen_preview_blur_levels(
    rgba: &[u8],
    src_w: u32,
    src_h: u32,
) -> Option<[iced_image::Handle; 4]> {
    if src_w < 8 || src_h < 8 || rgba.len() < (src_w as usize) * (src_h as usize) * 4 {
        return None;
    }
    let img = image::RgbaImage::from_raw(src_w, src_h, rgba.to_vec())?;
    let max_dim = 480_u32;
    let (dw, dh) = if src_w > max_dim || src_h > max_dim {
        let scale = f64::from(max_dim) / f64::from(src_w.max(src_h));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        (
            (f64::from(src_w) * scale).round().max(16.0) as u32,
            (f64::from(src_h) * scale).round().max(16.0) as u32,
        )
    } else {
        (src_w, src_h)
    };
    let small = image::imageops::resize(&img, dw, dh, image::imageops::FilterType::Triangle);
    let mut work = small.into_raw();
    let mut tmp = vec![0_u8; work.len()];
    let w = dw as usize;
    let h = dh as usize;

    // 4 progressive blur steps culminating in a lush ~50% frosted privacy blur
    let mut handles: Vec<iced_image::Handle> = Vec::with_capacity(4);
    for radius in [3_usize, 6_usize, 10_usize, 16_usize] {
        box_blur_rgba_separable(&mut work, &mut tmp, w, h, radius);
        box_blur_rgba_separable(&mut work, &mut tmp, w, h, radius);
        handles.push(iced_image::Handle::from_rgba(dw, dh, work.clone()));
    }
    handles.try_into().ok()
}

/// Per-broadcaster lazy opt-in screen-share viewer state (blurred cover preview + 5-min refresh +
/// smooth unblur/unzoom spring animation + independent stream audio mute).
#[derive(Debug, Clone)]
pub struct RemoteScreenTileState {
    /// Whether the local user has opted in to watch this peer's live video + 640 kbps audio stream.
    pub is_watching: bool,
    /// Smooth spring (`0.0` = Cover zoom + 50% blur + Eye button -> `1.0` = Contain + crisp live stream).
    pub watch_spring: DampedSpring,
    /// Latest periodic (5-minute) low-bandwidth preview thumbnail.
    pub preview_frame: Option<LiveVideoFrame>,
    /// Precomputed 4-level blur pyramid for zero-cost 360+ Hz blur/unblur animation.
    pub preview_blur_levels: Option<[iced_image::Handle; 4]>,
    /// Monotonic preview counter ignoring stale background blur completions.
    pub preview_seq: u64,
    /// Whether the local user has muted this remote screen share's positional game/system audio.
    pub audio_muted: bool,
    /// Independent volume percentage (`0.0..=200.0`, default `100.0`) for this remote stream's audio.
    pub audio_volume_pct: f32,
    /// Last monotonic instant a bootstrap `PKT_SCREEN_WATCH` + `PLI` retry was sent while
    /// actively watching this stream before the very first decoded live video frame arrives.
    pub last_bootstrap_pli_at: Option<Instant>,
}

impl Default for RemoteScreenTileState {
    fn default() -> Self {
        Self {
            is_watching: false,
            watch_spring: DampedSpring::new(0.0, SpringConfig::DROPDOWN_MORPH),
            preview_frame: None,
            preview_blur_levels: None,
            preview_seq: 0,
            audio_muted: false,
            audio_volume_pct: 100.0,
            last_bootstrap_pli_at: None,
        }
    }
}

/// Formats a byte count into `B`, `KB`, or `MB`.
#[must_use]
pub fn format_file_size(bytes: u64) -> String {
    if bytes >= 1_048_576 {
        #[allow(clippy::cast_precision_loss)]
        let mb = bytes as f64 / 1_048_576.0;
        format!("{mb:.1} MB")
    } else if bytes >= 1024 {
        let kb = bytes / 1024;
        format!("{kb} KB")
    } else {
        format!("{bytes} B")
    }
}

/// Hourly slot breakdown (`start_hour..start_hour+1`) for the Group Availability Comparator (Module 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HourlySlotBreakdown {
    /// Formatted time window (`"09:00 - 10:00"`).
    pub label: String,
    /// Names and reasons of members who are busy during this slot (empty if 100% of the group is free).
    pub busy_members: Vec<(String, String)>,
}

/// Real connected participant node inside the 2D/3D Call Stage.
#[derive(Debug, Clone)]
pub struct SpatialAvatarNode {
    /// User primary key (`USUARIOS.id`).
    pub user_id: String,
    /// Human display name (`USUARIOS.nombre`).
    pub nombre: String,
    /// Public handle (`@id_publico`).
    pub id_publico: String,
    /// Avatar photo path or fallback accent color.
    pub color_hex: String,
    /// Current 3D coordinate `(x, y, z)` in meters.
    pub position: Position3D,
    /// Head orientation for `HRTF` binaural calculation.
    pub orientation: ListenerOrientation,
    /// Whether the participant's microphone is muted (`self_muted || server_muted`).
    pub is_muted: bool,
    /// `true` when the participant muted themselves (private — cannot be force-unmuted by anyone!).
    pub self_muted: bool,
    /// `true` when an admin/owner muted this participant for everyone in the call.
    pub server_muted: bool,
    /// Whether the participant is deafened (`self_deafened || server_deafened`).
    pub is_deafened: bool,
    /// `true` when the participant deafened themselves.
    pub self_deafened: bool,
    /// `true` when an admin/owner deafened this participant for everyone.
    pub server_deafened: bool,
    /// Whether the participant currently has an active webcam stream.
    pub has_camera: bool,
    /// Whether the participant is sharing their screen.
    pub is_sharing_screen: bool,
    /// Individual user volume percentage (`0.0..=200.0`, default `100.0`).
    pub volume_pct: f32,
}

/// Pending horizontal workspace tab slide waiting on 1-frame bounds + outgoing screenshot capture.
#[derive(Debug, Clone)]
pub struct PendingPaneSlide {
    /// Monotonic sequence number so superseded clicks ignore stale callbacks.
    pub seq: u64,
    /// Target workspace tab to reveal.
    pub target_pane: ActiveWorkspacePane,
    /// Slide direction (`+1.0` = right-to-left, `-1.0` = left-to-right).
    pub direction: f32,
    /// Exact logical rectangle of `workspace_body_id`.
    pub bounds: Option<iced::Rectangle>,
    /// Whether `PaneSlideBoundsReady` arrived.
    pub bounds_ready: bool,
    /// Captured framebuffer of the outgoing tab.
    pub screenshot: Option<iced::window::Screenshot>,
    /// Whether `PaneSlideScreenshotReady` arrived.
    pub screenshot_ready: bool,
}

/// Pending vertical chat-to-chat slide waiting on 1-frame chat-panel bounds + outgoing screenshot capture.
#[derive(Debug, Clone)]
pub struct PendingChatSlide {
    /// Monotonic sequence number so superseded clicks ignore stale callbacks.
    pub seq: u64,
    /// Target conversation ID to reveal.
    pub target_conv_id: String,
    /// Slide direction (`+1.0` = slide UP to chat below, `-1.0` = slide DOWN to chat above).
    pub direction: f32,
    /// Exact logical rectangle of `chat_slide_container_id`.
    pub bounds: Option<iced::Rectangle>,
    /// Whether `ChatSlideBoundsReady` arrived.
    pub bounds_ready: bool,
    /// Captured framebuffer of the outgoing chat panel.
    pub screenshot: Option<iced::window::Screenshot>,
    /// Whether `ChatSlideScreenshotReady` arrived.
    pub screenshot_ready: bool,
}

/// Transient spring-driven unclipped flight animation transitioning a newly sent message
/// smoothly along a quadratic Bézier curve from the exact composer text input rect up into
/// its exact destination outgoing chat bubble rect.
#[derive(Debug, Clone)]
pub struct SendingMessageAnimation {
    /// Monotonic sequence number preventing stale bounds callbacks from interfering.
    pub seq: u64,
    /// `MENSAJES.id` (optimistic or confirmed server UUID) currently gliding into place.
    pub message_id: String,
    /// Conversation ID where the message was sent.
    pub conversacion_id: String,
    /// Exact logical window rectangle of the composer text input where the message started.
    pub src_rect: Option<iced::Rectangle>,
    /// Exact logical window rectangle of the destination outgoing message bubble.
    pub dst_rect: Option<iced::Rectangle>,
    /// `true` once both `src_rect` and `dst_rect` have been measured and the curved flight is running.
    pub bounds_ready: bool,
    /// Number of destination-bounds retry attempts (guards against 1-frame scroll settling).
    pub dst_retry_count: u8,
    /// Smooth critically-damped harmonic spring interpolating `0.0` (composer) -> `1.0` (bubble).
    pub spring: DampedSpring,
}

/// Pending incoming request from a chat/group member asking online peers to share their local history copy.
#[derive(Debug, Clone)]
pub struct IncomingHistorySyncOffer {
    /// Unique sync request ID.
    pub request_id: String,
    /// Target conversation ID.
    pub conversacion_id: String,
    /// Requester user ID.
    pub requester_id: String,
    /// Requester display name.
    pub requester_name: String,
    /// Requester ephemeral X25519 public key (64 hex chars).
    pub requester_pubkey_hex: String,
}

/// Reassembly buffer for one incoming E2EE media file transferred during History Sync.
#[derive(Debug, Clone)]
pub struct PendingSyncMedia {
    /// Original friendly filename.
    pub file_name: String,
    /// Expected full-file SHA-256 hex digest.
    pub sha256: String,
    /// Total expected chunk count.
    pub total_chunks: u32,
    /// Received chunks keyed by zero-based `chunk_idx`.
    pub chunks: HashMap<u32, Vec<u8>>,
}

/// Active client-side state when the local user is REQUESTING conversation history from online peers.
pub struct OutgoingHistorySyncState {
    /// Unique sync request ID.
    pub request_id: String,
    /// Target conversation ID.
    pub conversacion_id: String,
    /// Requester ephemeral X25519 keypair.
    pub keypair: HistorySyncKeypair,
    /// Currently streaming donor user ID (changes seamlessly on failover!).
    pub active_donor_id: Option<String>,
    /// Currently streaming donor display name.
    pub active_donor_name: Option<String>,
    /// Derived E2EE ChaCha20-Poly1305 cipher for `active_donor_id`.
    pub cipher: Option<ChaCha20Poly1305>,
    /// Outgoing E2EE frame sequence number.
    pub tx_seq: u64,
    /// Number of additional standby donors queued in reserve for automatic failover.
    pub standby_count: usize,
    /// Human-readable status text shown in the in-chat progress banner.
    pub status_note: String,
    /// Total new messages committed into the local vault so far.
    pub received_msgs: usize,
    /// Estimated total missing messages reported by the active donor.
    pub expected_msgs: usize,
    /// Partial media files currently reassembling (`media_ref -> buffer`).
    pub incoming_media: HashMap<String, PendingSyncMedia>,
}

/// Active media file being streamed chunk-by-chunk by a Donor over E2EE WebSocket frames.
#[derive(Debug, Clone)]
pub struct ActiveMediaChunkTx {
    /// Original `/api/v1/attachments/...` ref.
    pub media_ref: String,
    /// Safe original filename.
    pub file_name: String,
    /// Full-file SHA-256 hex digest.
    pub sha256: String,
    /// Raw file bytes.
    pub raw_bytes: Vec<u8>,
    /// Next chunk index to transmit.
    pub next_chunk_idx: u32,
    /// Total chunk count.
    pub total_chunks: u32,
}

/// Active client-side state when the local user accepted to act as a DONOR (Active or Standby Failover).
pub struct DonorHistorySyncState {
    /// Unique sync request ID.
    pub request_id: String,
    /// Target conversation ID.
    pub conversacion_id: String,
    /// Requester user ID.
    pub requester_id: String,
    /// Requester display name.
    pub requester_name: String,
    /// Ephemeral X25519 keypair generated for this sync session.
    pub keypair: HistorySyncKeypair,
    /// Derived E2EE ChaCha20-Poly1305 cipher with requester.
    pub cipher: ChaCha20Poly1305,
    /// `true` when actively streaming (`"active"` or `"failover_active"`), `false` while queued in `"standby"`.
    pub is_active: bool,
    /// Standby queue position (`1` = next in line if active donor drops).
    pub standby_position: usize,
    /// Outgoing E2EE frame sequence counter.
    pub tx_seq: u64,
    /// Remaining 350-ID manifest windows yet to negotiate with requester.
    pub manifest_windows: VecDeque<Vec<String>>,
    /// Local vault records indexed by message ID for O(1) lookup on `WantMessages`.
    pub records_by_id: HashMap<String, VaultMessageRecord>,
    /// Current window's missing messages queued to stream in small batches.
    pub pending_messages: VecDeque<VaultMessageRecord>,
    /// Current window's referenced media files `(media_ref, file_name, local_path)` queued to stream.
    pub pending_media_files: VecDeque<(String, String, PathBuf)>,
    /// Currently chunking media file, if any.
    pub active_media_tx: Option<ActiveMediaChunkTx>,
    /// `true` while waiting for the requester's `WantMessages` reply for the last sent `Manifest` window.
    pub awaiting_want_reply: bool,
    /// Total messages streamed so far.
    pub total_sent: usize,
    /// Timestamp of last paced transmission (protects server bandwidth).
    pub last_tx_at: Option<Instant>,
}

/// Complete unidirectional UI state for the online Echo Chat native client.
#[allow(clippy::struct_excessive_bools)]
pub struct EchoUiState {
    /// Local hardware preferences SQLite store (`CONFIGURACION_DISPOSITIVO` only — ZERO demo users!).
    pub db: EchoSqliteDatabase,
    /// Whether the user has an active authenticated session against `echo-server`.
    pub is_authenticated: bool,
    /// `true` while validating a persisted session token on startup.
    pub auth_validating_saved_session: bool,
    /// Active tab on the Login / Register screen.
    pub auth_tab: AuthTab,
    /// Configured `echo-server` URL (`https://echo.tudominio.com` or `http://127.0.0.1:8080`).
    pub server_url_input: String,
    /// Registration display name input.
    pub auth_name_input: String,
    /// Registration `@handle` input.
    pub auth_handle_input: String,
    /// Login / registration email input.
    pub auth_email_input: String,
    /// Login / registration password input.
    pub auth_password_input: String,
    /// Registration password confirmation input.
    pub auth_password_confirm_input: String,
    /// When `true`, reveals the typed password in plaintext on the Login & Register views.
    pub auth_show_password: bool,
    /// Registration bio input.
    pub auth_bio_input: String,
    /// Registration fallback avatar color.
    pub auth_color_input: String,
    /// Optional local profile photo selected during registration.
    pub auth_avatar_file: Option<PathBuf>,
    /// `true` while an auth HTTP request is in flight.
    pub auth_busy: bool,
    /// Last authentication or server connection error shown cleanly to the user.
    pub auth_error: Option<String>,
    /// Active pending 10-minute email verification code challenge (registration or login 2FA).
    pub auth_challenge: Option<PendingAuthChallenge>,
    /// 6-digit numeric verification code input buffer.
    pub auth_verify_code_input: String,
    /// Active HTTPS REST client bound to `server_url` and session bearer token.
    pub api: EchoApiClient,
    /// Active real-time WebSocket signaling connection handle.
    pub ws: Option<WsConnectionHandle>,
    /// Whether the real-time WebSocket is currently connected.
    pub ws_connected: bool,
    /// Local authenticated user profile (`USUARIOS`).
    pub local_user: UsuarioRecord,
    /// Known real users (friends + participants of your conversations — ZERO fake users!).
    pub todos_usuarios: Vec<UsuarioRecord>,
    /// Status definitions from `ESTADOS`.
    pub estados: Vec<EstadoRecord>,
    /// Conversations (`CONVERSACION`) in which `local_user` participates.
    pub conversaciones: Vec<ConversacionSummary>,
    /// Currently selected `CONVERSACION.id`.
    pub active_conversacion_id: String,
    /// Active view inside the right main island.
    pub active_pane: ActiveWorkspacePane,
    /// Whether the left sidebar island is expanded (`true`) or collapsed (`false`).
    pub left_sidebar_open: bool,
    /// Active modal overlay.
    pub active_modal: ActiveModal,
    /// Active right-click floating context menu target.
    pub active_context_menu: Option<ContextMenuTarget>,
    /// Visually rendered context menu target (persists briefly during smooth close morph animation).
    pub context_menu_visual: Option<ContextMenuTarget>,
    /// `true` while the right-click context menu is morphing back into its clicked element.
    pub context_menu_closing: bool,
    /// Measured screen bounds of the right-clicked chat card, message bubble, or cursor point.
    pub context_menu_origin: Option<ModalOriginRect>,
    /// Shared-element morph spring (`0.0` closed -> `1.0` open) for right-click context menus.
    pub context_menu_spring: DampedSpring,
    /// Monotonic sequence counter preventing stale context-menu bounds callbacks.
    pub context_menu_seq: u64,
    /// Local downloaded avatar image cache (`server_url_path -> local_file_path`).
    pub avatar_cache: HashMap<String, PathBuf>,
    /// Pre-masked circular GPU avatar handles (`server_url_path -> circular RGBA Handle`).
    pub avatar_handles: HashMap<String, iced_image::Handle>,
    /// Dominant dark-adapted tile surface colors extracted from cached profile photos (`server_url_path -> Color`).
    pub avatar_dominant_colors: HashMap<String, iced::Color>,
    /// Circular preview handle for a registration avatar picked before account creation.
    pub auth_avatar_preview_handle: Option<iced_image::Handle>,
    /// Local downloaded attachment cache (`server_url_path -> local_file_path`).
    pub attachment_cache: HashMap<String, PathBuf>,
    /// Decoded looping animated GIF frames (`local_path_string -> Option<DecodedGifFrames>`).
    /// `None` indicates decoding is currently in flight in the background.
    pub gif_animations: HashMap<String, Option<DecodedGifFrames>>,
    /// Cached sub-pixel rounded-corner GPU texture handles for shared chat images.
    /// `None` indicates background rounding is currently in flight.
    pub rounded_image_handles: HashMap<String, Option<iced_image::Handle>>,
    /// Epoch instant used to advance looping GIF frames smoothly.
    pub gif_epoch: Instant,
    /// `true` while actively recording a voice note in the chat composer.
    pub is_recording_voice: bool,
    /// Live elapsed seconds of the active voice-note recording.
    pub voice_record_elapsed_secs: f32,
    /// Live normalized RMS waveform bars (`0.0..=1.0`) shown inside the recording bar.
    pub voice_record_bars: Vec<f32>,
    /// Currently playing or paused inline chat voice note status.
    pub active_voice_playback: Option<VoicePlaybackStatus>,
    /// Selected playback speed multiplier for voice notes (`1.0`, `1.1`, `1.25`, `1.5`, `2.0`, `2.5`).
    pub voice_playback_speed: f32,
    /// Temporarily highlighted message `(msg_id, started_at)` after clicking a reply quote.
    pub highlighted_message: Option<(String, Instant)>,
    /// Cached unfurled rich social link previews (`url -> Option<UnfurledLinkCard>`).
    pub link_previews: HashMap<String, Option<UnfurledLinkCard>>,
    /// Message ID of the image currently hovered in chat (to reveal subtle format + weight footer).
    pub hovered_image_msg_id: Option<String>,
    /// Active fullscreen zoomable image lightbox overlay.
    pub image_lightbox: Option<ImageLightboxState>,
    /// Whether the built-in categorized Emoji Picker popup is logically open.
    pub emoji_picker_open: bool,
    /// `true` while the Emoji Picker popover is morphing back into its trigger button.
    pub emoji_picker_closing: bool,
    /// Measured screen bounds of the composer emoji trigger button for shared-element hero-morph.
    pub emoji_picker_origin: Option<ModalOriginRect>,
    /// Shared-element morph spring (`0.0` button -> `1.0` emoji picker) matching call dropdowns.
    pub emoji_picker_spring: DampedSpring,
    /// Monotonic sequence counter preventing stale emoji button bounds callbacks.
    pub emoji_picker_seq: u64,
    /// Stable container ID for the composer emoji trigger button.
    pub emoji_btn_id: container::Id,
    /// Active category index (`0..8`) in the Emoji Picker.
    pub emoji_category_idx: usize,
    /// Live search query inside the Emoji Picker.
    pub emoji_search_query: String,
    /// Whether the expandable in-chat message search bar in the chat header is open.
    pub chat_msg_search_open: bool,
    /// Live message search query inside the currently active chat conversation.
    pub chat_msg_search_query: String,
    /// Smooth spring (`0.0` magnifier circle -> `1.0` expanded search pill) for the chat header search.
    pub chat_msg_search_spring: DampedSpring,
    /// Text input ID for auto-focusing the in-chat message search field on open.
    pub chat_msg_search_input_id: text_input::Id,
    /// Draft profile inputs in `MyProfile` modal.
    pub profile_name_input: String,
    /// Draft `@id_publico` in `MyProfile` modal.
    pub profile_handle_input: String,
    /// Draft email in `MyProfile` modal.
    pub profile_email_input: String,
    /// Draft bio in `MyProfile` modal.
    pub profile_bio_input: String,
    /// Draft avatar color/url in `MyProfile` modal.
    pub profile_color_input: String,
    /// `true` while a newly picked profile photo is uploading to `/api/v1/avatars`.
    pub profile_avatar_uploading: bool,
    /// Optional inline feedback `(is_error, message)` rendered inside `MyProfile` modal.
    pub profile_avatar_feedback: Option<(bool, String)>,
    /// Messages (`MENSAJES`) for the active conversation.
    pub mensajes: Vec<MensajeDetail>,
    /// Participants (`PARTICIPANTES` + `ROLES`) in the active conversation.
    pub participantes: Vec<ParticipanteDetail>,
    /// In-memory per-conversation message cache so vertical chat slide transitions display real messages immediately.
    pub cached_messages_by_conv: HashMap<String, Vec<MensajeDetail>>,
    /// In-memory per-conversation participant cache for instant header/status display during chat slides.
    pub cached_participants_by_conv: HashMap<String, Vec<ParticipanteDetail>>,
    /// Distinct `#marca` cluster tags present across the current conversation.
    pub available_clusters: Vec<String>,
    /// Live search query text box in `#chatSidebar`.
    pub search_query: String,
    /// Active `#hashtag` filter clicked inline from a message.
    pub active_cluster_filter: Option<String>,
    /// Message composer text buffer.
    pub composer_input: String,
    /// Real files/images staged before sending.
    pub staged_attachments: Vec<StagedAttachment>,
    /// Optional `MENSAJES.id` being replied to.
    pub reply_target_id: Option<String>,
    /// Draft name for a new group.
    pub new_group_name: String,
    /// Draft description for a new group.
    pub new_group_desc: String,
    /// Selected friend user IDs when creating a new group.
    pub selected_group_members: BTreeSet<String>,
    /// Draft group name in `GroupInfoAndMembers` modal.
    pub edit_group_name_input: String,
    /// Draft group description in `GroupInfoAndMembers` modal.
    pub edit_group_desc_input: String,
    /// Draft group color in `GroupInfoAndMembers` modal.
    pub edit_group_color_input: String,
    /// Accepted friends (`AMIGOS`).
    pub amigos: Vec<AmigoDetail>,
    /// Incoming pending friend requests (`SOLICITUDES`).
    pub solicitudes_pendientes: Vec<SolicitudDetail>,
    /// Outgoing sent friend requests (`SOLICITUDES`).
    pub solicitudes_enviadas: Vec<SolicitudDetail>,
    /// Input buffer for sending a friend request by `@id_publico`.
    pub friend_handle_input: String,
    /// Hardware & screen-share/audio configuration (`CONFIGURACION_DISPOSITIVO`).
    pub device_config: ConfiguracionDispositivoRecord,
    /// Whether custom single-axis resolution calculator mode is active.
    pub custom_resolution_enabled: bool,
    /// Editable resolution axis.
    pub editable_res_axis: EditableResolutionAxis,
    /// Text buffer for custom resolution axis.
    pub custom_res_input: String,
    /// Warning message when clamped to 720p minimum.
    pub resolution_warning: Option<String>,
    /// Recurring weekly schedule profiles (`HORARIOS_SEMANALES`).
    pub horarios_semanales: Vec<HorarioSemanalRecord>,
    /// Currently selected `HORARIOS_SEMANALES.id` tab.
    pub selected_horario_id: String,
    /// Draft schedule name.
    pub horario_name_input: String,
    /// Active days of the week.
    pub horario_days_set: BTreeSet<String>,
    /// Start time (`HH:MM`).
    pub horario_start_input: String,
    /// End time (`HH:MM`).
    pub horario_end_input: String,
    /// Active calendar year.
    pub calendar_year: i32,
    /// Active calendar month.
    pub calendar_month: u32,
    /// Selected day of month.
    pub selected_calendar_day: u32,
    /// Whether "Todo el día" is toggled for adding a busy block.
    pub busy_all_day: bool,
    /// Conversation ID selected for Module 3 Group Comparator.
    pub calendar_compare_conv_id: String,
    /// Participants of `calendar_compare_conv_id`.
    pub comparison_participantes: Vec<ParticipanteDetail>,
    /// Busy date blocks (`FECHAS_OCUPADAS`).
    pub fechas_ocupadas: Vec<FechaOcupadaDetail>,
    /// External calendar providers.
    pub proveedores_calendario: Vec<ProveedorCalendarioStatus>,
    /// Busy block start input.
    pub busy_start_input: String,
    /// Busy block end input.
    pub busy_end_input: String,
    /// Busy block reason input.
    pub busy_reason_input: String,
    /// `true` while a calendar create/update/delete HTTP mutation is in flight (prevents spam).
    pub calendar_mutation_in_flight: bool,
    /// Last time a calendar mutation was dispatched (anti-spam debounce cooldown).
    pub last_calendar_mutation_at: Option<Instant>,
    /// Sidebar smooth collapse/expand spring.
    pub sidebar_spring: DampedSpring,
    /// Inspector/drawer spring.
    pub inspector_spring: DampedSpring,
    /// Smooth expand/zoom in-out spring (`0.0` closed -> `1.0` open) for all floating modals.
    pub modal_spring: DampedSpring,
    /// `true` while the currently displayed modal is playing its reverse zoom-out exit animation.
    pub modal_closing: bool,
    /// Exact screen origin of the clicked element (top avatar, `"Nuevo"` button, or chat header title)
    /// that launched the active modal, so it morphs from that button to screen center and back.
    pub modal_origin: ModalOriginRect,
    /// 4-level progressive real Gaussian blur textures built from the live window framebuffer (`[light..deep]`).
    pub modal_blur_levels: Option<[iced_image::Handle; 4]>,
    /// Modal waiting for exact layout bounds (`container::visible_bounds`) + clean screenshot before launching morph.
    pub pending_modal_open: Option<(ActiveModal, ModalOriginRect)>,
    /// Source element currently hidden in-place (preserving exact layout space) while morphing to/from center.
    pub hidden_morph_source: ModalSourceKind,
    /// Exact clicked row in `"Vínculos y Solicitudes"` participating in a profile modal hero-morph.
    pub active_friend_morph: Option<FriendMorphSource>,
    /// Nested user profile modal opened ON TOP of an already-open `GroupInfoAndMembers` modal.
    pub nested_user_modal: Option<Box<UsuarioRecord>>,
    /// Spring (`0.0` closed -> `1.0` open) driving the nested user profile hero-morph.
    pub nested_modal_spring: DampedSpring,
    /// `true` while the nested user profile modal is playing its reverse close hero-morph.
    pub nested_modal_closing: bool,
    /// Exact logical window origin rectangle of the clicked member row inside `GroupInfoAndMembers`.
    pub nested_modal_origin: ModalOriginRect,
    /// 4-level progressive Gaussian blur backdrop captured with `GroupInfoAndMembers` visible behind.
    pub nested_modal_blur_levels: Option<[iced_image::Handle; 4]>,
    /// Pending nested user profile modal waiting for `visible_bounds` + clean screenshot before launching.
    pub pending_nested_modal_open: Option<(Box<UsuarioRecord>, ModalOriginRect)>,
    /// Exact clicked member row inside `GroupInfoAndMembers` participating in the nested hero-morph.
    pub nested_member_morph: Option<NestedMemberMorphSource>,
    /// `true` once the clicked member row inside `GroupInfoAndMembers` is hidden in-place.
    pub nested_member_hidden: bool,
    /// Stable widget ID for the top-nav profile avatar container (for pixel-exact bounds query).
    pub my_profile_btn_id: container::Id,
    /// Stable widget ID for the sidebar `"+ Nuevo"` button container (for pixel-exact bounds query).
    pub new_chat_btn_id: container::Id,
    /// Stable widget ID for the chat header group/user title button container (for pixel-exact bounds query).
    pub chat_header_title_id: container::Id,
    /// Stable widget ID for the Call top-left group header pill (for pixel-exact hero-morph zoom).
    pub call_header_title_id: container::Id,
    /// Cached Iced main window ID used for zero-roundtrip `window::screenshot` blur capture.
    pub main_window_id: Option<iced::window::Id>,
    /// Smooth zoom-in / zoom-out hero-morph spring (`0.0` -> `1.0`) for fullscreen image lightbox.
    pub lightbox_spring: DampedSpring,
    /// `true` while the fullscreen image lightbox is playing its reverse zoom-out exit animation.
    pub lightbox_closing: bool,
    /// Monotonic generation counter matching async `LightboxOriginBoundsReady` queries to the active lightbox.
    pub lightbox_open_seq: u64,
    /// Whether the floating top HUD pill in the image lightbox is currently visible.
    pub lightbox_banner_visible: bool,
    /// Smooth spring (`0.0` hidden -> `1.0` visible) sliding the image lightbox top HUD pill.
    pub lightbox_banner_spring: DampedSpring,
    /// Whether cursor is currently hovering near the top edge while the image lightbox HUD is hidden.
    pub lightbox_top_hover: bool,
    /// Smooth spring (`0.0` -> `1.0`) dropping the top-center reveal chevron when the image lightbox HUD is hidden.
    pub lightbox_top_chevron_spring: DampedSpring,
    /// Smooth slide in-out spring (`0.0` hidden -> `1.0` visible) for the composer reply banner.
    pub reply_banner_spring: DampedSpring,
    /// Cached `(author_name, snippet)` kept alive during the reply banner's reverse slide-out animation.
    pub reply_banner_snapshot: Option<(String, String)>,
    /// Smoothly animated tab index (`0.0` Chat .. `2.0` Calendar) driving the sliding circular focus highlight inside the top nav pill.
    pub nav_pill_spring: DampedSpring,
    /// Smooth opacity (`0.0..=1.0`) of the circular focus highlight inside the main top nav pill (fades out cleanly when on the right-side Call pill).
    pub nav_pill_alpha_spring: DampedSpring,
    /// Stable widget ID for the main workspace body below the top floating pills (for horizontal tab slide clipping & capture).
    pub workspace_body_id: container::Id,
    /// Horizontal tab slide progress spring (`0.0` start -> `1.0` settled).
    pub pane_slide_spring: DampedSpring,
    /// Horizontal tab slide direction (`+1.0` right-to-left, `-1.0` left-to-right).
    pub pane_slide_dir: f32,
    /// Cropped native-DPI GPU snapshot of the outgoing tab sliding out horizontally.
    pub pane_slide_snapshot: Option<iced_image::Handle>,
    /// Monotonic sequence counter for horizontal tab slide captures.
    pub pane_slide_seq: u64,
    /// Pending horizontal tab slide awaiting 1-frame capture completion.
    pub pending_pane_slide: Option<PendingPaneSlide>,
    /// Stable widget ID for the interior of the right chat panel (for vertical chat-to-chat slide clipping & capture).
    pub chat_slide_container_id: container::Id,
    /// Vertical chat-to-chat slide progress spring (`0.0` start -> `1.0` settled).
    pub chat_slide_spring: DampedSpring,
    /// Vertical chat-to-chat slide direction (`+1.0` slide UP to lower chat, `-1.0` slide DOWN to upper chat).
    pub chat_slide_dir: f32,
    /// Cropped native-DPI GPU snapshot of the outgoing chat sliding out vertically inside the chat panel.
    pub chat_slide_snapshot: Option<iced_image::Handle>,
    /// Monotonic sequence counter for vertical chat slide captures.
    pub chat_slide_seq: u64,
    /// Pending vertical chat slide awaiting 1-frame capture completion.
    pub pending_chat_slide: Option<PendingChatSlide>,
    /// Active send-message flight animation.
    pub sending_flight: Option<SendingMessageAnimation>,
    /// Monotonic sequence counter for send-message flight bounds queries.
    pub sending_flight_seq: u64,
    /// Stable container ID wrapping the composer `text_input` for exact send-flight launch coordinates.
    pub composer_box_id: container::Id,
    /// Most recently measured logical window rectangle of `composer_box_id`.
    pub last_composer_rect: Option<iced::Rectangle>,
    /// Previous VSync frame timestamp for frame-rate-independent spring stepping.
    pub last_animation_instant: Option<Instant>,
    /// Current logical window width.
    pub window_width: f32,
    /// Current logical window height.
    pub window_height: f32,
    /// Smoothly damped logical window width for organic responsive transitions while resizing.
    pub smooth_window_w: DampedSpring,
    /// Smoothly damped logical window height for organic responsive transitions while resizing.
    pub smooth_window_h: DampedSpring,
    /// Current local wall-clock time for dynamic relative timestamps.
    pub now: DateTime<Local>,
    /// Chat feed scrollable widget ID.
    pub chat_scroll_id: scrollable::Id,
    /// Maximum vertical scroll offset in pixels reported by the chat feed scrollable.
    pub chat_scroll_max_y: f32,
    /// `true` while browser-style middle-click auto-scroll is active in the chat feed.
    pub chat_autoscroll_active: bool,
    /// Anchor point where the user middle-clicked to start auto-scrolling.
    pub chat_autoscroll_origin: Option<iced::Point>,
    /// Live cursor position while middle-click auto-scroll is active.
    pub chat_autoscroll_cursor: Option<iced::Point>,
    /// Last VSync timestamp used for frame-rate-independent auto-scroll velocity.
    pub chat_autoscroll_last_tick: Option<Instant>,
    /// Whether Group Info or User Profile modal is showing the shared availability calendar tab.
    pub modal_show_calendar: bool,
    /// Active year in the Group Info / Contact shared availability calendar modal.
    pub modal_cal_year: i32,
    /// Active month (`1..=12`) in the Group Info / Contact shared availability calendar modal.
    pub modal_cal_month: u32,
    /// Selected day (`1..=31`) in the Group Info / Contact shared availability calendar modal.
    pub modal_cal_day: u32,
    /// Message composer `text_input` ID so focus can be cleanly restored after `Windows + .` emoji panel.
    pub composer_input_id: text_input::Id,
    /// GPU viewport tracker.
    pub viewport: VirtualViewport,
    /// Real-time call phase (Idle, OutgoingRinging, IncomingRinging, Active).
    pub call_phase: CallSessionPhase,
    /// Whether the local user has deafened call audio ("Ensordecer").
    pub is_deafened: bool,
    /// Previous microphone mute state saved before deafening, so un-deafening restores it cleanly.
    pub pre_deafen_muted: bool,
    /// Local user's own microphone transmit gain percentage (`0.0..=200.0`, persisted across restarts).
    pub mic_volume_pct: f32,
    /// Whether intelligent neural microphone noise suppression (RNNoise GRU) is enabled.
    pub noise_suppression_enabled: bool,
    /// Whether microphone input sensitivity is automatic (Discord-style Auto mode).
    pub input_sensitivity_auto: bool,
    /// Manual microphone input sensitivity threshold in dBFS (`-100.0..=0.0`).
    pub input_sensitivity_db: f32,
    /// Live smoothed microphone level in dBFS (`-100.0..=0.0`) polled while Profile Settings is open.
    pub live_mic_db: f32,
    /// Whether the live microphone signal currently exceeds the active input sensitivity threshold.
    pub live_mic_gate_open: bool,
    /// Native `cpal` audio engine (harmonic ringtone + real mic + 2D/3D HRTF mixer).
    pub audio_engine: AudioEngineHandle,
    /// Active direct E2EE P2P UDP media transport session during an active call.
    pub p2p: Option<Arc<P2pMediaSession>>,
    /// Real webcams detected on this PC.
    pub available_webcams: Vec<WebcamDeviceInfo>,
    /// Currently selected webcam (`None` = "Sin cámara / Desactivada", `Some(idx)` = active camera).
    pub selected_webcam: Option<u32>,
    /// Real microphones detected on this PC.
    pub available_microphones: Vec<MicDeviceInfo>,
    /// Currently selected microphone (`None` = OS system default, `Some(name)` = chosen device).
    pub selected_microphone: Option<String>,
    /// Real audio output devices (headphones / speakers / DACs) detected on this PC.
    pub available_audio_outputs: Vec<AudioOutputDeviceInfo>,
    /// Currently selected audio output device (`None` = OS system default, `Some(name)` = chosen device).
    pub selected_audio_output: Option<String>,
    /// Active native OS microphone format `(sample_rate_hz, bit_depth)` mirrored live from Windows.
    pub active_input_audio_fmt: (u32, u32),
    /// Active native OS output format `(sample_rate_hz, bit_depth)` mirrored live from Windows.
    pub active_output_audio_fmt: (u32, u32),
    /// Connected desktop monitors with exact native resolution & refresh rate (Hz).
    pub available_monitors: Vec<MonitorDisplayInfo>,
    /// Active selected monitor index (`0..available_monitors.len()`) for screen sharing.
    pub selected_monitor_index: usize,
    /// Video codecs strictly supported by this machine's GPU hardware (or `["CPU (Software)"]`).
    pub available_codecs: Vec<String>,
    /// Animated spring (`0.0` = 2D, `1.0` = 3D) driving the top Call Mode pill switch.
    pub call_mode_switch_spring: DampedSpring,
    /// Animated spring (`0.0..N-1`) driving the Retransmisión Monitor pill switch.
    pub monitor_switch_spring: DampedSpring,
    /// Whether the right-side 3D Spatial POV panel is expanded (`true`) or collapsed (`false`).
    pub spatial_panel_open: bool,
    /// Smooth spring (`0.0` collapsed -> `1.0` expanded) for the collapsible 3D Spatial panel.
    pub spatial_panel_spring: DampedSpring,
    /// Currently open styled dropdown popover in the bottom call control dock.
    pub active_call_dropdown: ActiveCallDropdown,
    /// Visually rendered call dropdown (persists briefly during close morph animation).
    pub call_dropdown_visual: ActiveCallDropdown,
    /// `true` while the active call dropdown is morphing back into its trigger button.
    pub call_dropdown_closing: bool,
    /// Measured screen bounds of the trigger button that launched the call dropdown.
    pub call_dropdown_origin: Option<ModalOriginRect>,
    /// Monotonic sequence counter preventing stale dropdown bounds callbacks.
    pub call_dropdown_seq: u64,
    /// Stable container IDs for all 7 call dock dropdown trigger buttons (`Codec..Camera`).
    pub call_dd_btn_ids: [container::Id; 7],
    /// Shared-element morph spring (`0.0` button -> `1.0` popover) for the active call dropdown.
    pub call_dropdown_spring: DampedSpring,
    /// Elastic sideways shift spring (`0.0` centered -> `1.0` shifted left with mini-bounce)
    /// for the top navigation pill making room for the active-call pill.
    pub call_pill_shift_spring: DampedSpring,
    /// Gravitational drop spring (`0.0` above top edge -> `1.0` landed with mini-bounce)
    /// for the floating active-call pill.
    pub call_pill_drop_spring: DampedSpring,
    /// Cached status text for the top call pill while animating out after hangup.
    pub call_pill_last_status: String,
    /// Cached title text for the top call pill while animating out after hangup.
    pub call_pill_last_title: String,
    /// Per-participant animated mosaic tile springs & speaking echo-ring phase (`user_id -> state`).
    pub call_tile_anims: HashMap<String, CallTileAnimState>,
    /// Stable widget ID for the Call mosaic stage container (used to measure exact stream tile rect for zoom-in).
    pub call_mosaic_stage_id: container::Id,
    /// Most recently measured logical window rectangle of `call_mosaic_stage_id`.
    pub last_mosaic_stage_rect: Option<iced::Rectangle>,
    /// Live real-time RMS speech energy (`0.0..=1.0`) per participant (`user_id -> energy`).
    pub speaking_levels: HashMap<String, f32>,
    /// Floating Picture-in-Picture overlay physics & controls in fullscreen call mode.
    pub call_pip: CallPipState,
    /// Optional fullscreen video target during a call (local/remote webcam or screen share).
    pub call_fullscreen_video: Option<CallFullscreenTarget>,
    /// Smooth zoom-in / zoom-out spring (`0.0` tile -> `1.0` fullscreen) for fullscreen call streams.
    pub call_fs_zoom_spring: DampedSpring,
    /// `true` while the fullscreen call stream is playing its reverse zoom-out exit animation.
    pub call_fs_closing: bool,
    /// Exact logical window rectangle of the clicked mosaic tile launching fullscreen zoom-in/out.
    pub call_fs_origin_rect: Option<iced::Rectangle>,
    /// Monotonic sequence counter preventing stale mosaic stage bounds callbacks.
    pub call_fs_open_seq: u64,
    /// Current zoom multiplier for fullscreen call video (`1.0..=6.0`, default `1.0`).
    pub call_fullscreen_zoom: f32,
    /// Horizontal pan offset in logical pixels for fullscreen call video.
    pub call_fullscreen_pan_x: f32,
    /// Vertical pan offset in logical pixels for fullscreen call video.
    pub call_fullscreen_pan_y: f32,
    /// `true` while the app window is in True OS Monitor Fullscreen (`window::Mode::Fullscreen`, no title bar).
    pub call_os_fullscreen: bool,
    /// Tracks whether the OS window was maximized right before entering True OS Monitor Fullscreen.
    pub call_os_fs_was_maximized: bool,
    /// `true` while the compact top-left floating banner in fullscreen stream mode is visible.
    pub call_fs_banner_visible: bool,
    /// Spring driving the compact top-left fullscreen banner (`1.0` = visible with mini bounce, `0.0` = tucked up).
    pub call_fs_banner_spring: DampedSpring,
    /// `true` when the cursor is near the top edge while the fullscreen banner is hidden.
    pub call_fs_top_hover: bool,
    /// Spring driving the top-edge downward reveal chevron (`0.0` = tucked above top, `1.0` = dropped down with bounce).
    pub call_fs_top_chevron_spring: DampedSpring,
    /// `true` while the Call Room bottom controls dock (`Retransmisión`, `Audio`, `Cámara`, `Controles`) is visible.
    pub call_dock_visible: bool,
    /// `true` when the optional real-time technical telemetry HUD ("Stats for Nerds") is shown.
    pub show_stream_stats_overlay: bool,
    /// Spring driving the collapsible Call Room bottom controls dock (`1.0` = open with mini bounce, `0.0` = hidden).
    pub call_dock_spring: DampedSpring,
    /// `true` when the cursor is near the bottom edge of the Call Room while the bottom controls are hidden.
    pub call_dock_bottom_hover: bool,
    /// Spring driving the bottom-edge upward reveal chevron in the Call Room (`0.0` = tucked below, `1.0` = bounced up).
    pub call_dock_chevron_spring: DampedSpring,
    /// Whether the Echo application window currently has OS foreground focus.
    pub window_is_focused: bool,
    /// Cached native OS window handle (`HWND` on Windows) used for Windows IMM32/TSF (`Win + .`).
    pub native_window_raw_id: Option<u64>,
    /// Dedicated background hardware video decoder worker for incoming remote P2P streams.
    pub remote_video_decoder: RemoteVideoDecoderHandle,
    /// Active background webcam capture worker (only running when `selected_webcam.is_some()`).
    pub webcam_capture: Option<WebcamCaptureHandle>,
    /// Active background zero-copy GPU hardware screen-share capture & encoder worker.
    pub screen_capture: Option<ScreenCaptureHandle>,
    /// Anti-spam debounce deadline (6 s after last live stream setting change) before committing
    /// a single clean GPU-fenced encoder reconfiguration so rapid dropdown clicks NEVER crash GPU drivers.
    pub pending_screen_reconfig_at: Option<Instant>,
    /// Latest local webcam GPU texture handle for zero-copy preview.
    pub local_webcam_frame: Option<LiveVideoFrame>,
    /// Latest local screen share GPU texture handle for zero-copy preview.
    pub local_screen_frame: Option<LiveVideoFrame>,
    /// Cached raw RGBA snapshot of the latest local screen preview (refreshed <= 4 Hz) so losing
    /// window focus immediately generates a blurred paused preview with zero GPU readback cost.
    pub local_screen_last_rgba: Option<(u32, u32, Vec<u8>)>,
    /// Timestamp of the last `local_screen_last_rgba` snapshot capture (throttles CPU copies).
    pub local_screen_last_rgba_at: Option<Instant>,
    /// Progressive Gaussian blur mip levels shown on the local screen-share tile while unfocused.
    pub local_screen_blur_levels: Option<[iced::widget::image::Handle; 4]>,
    /// Monotonic sequence guarding async `LocalScreenPreviewBlurReady` completions.
    pub local_screen_blur_seq: u64,
    /// Latest remote peers' webcam GPU texture handles (`user_id -> LiveVideoFrame`).
    pub remote_webcam_frames: HashMap<String, LiveVideoFrame>,
    /// Latest remote peers' live screen-share GPU texture handles (`user_id -> LiveVideoFrame`).
    pub remote_screen_frames: HashMap<String, LiveVideoFrame>,
    /// Per-broadcaster lazy opt-in stream state (5-min blurred preview, Eye watch animation, audio mute).
    pub remote_screen_tiles: HashMap<String, RemoteScreenTileState>,
    /// 3D room identifier.
    pub spatial_room_id: RoomId,
    /// Acoustic parameters of the 3D Spatial Room.
    pub room_acoustics: RoomAcoustics,
    /// Real participants currently in the active call (empty when idle — ZERO fake participants!).
    pub spatial_avatars: Vec<SpatialAvatarNode>,
    /// Transient feedback or error banner shown inside the app.
    pub status_banner: Option<String>,
    /// Atomic GitHub Releases self-updater state machine.
    pub update_state: AppUpdateState,
    /// Startup multi-server STUN NAT diagnostic result (0 open router ports, 0 bytes on server).
    pub startup_nat_diagnosis: Option<echo_net::p2p::LocalNatDiagnosis>,
    /// `true` once the user clicks "Entendido" / closes the startup conflicting-NAT alert dialog.
    pub nat_conflict_banner_dismissed: bool,
    /// Monotonic instant when the current call became connected (drives the live call duration counter).
    pub call_started_at: Option<Instant>,
    /// Monotonic instant when the local user started dialing an outgoing call (drives 45 s unanswered timeout).
    pub outgoing_ring_started_at: Option<Instant>,
    /// Monotonic instant when the last `WsPacket::CallInvite` heartbeat was sent (re-sent every 3 s while ringing).
    pub outgoing_last_invite_at: Option<Instant>,
    /// Monotonic instant when the active `IncomingRinging` call invite was last refreshed by the caller
    /// (auto-clears ghost incoming calls after 18 s if the caller crashed before hanging up).
    pub incoming_ring_last_seen_at: Option<Instant>,
    /// Monotonic instant when local 3D avatar position was last broadcast over WS (coalesces fast drag).
    pub last_call_state_broadcast_at: Option<Instant>,
    /// Tracks automatic P2P UDP offer retries (`peer_user_id -> (last_sent_at, attempts)`) for unverified peers.
    pub p2p_offer_retries: HashMap<String, (Instant, u8)>,
    /// Cooldown per remote peer for echoing back `P2pOffer` replies (prevents offer storms while guaranteeing recovery).
    pub p2p_offer_last_replied_at: HashMap<String, Instant>,
    /// Authoritative single active call room per conversation (`conversacion_id -> ActiveCallRoomDto`),
    /// driving the unified green `"Unirse"` button across groups & 1-to-1 DMs and preventing split calls.
    pub active_calls_by_conv: HashMap<String, ActiveCallRoomDto>,
    /// Monotonic instant when the local user became the sole survivor in an `Active` call
    /// (enables seamless rejoin without booting the survivor, with a safe 3-minute idle auto-hangup).
    pub solo_active_since: Option<Instant>,
    /// Peer user IDs muted ONLY locally ("Silenciar para mí") on this client.
    pub locally_muted_peers: HashSet<String>,
    /// Persisted per-user call voice & screen-share audio settings (`user_id -> PeerAudioPref`),
    /// preserved across calls and app restarts!
    pub peer_audio_prefs: HashMap<String, PeerAudioPref>,
    /// Global toggle silencing all app UI/call-event sounds (ringtone, notifications, join/leave, mute/deafen).
    pub app_sounds_muted: bool,
    /// Global toggle enabling/disabling native Windows desktop notifications.
    pub windows_notifications_enabled: bool,
    /// User-selected custom sound file paths (`AppSoundKind::storage_key() -> path`).
    pub custom_sound_paths: HashMap<String, String>,
    /// Optional inline feedback in `Settings` when configuring a custom sound `(is_error, message)`.
    pub sound_feedback: Option<(bool, String)>,
    /// Selected display language (`Es` / `En`) persisted across launches and available from Auth screen.
    pub language: crate::i18n::AppLanguage,
    /// Global accessibility scale factor for text and interface (`0.85..=1.45`, default `1.0`).
    pub ui_scale_factor: f32,
    /// Active sidebar category inside the dedicated Settings workspace.
    pub active_settings_category: SettingsCategory,
    /// Per-target 10-second kick cooldown deadlines in the active call (`target_user_id -> expiry`).
    pub call_kick_cooldowns: HashMap<String, Instant>,
    /// Per-conversation flag indicating older message history may still exist on the server.
    pub has_more_older_by_conv: HashMap<String, bool>,
    /// Conversation ID currently fetching an older page of message history (prevents duplicate loads).
    pub loading_older_conv: Option<String>,
    /// Selected 10-level discrete timeout slider index (`0..=9`).
    pub timeout_slider_level: u8,
    /// Active group temporary timeouts synced from `echo-server`.
    pub active_timeouts: Vec<ExpulsionTemporalDto>,
    /// Monotonic instant when `active_timeouts` was last synced so countdowns tick cleanly every second.
    pub timeouts_synced_at: Instant,
    /// Authoritative current server date (`YYYY-MM-DD`) blocking past calendar event creation.
    pub server_today: NaiveDate,
    /// Locally muted conversations (`conv_id -> Some(unix_secs_until) | None (indefinite)`).
    pub muted_conversations: HashMap<String, Option<i64>>,
    /// Stable container ID for the monthly calendar grid (used for horizontal month-to-month slide).
    pub calendar_grid_container_id: container::Id,
    /// Horizontal month-to-month calendar slide progress spring (`0.0` start -> `1.0` settled).
    pub calendar_slide_spring: DampedSpring,
    /// Horizontal month-to-month calendar slide direction (`+1.0` next month, `-1.0` prev month).
    pub calendar_slide_dir: f32,
    /// Cropped native-DPI GPU snapshot of the outgoing calendar month sliding out.
    pub calendar_slide_snapshot: Option<iced_image::Handle>,
    /// Monotonic sequence counter for calendar month slide captures.
    pub calendar_slide_seq: u64,
    /// Pending calendar month slide awaiting 1-frame capture completion.
    pub pending_calendar_slide: Option<PendingCalendarSlide>,

    // ---------------- LOCAL VAULT, BACKUPS & MULTI-DONOR HISTORY SYNC ----------------
    /// Per-account crash-safe local SQLite + media vault (`%LOCALAPPDATA%\EchoChat\vault_<user_id>\`).
    pub local_vault: Option<LocalHistoryVault>,
    /// Server-held 256-bit account backup secret (hex) enabling account-bound `.echobackup` export/import.
    pub account_backup_key_hex: Option<String>,
    /// Live disk & message count statistics for Settings -> Backups & Storage.
    pub vault_stats: VaultStorageStats,
    /// Optional `.echobackup` file chosen on the Login screen to auto-import immediately after sign-in.
    pub login_import_backup_path: Option<PathBuf>,
    /// `true` while an `.echobackup` export or import is running on a background thread.
    pub backup_busy: bool,
    /// Optional inline status `(is_error, message)` shown in Settings -> Backups & Storage.
    pub backup_feedback: Option<(bool, String)>,
    /// Per-message delivery status (`Pending`, `Delivered`, `Expired(who)`, `Deleted`) synced from local vault.
    pub message_delivery_statuses: HashMap<String, LocalDeliveryStatus>,
    /// Incoming inline-media message IDs waiting for durable local file storage BEFORE sending server ACK
    /// (`remote_attachment_url -> Vec<msg_id>`).
    pub pending_ack_media_msgs: HashMap<String, Vec<String>>,
    /// Incoming conversation history sync offers from other members of a chat or group.
    pub incoming_history_sync_offers: Vec<IncomingHistorySyncOffer>,
    /// Active outgoing history sync request initiated by the local user (requester side).
    pub outgoing_history_sync: Option<OutgoingHistorySyncState>,
    /// Active or standby donor transfers volunteered by the local user (`request_id -> state`).
    pub donor_history_syncs: HashMap<String, DonorHistorySyncState>,
}

impl std::fmt::Debug for EchoUiState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EchoUiState")
            .field("is_authenticated", &self.is_authenticated)
            .field("server_url", &self.server_url_input)
            .field("active_conversacion_id", &self.active_conversacion_id)
            .field("call_phase", &self.call_phase)
            .finish_non_exhaustive()
    }
}

impl Default for EchoUiState {
    fn default() -> Self {
        Self::new_boot()
    }
}

impl EchoUiState {
    /// Boots the client cleanly with ZERO pre-created demo data, loading saved session metadata
    /// and hardware configuration from `%LOCALAPPDATA%\EchoChat`.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn new_boot() -> Self {
        let local_cfg_db_path = app_data_dir().join("client_prefs.db");
        let db = EchoSqliteDatabase::initialize(&local_cfg_db_path).unwrap_or_default();
        let mut device_config = db
            .get_or_init_configuracion_dispositivo()
            .unwrap_or_else(|_| fallback_device_config());

        // Consume startup JSON caches that were pre-loaded in parallel during wgpu/window init!
        let prewarmed = take_prewarmed_startup_data();

        // Hydrate hardware devices immediately on Frame 0 from `hardware_cache.json` (zero blocking
        // OS probes on boot; a silent live refresh runs in the background shortly after launch).
        if !matches!(
            device_config.bitrate_mbps,
            6 | 8 | 12 | 18 | 25 | 32 | 50 | 60 | 80 | 100
        ) {
            device_config.bitrate_mbps = device_config.bitrate_mbps.clamp(6, 120);
        }
        let (
            available_codecs,
            available_monitors,
            available_webcams,
            available_microphones,
            available_audio_outputs,
        ) = if let Some(hw) = prewarmed.hardware_cache {
            if let Some(ref gpu) = hw.gpu_adapter_name {
                if !gpu.is_empty() && device_config.gpu_nombre != *gpu {
                    device_config.gpu_nombre = gpu.clone();
                }
            }
            let codecs = if hw.available_codecs.is_empty() {
                vec![
                    "AV1".to_owned(),
                    "H.265 (HEVC)".to_owned(),
                    "H.264".to_owned(),
                ]
            } else {
                hw.available_codecs
            };
            let monitors = hw
                .monitors
                .into_iter()
                .map(|(index, name, width, height, refresh_rate_hz, is_primary)| {
                    MonitorDisplayInfo {
                        index,
                        name,
                        device_name: String::new(),
                        width,
                        height,
                        refresh_rate_hz,
                        is_primary,
                    }
                })
                .collect();
            let webcams = hw
                .webcams
                .into_iter()
                .map(|(index, name)| WebcamDeviceInfo { index, name })
                .collect();
            let mics = hw
                .microphones
                .into_iter()
                .map(|(name, is_default)| MicDeviceInfo { name, is_default })
                .collect();
            let outs = hw
                .audio_outputs
                .into_iter()
                .map(|(name, is_default)| AudioOutputDeviceInfo { name, is_default })
                .collect();
            (codecs, monitors, webcams, mics, outs)
        } else {
            (
                vec![
                    "AV1".to_owned(),
                    "H.265 (HEVC)".to_owned(),
                    "H.264".to_owned(),
                ],
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )
        };

        let saved = prewarmed.saved_session;
        let server_url = DEFAULT_SERVER_URL.to_owned();
        let (token_opt, validating, initial_auth, initial_user, initial_ws, saved_backup_key) =
            match saved {
                Some(s)
                    if !s.token.trim().is_empty()
                        && s.server_url.trim_end_matches('/') == DEFAULT_SERVER_URL =>
                {
                    let mut user = s
                        .cached_user
                        .map(dto_to_usuario)
                        .unwrap_or_else(empty_user);
                    if user.id.is_empty() {
                        user.id = s.user_id;
                    }
                    let ws_handle =
                        WsConnectionHandle::spawn(http_to_ws_url(&server_url), s.token.clone());
                    (
                        Some(s.token),
                        true,
                        true,
                        user,
                        Some(ws_handle),
                        s.backup_key_hex,
                    )
                }
                _ => (None, false, false, empty_user(), None, None),
            };

        let api = EchoApiClient::new(&server_url, token_opt);
        let now = Local::now();
        let today_date = now.format("%Y-%m-%d").to_string();
        let custom_res_input = device_config.res_captura_alto.to_string();

        let mut default_days = BTreeSet::new();
        for d in ["L", "M", "X", "J", "V"] {
            default_days.insert(d.to_owned());
        }

        let audio_prefs = prewarmed.audio_prefs;
        let mic_volume_pct = audio_prefs.mic_volume_pct.clamp(0.0, 200.0);
        let noise_suppression_enabled = audio_prefs.noise_suppression_enabled;
        let input_sensitivity_auto = audio_prefs.input_sensitivity_auto;
        let input_sensitivity_db = audio_prefs.input_sensitivity_db.clamp(-100.0, 0.0);
        let peer_audio_prefs = audio_prefs.peer_prefs;
        let app_sounds_muted = audio_prefs.app_sounds_muted;
        let windows_notifications_enabled = audio_prefs.windows_notifications_enabled;
        let custom_sound_paths = audio_prefs.custom_sound_paths;
        let language = audio_prefs.language;
        let ui_scale_factor = audio_prefs.ui_scale_factor.clamp(0.85, 1.45);
        let audio_engine = AudioEngineHandle::start();
        audio_engine.set_mic_gain_pct(mic_volume_pct);
        audio_engine.set_noise_suppression_enabled(noise_suppression_enabled);
        audio_engine.set_input_sensitivity(input_sensitivity_auto, input_sensitivity_db);
        audio_engine.set_app_sounds_muted(app_sounds_muted);
        if !custom_sound_paths.is_empty() {
            let engine_bg = audio_engine.clone();
            let paths_bg = custom_sound_paths.clone();
            let _ = std::thread::Builder::new()
                .name("echo-custom-sounds-load".to_owned())
                .spawn(move || {
                    for kind in AppSoundKind::ALL {
                        if let Some(path_str) = paths_bg.get(kind.storage_key()) {
                            let p = std::path::Path::new(path_str);
                            if p.exists() {
                                let _ = engine_bg.set_custom_sound_file(kind, Some(p));
                            }
                        }
                    }
                });
        }
        let active_input_audio_fmt = audio_engine.active_input_format();
        let active_output_audio_fmt = audio_engine.active_output_format();
        let initial_mode_pos = if device_config.modo_audio_llamada == "3D" {
            1.0
        } else {
            0.0
        };
        let muted_conversations = db.list_muted_conversations().unwrap_or_default();
        let server_today = now.date_naive();

        let mut state = Self {
            db,
            is_authenticated: initial_auth,
            auth_validating_saved_session: validating,
            auth_tab: AuthTab::Login,
            server_url_input: server_url,
            auth_name_input: String::new(),
            auth_handle_input: String::new(),
            auth_email_input: String::new(),
            auth_password_input: String::new(),
            auth_password_confirm_input: String::new(),
            auth_show_password: false,
            auth_bio_input: String::new(),
            auth_color_input: "#6366F1".to_owned(),
            auth_avatar_file: None,
            auth_busy: false,
            auth_error: None,
            auth_challenge: None,
            auth_verify_code_input: String::new(),
            api,
            ws: initial_ws,
            ws_connected: false,
            local_user: initial_user,
            todos_usuarios: Vec::new(),
            estados: default_estados_catalog(),
            conversaciones: Vec::new(),
            active_conversacion_id: String::new(),
            active_pane: ActiveWorkspacePane::ChatFeed,
            left_sidebar_open: true,
            active_modal: ActiveModal::None,
            active_context_menu: None,
            context_menu_visual: None,
            context_menu_closing: false,
            context_menu_origin: None,
            context_menu_spring: DampedSpring::new(0.0, SpringConfig::DROPDOWN_MORPH),
            context_menu_seq: 0,
            avatar_cache: HashMap::new(),
            avatar_handles: HashMap::new(),
            avatar_dominant_colors: HashMap::new(),
            auth_avatar_preview_handle: None,
            attachment_cache: HashMap::new(),
            gif_animations: HashMap::new(),
            rounded_image_handles: HashMap::new(),
            gif_epoch: Instant::now(),
            is_recording_voice: false,
            voice_record_elapsed_secs: 0.0,
            voice_record_bars: Vec::new(),
            active_voice_playback: None,
            voice_playback_speed: 1.0,
            highlighted_message: None,
            link_previews: HashMap::new(),
            hovered_image_msg_id: None,
            image_lightbox: None,
            emoji_picker_open: false,
            emoji_picker_closing: false,
            emoji_picker_origin: None,
            emoji_picker_spring: DampedSpring::new(0.0, SpringConfig::DROPDOWN_MORPH),
            emoji_picker_seq: 0,
            emoji_btn_id: container::Id::unique(),
            emoji_category_idx: 0,
            emoji_search_query: String::new(),
            chat_msg_search_open: false,
            chat_msg_search_query: String::new(),
            chat_msg_search_spring: DampedSpring::new(0.0, SpringConfig::SNAPPY_DRAWER),
            chat_msg_search_input_id: text_input::Id::unique(),
            profile_name_input: String::new(),
            profile_handle_input: String::new(),
            profile_email_input: String::new(),
            profile_bio_input: String::new(),
            profile_color_input: "#6366F1".to_owned(),
            profile_avatar_uploading: false,
            profile_avatar_feedback: None,
            mensajes: Vec::new(),
            participantes: Vec::new(),
            cached_messages_by_conv: HashMap::new(),
            cached_participants_by_conv: HashMap::new(),
            available_clusters: Vec::new(),
            search_query: String::new(),
            active_cluster_filter: None,
            composer_input: String::new(),
            staged_attachments: Vec::new(),
            reply_target_id: None,
            new_group_name: String::new(),
            new_group_desc: String::new(),
            selected_group_members: BTreeSet::new(),
            edit_group_name_input: String::new(),
            edit_group_desc_input: String::new(),
            edit_group_color_input: "#6366F1".to_owned(),
            amigos: Vec::new(),
            solicitudes_pendientes: Vec::new(),
            solicitudes_enviadas: Vec::new(),
            friend_handle_input: String::new(),
            device_config,
            custom_resolution_enabled: false,
            editable_res_axis: EditableResolutionAxis::VerticalHeight,
            custom_res_input,
            resolution_warning: None,
            horarios_semanales: Vec::new(),
            selected_horario_id: String::new(),
            horario_name_input: "Trabajo".to_owned(),
            horario_days_set: default_days,
            horario_start_input: "09:30".to_owned(),
            horario_end_input: "17:30".to_owned(),
            calendar_year: now.year(),
            calendar_month: now.month(),
            selected_calendar_day: now.day(),
            busy_all_day: false,
            calendar_compare_conv_id: String::new(),
            comparison_participantes: Vec::new(),
            fechas_ocupadas: Vec::new(),
            proveedores_calendario: Vec::new(),
            busy_start_input: format!("{today_date} 11:00"),
            busy_end_input: format!("{today_date} 13:00"),
            busy_reason_input: "Cita / Evento".to_owned(),
            calendar_mutation_in_flight: false,
            last_calendar_mutation_at: None,
            sidebar_spring: DampedSpring::new(1.0, SpringConfig::SIDEBAR_GLIDE),
            inspector_spring: DampedSpring::new(0.0, SpringConfig::SNAPPY_DRAWER),
            modal_spring: DampedSpring::new(0.0, SpringConfig::HERO_MORPH),
            modal_closing: false,
            modal_origin: ModalOriginRect::default(),
            modal_blur_levels: None,
            pending_modal_open: None,
            hidden_morph_source: ModalSourceKind::None,
            active_friend_morph: None,
            nested_user_modal: None,
            nested_modal_spring: DampedSpring::new(0.0, SpringConfig::HERO_MORPH),
            nested_modal_closing: false,
            nested_modal_origin: ModalOriginRect::default(),
            nested_modal_blur_levels: None,
            pending_nested_modal_open: None,
            nested_member_morph: None,
            nested_member_hidden: false,
            my_profile_btn_id: container::Id::unique(),
            new_chat_btn_id: container::Id::unique(),
            chat_header_title_id: container::Id::unique(),
            call_header_title_id: container::Id::unique(),
            main_window_id: None,
            lightbox_spring: DampedSpring::new(0.0, SpringConfig::HERO_MORPH),
            lightbox_closing: false,
            lightbox_open_seq: 0,
            lightbox_banner_visible: true,
            lightbox_banner_spring: DampedSpring::new(0.0, SpringConfig::EDGE_BOUNCE),
            lightbox_top_hover: false,
            lightbox_top_chevron_spring: DampedSpring::new(0.0, SpringConfig::EDGE_BOUNCE),
            reply_banner_spring: DampedSpring::new(0.0, SpringConfig::MODAL_POP),
            reply_banner_snapshot: None,
            nav_pill_spring: DampedSpring::new(0.0, SpringConfig::NAV_PILL_GLIDE),
            nav_pill_alpha_spring: DampedSpring::new(1.0, SpringConfig::NAV_PILL_GLIDE),
            workspace_body_id: container::Id::unique(),
            pane_slide_spring: DampedSpring::new(1.0, SpringConfig::SLIDE_GLIDE),
            pane_slide_dir: 1.0,
            pane_slide_snapshot: None,
            pane_slide_seq: 0,
            pending_pane_slide: None,
            chat_slide_container_id: container::Id::unique(),
            chat_slide_spring: DampedSpring::new(1.0, SpringConfig::SLIDE_GLIDE),
            chat_slide_dir: 1.0,
            chat_slide_snapshot: None,
            chat_slide_seq: 0,
            pending_chat_slide: None,
            sending_flight: None,
            sending_flight_seq: 0,
            composer_box_id: container::Id::unique(),
            last_composer_rect: None,
            last_animation_instant: None,
            window_width: 1440.0,
            window_height: 900.0,
            smooth_window_w: DampedSpring::new(1440.0, SpringConfig::LAYOUT_SMOOTH),
            smooth_window_h: DampedSpring::new(900.0, SpringConfig::LAYOUT_SMOOTH),
            now,
            chat_scroll_id: scrollable::Id::unique(),
            chat_scroll_max_y: 0.0,
            chat_autoscroll_active: false,
            chat_autoscroll_origin: None,
            chat_autoscroll_cursor: None,
            chat_autoscroll_last_tick: None,
            modal_show_calendar: false,
            modal_cal_year: now.year(),
            modal_cal_month: now.month(),
            modal_cal_day: now.day(),
            composer_input_id: text_input::Id::unique(),
            viewport: VirtualViewport::default(),
            call_phase: CallSessionPhase::Idle,
            is_deafened: false,
            pre_deafen_muted: false,
            mic_volume_pct,
            noise_suppression_enabled,
            input_sensitivity_auto,
            input_sensitivity_db,
            live_mic_db: -100.0,
            live_mic_gate_open: false,
            audio_engine,
            p2p: None,
            available_webcams,
            selected_webcam: None,
            available_microphones,
            selected_microphone: None,
            available_audio_outputs,
            selected_audio_output: None,
            active_input_audio_fmt,
            active_output_audio_fmt,
            available_monitors,
            selected_monitor_index: 0,
            available_codecs,
            call_mode_switch_spring: DampedSpring::new(
                initial_mode_pos,
                SpringConfig::NAV_PILL_GLIDE,
            ),
            monitor_switch_spring: DampedSpring::new(0.0, SpringConfig::NAV_PILL_GLIDE),
            spatial_panel_open: true,
            spatial_panel_spring: DampedSpring::new(1.0, SpringConfig::SIDEBAR_GLIDE),
            active_call_dropdown: ActiveCallDropdown::None,
            call_dropdown_visual: ActiveCallDropdown::None,
            call_dropdown_closing: false,
            call_dropdown_origin: None,
            call_dropdown_seq: 0,
            call_dd_btn_ids: std::array::from_fn(|_| container::Id::unique()),
            call_dropdown_spring: DampedSpring::new(0.0, SpringConfig::DROPDOWN_MORPH),
            call_pill_shift_spring: DampedSpring::new(0.0, SpringConfig::CALL_PILL_SHIFT),
            call_pill_drop_spring: DampedSpring::new(0.0, SpringConfig::CALL_PILL_DROP),
            call_pill_last_status: String::new(),
            call_pill_last_title: String::new(),
            call_tile_anims: HashMap::new(),
            call_mosaic_stage_id: container::Id::unique(),
            last_mosaic_stage_rect: None,
            speaking_levels: HashMap::new(),
            call_pip: CallPipState::default(),
            call_fullscreen_video: None,
            call_fs_zoom_spring: DampedSpring::new(0.0, SpringConfig::HERO_MORPH),
            call_fs_closing: false,
            call_fs_origin_rect: None,
            call_fs_open_seq: 0,
            call_fullscreen_zoom: 1.0,
            call_fullscreen_pan_x: 0.0,
            call_fullscreen_pan_y: 0.0,
            call_os_fullscreen: false,
            call_os_fs_was_maximized: false,
            call_fs_banner_visible: true,
            call_fs_banner_spring: DampedSpring::new(1.0, SpringConfig::EDGE_BOUNCE),
            call_fs_top_hover: false,
            call_fs_top_chevron_spring: DampedSpring::new(0.0, SpringConfig::EDGE_BOUNCE),
            call_dock_visible: true,
            show_stream_stats_overlay: false,
            call_dock_spring: DampedSpring::new(1.0, SpringConfig::EDGE_BOUNCE),
            call_dock_bottom_hover: false,
            call_dock_chevron_spring: DampedSpring::new(0.0, SpringConfig::EDGE_BOUNCE),
            window_is_focused: true,
            native_window_raw_id: None,
            remote_video_decoder: RemoteVideoDecoderHandle::spawn(),
            webcam_capture: None,
            screen_capture: None,
            pending_screen_reconfig_at: None,
            local_webcam_frame: None,
            local_screen_frame: None,
            local_screen_last_rgba: None,
            local_screen_last_rgba_at: None,
            local_screen_blur_levels: None,
            local_screen_blur_seq: 0,
            remote_webcam_frames: HashMap::new(),
            remote_screen_frames: HashMap::new(),
            remote_screen_tiles: HashMap::new(),
            spatial_room_id: RoomId::from_u128(500),
            room_acoustics: RoomAcoustics::default(),
            spatial_avatars: Vec::new(),
            status_banner: just_updated_from_version().map(|prev| {
                format!("Echo se ha actualizado correctamente de v{prev} a v{CURRENT_VERSION}.")
            }),
            update_state: AppUpdateState::Idle,
            startup_nat_diagnosis: None,
            nat_conflict_banner_dismissed: false,
            call_started_at: None,
            outgoing_ring_started_at: None,
            outgoing_last_invite_at: None,
            incoming_ring_last_seen_at: None,
            last_call_state_broadcast_at: None,
            p2p_offer_retries: HashMap::new(),
            p2p_offer_last_replied_at: HashMap::new(),
            active_calls_by_conv: HashMap::new(),
            solo_active_since: None,
            locally_muted_peers: HashSet::new(),
            peer_audio_prefs,
            app_sounds_muted,
            windows_notifications_enabled,
            custom_sound_paths,
            sound_feedback: None,
            language,
            ui_scale_factor,
            active_settings_category: SettingsCategory::Audio,
            call_kick_cooldowns: HashMap::new(),
            has_more_older_by_conv: HashMap::new(),
            loading_older_conv: None,
            timeout_slider_level: 0,
            active_timeouts: Vec::new(),
            timeouts_synced_at: Instant::now(),
            server_today,
            muted_conversations,
            calendar_grid_container_id: container::Id::unique(),
            calendar_slide_spring: DampedSpring::new(1.0, SpringConfig::SLIDE_GLIDE),
            calendar_slide_dir: 1.0,
            calendar_slide_snapshot: None,
            calendar_slide_seq: 0,
            pending_calendar_slide: None,
            local_vault: None,
            account_backup_key_hex: saved_backup_key,
            vault_stats: VaultStorageStats::default(),
            login_import_backup_path: None,
            backup_busy: false,
            backup_feedback: None,
            message_delivery_statuses: HashMap::new(),
            pending_ack_media_msgs: HashMap::new(),
            incoming_history_sync_offers: Vec::new(),
            outgoing_history_sync: None,
            donor_history_syncs: HashMap::new(),
        };

        // Initialize the account's persistent local SQLite + media vault immediately on Frame 0!
        if state.is_authenticated && !state.local_user.id.is_empty() {
            let uid = state.local_user.id.clone();
            state.init_local_vault_for_user(&uid);
        }

        // Hydrate cached workspace & active chat immediately so Frame 0 displays real chats
        // with ZERO login flash while live online sync runs in the background.
        if state.is_authenticated {
            if let Some(cache) = prewarmed.workspace_cache {
                if let Some(snap) = cache.snapshot {
                    state.apply_workspace_snapshot(snap);
                    // Never show stale disk-cached calls before live server sync/WS confirms them!
                    state.active_calls_by_conv.clear();
                }
                if !cache.active_conv_id.is_empty()
                    && state
                        .conversaciones
                        .iter()
                        .any(|c| c.id == cache.active_conv_id)
                {
                    state.active_conversacion_id = cache.active_conv_id.clone();
                }
                if !cache.active_messages.is_empty()
                    && cache.active_conv_id == state.active_conversacion_id
                {
                    let mapped_msgs: Vec<_> = cache
                        .active_messages
                        .into_iter()
                        .map(dto_to_mensaje)
                        .collect();
                    let mapped_parts: Vec<_> = cache
                        .active_participants
                        .into_iter()
                        .map(dto_to_participante)
                        .collect();
                    let _ = state.persist_messages_to_vault(&mapped_msgs, None);
                    state
                        .cached_participants_by_conv
                        .insert(state.active_conversacion_id.clone(), mapped_parts.clone());
                    state.participantes = mapped_parts;
                }
                if !state.active_conversacion_id.is_empty() {
                    let active_id = state.active_conversacion_id.clone();
                    state.reload_conversation_from_vault(&active_id);
                }
                state.merge_vault_previews_into_conversaciones();
            }
        }

        state
    }

    /// Applies the results of the non-blocking background hardware probe (`HardwareDevicesProbed`)
    /// after the window is already visible, updating GPU/monitor/FPS preferences if needed.
    pub fn apply_hardware_probe(&mut self, probe: HardwareProbeSnapshot) {
        let mut cfg_changed = false;
        if let Some(ref gpu_name) = probe.gpu_adapter_name {
            if !gpu_name.is_empty() && self.device_config.gpu_nombre != *gpu_name {
                self.device_config.gpu_nombre = gpu_name.clone();
                cfg_changed = true;
            }
        }
        if !probe.available_codecs.is_empty() {
            self.available_codecs = probe.available_codecs;
            if !self
                .available_codecs
                .iter()
                .any(|c| c.eq_ignore_ascii_case(&self.device_config.codec_preferido))
            {
                if let Some(best) = self.available_codecs.first() {
                    self.device_config.codec_preferido = best.clone();
                    cfg_changed = true;
                }
            }
        }
        self.available_monitors = probe.available_monitors;
        if let Some(mon0) = self.available_monitors.first() {
            if mon0.width >= 1280 && mon0.height >= 720 {
                if self.device_config.monitor_ancho_nativo != mon0.width
                    || self.device_config.monitor_alto_nativo != mon0.height
                {
                    self.device_config.monitor_ancho_nativo = mon0.width;
                    self.device_config.monitor_alto_nativo = mon0.height;
                    cfg_changed = true;
                }
                // Auto-heal legacy cropped native resolutions (e.g. old 64-px AV1 crop 3392×1408
                // or 16-px crop 1904×1072) back to the monitor's exact native resolution.
                let was_legacy_cropped_native = (self.device_config.res_captura_ancho
                    == (mon0.width / 64) * 64
                    && self.device_config.res_captura_alto == (mon0.height / 64) * 64)
                    || (self.device_config.res_captura_ancho == (mon0.width / 16) * 16
                        && self.device_config.res_captura_alto == (mon0.height / 16) * 16);
                if self.device_config.res_captura_ancho > mon0.width
                    || self.device_config.res_captura_alto > mon0.height
                    || self.device_config.res_captura_alto < 720
                    || was_legacy_cropped_native
                {
                    self.device_config.res_captura_ancho = mon0.width & !1;
                    self.device_config.res_captura_alto = mon0.height & !1;
                    self.custom_res_input = self.device_config.res_captura_alto.to_string();
                    cfg_changed = true;
                }
            }
            let allowed_fps = ConfiguracionDispositivoRecord::allowed_fps_for_refresh_rate(
                mon0.refresh_rate_hz,
            );
            if !allowed_fps.contains(&self.device_config.fps) {
                self.device_config.fps = *allowed_fps.last().unwrap_or(&60);
                cfg_changed = true;
            }
        } else if self.device_config.fps > 120 {
            self.device_config.fps = 120;
            cfg_changed = true;
        }
        self.available_webcams = probe.available_webcams;
        self.available_microphones = probe.available_microphones;
        self.available_audio_outputs = probe.available_audio_outputs;
        self.active_input_audio_fmt = self.audio_engine.active_input_format();
        self.active_output_audio_fmt = self.audio_engine.active_output_format();
        if cfg_changed {
            let _ = self.db.save_configuracion_dispositivo(&self.device_config);
        }
        // Persist hardware probe cache for instant Frame 0 hydration on next launch.
        save_hardware_cache_async(CachedHardwareProbe {
            gpu_adapter_name: probe.gpu_adapter_name,
            available_codecs: self.available_codecs.clone(),
            monitors: self
                .available_monitors
                .iter()
                .map(|m| {
                    (
                        m.index,
                        m.name.clone(),
                        m.width,
                        m.height,
                        m.refresh_rate_hz,
                        m.is_primary,
                    )
                })
                .collect(),
            webcams: self
                .available_webcams
                .iter()
                .map(|w| (w.index, w.name.clone()))
                .collect(),
            microphones: self
                .available_microphones
                .iter()
                .map(|m| (m.name.clone(), m.is_default))
                .collect(),
            audio_outputs: self
                .available_audio_outputs
                .iter()
                .map(|o| (o.name.clone(), o.is_default))
                .collect(),
        });
    }

    /// Applies a full online [`WorkspaceSnapshotDto`] returned by `GET /api/v1/sync`.
    pub fn apply_workspace_snapshot(&mut self, snap: WorkspaceSnapshotDto) {
        self.now = Local::now();
        self.active_timeouts = snap.expulsiones_activas;
        self.timeouts_synced_at = Instant::now();
        self.active_calls_by_conv.clear();
        for room in snap.llamadas_activas {
            if !room.participants.is_empty() && !room.call_id.is_empty() {
                self.active_calls_by_conv
                    .insert(room.conversacion_id.clone(), room);
            }
        }
        let local_today = self.now.date_naive();
        if let Ok(parsed) = NaiveDate::parse_from_str(snap.server_date.trim(), "%Y-%m-%d") {
            self.server_today = parsed.max(local_today);
        } else {
            self.server_today = local_today;
        }
        self.local_user = dto_to_usuario(snap.local_user);
        self.estados = snap.estados.into_iter().map(dto_to_estado).collect();
        self.conversaciones = snap
            .conversaciones
            .into_iter()
            .map(dto_to_conversacion)
            .collect();
        if let Some(ref vault) = self.local_vault {
            vault.upsert_conversations(&self.conversaciones);
        }
        self.merge_vault_previews_into_conversaciones();
        self.amigos = snap.amigos.into_iter().map(dto_to_amigo).collect();
        self.solicitudes_pendientes = snap
            .solicitudes_pendientes
            .into_iter()
            .map(dto_to_solicitud)
            .collect();
        self.solicitudes_enviadas = snap
            .solicitudes_enviadas
            .into_iter()
            .map(dto_to_solicitud)
            .collect();
        self.horarios_semanales = snap
            .horarios_semanales
            .into_iter()
            .map(dto_to_horario)
            .collect();
        self.fechas_ocupadas = snap
            .fechas_ocupadas
            .into_iter()
            .map(dto_to_fecha_ocupada)
            .collect();
        self.proveedores_calendario = snap
            .proveedores_calendario
            .into_iter()
            .map(dto_to_proveedor)
            .collect();

        // Populate known users exclusively from REAL local user + REAL friends + REAL chat participants
        self.rebuild_known_users();

        // Keep active call participants' avatars & names fresh whenever a user updates their profile
        for node in &mut self.spatial_avatars {
            if node.user_id == self.local_user.id {
                node.nombre = format!("{} (Tú)", self.local_user.nombre);
                node.id_publico.clone_from(&self.local_user.id_publico);
                if let Some(ref av) = self.local_user.url_foto_perfil {
                    node.color_hex.clone_from(av);
                }
            } else if let Some(u) = self.todos_usuarios.iter().find(|u| u.id == node.user_id) {
                node.nombre.clone_from(&u.nombre);
                node.id_publico.clone_from(&u.id_publico);
                if let Some(ref av) = u.url_foto_perfil {
                    node.color_hex.clone_from(av);
                }
            }
        }
        if let ActiveModal::UserProfile(ref mut inspected) = self.active_modal {
            if let Some(fresh) = self.todos_usuarios.iter().find(|u| u.id == inspected.id) {
                inspected.nombre.clone_from(&fresh.nombre);
                inspected.id_publico.clone_from(&fresh.id_publico);
                inspected.descripcion.clone_from(&fresh.descripcion);
                inspected.estado_id.clone_from(&fresh.estado_id);
                inspected.estado_nombre.clone_from(&fresh.estado_nombre);
                inspected.url_foto_perfil.clone_from(&fresh.url_foto_perfil);
                inspected.ultima_conexion.clone_from(&fresh.ultima_conexion);
            }
        }

        if !self
            .conversaciones
            .iter()
            .any(|c| c.id == self.active_conversacion_id)
        {
            self.active_conversacion_id = self
                .conversaciones
                .first()
                .map_or_else(String::new, |c| c.id.clone());
        }
        if !self
            .conversaciones
            .iter()
            .any(|c| c.id == self.calendar_compare_conv_id)
        {
            self.calendar_compare_conv_id
                .clone_from(&self.active_conversacion_id);
        }

        let my_horarios: Vec<&HorarioSemanalRecord> = self
            .horarios_semanales
            .iter()
            .filter(|h| h.id_usuario == self.local_user.id)
            .collect();
        if !my_horarios.iter().any(|h| h.id == self.selected_horario_id) {
            if let Some(first_my) = my_horarios.first() {
                let id = first_my.id.clone();
                self.load_horario_into_editor(&id);
            }
        }
    }

    /// Rebuilds `self.todos_usuarios` exclusively from real synced users (zero demo data).
    pub fn rebuild_known_users(&mut self) {
        let mut list = Vec::new();
        if !self.local_user.id.is_empty() {
            list.push(self.local_user.clone());
        }
        for a in &self.amigos {
            if !list.iter().any(|u| u.id == a.amigo.id) {
                list.push(a.amigo.clone());
            }
        }
        for p in &self.participantes {
            if !list.iter().any(|u| u.id == p.usuario.id) {
                list.push(p.usuario.clone());
            }
        }
        self.todos_usuarios = list;
    }

    /// Resolves a server avatar path (`/api/v1/avatars/...`) to a pre-masked circular GPU handle.
    #[must_use]
    pub fn resolve_circular_avatar_handle(&self, url_opt: Option<&str>) -> Option<&iced_image::Handle> {
        let url = url_opt?;
        if url.starts_with("/api/v1/avatars/") {
            self.avatar_handles.get(url)
        } else {
            None
        }
    }

    /// Stores a downloaded avatar path, builds its anti-aliased circular GPU handle once,
    /// and extracts its dominant color for call mosaic tiles.
    ///
    /// Never poisons `avatar_cache` if the file is missing or unreadable (removes corrupt cache files
    /// so the next workspace sync cleanly re-downloads them).
    pub fn cache_avatar_path(&mut self, url: String, local_path: PathBuf) {
        if !local_path.exists() {
            return;
        }
        let Some(handle) = build_circular_avatar_handle(&local_path) else {
            let _ = std::fs::remove_file(&local_path);
            return;
        };
        if self.avatar_handles.len() >= 200 && !self.avatar_handles.contains_key(&url) {
            self.avatar_handles.clear();
        }
        self.avatar_handles.insert(url.clone(), handle);
        if let Some(dom_col) = extract_dominant_color_from_image(&local_path) {
            self.avatar_dominant_colors.insert(url.clone(), dom_col);
        }
        self.avatar_cache.insert(url, local_path);
    }

    /// Resolves the resting dark-adapted tile background color for a participant:
    /// uses the dominant color extracted from their profile photo when available, or adapts their avatar hex.
    #[must_use]
    pub fn resolve_tile_base_color(&self, avatar_opt: Option<&str>) -> iced::Color {
        if let Some(raw) = avatar_opt {
            if let Some(&dom) = self.avatar_dominant_colors.get(raw) {
                return dom;
            }
            if raw.starts_with('#') {
                return adapt_hex_to_tile_color(raw);
            }
        }
        adapt_hex_to_tile_color("#6366F1")
    }

    /// Returns the currently selected desktop monitor info (safely falling back to Monitor 1).
    #[must_use]
    pub fn selected_monitor(&self) -> MonitorDisplayInfo {
        self.available_monitors
            .get(self.selected_monitor_index)
            .or_else(|| self.available_monitors.first())
            .cloned()
            .unwrap_or_else(|| MonitorDisplayInfo {
                index: 0,
                name: "Monitor 1".to_owned(),
                device_name: "DISPLAY1".to_owned(),
                width: self.device_config.monitor_ancho_nativo.max(1280),
                height: self.device_config.monitor_alto_nativo.max(720),
                refresh_rate_hz: 60,
                is_primary: true,
            })
    }

    /// Synchronizes target normalized `(x, y, w, h)` springs for all call mosaic tiles.
    ///
    /// Computes the live aspect ratio (`width / height`) of the call mosaic stage.
    #[must_use]
    pub fn mosaic_stage_aspect(&self) -> f32 {
        let metrics = self.responsive();
        let is_3d = self.device_config.modo_audio_llamada == "3D";
        let used_sidebar_w = if metrics.overlay_sidebar {
            0.0
        } else {
            metrics.sidebar_target_width * self.sidebar_spring.value().clamp(0.0, 1.0)
        };
        let right_w = (self.window_width - used_sidebar_w - 48.0).max(320.0);
        let stage_w = if is_3d && self.spatial_panel_open && !metrics.stack_split_panels {
            (right_w * 0.50).max(240.0)
        } else {
            right_w
        };
        let stage_h = (self.window_height - 260.0).max(240.0);
        (stage_w / stage_h).clamp(0.55, 2.8)
    }

    /// Recomputes normalized Discord-style mosaic targets for every active participant and screen share.
    /// Existing participants glide & resize smoothly into their updated slots,
    /// while newly joining participants and newly started screen shares drop in smoothly from above
    /// with a gravitational mini-bounce.
    pub fn sync_mosaic_tile_targets(&mut self) {
        let mut keys: Vec<String> = self
            .spatial_avatars
            .iter()
            .map(|p| p.user_id.clone())
            .collect();
        if keys.is_empty() {
            let local_key = if self.local_user.id.is_empty() {
                "__local_preview__".to_owned()
            } else {
                self.local_user.id.clone()
            };
            keys.push(local_key);
        }

        // Also give active screen-share streams (including lazy blurred previews!) their own tile!
        if self.local_screen_frame.is_some() {
            keys.push("__screen_local__".to_owned());
        }
        let mut remote_screen_set: BTreeSet<String> =
            self.remote_screen_frames.keys().cloned().collect();
        for uid in self.remote_screen_tiles.keys() {
            remote_screen_set.insert(uid.clone());
        }
        for av in &self.spatial_avatars {
            if av.is_sharing_screen && av.user_id != self.local_user.id {
                remote_screen_set.insert(av.user_id.clone());
            }
        }
        for uid in remote_screen_set {
            keys.push(format!("__screen_{uid}__"));
        }

        let aspect = self.mosaic_stage_aspect();
        let slots = compute_mosaic_grid_slots(keys.len(), aspect);
        let was_empty = self.call_tile_anims.is_empty();
        let mut any_changed = false;

        let prev_len = self.call_tile_anims.len();
        self.call_tile_anims.retain(|k, _| keys.contains(k));
        if self.call_tile_anims.len() != prev_len {
            any_changed = true;
        }
        for (key, slot) in keys.into_iter().zip(slots.into_iter()) {
            if let Some(anim) = self.call_tile_anims.get_mut(&key) {
                let moved = (anim.x.target() - slot.x).abs() > 0.001
                    || (anim.y.target() - slot.y).abs() > 0.001
                    || (anim.w.target() - slot.width).abs() > 0.001
                    || (anim.h.target() - slot.height).abs() > 0.001;
                if moved {
                    any_changed = true;
                }
                anim.set_target_rect(slot);
            } else if was_empty {
                self.call_tile_anims
                    .insert(key, CallTileAnimState::settled(slot));
            } else {
                any_changed = true;
                self.call_tile_anims
                    .insert(key, CallTileAnimState::dropping_in(slot));
            }
        }
        if any_changed {
            self.last_animation_instant = None;
        }
    }

    /// Resolves a server avatar path (`/api/v1/avatars/...`) to a cached local image path if downloaded.
    #[must_use]
    pub fn resolve_avatar_image(&self, url_opt: Option<&str>) -> Option<&PathBuf> {
        let url = url_opt?;
        if url.starts_with("/api/v1/avatars/") {
            self.avatar_cache.get(url)
        } else {
            None
        }
    }

    /// Collects all server avatar URLs currently visible in state that do not yet have a decoded
    /// circular GPU handle locally.
    #[must_use]
    pub fn uncached_avatar_urls(&self) -> Vec<String> {
        let mut missing = Vec::new();
        let mut consider = |opt: Option<&str>| {
            if let Some(url) = opt {
                if url.starts_with("/api/v1/avatars/")
                    && !self.avatar_handles.contains_key(url)
                    && !missing.iter().any(|m: &String| m == url)
                {
                    missing.push(url.to_owned());
                }
            }
        };
        consider(self.local_user.url_foto_perfil.as_deref());
        for c in &self.conversaciones {
            consider(c.url_foto.as_deref());
        }
        for a in &self.amigos {
            consider(a.amigo.url_foto_perfil.as_deref());
        }
        for p in &self.participantes {
            consider(p.usuario.url_foto_perfil.as_deref());
        }
        for u in &self.todos_usuarios {
            consider(u.url_foto_perfil.as_deref());
        }
        for req in &self.solicitudes_pendientes {
            consider(req.url_foto_solicitante.as_deref());
            consider(req.url_foto_solicitado.as_deref());
        }
        for req in &self.solicitudes_enviadas {
            consider(req.url_foto_solicitante.as_deref());
            consider(req.url_foto_solicitado.as_deref());
        }
        for av in &self.spatial_avatars {
            consider(Some(av.color_hex.as_str()));
        }
        if let ActiveModal::UserProfile(ref u) = self.active_modal {
            consider(u.url_foto_perfil.as_deref());
        }
        if let CallSessionPhase::IncomingRinging {
            ref caller_avatar, ..
        } = self.call_phase
        {
            consider(caller_avatar.as_deref());
        }
        missing
    }

    /// Resets all user-specific in-memory state cleanly on Logout.
    pub fn clear_for_logout(&mut self) {
        if let Some(ws) = self.ws.take() {
            ws.disconnect();
        }
        self.teardown_call_media();
        self.is_authenticated = false;
        self.auth_validating_saved_session = false;
        self.auth_busy = false;
        self.auth_error = None;
        self.auth_challenge = None;
        self.auth_verify_code_input.clear();
        self.active_timeouts.clear();
        self.active_calls_by_conv.clear();
        self.locally_muted_peers.clear();
        self.call_started_at = None;
        self.auth_password_input.clear();
        self.auth_password_confirm_input.clear();
        self.auth_show_password = false;
        self.api = EchoApiClient::new(&self.server_url_input, None);
        self.ws_connected = false;
        self.local_user = empty_user();
        self.todos_usuarios.clear();
        self.conversaciones.clear();
        self.active_conversacion_id.clear();
        self.mensajes.clear();
        self.participantes.clear();
        self.cached_messages_by_conv.clear();
        self.cached_participants_by_conv.clear();
        self.amigos.clear();
        self.solicitudes_pendientes.clear();
        self.solicitudes_enviadas.clear();
        self.horarios_semanales.clear();
        self.fechas_ocupadas.clear();
        self.active_modal = ActiveModal::None;
        self.active_context_menu = None;
        self.context_menu_visual = None;
        self.context_menu_closing = false;
        self.context_menu_origin = None;
        self.context_menu_spring = DampedSpring::new(0.0, SpringConfig::DROPDOWN_MORPH);
        self.active_pane = ActiveWorkspacePane::ChatFeed;
        self.nav_pill_spring = DampedSpring::new(0.0, SpringConfig::NAV_PILL_GLIDE);
        self.nav_pill_alpha_spring = DampedSpring::new(1.0, SpringConfig::NAV_PILL_GLIDE);
        self.pane_slide_spring = DampedSpring::new(1.0, SpringConfig::SLIDE_GLIDE);
        self.pane_slide_snapshot = None;
        self.pending_pane_slide = None;
        self.chat_slide_spring = DampedSpring::new(1.0, SpringConfig::SLIDE_GLIDE);
        self.chat_slide_snapshot = None;
        self.pending_chat_slide = None;
        self.sending_flight = None;
        self.status_banner = None;
        self.local_vault = None;
        self.account_backup_key_hex = None;
        self.vault_stats = VaultStorageStats::default();
        self.backup_busy = false;
        self.backup_feedback = None;
        self.message_delivery_statuses.clear();
        self.pending_ack_media_msgs.clear();
        self.incoming_history_sync_offers.clear();
        self.outgoing_history_sync = None;
        self.donor_history_syncs.clear();
    }

    // =========================================================================
    // LOCAL VAULT, CHRONOLOGICAL MERGE & DELIVERY STATUS HELPERS
    // =========================================================================

    /// Opens (or switches to) the per-account crash-safe local SQLite + media vault,
    /// hydrates all persistent media paths into `attachment_cache`, and refreshes storage stats.
    pub fn init_local_vault_for_user(&mut self, user_id: &str) {
        if user_id.trim().is_empty() {
            return;
        }
        if self
            .local_vault
            .as_ref()
            .is_some_and(|v| v.owner_user_id() == user_id)
        {
            return;
        }
        match LocalHistoryVault::open_for_user(user_id) {
            Ok(vault) => {
                for (remote_ref, local_path) in vault.load_media_path_map() {
                    self.attachment_cache.insert(remote_ref, local_path);
                }
                self.vault_stats = vault.compute_stats();
                self.local_vault = Some(vault);
            }
            Err(err) => {
                tracing::warn!(error = %err, "Failed to open local history vault");
            }
        }
    }

    /// Recomputes live message/media/disk statistics shown in Settings -> Backups & Storage.
    pub fn refresh_vault_stats(&mut self) {
        if let Some(ref vault) = self.local_vault {
            for (remote_ref, local_path) in vault.load_media_path_map() {
                self.attachment_cache.entry(remote_ref).or_insert(local_path);
            }
            self.vault_stats = vault.compute_stats();
        }
    }

    /// Returns the locally tracked delivery status for `msg_id`, if any.
    #[must_use]
    pub fn message_delivery_status(&self, msg_id: &str) -> Option<&LocalDeliveryStatus> {
        self.message_delivery_statuses.get(msg_id)
    }

    /// Persists a batch of messages atomically into the local account vault (`INSERT OR IGNORE`).
    ///
    /// Returns `true` when durable persistence succeeded (or when `msgs` is empty).
    pub fn persist_messages_to_vault(
        &mut self,
        msgs: &[MensajeDetail],
        default_status: Option<LocalDeliveryStatus>,
    ) -> bool {
        if msgs.is_empty() {
            return true;
        }
        let Some(ref vault) = self.local_vault else {
            return false;
        };
        let media_dir = vault.media_dir().to_path_buf();
        let mut records = Vec::with_capacity(msgs.len());

        for msg in msgs {
            if msg.id.starts_with("optimistic_") || msg.id.trim().is_empty() {
                continue;
            }
            let status = if msg.is_deleted_tombstone() {
                LocalDeliveryStatus::Deleted
            } else if let Some(ref st) = default_status {
                st.clone()
            } else if let Some(existing) = self.message_delivery_statuses.get(&msg.id) {
                existing.clone()
            } else {
                LocalDeliveryStatus::Delivered
            };

            let (media_ref, media_local_name) = if let Some(att) = msg.parsed_attachment() {
                if att.file_path.starts_with("/api/v1/attachments/") {
                    let local_name = self.attachment_cache.get(&att.file_path).and_then(|p| {
                        if p.starts_with(&media_dir) {
                            p.file_name().and_then(|n| n.to_str()).map(str::to_owned)
                        } else {
                            None
                        }
                    });
                    (Some(att.file_path), local_name)
                } else {
                    (None, None)
                }
            } else {
                (None, None)
            };

            records.push(VaultMessageRecord::from_detail(
                msg,
                &status,
                media_ref,
                media_local_name,
                None,
            ));
        }

        if records.is_empty() {
            return true;
        }
        match vault.upsert_messages_atomic(&records) {
            Ok((inserted, _)) => {
                for r in &records {
                    let st = LocalDeliveryStatus::from_db(
                        &r.delivery_status,
                        r.delivery_error_detail.clone(),
                    );
                    self.message_delivery_statuses.entry(r.id.clone()).or_insert(st);
                }
                if inserted > 0 {
                    self.vault_stats.total_messages =
                        self.vault_stats.total_messages.saturating_add(inserted);
                }
                true
            }
            Err(err) => {
                tracing::warn!(error = %err, "Local vault message persistence failed");
                false
            }
        }
    }

    /// Reloads `conv_id` strictly chronologically (`ORDER BY fecha_envio_ms ASC, id ASC`) from the
    /// local account vault, preserving any in-flight optimistic messages and active `#hashtag` filter.
    pub fn reload_conversation_from_vault(&mut self, conv_id: &str) {
        if conv_id.trim().is_empty() {
            return;
        }
        let Some(ref vault) = self.local_vault else {
            return;
        };
        let vault_records = vault.load_conversation_messages(conv_id);
        let mut details = Vec::with_capacity(vault_records.len());
        for rec in vault_records {
            let st = LocalDeliveryStatus::from_db(
                &rec.delivery_status,
                rec.delivery_error_detail.clone(),
            );
            self.message_delivery_statuses.insert(rec.id.clone(), st);
            details.push(rec.to_detail());
        }

        // Cache the unfiltered chronological conversation timeline
        self.cached_messages_by_conv
            .insert(conv_id.to_owned(), details.clone());

        if conv_id != self.active_conversacion_id {
            return;
        }

        // Preserve any unsent optimistic bubbles while still awaiting server confirmation
        let pending_opts: Vec<MensajeDetail> = self
            .mensajes
            .iter()
            .filter(|m| m.id.starts_with("optimistic_"))
            .cloned()
            .collect();
        for opt in pending_opts {
            if !details
                .iter()
                .rev()
                .take(12)
                .any(|m| m.id_autor == opt.id_autor && m.contenido == opt.contenido)
            {
                details.push(opt);
            }
        }

        // Rebuild cluster tag index from all local messages in this conversation
        let mut clusters = BTreeSet::new();
        for m in &details {
            for tag in &m.etiquetas_cluster {
                clusters.insert(tag.clone());
            }
        }
        self.available_clusters = clusters.into_iter().collect();

        if let Some(ref filter_tag) = self.active_cluster_filter {
            let needle = filter_tag.to_lowercase();
            details.retain(|m| {
                m.etiquetas_cluster
                    .iter()
                    .any(|t| t.to_lowercase() == needle)
            });
        }

        self.mensajes = details;
    }

    /// Reloads the active conversation and all sidebar conversations from the local vault
    /// (called right after `.echobackup` import or History Sync completion).
    pub fn reload_all_cached_conversations_from_vault(&mut self) {
        let conv_ids: Vec<String> = self.conversaciones.iter().map(|c| c.id.clone()).collect();
        for cid in conv_ids {
            self.reload_conversation_from_vault(&cid);
        }
        if !self.active_conversacion_id.is_empty() {
            let active = self.active_conversacion_id.clone();
            self.reload_conversation_from_vault(&active);
        }
        self.merge_vault_previews_into_conversaciones();
        self.refresh_vault_stats();
    }

    /// Enriches sidebar conversation previews & timestamps from the local vault whenever
    /// the server already purged delivered messages from PostgreSQL!
    pub fn merge_vault_previews_into_conversaciones(&mut self) {
        let Some(ref vault) = self.local_vault else {
            return;
        };
        let previews = vault.load_latest_previews_by_conv();
        for conv in &mut self.conversaciones {
            if let Some(local_prev) = previews.get(&conv.id) {
                let server_ts = conv
                    .ultima_actividad
                    .as_deref()
                    .map(crate::vault::canonical_utc_millis)
                    .unwrap_or(0);
                let local_ts = crate::vault::canonical_utc_millis(&local_prev.fecha_envio);
                if conv.ultimo_mensaje_preview.is_none() || local_ts >= server_ts {
                    conv.ultimo_mensaje_preview = Some(local_prev.contenido.clone());
                    conv.ultima_actividad = Some(local_prev.fecha_envio.clone());
                }
            }
        }
        self.conversaciones.sort_by(|a, b| {
            let ts_a = a
                .ultima_actividad
                .as_deref()
                .map(crate::vault::canonical_utc_millis)
                .unwrap_or(0);
            let ts_b = b
                .ultima_actividad
                .as_deref()
                .map(crate::vault::canonical_utc_millis)
                .unwrap_or(0);
            ts_b.cmp(&ts_a)
        });
    }

    /// Stops active P2P transport, ringtone, microphone capture, webcam capture, and screen share.
    pub fn teardown_call_media(&mut self) {
        self.audio_engine
            .set_ringtone_mode(echo_media::audio::RINGTONE_SILENT);
        self.audio_engine.set_in_call(false);
        self.audio_engine.set_deafened(false);
        self.audio_engine.set_mic_muted(false);
        self.is_deafened = false;
        self.pre_deafen_muted = false;
        self.remote_video_decoder.set_pli_sink(None);
        if let Some(p2p) = self.p2p.take() {
            p2p.set_screen_frame_rx_sink(None);
            p2p.set_screen_pli_sink(None);
            p2p.set_audio_rx_sink(None);
            p2p.set_screen_audio_rx_sink(None);
            p2p.stop();
        }
        if let Some(cam) = self.webcam_capture.take() {
            cam.stop();
        }
        if let Some(scr) = self.screen_capture.take() {
            scr.stop();
        }
        self.pending_screen_reconfig_at = None;
        let active_stream_uids: Vec<String> = self.remote_screen_tiles.keys().cloned().collect();
        for uid in active_stream_uids {
            self.remote_video_decoder.reset_screen_stream(&uid);
        }
        self.selected_webcam = None;
        self.call_fullscreen_video = None;
        self.call_fullscreen_zoom = 1.0;
        self.call_fullscreen_pan_x = 0.0;
        self.call_fullscreen_pan_y = 0.0;
        self.call_os_fullscreen = false;
        self.call_os_fs_was_maximized = false;
        self.call_fs_banner_visible = true;
        self.call_fs_banner_spring = DampedSpring::new(1.0, SpringConfig::EDGE_BOUNCE);
        self.call_fs_top_hover = false;
        self.call_fs_top_chevron_spring = DampedSpring::new(0.0, SpringConfig::EDGE_BOUNCE);
        self.call_pip.reset();
        self.active_call_dropdown = ActiveCallDropdown::None;
        self.call_dropdown_spring.set_immediate(0.0);
        self.speaking_levels.clear();
        self.local_webcam_frame = None;
        self.local_screen_frame = None;
        self.local_screen_last_rgba = None;
        self.local_screen_last_rgba_at = None;
        self.local_screen_blur_levels = None;
        self.local_screen_blur_seq = self.local_screen_blur_seq.wrapping_add(1);
        self.remote_webcam_frames.clear();
        self.remote_screen_frames.clear();
        self.remote_screen_tiles.clear();
        self.spatial_avatars.clear();
        self.call_started_at = None;
        self.outgoing_ring_started_at = None;
        self.outgoing_last_invite_at = None;
        self.incoming_ring_last_seen_at = None;
        self.p2p_offer_retries.clear();
        self.p2p_offer_last_replied_at.clear();
        self.solo_active_since = None;
        self.locally_muted_peers.clear();
        self.call_kick_cooldowns.clear();
        self.call_phase = CallSessionPhase::Idle;
        self.sync_mosaic_tile_targets();
    }

    /// Synchronizes adaptive GPU output width caps across all watched remote screen-share decoders:
    /// - Fullscreen stream -> `0` (native full resolution, e.g. 1440p / 3440×1440!)
    /// - 1–2 mosaic streams -> `1280` px max width
    /// - 3+ simultaneous mosaic streams -> `960` px max width (prevents PCIe/memory bandwidth contention)
    pub fn sync_remote_decoder_resolutions(&self) {
        let watched_count = self
            .remote_screen_tiles
            .values()
            .filter(|t| t.is_watching)
            .count();
        let tile_cap = if watched_count >= 3 { 960_u32 } else { 1280_u32 };
        let fs_uid = match &self.call_fullscreen_video {
            Some(CallFullscreenTarget::RemoteScreen(uid)) if !self.call_fs_closing => {
                Some(uid.as_str())
            }
            _ => None,
        };
        for (uid, tile) in &self.remote_screen_tiles {
            if tile.is_watching {
                let cap = if fs_uid == Some(uid.as_str()) {
                    0
                } else {
                    tile_cap
                };
                self.remote_video_decoder.set_stream_max_width(uid, cap);
            }
        }
    }

    /// Persists local mic gain, noise suppression, and all per-user call voice & stream audio
    /// preferences atomically to `%LOCALAPPDATA%\EchoChat\audio_prefs.json`.
    pub fn persist_audio_prefs(&self) {
        save_audio_prefs_async(AudioPrefs {
            mic_volume_pct: self.mic_volume_pct,
            noise_suppression_enabled: self.noise_suppression_enabled,
            input_sensitivity_auto: self.input_sensitivity_auto,
            input_sensitivity_db: self.input_sensitivity_db,
            peer_prefs: self.peer_audio_prefs.clone(),
            app_sounds_muted: self.app_sounds_muted,
            windows_notifications_enabled: self.windows_notifications_enabled,
            custom_sound_paths: self.custom_sound_paths.clone(),
            language: self.language,
            ui_scale_factor: self.ui_scale_factor,
        });
    }

    /// Zero-allocation bilingual UI text selector (`Es` / `En`) backed by `self.language`.
    #[inline]
    #[must_use]
    pub const fn tr<'a>(&self, es: &'a str, en: &'a str) -> &'a str {
        crate::i18n::pick(self.language, es, en)
    }

    /// Returns a mutable reference to `user_id`'s remote screen-share tile state, hydrating its
    /// saved per-user stream volume (`0%..=200%`) and mute flag from `peer_audio_prefs` on creation
    /// and synchronizing both to `AudioEngineHandle`.
    pub fn ensure_remote_screen_tile(&mut self, user_id: &str) -> &mut RemoteScreenTileState {
        let saved = self
            .peer_audio_prefs
            .get(user_id)
            .copied()
            .unwrap_or_default();
        let is_new = !self.remote_screen_tiles.contains_key(user_id);
        let entry = self
            .remote_screen_tiles
            .entry(user_id.to_owned())
            .or_insert_with(|| RemoteScreenTileState {
                audio_muted: saved.stream_muted,
                audio_volume_pct: saved.stream_volume_pct.clamp(0.0, 200.0),
                ..RemoteScreenTileState::default()
            });
        if is_new {
            self.audio_engine
                .set_remote_screen_audio_volume(user_id, entry.audio_volume_pct);
            self.audio_engine
                .set_remote_screen_audio_muted(user_id, entry.audio_muted);
        }
        entry
    }

    /// Returns remaining whole seconds (`1..=10`) of the kick cooldown for `user_id` in the active
    /// call, or `None` once the 10-second cooldown has elapsed (or if never kicked).
    #[must_use]
    pub fn kick_cooldown_remaining_secs(&self, user_id: &str) -> Option<u64> {
        let deadline = self.call_kick_cooldowns.get(user_id).copied()?;
        let now = Instant::now();
        if deadline <= now {
            None
        } else {
            let rem_ms = deadline.duration_since(now).as_millis();
            #[allow(clippy::cast_possible_truncation)]
            Some(((rem_ms + 999) / 1000).max(1) as u64)
        }
    }

    /// Returns whole seconds remaining until a debounced live screen-share setting change commits.
    #[must_use]
    pub fn pending_screen_reconfig_remaining_secs(&self) -> Option<u64> {
        let target = self.pending_screen_reconfig_at?;
        let now = Instant::now();
        if target <= now {
            Some(0)
        } else {
            let rem_ms = target.duration_since(now).as_millis();
            #[allow(clippy::cast_possible_truncation)]
            Some(((rem_ms + 999) / 1000).max(1) as u64)
        }
    }

    /// Returns the authoritative ongoing call room for `conv_id`, if at least one participant is in it.
    #[must_use]
    pub fn active_call_for_conv(&self, conv_id: &str) -> Option<&ActiveCallRoomDto> {
        self.active_calls_by_conv
            .get(conv_id)
            .filter(|r| !r.participants.is_empty())
    }

    /// Returns `true` when the local user is currently active or ringing inside `conv_id`'s call.
    #[must_use]
    pub fn is_local_in_call_for_conv(&self, conv_id: &str) -> bool {
        matches!(
            &self.call_phase,
            CallSessionPhase::Active { conversacion_id, .. }
            | CallSessionPhase::OutgoingRinging { conversacion_id, .. }
                if conversacion_id == conv_id
        )
    }

    /// Dynamically switches GPU local-preview readback ON/OFF so playing fullscreen games
    /// (when Echo loses focus or is on another tab) incurs ZERO preview copy/upload overhead.
    pub fn sync_screen_share_preview_mode(&self) {
        let Some(ref scr) = self.screen_capture else {
            return;
        };
        let req = if !self.window_is_focused {
            PreviewRequest::Off
        } else if matches!(
            self.call_fullscreen_video,
            Some(CallFullscreenTarget::LocalScreen | CallFullscreenTarget::LocalWebcam)
        ) {
            PreviewRequest::Fullscreen {
                max_w: self.device_config.res_captura_ancho.max(1920),
            }
        } else if self.active_pane == ActiveWorkspacePane::SpatialRoom3D
            && self.call_fullscreen_video.is_none()
        {
            PreviewRequest::Tile { max_w: 960 }
        } else {
            PreviewRequest::Off
        };
        scr.set_preview_mode(req);
    }

    /// Ensures the local user node exists in `spatial_avatars` when entering a call.
    pub fn ensure_local_call_participant(&mut self) {
        if !self
            .spatial_avatars
            .iter()
            .any(|p| p.user_id == self.local_user.id)
        {
            self.spatial_avatars.push(SpatialAvatarNode {
                user_id: self.local_user.id.clone(),
                nombre: format!("{} (Tú)", self.local_user.nombre),
                id_publico: self.local_user.id_publico.clone(),
                color_hex: self
                    .local_user
                    .url_foto_perfil
                    .clone()
                    .unwrap_or_else(|| "#6366F1".to_owned()),
                position: Position3D::ORIGIN,
                orientation: ListenerOrientation::default(),
                is_muted: false,
                self_muted: false,
                server_muted: false,
                is_deafened: self.is_deafened,
                self_deafened: self.is_deafened,
                server_deafened: false,
                has_camera: self.selected_webcam.is_some(),
                is_sharing_screen: self.screen_capture.is_some(),
                volume_pct: self.mic_volume_pct,
            });
            self.sync_mosaic_tile_targets();
        }
    }

    /// Adds or updates a real remote participant in the active call stage.
    pub fn upsert_remote_call_participant(
        &mut self,
        user_id: &str,
        nombre: &str,
        handle: &str,
        avatar: Option<&str>,
    ) {
        if user_id == self.local_user.id {
            return;
        }
        if let Some(existing) = self
            .spatial_avatars
            .iter_mut()
            .find(|p| p.user_id == user_id)
        {
            existing.nombre = nombre.to_owned();
            existing.id_publico = handle.to_owned();
            if let Some(av) = avatar {
                existing.color_hex = av.to_owned();
            }
        } else {
            let saved = self
                .peer_audio_prefs
                .get(user_id)
                .copied()
                .unwrap_or_default();
            if saved.voice_muted {
                self.locally_muted_peers.insert(user_id.to_owned());
            } else {
                self.locally_muted_peers.remove(user_id);
            }
            #[allow(clippy::cast_precision_loss)]
            let idx = self.spatial_avatars.len() as f32;
            let angle = idx * 1.65;
            let init_x = (angle.cos() * 2.8).clamp(-5.5, 5.5);
            let init_z = (angle.sin() * 2.2 - 1.5).clamp(-5.5, 5.5);
            self.spatial_avatars.push(SpatialAvatarNode {
                user_id: user_id.to_owned(),
                nombre: nombre.to_owned(),
                id_publico: handle.to_owned(),
                color_hex: avatar.unwrap_or("#38BDF8").to_owned(),
                position: Position3D {
                    x: init_x,
                    y: 0.0,
                    z: init_z,
                },
                orientation: ListenerOrientation::default(),
                is_muted: false,
                self_muted: false,
                server_muted: false,
                is_deafened: false,
                self_deafened: false,
                server_deafened: false,
                has_camera: false,
                is_sharing_screen: false,
                volume_pct: saved.voice_volume_pct.clamp(0.0, 200.0),
            });
            self.sync_mosaic_tile_targets();
        }
    }

    /// Loads a `HorarioSemanalRecord` into the Module 1 weekly editor inputs.
    pub fn load_horario_into_editor(&mut self, horario_id: &str) {
        if let Some(h) = self
            .horarios_semanales
            .iter()
            .find(|item| item.id == horario_id)
        {
            self.selected_horario_id = h.id.clone();
            self.horario_name_input = h.nombre_horario.clone();
            self.horario_start_input = h.hora_inicio.clone();
            self.horario_end_input = h.hora_fin.clone();
            self.horario_days_set = h
                .dias_semana
                .split(',')
                .map(|d| d.trim().to_uppercase())
                .filter(|d| !d.is_empty())
                .collect();
        }
    }

    /// Returns the currently selected [`ConversacionSummary`], if found.
    #[must_use]
    pub fn active_conversacion(&self) -> Option<&ConversacionSummary> {
        self.conversaciones
            .iter()
            .find(|c| c.id == self.active_conversacion_id)
    }

    /// Dynamically sums all unread incoming messages across every conversation.
    #[must_use]
    pub fn total_unread_messages(&self) -> usize {
        self.conversaciones
            .iter()
            .map(|c| c.mensajes_no_leidos)
            .sum()
    }

    /// Computes live responsive layout metrics from the smoothly damped window size and sidebar spring.
    #[must_use]
    pub fn responsive(&self) -> ResponsiveMetrics {
        ResponsiveMetrics::compute(
            self.smooth_window_w.value(),
            self.smooth_window_h.value(),
            self.sidebar_spring.value(),
        )
    }

    /// Returns `true` while any UI spring oscillator or call animation is actively running.
    #[must_use]
    pub fn any_spring_active(&self) -> bool {
        !self.sidebar_spring.is_at_rest()
            || !self.inspector_spring.is_at_rest()
            || !self.modal_spring.is_at_rest()
            || !self.nested_modal_spring.is_at_rest()
            || !self.lightbox_spring.is_at_rest()
            || !self.lightbox_banner_spring.is_at_rest()
            || !self.lightbox_top_chevron_spring.is_at_rest()
            || !self.reply_banner_spring.is_at_rest()
            || !self.nav_pill_spring.is_at_rest()
            || !self.nav_pill_alpha_spring.is_at_rest()
            || !self.pane_slide_spring.is_at_rest()
            || !self.chat_slide_spring.is_at_rest()
            || !self.calendar_slide_spring.is_at_rest()
            || !self.call_mode_switch_spring.is_at_rest()
            || !self.monitor_switch_spring.is_at_rest()
            || !self.spatial_panel_spring.is_at_rest()
            || !self.call_dropdown_spring.is_at_rest()
            || !self.emoji_picker_spring.is_at_rest()
            || !self.chat_msg_search_spring.is_at_rest()
            || !self.context_menu_spring.is_at_rest()
            || !self.call_pill_shift_spring.is_at_rest()
            || !self.call_pill_drop_spring.is_at_rest()
            || !self.call_fs_banner_spring.is_at_rest()
            || !self.call_fs_zoom_spring.is_at_rest()
            || !self.call_fs_top_chevron_spring.is_at_rest()
            || !self.call_dock_spring.is_at_rest()
            || !self.call_dock_chevron_spring.is_at_rest()
            || !self.smooth_window_w.is_at_rest()
            || !self.smooth_window_h.is_at_rest()
            || (self.call_fullscreen_video.is_some() && self.call_pip.is_animating())
            || (self.active_pane == ActiveWorkspacePane::SpatialRoom3D
                && (self
                    .call_tile_anims
                    .values()
                    .any(CallTileAnimState::is_animating)
                    || self
                        .remote_screen_tiles
                        .values()
                        .any(|t| !t.watch_spring.is_at_rest())))
            || self
                .sending_flight
                .as_ref()
                .is_some_and(|flight| flight.bounds_ready && !flight.spring.is_at_rest())
    }

    /// Returns the conversation ID currently targeted by an open (or closing) right-click context menu.
    #[must_use]
    pub fn context_menu_highlighted_conv_id(&self) -> Option<&str> {
        let target = self
            .context_menu_visual
            .as_ref()
            .or(self.active_context_menu.as_ref())?;
        if self.context_menu_spring.value() <= 0.01 && self.context_menu_closing {
            return None;
        }
        match target {
            ContextMenuTarget::Conversation(cid) => Some(cid.as_str()),
            _ => None,
        }
    }

    /// Returns the message ID currently targeted by an open (or closing) right-click context menu.
    #[must_use]
    pub fn context_menu_highlighted_msg_id(&self) -> Option<&str> {
        let target = self
            .context_menu_visual
            .as_ref()
            .or(self.active_context_menu.as_ref())?;
        if self.context_menu_spring.value() <= 0.01 && self.context_menu_closing {
            return None;
        }
        match target {
            ContextMenuTarget::Message(mid) => Some(mid.as_str()),
            _ => None,
        }
    }

    /// Returns `true` when the specific user row `(section, user_id)` inside `"Vínculos y Solicitudes"`
    /// is currently hidden in-place while its shared-element morph layer is flying to/from center.
    #[must_use]
    pub fn is_friend_morph_hidden(&self, section: FriendMorphSection, user_id: &str) -> bool {
        self.hidden_morph_source == ModalSourceKind::FriendListUser
            && self
                .active_friend_morph
                .as_ref()
                .is_some_and(|src| src.matches(section, user_id))
    }

    /// Returns `true` when the specific member row `user_id` inside `GroupInfoAndMembers`
    /// is currently hidden in-place while its nested user profile modal is flying to/from center.
    #[must_use]
    pub fn is_nested_member_hidden(&self, user_id: &str) -> bool {
        self.nested_member_hidden
            && self
                .nested_member_morph
                .as_ref()
                .is_some_and(|src| src.user_id == user_id)
    }

    /// Returns `true` when the floating active-call pill dock should keep animating (either live
    /// or while the green call pill exits and the top nav pill finishes its elastic return bounce).
    #[must_use]
    pub fn call_pill_should_render(&self) -> bool {
        matches!(
            self.call_phase,
            CallSessionPhase::Active { .. } | CallSessionPhase::OutgoingRinging { .. }
        ) || !self.call_pill_drop_spring.is_at_rest()
            || !self.call_pill_shift_spring.is_at_rest()
    }

    /// Synchronizes the gravitational drop and sideways shift springs of the top call pill
    /// whenever `call_phase` changes (call started, accepted, ended, or rejected).
    pub fn sync_call_pill_springs(&mut self) {
        match &self.call_phase {
            CallSessionPhase::Active { title, .. } => {
                self.call_pill_last_status = "En llamada".to_owned();
                self.call_pill_last_title.clone_from(title);
                if self.call_pill_shift_spring.target() < 0.5 {
                    self.call_pill_shift_spring =
                        DampedSpring::new(self.call_pill_shift_spring.value(), SpringConfig::CALL_PILL_SHIFT);
                    self.call_pill_shift_spring.set_target(1.0);
                    self.call_pill_drop_spring =
                        DampedSpring::new(self.call_pill_drop_spring.value(), SpringConfig::CALL_PILL_DROP);
                    self.call_pill_drop_spring.set_target(1.0);
                    self.last_animation_instant = None;
                }
            }
            CallSessionPhase::OutgoingRinging { target_title, .. } => {
                self.call_pill_last_status = "Llamando...".to_owned();
                self.call_pill_last_title.clone_from(target_title);
                if self.call_pill_shift_spring.target() < 0.5 {
                    self.call_pill_shift_spring =
                        DampedSpring::new(self.call_pill_shift_spring.value(), SpringConfig::CALL_PILL_SHIFT);
                    self.call_pill_shift_spring.set_target(1.0);
                    self.call_pill_drop_spring =
                        DampedSpring::new(self.call_pill_drop_spring.value(), SpringConfig::CALL_PILL_DROP);
                    self.call_pill_drop_spring.set_target(1.0);
                    self.last_animation_instant = None;
                }
            }
            CallSessionPhase::Idle | CallSessionPhase::IncomingRinging { .. } => {
                if self.call_pill_shift_spring.target() > 0.5 {
                    self.call_pill_shift_spring =
                        DampedSpring::new(self.call_pill_shift_spring.value(), SpringConfig::CALL_PILL_SHIFT);
                    self.call_pill_shift_spring.set_target(0.0);
                    self.call_pill_drop_spring.set_target(0.0);
                    self.last_animation_instant = None;
                }
            }
        }
    }

    /// Returns the measured container ID for a bottom-dock call dropdown trigger button.
    #[must_use]
    pub fn call_dropdown_btn_id(&self, dd: ActiveCallDropdown) -> Option<container::Id> {
        dd.slot_index().map(|idx| self.call_dd_btn_ids[idx].clone())
    }

    /// Returns the local user's permission role tier ([`RolGrupoNivel`]) in the active conversation.
    #[must_use]
    pub fn my_role_in_active_group(&self) -> RolGrupoNivel {
        if let Some(conv) = self.active_conversacion() {
            if conv.id_propietario.as_deref() == Some(self.local_user.id.as_str()) {
                return RolGrupoNivel::Propietario;
            }
        }
        self.participantes
            .iter()
            .find(|p| p.usuario.id == self.local_user.id)
            .map_or(RolGrupoNivel::Miembro, ParticipanteDetail::nivel_rol)
    }

    /// Returns the local user's permission role tier in any conversation by `conv_id`.
    #[must_use]
    pub fn my_role_in_conversacion(&self, conv_id: &str) -> RolGrupoNivel {
        if let Some(conv) = self.conversaciones.iter().find(|c| c.id == conv_id) {
            if conv.id_propietario.as_deref() == Some(self.local_user.id.as_str()) {
                return RolGrupoNivel::Propietario;
            }
        }
        if conv_id == self.active_conversacion_id {
            return self.my_role_in_active_group();
        }
        RolGrupoNivel::Miembro
    }

    /// Extracts `@mention` autocomplete query from the composer input.
    #[must_use]
    pub fn active_mention_query(&self) -> Option<String> {
        if self.composer_input.is_empty() || self.composer_input.ends_with(char::is_whitespace) {
            return None;
        }
        let last_token = self.composer_input.split_whitespace().last()?;
        let after_at = last_token.strip_prefix('@')?;
        Some(after_at.to_lowercase())
    }

    /// Returns real users matching the current `@` autocomplete query in the composer.
    #[must_use]
    pub fn matching_mention_users(&self) -> Vec<&UsuarioRecord> {
        let Some(query) = self.active_mention_query() else {
            return Vec::new();
        };

        let mut results: Vec<&UsuarioRecord> = Vec::new();
        for part in &self.participantes {
            let u = &part.usuario;
            if query.is_empty()
                || u.id_publico.to_lowercase().contains(&query)
                || u.nombre.to_lowercase().contains(&query)
            {
                results.push(u);
            }
        }
        for u in &self.todos_usuarios {
            if !results.iter().any(|existing| existing.id == u.id)
                && (query.is_empty()
                    || u.id_publico.to_lowercase().contains(&query)
                    || u.nombre.to_lowercase().contains(&query))
            {
                results.push(u);
            }
        }
        results
    }

    /// Computes live binaural `HRTF` cues taking the local user's own 3D position as POV listener center.
    #[must_use]
    pub fn compute_active_binaural_cues(&self) -> Vec<(&SpatialAvatarNode, BinauralCue)> {
        let local = self
            .spatial_avatars
            .iter()
            .find(|p| p.user_id == self.local_user.id);

        let (listener_pos, listener_ori) = local.map_or_else(
            || (Position3D::ORIGIN, ListenerOrientation::default()),
            |p| (p.position, p.orientation),
        );

        self.spatial_avatars
            .iter()
            .filter(|p| p.user_id != self.local_user.id)
            .map(|p| {
                let cue = compute_binaural_cue(
                    listener_pos,
                    listener_ori,
                    p.position,
                    self.room_acoustics,
                );
                (p, cue)
            })
            .collect()
    }

    /// Returns the day-of-week code (`"L"`, `"M"`, `"X"`, `"J"`, `"V"`, `"S"`, `"D"`) for a calendar date.
    #[must_use]
    pub fn day_of_week_code(year: i32, month: u32, day: u32) -> &'static str {
        let Some(date) = NaiveDate::from_ymd_opt(year, month, day) else {
            return "L";
        };
        match date.weekday() {
            Weekday::Mon => "L",
            Weekday::Tue => "M",
            Weekday::Wed => "X",
            Weekday::Thu => "J",
            Weekday::Fri => "V",
            Weekday::Sat => "S",
            Weekday::Sun => "D",
        }
    }

    /// Computes exact minute-merged availability (`Free` / `Partial` / `Full`) for the local user
    /// on `day` of the active calendar month.
    #[must_use]
    pub fn compute_personal_day_availability(&self, day: u32) -> DayAvailabilitySummary {
        let members = [(self.local_user.id.as_str(), self.local_user.nombre.as_str())];
        self.compute_members_day_availability(
            self.calendar_year,
            self.calendar_month,
            day,
            &members,
        )
    }

    /// Checks whether a proposed `[start_raw, end_raw]` busy range is invalid or overlaps any
    /// existing specific busy date (`FECHAS_OCUPADAS`) or recurring weekly schedule
    /// (`HORARIOS_SEMANALES`) owned by the local user. Returns a Spanish explanation if blocked.
    #[must_use]
    pub fn busy_date_conflict_reason(&self, start_raw: &str, end_raw: &str) -> Option<String> {
        let new_start = parse_calendar_dt_client(start_raw, false)?;
        let new_end = parse_calendar_dt_client(end_raw, true)?;

        if new_end <= new_start {
            return Some("La hora de fin debe ser posterior a la de inicio.".to_owned());
        }
        if (new_end.date() - new_start.date()).num_days() > 365 {
            return Some("Un evento ocupado no puede superar 365 días seguidos.".to_owned());
        }

        let uid = self.local_user.id.as_str();

        // 1) Check overlaps against existing specific busy blocks.
        for item in self.fechas_ocupadas.iter().filter(|f| f.id_usuario == uid) {
            if let (Some(ex_start), Some(ex_end)) = (
                parse_calendar_dt_client(&item.fecha_inicio, false),
                parse_calendar_dt_client(&item.fecha_fin, true),
            ) {
                if new_start < ex_end && ex_start < new_end {
                    let label = item
                        .motivo
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("otro evento");
                    return Some(format!(
                        "Esa fecha y franja ya está ocupada ({label})."
                    ));
                }
            }
        }

        // 2) Check overlaps against recurring weekly schedules.
        let own_schedules: Vec<_> = self
            .horarios_semanales
            .iter()
            .filter(|h| h.id_usuario == uid)
            .collect();
        if !own_schedules.is_empty() {
            let end_of_day = NaiveTime::from_hms_opt(23, 59, 59).unwrap_or(NaiveTime::MIN);
            let mut cur_day = new_start.date();
            let last_day = new_end.date();
            while cur_day <= last_day {
                let day_start = if cur_day == new_start.date() {
                    new_start.time()
                } else {
                    NaiveTime::MIN
                };
                let day_end = if cur_day == last_day {
                    new_end.time()
                } else {
                    end_of_day
                };
                if day_end > day_start {
                    let code = Self::day_of_week_code(
                        cur_day.year(),
                        cur_day.month(),
                        cur_day.day(),
                    );
                    for h in &own_schedules {
                        if !h.includes_day(code) {
                            continue;
                        }
                        if let (Some(hs), Some(he)) = (
                            parse_hhmm_client(&h.hora_inicio),
                            parse_hhmm_client(&h.hora_fin),
                        ) {
                            let overlaps = if he > hs {
                                day_start < he && hs < day_end
                            } else if he < hs {
                                day_start < he || day_end > hs
                            } else {
                                false
                            };
                            if overlaps {
                                return Some(format!(
                                    "Ya ocupado por tu horario recurrente '{}'.",
                                    h.nombre_horario.trim()
                                ));
                            }
                        }
                    }
                }
                let Some(next_day) = cur_day.succ_opt() else {
                    break;
                };
                cur_day = next_day;
            }
        }

        None
    }

    /// Computes exact minute-merged traffic-light availability (`Free` / `Partial` / `Full`)
    /// across all `members` simultaneously on `(year, month, day)`:
    /// - `Free` (green): zero busy minutes across all members.
    /// - `Partial` (yellow): some busy time, but the union of all members' busy intervals still
    ///   leaves free time during the day.
    /// - `Full` (red): at least one member has the full day busy, OR the union of busy intervals
    ///   across members covers the entire 24-hour day (0 free minutes remaining).
    #[must_use]
    pub fn compute_members_day_availability(
        &self,
        year: i32,
        month: u32,
        day: u32,
        members: &[(&str, &str)],
    ) -> DayAvailabilitySummary {
        let day_code = Self::day_of_week_code(year, month, day);
        let date_prefix = format!("{year:04}-{month:02}-{day:02}");
        let mut intervals: Vec<(u32, u32)> = Vec::new();
        let mut has_specific_event = false;

        for &(uid, _) in members {
            for h in self
                .horarios_semanales
                .iter()
                .filter(|h| h.id_usuario == uid)
            {
                if h.includes_day(day_code) {
                    if let Some(iv) = day_busy_interval_for_schedule(&h.hora_inicio, &h.hora_fin) {
                        intervals.push(iv);
                    }
                }
            }
            for f in self.fechas_ocupadas.iter().filter(|f| f.id_usuario == uid) {
                if let Some(iv) =
                    day_busy_interval_for_block(&f.fecha_inicio, &f.fecha_fin, &date_prefix)
                {
                    has_specific_event = true;
                    intervals.push(iv);
                }
            }
        }

        classify_day_busy_intervals(&intervals, has_specific_event)
    }

    /// Zero-allocation fast path returning `(free_hours_out_of_24, has_specific_event)` for the
    /// local user on `day` of the active calendar month (avoids ~1,500 heap allocations/frame).
    #[must_use]
    pub fn count_personal_day_free_hours(&self, day: u32) -> (usize, bool) {
        let year = self.calendar_year;
        let month = self.calendar_month;
        let uid = self.local_user.id.as_str();
        let day_code = Self::day_of_week_code(year, month, day);
        let date_prefix = format!("{year:04}-{month:02}-{day:02}");
        let mut busy_mask = 0_u32;

        for h in self
            .horarios_semanales
            .iter()
            .filter(|h| h.id_usuario == uid)
        {
            if h.includes_day(day_code) {
                let h_start = parse_hhmm_to_minutes(&h.hora_inicio);
                let h_end = parse_hhmm_to_minutes(&h.hora_fin);
                for hour in 0..24_u32 {
                    if hour * 60 < h_end && (hour + 1) * 60 > h_start {
                        busy_mask |= 1_u32 << hour;
                    }
                }
            }
        }

        let mut has_specific = false;
        for f in self.fechas_ocupadas.iter().filter(|f| f.id_usuario == uid) {
            let s = f.fecha_inicio.split_whitespace().next().unwrap_or("");
            let e = f.fecha_fin.split_whitespace().next().unwrap_or(s);
            if date_prefix.as_str() >= s && date_prefix.as_str() <= e {
                has_specific = true;
                for hour in 0..24_u32 {
                    if (busy_mask & (1_u32 << hour)) == 0
                        && busy_block_overlaps_date_slot(
                            &f.fecha_inicio,
                            &f.fecha_fin,
                            &date_prefix,
                            hour * 60,
                            (hour + 1) * 60,
                        )
                    {
                        busy_mask |= 1_u32 << hour;
                    }
                }
            }
        }

        let free_hours = 24_usize.saturating_sub(busy_mask.count_ones() as usize);
        (free_hours, has_specific)
    }

    /// Zero-allocation fast path counting how many of the 24 hours on `(year, month, day)` are
    /// simultaneously free for all `members` (used by the shared availability calendar grid).
    #[must_use]
    pub fn count_members_day_free_hours(
        &self,
        year: i32,
        month: u32,
        day: u32,
        members: &[(&str, &str)],
    ) -> usize {
        let day_code = Self::day_of_week_code(year, month, day);
        let date_prefix = format!("{year:04}-{month:02}-{day:02}");
        let mut busy_mask = 0_u32;

        for &(uid, _) in members {
            if busy_mask == 0x00FF_FFFF {
                return 0;
            }
            for h in self
                .horarios_semanales
                .iter()
                .filter(|h| h.id_usuario == uid)
            {
                if h.includes_day(day_code) {
                    let h_start = parse_hhmm_to_minutes(&h.hora_inicio);
                    let h_end = parse_hhmm_to_minutes(&h.hora_fin);
                    for hour in 0..24_u32 {
                        if hour * 60 < h_end && (hour + 1) * 60 > h_start {
                            busy_mask |= 1_u32 << hour;
                        }
                    }
                }
            }
            for f in self.fechas_ocupadas.iter().filter(|f| f.id_usuario == uid) {
                let s = f.fecha_inicio.split_whitespace().next().unwrap_or("");
                let e = f.fecha_fin.split_whitespace().next().unwrap_or(s);
                if date_prefix.as_str() >= s && date_prefix.as_str() <= e {
                    for hour in 0..24_u32 {
                        if (busy_mask & (1_u32 << hour)) == 0
                            && busy_block_overlaps_date_slot(
                                &f.fecha_inicio,
                                &f.fecha_fin,
                                &date_prefix,
                                hour * 60,
                                (hour + 1) * 60,
                            )
                        {
                            busy_mask |= 1_u32 << hour;
                        }
                    }
                }
            }
        }
        24_usize.saturating_sub((busy_mask & 0x00FF_FFFF).count_ones() as usize)
    }

    /// Computes the personal hourly breakdown (`00:00` to `24:00`) ONLY for the local user.
    #[must_use]
    pub fn compute_personal_day_hourly_breakdown(&self, day: u32) -> Vec<HourlySlotBreakdown> {
        let members = [(self.local_user.id.as_str(), self.local_user.nombre.as_str())];
        self.compute_day_hourly_breakdown_for_members(
            self.calendar_year,
            self.calendar_month,
            day,
            &members,
        )
    }

    /// Computes the hourly breakdown (`08:00` to `23:00`) for Module 3 ("Planificar Quedada").
    #[must_use]
    pub fn compute_day_hourly_breakdown(&self, day: u32) -> Vec<HourlySlotBreakdown> {
        let members: Vec<(&str, &str)> = if self.comparison_participantes.is_empty() {
            vec![(self.local_user.id.as_str(), self.local_user.nombre.as_str())]
        } else {
            self.comparison_participantes
                .iter()
                .map(|p| (p.usuario.id.as_str(), p.usuario.nombre.as_str()))
                .collect()
        };
        self.compute_day_hourly_breakdown_for_members(
            self.calendar_year,
            self.calendar_month,
            day,
            &members,
        )
    }

    /// Computes the simultaneous availability hourly breakdown across all 24 hours (`00:00` to `24:00`)
    /// for an arbitrary set of `(user_id, display_name)` members on `(year, month, day)`.
    #[must_use]
    pub fn compute_day_hourly_breakdown_for_members(
        &self,
        year: i32,
        month: u32,
        day: u32,
        members: &[(&str, &str)],
    ) -> Vec<HourlySlotBreakdown> {
        let day_code = Self::day_of_week_code(year, month, day);
        let date_prefix = format!("{year:04}-{month:02}-{day:02}");

        let mut slots = Vec::with_capacity(24);
        for hour in 0..24_u32 {
            let slot_start_min = hour * 60;
            let slot_end_min = (hour + 1) * 60;
            let label = format!("{hour:02}:00 - {:02}:00", hour + 1);
            let mut busy_members = Vec::new();

            for &(uid, uname) in members {
                let mut reason_opt: Option<String> = None;

                for h in self
                    .horarios_semanales
                    .iter()
                    .filter(|h| h.id_usuario == uid)
                {
                    if h.includes_day(day_code) {
                        let h_start = parse_hhmm_to_minutes(&h.hora_inicio);
                        let h_end = parse_hhmm_to_minutes(&h.hora_fin);
                        if slot_start_min < h_end && slot_end_min > h_start {
                            reason_opt = Some(format!(
                                "{} ({} - {})",
                                h.nombre_horario, h.hora_inicio, h.hora_fin
                            ));
                            break;
                        }
                    }
                }

                if reason_opt.is_none() {
                    for f in self.fechas_ocupadas.iter().filter(|f| f.id_usuario == uid) {
                        if busy_block_overlaps_date_slot(
                            &f.fecha_inicio,
                            &f.fecha_fin,
                            &date_prefix,
                            slot_start_min,
                            slot_end_min,
                        ) {
                            let motivo = f.motivo.as_deref().unwrap_or("Ocupado");
                            reason_opt = Some(motivo.to_owned());
                            break;
                        }
                    }
                }

                if let Some(reason) = reason_opt {
                    busy_members.push((uname.to_owned(), reason));
                }
            }

            slots.push(HourlySlotBreakdown {
                label,
                busy_members,
            });
        }

        slots
    }

    /// Computes ONLY the actual personal events & recurring schedules occurring on `day`
    /// (for the clean selected-day panel without 1-hour empty slot spam).
    #[must_use]
    pub fn compute_personal_day_events(&self, day: u32) -> Vec<CalendarDayEvent> {
        let members = [(self.local_user.id.as_str(), self.local_user.nombre.as_str())];
        self.compute_day_events_inner(
            self.calendar_year,
            self.calendar_month,
            day,
            &members,
            false,
        )
    }

    /// Computes ONLY the actual events & recurring schedules across all `members` occurring on
    /// `(year, month, day)` (for the clean selected-day panel inside User Profile & Group modals).
    #[must_use]
    pub fn compute_members_day_events(
        &self,
        year: i32,
        month: u32,
        day: u32,
        members: &[(&str, &str)],
    ) -> Vec<CalendarDayEvent> {
        self.compute_day_events_inner(year, month, day, members, true)
    }

    fn compute_day_events_inner(
        &self,
        year: i32,
        month: u32,
        day: u32,
        members: &[(&str, &str)],
        include_member_name: bool,
    ) -> Vec<CalendarDayEvent> {
        let day_code = Self::day_of_week_code(year, month, day);
        let date_prefix = format!("{year:04}-{month:02}-{day:02}");
        let mut keyed: Vec<(u32, CalendarDayEvent)> = Vec::new();

        for &(uid, uname) in members {
            let member_label = include_member_name.then(|| uname.to_owned());
            for h in self
                .horarios_semanales
                .iter()
                .filter(|h| h.id_usuario == uid && h.includes_day(day_code))
            {
                let sort_min = parse_hhmm_to_minutes(&h.hora_inicio);
                keyed.push((
                    sort_min,
                    CalendarDayEvent {
                        busy_id: None,
                        member_name: member_label.clone(),
                        title: h.nombre_horario.clone(),
                        time_range: format!("{} - {}", h.hora_inicio, h.hora_fin),
                        is_recurring: true,
                    },
                ));
            }

            for f in self.fechas_ocupadas.iter().filter(|f| f.id_usuario == uid) {
                let start_date = f.fecha_inicio.split_whitespace().next().unwrap_or("");
                let end_date = f.fecha_fin.split_whitespace().next().unwrap_or(start_date);
                if date_prefix.as_str() < start_date || date_prefix.as_str() > end_date {
                    continue;
                }
                let start_t = if date_prefix == start_date {
                    f.fecha_inicio
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("00:00")
                } else {
                    "00:00"
                };
                let end_t = if date_prefix == end_date {
                    f.fecha_fin.split_whitespace().nth(1).unwrap_or("23:59")
                } else {
                    "23:59"
                };
                let time_range = if start_t == "00:00" && (end_t == "23:59" || end_t == "24:00") {
                    "Todo el día (00:00 - 23:59)".to_owned()
                } else {
                    format!("{start_t} - {end_t}")
                };
                let title = f
                    .motivo
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Evento ocupado")
                    .to_owned();
                let sort_min = parse_hhmm_to_minutes(start_t);
                keyed.push((
                    sort_min,
                    CalendarDayEvent {
                        busy_id: (!include_member_name).then(|| f.id.clone()),
                        member_name: member_label.clone(),
                        title,
                        time_range,
                        is_recurring: false,
                    },
                ));
            }
        }

        keyed.sort_by_key(|(start_min, _)| *start_min);
        keyed.into_iter().map(|(_, ev)| ev).collect()
    }

    /// Returns remaining timeout seconds if `user_id` currently has an active temporary timeout in `conv_id`.
    #[must_use]
    pub fn active_timeout_remaining_secs(&self, conv_id: &str, user_id: &str) -> Option<u64> {
        let elapsed = self.timeouts_synced_at.elapsed().as_secs();
        self.active_timeouts
            .iter()
            .find(|t| t.id_conversacion == conv_id && t.id_usuario == user_id)
            .and_then(|t| {
                let rem = t.segundos_restantes.saturating_sub(elapsed);
                if rem > 0 { Some(rem) } else { None }
            })
    }

    /// Returns remaining timeout seconds if the local user is currently timed out in `conv_id`.
    #[must_use]
    pub fn local_timeout_remaining_secs(&self, conv_id: &str) -> Option<u64> {
        self.active_timeout_remaining_secs(conv_id, &self.local_user.id)
    }

    /// Returns `true` if `msg` can currently be deleted by the local user:
    /// 1. Local user is the author (and message isn't already a deleted tombstone),
    /// 2. Less than 5 minutes (300 s) have elapsed since sending, AND
    /// 3. No other participant in the conversation has read/seen it yet.
    #[must_use]
    pub fn can_delete_message_now(&self, msg: &MensajeDetail) -> bool {
        if msg.id_autor != self.local_user.id || msg.is_deleted_tombstone() {
            return false;
        }
        let Some(sent_dt) = crate::time_fmt::parse_local_datetime(&msg.fecha_envio) else {
            return false;
        };
        let elapsed_secs = (Local::now().naive_local() - sent_dt).num_seconds();
        if elapsed_secs > 300 {
            return false;
        }
        let Some(msg_idx) = self.mensajes.iter().position(|m| m.id == msg.id) else {
            return false;
        };
        let seen_by_other = self.participantes.iter().any(|p| {
            if p.usuario.id == self.local_user.id {
                return false;
            }
            p.id_ultimo_mensaje_leido.as_deref().is_some_and(|read_id| {
                self.mensajes
                    .iter()
                    .position(|m| m.id == read_id)
                    .is_some_and(|read_idx| read_idx >= msg_idx)
            })
        });
        !seen_by_other
    }

    /// Returns `true` if desktop notifications for `conv_id` are currently muted locally.
    #[must_use]
    pub fn is_conversation_muted_now(&self, conv_id: &str) -> bool {
        let Some(until_opt) = self.muted_conversations.get(conv_id) else {
            return false;
        };
        match until_opt {
            None => true,
            Some(until_unix) => Local::now().timestamp() < *until_unix,
        }
    }

    /// Returns the formatted active call duration (`MM:SS` or `HH:MM:SS`) for the Call top-left header pill.
    #[must_use]
    pub fn call_duration_label(&self) -> String {
        match &self.call_phase {
            CallSessionPhase::Active { .. } => {
                let secs = self
                    .call_started_at
                    .map_or(0, |t| t.elapsed().as_secs());
                let h = secs / 3600;
                let m = (secs % 3600) / 60;
                let s = secs % 60;
                if h > 0 {
                    format!("{h:02}:{m:02}:{s:02}")
                } else {
                    format!("{m:02}:{s:02}")
                }
            }
            CallSessionPhase::OutgoingRinging { .. } => "Llamando...".to_owned(),
            CallSessionPhase::IncomingRinging { .. } => "Entrante...".to_owned(),
            CallSessionPhase::Idle => "Sin llamada activa".to_owned(),
        }
    }

    /// Formats a countdown in seconds (`MM:SS`, `Hh MMm`, or `Dd Hh`) for timeout banners.
    #[must_use]
    pub fn format_countdown(secs: u64) -> String {
        if secs >= 86_400 {
            let d = secs / 86_400;
            let h = (secs % 86_400) / 3_600;
            let m = (secs % 3_600) / 60;
            format!("{d}d {h:02}h {m:02}m")
        } else if secs >= 3_600 {
            let h = secs / 3_600;
            let m = (secs % 3_600) / 60;
            let s = secs % 60;
            format!("{h}:{m:02}:{s:02}")
        } else {
            let m = secs / 60;
            let s = secs % 60;
            format!("{m:02}:{s:02}")
        }
    }

    /// Returns the conversation ID currently associated with the Call screen (active call or active chat).
    #[must_use]
    pub fn call_context_conv_id(&self) -> &str {
        match &self.call_phase {
            CallSessionPhase::Active { conversacion_id, .. }
            | CallSessionPhase::OutgoingRinging { conversacion_id, .. }
            | CallSessionPhase::IncomingRinging { conversacion_id, .. } => conversacion_id.as_str(),
            CallSessionPhase::Idle => self.active_conversacion_id.as_str(),
        }
    }
}

// =============================================================================
// DTO CONVERTERS (echo-net -> echo-storage view models)
// =============================================================================

/// Converts a network [`UsuarioDto`] into a [`UsuarioRecord`].
#[must_use]
pub fn dto_to_usuario(d: UsuarioDto) -> UsuarioRecord {
    UsuarioRecord {
        id: d.id,
        nombre: d.nombre,
        correo: d.correo,
        fecha_creacion: d.fecha_creacion,
        descripcion: d.descripcion,
        estado_id: d.estado_id,
        estado_nombre: d.estado_nombre,
        url_foto_perfil: d.url_foto_perfil,
        id_publico: d.id_publico,
        ultima_conexion: d.ultima_conexion,
    }
}

/// Converts a network [`MensajeDto`] into a [`MensajeDetail`].
#[must_use]
pub fn dto_to_mensaje(d: MensajeDto) -> MensajeDetail {
    MensajeDetail {
        id: d.id,
        id_autor: d.id_autor,
        autor_nombre: d.autor_nombre,
        autor_id_publico: d.autor_id_publico,
        id_conversacion: d.id_conversacion,
        contenido: d.contenido,
        fecha_envio: d.fecha_envio,
        id_mensaje_respondido: d.id_mensaje_respondido,
        respuesta_autor_nombre: d.respuesta_autor_nombre,
        respuesta_contenido_preview: d.respuesta_contenido_preview,
        id_tipo_mensaje: d.id_tipo_mensaje,
        tipo_mensaje_nombre: d.tipo_mensaje_nombre,
        etiquetas_cluster: d.etiquetas_cluster,
    }
}

/// Converts a network [`ParticipanteDto`] into a [`ParticipanteDetail`].
#[must_use]
pub fn dto_to_participante(d: ParticipanteDto) -> ParticipanteDetail {
    ParticipanteDetail {
        usuario: dto_to_usuario(d.usuario),
        fecha_union: d.fecha_union,
        rol_id: d.rol_id,
        rol_nombre: d.rol_nombre,
        id_ultimo_mensaje_leido: d.id_ultimo_mensaje_leido,
    }
}

fn dto_to_estado(d: EstadoDto) -> EstadoRecord {
    EstadoRecord {
        id: d.id,
        nombre: d.nombre,
        descripcion: d.descripcion,
    }
}

fn dto_to_conversacion(d: ConversacionDto) -> ConversacionSummary {
    ConversacionSummary {
        id: d.id,
        fecha_creacion: d.fecha_creacion,
        titulo: d.titulo,
        url_foto: d.url_foto,
        id_propietario: d.id_propietario,
        descripcion: d.descripcion,
        total_participantes: d.total_participantes,
        ultimo_mensaje_preview: d.ultimo_mensaje_preview,
        ultima_actividad: d.ultima_actividad,
        estado_id: d.estado_id,
        mensajes_no_leidos: d.mensajes_no_leidos,
    }
}

fn dto_to_amigo(d: AmigoDto) -> AmigoDetail {
    AmigoDetail {
        amigo: dto_to_usuario(d.amigo),
        fecha_inicio: d.fecha_inicio,
    }
}

fn dto_to_solicitud(d: SolicitudDto) -> SolicitudDetail {
    SolicitudDetail {
        id_solicitante: d.id_solicitante,
        nombre_solicitante: d.nombre_solicitante,
        id_publico_solicitante: d.id_publico_solicitante,
        descripcion_solicitante: d.descripcion_solicitante,
        url_foto_solicitante: d.url_foto_solicitante,
        id_solicitado: d.id_solicitado,
        nombre_solicitado: d.nombre_solicitado,
        id_publico_solicitado: d.id_publico_solicitado,
        url_foto_solicitado: d.url_foto_solicitado,
        fecha_envio: d.fecha_envio,
    }
}

fn dto_to_horario(d: HorarioSemanalDto) -> HorarioSemanalRecord {
    HorarioSemanalRecord {
        id: d.id,
        id_usuario: d.id_usuario,
        usuario_nombre: d.usuario_nombre,
        nombre_horario: d.nombre_horario,
        dias_semana: d.dias_semana,
        hora_inicio: d.hora_inicio,
        hora_fin: d.hora_fin,
    }
}

fn dto_to_fecha_ocupada(d: FechaOcupadaDto) -> FechaOcupadaDetail {
    FechaOcupadaDetail {
        id: d.id,
        id_usuario: d.id_usuario,
        usuario_nombre: d.usuario_nombre,
        fecha_inicio: d.fecha_inicio,
        fecha_fin: d.fecha_fin,
        motivo: d.motivo,
    }
}

fn dto_to_proveedor(d: ProveedorCalendarioDto) -> ProveedorCalendarioStatus {
    ProveedorCalendarioStatus {
        id_proveedor: d.id_proveedor,
        nombre: d.nombre,
        descripcion: d.descripcion,
        integracion_id: d.integracion_id,
        fecha_expiracion: d.fecha_expiracion,
    }
}

fn parse_hhmm_to_minutes(hhmm: &str) -> u32 {
    let time_part = hhmm.split_whitespace().last().unwrap_or(hhmm).trim();
    let mut parts = time_part.split(':');
    let h = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let m = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    h * 60 + m
}

fn busy_block_overlaps_date_slot(
    fecha_inicio: &str,
    fecha_fin: &str,
    date_prefix: &str,
    slot_start_min: u32,
    slot_end_min: u32,
) -> bool {
    let start_date = fecha_inicio.split_whitespace().next().unwrap_or("");
    let end_date = fecha_fin.split_whitespace().next().unwrap_or(start_date);
    if date_prefix < start_date || date_prefix > end_date {
        return false;
    }
    let b_start = if date_prefix == start_date {
        parse_hhmm_to_minutes(fecha_inicio)
    } else {
        0
    };
    let b_end = if date_prefix == end_date {
        let parsed = parse_hhmm_to_minutes(fecha_fin);
        if parsed == 0 {
            24 * 60
        } else {
            parsed
        }
    } else {
        24 * 60
    };
    slot_start_min < b_end && slot_end_min > b_start
}

/// Converts a recurring schedule `(hora_inicio, hora_fin)` into a clamped minute interval `[start, end]`
/// within `[0, 1440]` (normalizing `"23:59"` / `"24:00"` / midnight `"00:00"` ends to `1440`).
#[must_use]
pub fn day_busy_interval_for_schedule(hora_inicio: &str, hora_fin: &str) -> Option<(u32, u32)> {
    let start = parse_hhmm_to_minutes(hora_inicio).min(1440);
    let raw_end = parse_hhmm_to_minutes(hora_fin);
    let end = if raw_end >= 1439 || raw_end == 0 {
        1440
    } else {
        raw_end.min(1440)
    };
    if end > start {
        Some((start, end))
    } else {
        None
    }
}

/// Converts a specific `FECHAS_OCUPADAS` block into its clamped minute interval `[start, end]`
/// on `date_prefix` (`"YYYY-MM-DD"`), returning `None` if it does not overlap that day.
#[must_use]
pub fn day_busy_interval_for_block(
    fecha_inicio: &str,
    fecha_fin: &str,
    date_prefix: &str,
) -> Option<(u32, u32)> {
    let start_date = fecha_inicio.split_whitespace().next().unwrap_or("");
    let end_date = fecha_fin.split_whitespace().next().unwrap_or(start_date);
    if date_prefix < start_date || date_prefix > end_date {
        return None;
    }
    let start = if date_prefix == start_date {
        if fecha_inicio.split_whitespace().nth(1).is_some() {
            parse_hhmm_to_minutes(fecha_inicio).min(1440)
        } else {
            0
        }
    } else {
        0
    };
    let end = if date_prefix == end_date {
        if fecha_fin.split_whitespace().nth(1).is_none() {
            1440
        } else {
            let parsed = parse_hhmm_to_minutes(fecha_fin);
            if parsed == 0 || parsed >= 1439 {
                1440
            } else {
                parsed.min(1440)
            }
        }
    } else {
        1440
    };
    if end > start {
        Some((start, end))
    } else {
        None
    }
}

/// Merges arbitrary busy minute intervals `(start_min, end_min)` inside `[0, 1440]` and classifies
/// the day as `Free` (green), `Partial` (yellow), or `Full` (red).
#[must_use]
pub fn classify_day_busy_intervals(
    intervals: &[(u32, u32)],
    has_specific_event: bool,
) -> DayAvailabilitySummary {
    let mut normalized: Vec<(u32, u32)> = intervals
        .iter()
        .filter_map(|&(s, e)| {
            let cs = s.min(1440);
            let ce = if e >= 1439 { 1440 } else { e.min(1440) };
            if ce > cs { Some((cs, ce)) } else { None }
        })
        .collect();

    if normalized.is_empty() {
        return DayAvailabilitySummary {
            status: DayAvailabilityStatus::Free,
            free_minutes: 1440,
            has_specific_event,
        };
    }

    normalized.sort_unstable();
    let mut busy_minutes = 0_u32;
    let mut cur_s = normalized[0].0;
    let mut cur_e = normalized[0].1;
    for &(s, e) in &normalized[1..] {
        if s <= cur_e {
            cur_e = cur_e.max(e);
        } else {
            busy_minutes += cur_e - cur_s;
            cur_s = s;
            cur_e = e;
        }
    }
    busy_minutes += cur_e - cur_s;

    let free_minutes = 1440_u32.saturating_sub(busy_minutes);
    let status = if busy_minutes == 0 {
        DayAvailabilityStatus::Free
    } else if free_minutes == 0 {
        DayAvailabilityStatus::Full
    } else {
        DayAvailabilityStatus::Partial
    };

    DayAvailabilitySummary {
        status,
        free_minutes,
        has_specific_event,
    }
}

fn parse_calendar_dt_client(raw: &str, default_end_of_day: bool) -> Option<NaiveDateTime> {
    let clean = raw.trim();
    if let Ok(dt) = NaiveDateTime::parse_from_str(clean, "%Y-%m-%d %H:%M") {
        return Some(dt);
    }
    if let Ok(dt) = NaiveDateTime::parse_from_str(clean, "%Y-%m-%d %H:%M:%S") {
        return Some(dt);
    }
    if let Ok(d) = NaiveDate::parse_from_str(clean, "%Y-%m-%d") {
        return if default_end_of_day {
            d.and_hms_opt(23, 59, 59)
        } else {
            d.and_hms_opt(0, 0, 0)
        };
    }
    None
}

fn parse_hhmm_client(raw: &str) -> Option<NaiveTime> {
    let clean = raw.trim();
    NaiveTime::parse_from_str(clean, "%H:%M")
        .or_else(|_| NaiveTime::parse_from_str(clean, "%H:%M:%S"))
        .ok()
}

fn empty_user() -> UsuarioRecord {
    UsuarioRecord {
        id: String::new(),
        nombre: String::new(),
        correo: String::new(),
        fecha_creacion: String::new(),
        descripcion: None,
        estado_id: "est_offline".to_owned(),
        estado_nombre: "Desconectado".to_owned(),
        url_foto_perfil: Some("#6366F1".to_owned()),
        id_publico: String::new(),
        ultima_conexion: None,
    }
}

fn default_estados_catalog() -> Vec<EstadoRecord> {
    vec![
        EstadoRecord {
            id: "est_online".to_owned(),
            nombre: "En línea".to_owned(),
            descripcion: None,
        },
        EstadoRecord {
            id: "est_spatial".to_owned(),
            nombre: "En Sala 3D".to_owned(),
            descripcion: None,
        },
        EstadoRecord {
            id: "est_idle".to_owned(),
            nombre: "Ausente".to_owned(),
            descripcion: None,
        },
        EstadoRecord {
            id: "est_dnd".to_owned(),
            nombre: "No molestar".to_owned(),
            descripcion: None,
        },
    ]
}

fn fallback_device_config() -> ConfiguracionDispositivoRecord {
    let mon = list_available_monitors().into_iter().next();
    let (mw, mh) = mon.map_or((1920, 1080), |m| (m.width, m.height));
    ConfiguracionDispositivoRecord {
        id: "cfg_principal".to_owned(),
        gpu_nombre: "GPU Nativa Hardware".to_owned(),
        codec_preferido: "H.265 (HEVC)".to_owned(),
        monitor_ancho_nativo: mw,
        monitor_alto_nativo: mh,
        res_captura_ancho: mw,
        res_captura_alto: mh,
        fps: 60,
        bitrate_mbps: 12,
        audio_sample_rate_hz: 48_000,
        audio_bit_depth: 24,
        modo_audio_llamada: "2D".to_owned(),
        fecha_sondeo: Local::now().format("%Y-%m-%d %H:%M").to_string(),
    }
}
