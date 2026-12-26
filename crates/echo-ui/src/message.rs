//! Unidirectional Data Flow (Elm / MVU) messages for the Echo Floating Island UI.

use std::path::PathBuf;
use std::time::Instant;

use echo_net::protocol::{
    AccountBackupKeyResponse, AckMessagesResponse, AuthChallengeResponse, AuthResponse,
    AuthStepResponse, DeleteMessageResponse, MensajeDto, ParticipanteDto, UsuarioDto,
    WorkspaceSnapshotDto,
};
use echo_unfurl::UnfurledLinkCard;

use crate::i18n::AppLanguage;
use crate::state::{
    ActiveCallDropdown, AuthTab, CallFullscreenTarget, HardwareProbeSnapshot, SettingsCategory,
};
use crate::updater::UpdateReleaseInfo;
use crate::vault::{BackupExportSummary, BackupImportSummary};

/// Primary view mode inside the main two-island container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveWorkspacePane {
    /// Conversations, replies, attachments, inline `#hashtags`, and `@mentions` (`CONVERSACION` & `MENSAJES`).
    ChatFeed,
    /// Social bonds, directory, and pending/sent requests (`AMIGOS` & `SOLICITUDES`).
    FriendsAndRequests,
    /// Interactive 2D/3D Audio Call, `AV1` Screen Share & Auto-Detected Hardware Config.
    SpatialRoom3D,
    /// Redesigned 3-Module Weekly Planner, Monthly Calendar & Group Availability Comparator.
    SocialCalendar,
    /// Dedicated categorized Application Settings (Audio & Devices, Sounds & Notifications, Accessibility, Language).
    Settings,
}

impl ActiveWorkspacePane {
    /// Visual left-to-right order across the top navigation pill and the right-side active-call pill:
    /// `0` = Chat, `1` = Vínculos y Solicitudes, `2` = Calendario, `3` = Ajustes, `4` = Llamada activa.
    #[must_use]
    pub const fn tab_order(self) -> usize {
        match self {
            Self::ChatFeed => 0,
            Self::FriendsAndRequests => 1,
            Self::SocialCalendar => 2,
            Self::Settings => 3,
            Self::SpatialRoom3D => 4,
        }
    }
}

/// Target entity for the floating right-click (`on_right_press`) context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextMenuTarget {
    /// Right-click on a conversation or group card in `#chatSidebar`.
    Conversation(String),
    /// Right-click on a message bubble in the chat feed.
    Message(String),
    /// Right-click on a user (in group member list, inline `@mention`, or message avatar/name).
    User {
        /// Target `USUARIOS.id`.
        user_id: String,
        /// Target `@id_publico`.
        handle: String,
    },
    /// Right-click on an image in chat or fullscreen lightbox ("Guardar imagen" / "Copiar imagen").
    Image {
        /// Local resolved image file path on disk.
        file_path: String,
        /// Original friendly filename (`captura.png`).
        file_name: String,
        /// Optional chat message ID owning this thumbnail (for exact hero-morph when opened via menu).
        msg_id: Option<String>,
    },
    /// Right-click on a participant inside the Call mosaic (per-user volume, local mute, kick, mute/deafen, timeout).
    CallParticipant {
        /// Target participant user ID (`USUARIOS.id`).
        user_id: String,
        /// Target participant `@handle`.
        handle: String,
    },
    /// Right-click on a remote screen-share tile or fullscreen stream (0%–200% stream volume, mute, stop watching).
    RemoteStream {
        /// Broadcaster `USUARIOS.id`.
        user_id: String,
        /// Friendly broadcaster name shown in the menu header.
        display_name: String,
    },
}

/// Which single resolution axis is editable in the custom aspect-ratio-locked calculator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditableResolutionAxis {
    /// User edits the Vertical Height ($H \ge 720$); Width ($W$) auto-calculates.
    VerticalHeight,
    /// User edits the Horizontal Width ($W$); Height ($H \ge 720$) auto-calculates.
    HorizontalWidth,
}

/// Elm / MVU unidirectional message variants for the Echo client.
#[derive(Debug, Clone)]
pub enum EchoUiMessage {
    /// Switches the active view from the top floating navigation island.
    SwitchWorkspacePane(ActiveWorkspacePane),
    /// Switches the active category inside the dedicated Settings workspace.
    SelectSettingsCategory(SettingsCategory),
    /// Switches the application UI language (`Es` / `En`) immediately and persists it locally.
    SetAppLanguage(AppLanguage),
    /// Updates the global accessibility UI/text scale factor (`0.85..=1.45`) and persists it locally.
    SetUiScaleFactor(f32),

    /// Toggles the left 340px `#chatSidebar` island between expanded (`340px`) and collapsed (`0px`).
    ToggleLeftSidebar,

    /// Closes any currently open modal overlay or context menu.
    CloseModal,

    /// Opens a floating right-click context menu for a conversation, message, or user.
    OpenContextMenu(ContextMenuTarget),

    /// Closes the floating right-click context menu.
    CloseContextMenu,

    /// Opens the "Mi Perfil" modal for editing the local user's `USUARIOS` attributes.
    OpenMyProfileModal,

    /// Updates the draft display name (`USUARIOS.nombre`) in the My Profile modal.
    ProfileNameChanged(String),

    /// Updates the draft public handle (`USUARIOS.id_publico`) in the My Profile modal.
    ProfileHandleChanged(String),

    /// Updates the draft email (`USUARIOS.correo`) in the My Profile modal.
    ProfileEmailChanged(String),

    /// Updates the draft bio/description (`USUARIOS.descripcion`) in the My Profile modal.
    ProfileBioChanged(String),

    /// Selects an avatar accent color (`USUARIOS.url_foto_perfil`) in the My Profile modal.
    ProfileColorSelected(String),

    /// Persists edited profile attributes to `USUARIOS` in `./echo_chat.db`.
    SaveMyProfileSubmitted,

    /// Updates the local user's status (`USUARIOS.estado` -> `ESTADOS.id`) in `./echo_chat.db`.
    ChangeLocalStatus(String),

    /// Looks up a user by `@id_publico` in `./echo_chat.db` and opens their User Profile modal.
    InspectUserByHandle(String),

    /// Looks up a user by `USUARIOS.id` in `./echo_chat.db` and opens their User Profile modal.
    InspectUserById(String),

    /// Opens a user's Profile modal with a pixel-exact shared-element hero-morph from their row
    /// inside `"Vínculos y Solicitudes"`.
    InspectFriendListUser {
        /// User UUID clicked in the list.
        user_id: String,
        /// Which section of `"Vínculos y Solicitudes"` the row belongs to.
        section: crate::state::FriendMorphSection,
    },

    /// Opens a member's Profile modal as a nested hero-morph ON TOP of the open `GroupInfoAndMembers` modal,
    /// returning smoothly back into that member row while keeping `GroupInfoAndMembers` open underneath.
    InspectGroupMemberUser(String),

    /// Selects a conversation (`CONVERSACION.id`) and reloads its messages & participants from SQLite.
    SelectConversacion(String),

    /// Marks a conversation as read in `PARTICIPANTES`.
    MarkConversationRead(String),

    /// Marks a conversation as unread in `PARTICIPANTES`.
    MarkConversationUnread(String),

    /// Updates the live search input box in `#chatSidebar`.
    SearchQueryChanged(String),

    /// Filters messages by an inline `#hashtag` (or clears the filter when `None`).
    FilterByClusterTag(Option<String>),

    /// Opens the group/chat info & members management modal (`Más Opciones`).
    ToggleRightInspector,

    /// Opens the "Nuevo Chat / Crear Grupo" modal with contact selection checkboxes.
    ToggleNewGroupForm,

    /// Updates the new group name input.
    NewGroupNameChanged(String),

    /// Updates the new group description input.
    NewGroupDescChanged(String),

    /// Toggles whether a contact (`USUARIOS.id`) is selected for the new group.
    ToggleSelectGroupMember(String),

    /// Persists a new group with the chosen contacts into `CONVERSACION`, `PARTICIPANTES`, and `PERMISOS_GRUPO`.
    CreateGroupSubmitted,

    /// Updates the editable group name inside the Group Info modal.
    EditGroupNameChanged(String),

    /// Updates the editable group description inside the Group Info modal.
    EditGroupDescChanged(String),

    /// Updates the editable group avatar color (`CONVERSACION.url_foto`) inside the Group Info modal.
    EditGroupColorSelected(String),

    /// Persists updated group name, description, and photo color into `CONVERSACION` (Owner/Admin only).
    SaveGroupInfoSubmitted,

    /// Adds a friend (`USUARIOS.id`) to the active group conversation (Owner/Admin only).
    AddMemberToActiveGroup(String),

    /// Promotes a `Miembro` to `Admin` (`rol_admin`) in `PERMISOS_GRUPO` (Owner/Admin allowed).
    PromoteMemberToAdmin(String),

    /// Demotes an `Admin` to `Miembro` (`rol_member`) in `PERMISOS_GRUPO` (Owner only).
    DemoteAdminToMember(String),

    /// Transfers group ownership (`CONVERSACION.id_propietario` + `rol_owner`) to another member (Owner only).
    TransferGroupOwnership(String),

    /// Expels (`kicks`) a member (`USUARIOS.id`) from the active group following the strict hierarchy.
    ExpelMemberFromActiveGroup(String),

    /// Permanently deletes the active group for all members (Owner only).
    DeleteActiveGroupForAll,

    /// Leaves the active group conversation (`Salir del Grupo`).
    LeaveActiveGroup,

    /// Updates the message composer text input buffer and computes `@` autocomplete suggestions.
    ComposerInputChanged(String),

    /// Completes an `@usuario` mention from the floating `@` autocomplete popup.
    SelectMentionAutocomplete(String),

    /// Opens the native OS file explorer (`rfd::AsyncFileDialog`) to pick real images or documents.
    OpenNativeFilePicker,

    /// Callback when native files have been picked from the OS file dialog.
    NativeFilesPicked(Vec<PathBuf>),

    /// Triggered by `Ctrl + V` keyboard shortcut to paste an image, file paths, or text from `arboard`.
    HandleCtrlVPaste,

    /// Removes a staged file attachment at `index` from the preview tray before sending.
    RemoveStagedAttachment(usize),

    /// Opens a received attachment file with the default system application.
    OpenAttachmentPath(String),

    /// Copies a message's text content to the OS clipboard via `arboard`.
    CopyMessageText(String),

    /// Deletes a message from `MENSAJES` (allowed for message author or group Owner/Admin).
    DeleteMessage(String),

    /// Submits the current text message (and/or staged attachments) to the active conversation.
    /// Does nothing when the composer is empty or whitespace-only and no attachments are staged.
    SubmitMessage,

    /// Starts live microphone recording for a voice note with animated waveform bars in the composer.
    StartVoiceRecording,

    /// Cancels an active voice-note recording and restores the normal text composer.
    CancelVoiceRecording,

    /// Finishes recording the voice note, encodes high-quality WAV, uploads it, and sends it with flight animation.
    FinishAndSendVoiceRecording,

    /// Starts or pauses inline playback of a chat voice-note WAV message.
    TogglePlayVoiceNote {
        /// Message ID (`MENSAJES.id`).
        msg_id: String,
        /// Resolved local `.wav` file path.
        file_path: String,
    },

    /// Seeks an inline chat voice-note WAV message to `progress` (`0.0..=1.0`) when clicking/dragging the waveform.
    SeekVoiceNote {
        /// Message ID (`MENSAJES.id`).
        msg_id: String,
        /// Resolved local `.wav` file path.
        file_path: String,
        /// Normalized timeline position (`0.0..=1.0`).
        progress: f32,
    },

    /// Cycles voice-note playback speed (`1x` -> `1.10x` -> `1.25x` -> `1.50x` -> `2x` -> `2.5x` -> `1x`).
    CycleVoicePlaybackSpeed,

    /// Jumps/scrolls directly to a replied-to message and briefly highlights it.
    JumpToMessage(String),

    /// Callback when an animated GIF finishes decoding its looping frames in the background.
    GifDecoded(String, Vec<(iced::widget::image::Handle, u64)>),

    /// Callback when a shared chat image finishes building its sub-pixel rounded-corner GPU texture.
    RoundedImageReady(String, Option<iced::widget::image::Handle>),

    /// Callback carrying the exact laid-out screen `Rectangle` of the source widget clicked to launch a modal.
    ModalOriginBoundsReady(Option<iced::Rectangle>),

    /// Live post-resize refresh of the open modal's source widget bounds so closing zooms to the new position.
    ModalOriginBoundsRefreshed(Option<iced::Rectangle>),

    /// Callback carrying the live `wgpu` window screenshot used to build a real progressive Gaussian blur backdrop.
    ModalBackdropCaptured(iced::window::Screenshot),

    /// Callback carrying the 4-level progressive Gaussian blur pyramid textures for the modal backdrop.
    ModalBlurReady(Option<[iced::widget::image::Handle; 4]>),

    /// Callback carrying the exact laid-out screen `Rectangle` of the member row clicked inside `GroupInfoAndMembers`.
    NestedModalOriginBoundsReady(Option<iced::Rectangle>),

    /// Live post-resize refresh of the nested modal's source row bounds so closing zooms to the new position.
    NestedModalOriginBoundsRefreshed(Option<iced::Rectangle>),

    /// Live window framebuffer screenshot captured with `GroupInfoAndMembers` visible before launching nested morph.
    NestedModalBackdropCaptured(iced::window::Screenshot),

    /// Callback carrying the 4-level progressive Gaussian blur pyramid textures for the nested member profile modal.
    NestedModalBlurReady(Option<[iced::widget::image::Handle; 4]>),

    /// No-op click barrier on a modal card surface so clicks inside empty modal area don't dismiss it.
    ModalSurfaceClicked,

    /// 30 Hz UI animation tick active ONLY when animated GIFs, voice recording, voice playback, or message highlight is active.
    MediaUiTick,

    /// Sets or clears `MENSAJES.id_mensaje_respondido` for a quoted reply.
    SetReplyTarget(Option<String>),

    /// Appends an `@id_publico` mention token into the composer input.
    InsertMentionHandle(String),

    /// Appends a `#hashtag` token into the composer input.
    InsertClusterTag(String),

    /// Updates the `@id_publico` input field for sending a friend request.
    FriendHandleInputChanged(String),

    /// Sends a friend request using the input box and persists it into `SOLICITUDES`.
    SendFriendRequestSubmitted,

    /// Sends a friend request directly to a specific `@id_publico` handle.
    SendFriendRequestToHandle(String),

    /// Accepts a pending friend request (`SOLICITUDES` -> `AMIGOS` + creates DM `CONVERSACION`).
    AcceptFriendRequest(String),

    /// Rejects and deletes an incoming friend request from `SOLICITUDES`.
    RejectFriendRequest(String),

    /// Cancels an outgoing friend request sent by the local user in `SOLICITUDES`.
    CancelSentFriendRequest(String),

    /// Removes a friend from `AMIGOS` in `./echo_chat.db`.
    RemoveFriend(String),

    /// Opens or creates the 1-on-1 direct conversation with a user (`USUARIOS.id`).
    OpenFriendDirectChat(String),

    /// Switches call audio mode between `"2D"` (Standard Stereo) and `"3D"` (Spatial POV HRTF).
    SetCallAudioMode(String),

    /// Adjusts an individual participant's volume (`0.0..=200.0` %) in 2D or 3D Call mode.
    SetParticipantVolume {
        /// Target participant user ID.
        user_id: String,
        /// Volume percentage (`0.0` to `200.0`).
        volume_pct: f32,
    },

    /// Moves the local user's own avatar directly to $(x, z)$ in the 3D Spatial Room canvas.
    MoveSpatialAvatarTo {
        /// Target X coordinate in meters.
        x: f32,
        /// Target Z coordinate in meters.
        z: f32,
    },

    /// Flushes the final 3D spatial avatar position over WebSocket upon releasing the radar drag.
    FlushSpatialAvatarPosition,

    /// Nudges the local user's avatar inside the 3D Spatial Room by `(dx, dz)` meters.
    NudgeSpatialAvatar {
        /// Horizontal step in meters.
        dx: f32,
        /// Depth step in meters.
        dz: f32,
    },

    /// Simulates remote friends moving to new positions in the 3D room to test POV listening.
    SimulateFriendsMovement,

    /// Toggles the local user's microphone mute state in the call.
    ToggleLocalMute,

    /// Toggles the local user's deafen ("Ensordecer") state in the call (silences incoming audio + mic).
    ToggleLocalDeafen,
    /// Toggles intelligent neural microphone noise suppression ON/OFF (persisted locally).
    ToggleNoiseSuppression,
    /// Toggles Discord-style automatic microphone input sensitivity ON/OFF (persisted locally).
    ToggleInputSensitivityAuto,
    /// Updates manual microphone input sensitivity threshold in dBFS (`-100.0..=0.0`) and switches to manual mode.
    InputSensitivityDbChanged(f32),
    /// Periodic 30 FPS tick polling live microphone level dB while the Profile Settings modal is open.
    MicMeterTick,

    /// Toggles the local user's `AV1` screen share stream.
    ToggleLocalScreenShare,

    /// Changes the preferred video codec (`AV1`, `HEVC`, `VP9`, `H.264`) in `CONFIGURACION_DISPOSITIVO`.
    SelectPreferredCodec(String),

    /// Changes the simulated native monitor profile (`(3440, 1440)`, `(2560, 1440)`, `(1920, 1080)`).
    SelectNativeMonitorProfile(u32, u32),

    /// Applies an aspect-ratio-locked resolution preset `(width, height)`.
    SelectResolutionPreset(u32, u32),

    /// Toggles whether custom single-axis resolution mode is active.
    ToggleCustomResolutionMode,

    /// Selects which single resolution axis (`VerticalHeight` or `HorizontalWidth`) is editable.
    SelectEditableResolutionAxis(EditableResolutionAxis),

    /// Updates the text input for the currently editable resolution axis and auto-calculates the locked axis.
    CustomResolutionInputChanged(String),

    /// Validates (clamping to min 720p vertical if needed) and persists the custom resolution.
    ApplyCustomResolution,

    /// Selects the screen-share framerate (`24`, `30`, `60`, `90`, `120` FPS).
    SelectCaptureFps(u32),

    /// Selects the video bitrate in Mbps (`2..=25`).
    SelectCaptureBitrateMbps(u32),

    /// Selects the Hi-Fi audio sample rate (`44100`, `48000`, `96000`, `192000` Hz).
    SelectAudioSampleRate(u32),

    /// Selects the Hi-Fi audio bit depth (`8`, `16`, `24`, `32` bits).
    SelectAudioBitDepth(u32),

    /// Selects a weekly schedule tab (`HORARIOS_SEMANALES.id`) in Module 1 of the Calendar.
    SelectWeeklyScheduleTab(String),

    /// Updates the draft name for creating/editing a weekly schedule profile.
    WeeklyScheduleNameChanged(String),

    /// Updates the start time (`HH:MM`) for the active weekly schedule profile.
    WeeklyScheduleStartChanged(String),

    /// Updates the end time (`HH:MM`) for the active weekly schedule profile.
    WeeklyScheduleEndChanged(String),

    /// Toggles a day of the week (`"L"`, `"M"`, `"X"`, `"J"`, `"V"`, `"S"`, `"D"`) in the active weekly schedule.
    ToggleWeeklyScheduleDay(String),

    /// Creates a new recurring weekly schedule tab in `HORARIOS_SEMANALES`.
    CreateWeeklyScheduleSubmitted,

    /// Saves edits to the currently selected weekly schedule in `HORARIOS_SEMANALES`.
    SaveActiveWeeklySchedule,

    /// Deletes a weekly schedule tab from `HORARIOS_SEMANALES`.
    DeleteWeeklySchedule(String),

    /// Navigates the monthly calendar grid by `delta_months` (`-1` or `+1`).
    NavigateCalendarMonth(i32),

    /// Selects a specific day of the month (`1..=31`) in the monthly calendar grid.
    SelectCalendarDay(u32),

    /// Toggles "Todo el día" (`00:00 - 23:59`) for a specific busy date block.
    ToggleBusyAllDay,

    /// Updates the start date/time input for `FECHAS_OCUPADAS`.
    BusyStartChanged(String),

    /// Updates the end date/time input for `FECHAS_OCUPADAS`.
    BusyEndChanged(String),

    /// Updates the reason (`motivo`) input for `FECHAS_OCUPADAS`.
    BusyReasonChanged(String),

    /// Inserts a new busy block into `FECHAS_OCUPADAS` in `./echo_chat.db`.
    AddBusyDateSubmitted,

    /// Deletes a busy block from `FECHAS_OCUPADAS` in `./echo_chat.db`.
    DeleteBusyDate(String),

    /// Selects which conversation or group (`CONVERSACION.id`) to compare in Module 3 ("Planificar Quedada").
    SelectCalendarComparisonTarget(String),

    /// Connects or disconnects a calendar provider in `INTEGRACION_CALENDARIOS` in `./echo_chat.db`.
    ToggleCalendarIntegration(String),

    /// Advances active damped harmonic oscillator springs by `dt_seconds`.
    SpringPhysicsTick(f32),

    /// VSync-synchronized animation frame tick carrying the exact monotonic [`Instant`].
    AnimationFrame(Instant),

    /// Live window resize event carrying logical `(width, height)` in pixels.
    WindowResized(f32, f32),

    /// Low-frequency clock tick to dynamically refresh relative timestamps (`Hoy`, `Ayer`, `HH:MM`).
    ClockTick,

    /// Tracks vertical scroll offset and max scrollable height of the chat feed.
    ChatFeedScrolled(f32, f32),

    /// Enters browser-style middle-click auto-scroll mode in the chat feed anchored at `origin`.
    StartChatAutoScroll(iced::Point),

    /// Updates the cursor position while middle-click auto-scroll mode is active.
    ChatAutoScrollCursorMoved(iced::Point),

    /// VSync frame tick driving smooth browser-style middle-click auto-scroll.
    ChatAutoScrollTick(Instant),

    /// Cancels middle-click auto-scroll mode (triggered by left/right/middle click or Escape).
    CancelChatAutoScroll,

    /// Toggles the shared availability calendar tab inside Group Info or User Profile modal.
    SetModalCalendarView(bool),

    /// Navigates the shared availability calendar month inside Group Info or User Profile modal.
    NavigateModalCalendarMonth(i32),

    /// Selects a day inside the shared availability calendar modal.
    SelectModalCalendarDay(u32),

    // ---------------- ONLINE AUTH, SESSION & PROFILE PHOTO ----------------
    /// Switches between Login and Register tabs on the authentication screen.
    SwitchAuthTab(AuthTab),
    /// Updates the configured `echo-server` URL (`https://...` or `http://127.0.0.1:8080`).
    ServerUrlChanged(String),
    /// Updates display name during registration.
    AuthNameChanged(String),
    /// Updates `@id_publico` handle during registration.
    AuthHandleChanged(String),
    /// Updates email/login input.
    AuthEmailChanged(String),
    /// Updates password input.
    AuthPasswordChanged(String),
    /// Updates password confirmation input during registration.
    AuthPasswordConfirmChanged(String),
    /// Updates optional bio during registration.
    AuthBioChanged(String),
    /// Selects fallback avatar color during registration.
    AuthColorSelected(String),
    /// Opens OS file picker to choose a profile photo during registration.
    PickAuthAvatarFile,
    /// Callback when a profile photo is selected during registration.
    AuthAvatarFilePicked(Option<PathBuf>),
    /// Clears the selected registration profile photo.
    ClearAuthAvatarFile,
    /// Submits login credentials to `/api/v1/auth/login`.
    SubmitLogin,
    /// Submits new account registration to `/api/v1/auth/register`.
    SubmitRegister,
    /// Async result of login or registration (`/auth/login` or `/auth/register` -> 2FA challenge or direct session).
    AuthStepResult(Result<AuthStepResponse, String>),
    /// Updates the 6-digit email verification code input.
    AuthVerifyCodeInputChanged(String),
    /// Submits the 6-digit email verification code to `/api/v1/auth/verify-code`.
    SubmitAuthVerifyCode,
    /// Requests a fresh 6-digit email verification code from `/api/v1/auth/resend-code`.
    ResendAuthVerifyCode,
    /// Async result of resending a verification code.
    AuthResendResult(Result<AuthChallengeResponse, String>),
    /// Cancels email verification and returns to the Login/Register form.
    CancelAuthVerification,
    /// Async result of verified login or registration.
    AuthResult(Result<AuthResponse, String>),
    /// Async validation result of a persisted session loaded from disk on startup.
    SavedSessionValidated(Result<UsuarioDto, String>),
    /// Logs out of the current account, revokes server token, deletes saved session, and returns to login.
    LogoutRequested,
    /// Opens OS file picker to upload a new profile photo from "Mi Perfil".
    PickProfileAvatarFile,
    /// Callback when a new profile photo is picked in "Mi Perfil".
    ProfileAvatarFilePicked(Option<PathBuf>),
    /// Callback when a new profile photo finishes uploading to `/api/v1/avatars`,
    /// carrying `(server_avatar_url, clean_png_bytes)` for immediate local caching.
    ProfileAvatarUploaded(Result<(String, Vec<u8>), String>),
    /// Callback when an avatar image finishes downloading into the local cache (`None` if download failed).
    AvatarCached(String, Option<PathBuf>),
    /// Callback when a remote chat attachment finishes downloading into the local cache.
    AttachmentCached(String, PathBuf),

    // ---------------- ONLINE REAL-TIME SYNC ----------------
    /// Triggers a full workspace snapshot sync from `GET /api/v1/sync`.
    SyncWorkspaceNow,
    /// Callback with the synced workspace snapshot from `echo-server`.
    WorkspaceSynced(Result<WorkspaceSnapshotDto, String>),
    /// Callback with loaded messages and participants for the active conversation.
    ActiveConvLoaded(String, Result<(Vec<MensajeDto>, Vec<ParticipanteDto>), String>),
    /// Requests the next older page of messages for `conversacion_id` when scrolling to top.
    LoadOlderMessages(String),
    /// Callback with older paginated messages prepended into `conversacion_id`.
    OlderMessagesLoaded(String, Result<Vec<MensajeDto>, String>),
    /// Callback after sending a message over the network.
    MessageSentResult(Result<MensajeDto, String>),
    /// Callback confirming an optimistically inserted text message sent over the network.
    OptimisticMessageSent {
        /// Temporary client-side message ID inserted immediately on Enter.
        optimistic_id: String,
        /// Conversation ID where the message was sent.
        conv_id: String,
        /// Original caption so it can be restored if the send fails.
        fallback_caption: String,
        /// Server response.
        res: Result<MensajeDto, String>,
    },
    /// Exact window-space bounds of the composer text input for the active send-flight animation.
    SendFlightSrcBoundsReady(u64, Option<iced::Rectangle>),
    /// Exact window-space bounds of the destination outgoing message bubble for the active send-flight animation.
    SendFlightDstBoundsReady(u64, Option<iced::Rectangle>),
    /// Callback after mutating server state (friends, groups, schedules, profile).
    NetworkActionResult(Result<Option<String>, String>),
    /// Callback after inspecting a remote user profile.
    UserInspectedResult(Result<UsuarioDto, String>),
    /// Background profile refresh after a locally-cached profile modal already launched its hero-morph.
    UserInspectedRefreshResult(Result<UsuarioDto, String>),
    /// Periodic 30 Hz realtime tick draining WebSocket packets, P2P audio/video frames, and local capture.
    PollRealtimeTick,

    // ---------------- REAL P2P CALLS, RINGTONE, WEBCAM & SCREEN SHARE ----------------
    /// Initiates an outgoing voice or video call in the active conversation (rings remote participants),
    /// or automatically joins the existing active call if one is already running in that conversation.
    StartOutgoingCall {
        /// `true` for video call, `false` for audio-only call.
        with_video: bool,
    },
    /// Joins the single ongoing active call in `conversacion_id` without creating a second call
    /// or re-ringing existing participants (unified green "Unirse" button in groups & 1-on-1 DMs).
    JoinExistingCall {
        /// Conversation ID containing the active call to join.
        conversacion_id: String,
    },
    /// Accepts an incoming ringing call, stops the ringtone, and starts direct P2P media.
    AcceptIncomingCall,
    /// Declines an incoming ringing call and stops the ringtone.
    RejectIncomingCall,
    /// Hangs up the active or outgoing ringing call and releases microphone, webcam & screen capture.
    HangupActiveCall,
    /// Re-scans OS webcams.
    RefreshWebcams,
    /// Selects a specific webcam index (`Some(idx)`) or disables camera completely (`None` = "Sin cámara").
    SelectWebcam(Option<u32>),
    /// Re-scans OS microphones.
    RefreshMicrophones,
    /// Selects a specific OS microphone by name (`None` = OS system default).
    SelectMicrophone(Option<String>),
    /// Selects a specific OS audio output device (headphones/speakers) by name (`None` = OS default).
    SelectAudioOutput(Option<String>),
    /// Selects which connected desktop monitor (`0..N`) to capture when sharing screen.
    SelectScreenMonitor(usize),
    /// Re-scans connected monitors, microphones, audio outputs, and webcams in one tap.
    RefreshCallDevices,
    /// Collapses or expands the right-side 3D Spatial Room panel smoothly with spring glide physics.
    ToggleSpatialPanel,
    /// Opens or toggles one of the styled bottom-dock call dropdown menus.
    ToggleCallDropdown(ActiveCallDropdown),
    /// Callback with exact measured screen bounds of a clicked call dropdown trigger button.
    CallDropdownBoundsReady(u64, ActiveCallDropdown, Option<iced::Rectangle>),
    /// Closes any currently open call dock dropdown menu.
    CloseCallDropdown,
    /// Updates the floating PiP window position while the user drags it across the fullscreen stream.
    PipDragMoved {
        /// Current left X coordinate of the PiP window inside the fullscreen canvas.
        x: f32,
        /// Current top Y coordinate of the PiP window inside the fullscreen canvas.
        y: f32,
    },
    /// Releases the floating PiP window with pointer flick velocity so spring gravity snaps it to the nearest corner.
    PipDragReleased {
        /// Release left X coordinate of the PiP window.
        x: f32,
        /// Release top Y coordinate of the PiP window.
        y: f32,
        /// Horizontal release velocity in logical px/s.
        vx: f32,
        /// Vertical release velocity in logical px/s.
        vy: f32,
        /// Fullscreen stage width in logical pixels.
        stage_w: f32,
        /// Fullscreen stage height in logical pixels.
        stage_h: f32,
    },
    /// Resizes the floating PiP overlay width (clamped to `160..=520` px).
    PipResizeTo(f32),
    /// Toggles whether the floating PiP camera/screen window is hidden or visible in fullscreen.
    TogglePipHidden,
    /// Swaps the fullscreen stream and the floating PiP stream (e.g. Screen fullscreen <-> Camera fullscreen).
    SwapFullscreenAndPip,
    /// Adjusts the independent audio volume (`0.0..=200.0%`) of a watched remote screen-share stream.
    SetRemoteScreenAudioVolume {
        /// Broadcaster user ID (`USUARIOS.id`).
        user_id: String,
        /// Target volume percentage (`0.0..=200.0`).
        volume_pct: f32,
    },
    /// Opens a live call webcam or screen-share stream in full-window view.
    OpenCallVideoFullscreen(CallFullscreenTarget),
    /// Callback with exact mosaic stage bounds so fullscreen stream zoom-in launches from the clicked tile.
    CallFullscreenStageBoundsReady(u64, Option<iced::Rectangle>),
    /// Exits full-window call video view back to the call room.
    CloseCallVideoFullscreen,
    /// Zooms the live fullscreen screen share or webcam in/out (mouse wheel or +/- buttons).
    ZoomCallFullscreen(f32),
    /// Pans the zoomed live fullscreen screen share or webcam via left-click drag.
    PanCallFullscreen {
        /// Horizontal delta in logical pixels.
        dx: f32,
        /// Vertical delta in logical pixels.
        dy: f32,
    },
    /// Resets fullscreen call video zoom and pan back to `100%` centered.
    ResetCallFullscreenZoom,

    // ---------------- EMOJIS, CLIPBOARD PASTE, IMAGE LIGHTBOX & RICH LINKS ----------------
    /// Fired when the user presses `Ctrl+V` while the message composer is focused (checks clipboard image/file/HTML first).
    ComposerPasted(String),
    /// Callback after downloading an image URL extracted from clipboard HTML.
    ClipboardImageDownloaded(Result<PathBuf, String>),
    /// Toggles the built-in categorized Emoji Picker popup in the composer.
    ToggleEmojiPicker,
    /// Selects an emoji category tab (`0..8`) inside the Emoji Picker.
    SelectEmojiCategory(usize),
    /// Updates the live emoji search query inside the Emoji Picker.
    EmojiSearchChanged(String),
    /// Inserts the chosen Unicode emoji directly into the message composer.
    InsertEmoji(String),
    /// Tracks which chat image message is currently hovered to display its subtle size/format footer.
    SetHoveredImage(Option<String>),
    /// Opens a chat image in the zoomable fullscreen lightbox viewer.
    OpenImageLightbox {
        /// Resolved local image path.
        file_path: String,
        /// Original filename.
        file_name: String,
        /// File size in bytes.
        size_bytes: u64,
        /// Format label (`PNG`, `JPEG`, `WEBP`, `SVG`, `HEIC`, `JPEG-XL`).
        format_label: String,
        /// Optional chat message ID whose thumbnail launched the viewer (for hero-morph & hiding).
        source_msg_id: Option<String>,
    },
    /// Callback delivering the exact screen rectangle of the chat image thumbnail for hero-morph zoom-in/out.
    LightboxOriginBoundsReady(u64, Option<iced::Rectangle>),
    /// Shows or hides the centered floating top HUD pill in the image lightbox.
    SetLightboxBannerVisible(bool),
    /// Fires when the cursor enters/leaves the top edge of the image lightbox while the HUD pill is hidden.
    SetLightboxTopEdgeHover(bool),
    /// Adjusts the fullscreen image lightbox zoom factor by delta (mouse wheel or +/- buttons).
    ZoomImageLightbox(f32),
    /// Pans the zoomed image in the fullscreen lightbox when dragging with left mouse button.
    PanImageLightbox {
        /// Horizontal delta in logical pixels.
        dx: f32,
        /// Vertical delta in logical pixels.
        dy: f32,
    },
    /// Resets fullscreen image lightbox zoom and pan back to `100%` centered.
    ResetImageLightboxZoom,
    /// Closes the fullscreen image lightbox and returns to chat.
    CloseImageLightbox,
    /// Fired when the native window opens so we can enable Windows IMM32/TSF (`Win + .` emoji panel).
    WindowOpened(iced::window::Id),
    /// Callback receiving the native OS window handle (`HWND` on Windows) to enable IMM32/TSF.
    WindowRawHandleReady(u64),
    /// Fired when the main window regains focus (e.g. after closing Windows `Win + .` emoji panel).
    WindowFocused,
    /// Fired when the main window loses focus (e.g. gaming in fullscreen — pauses local preview readback for 0% game overhead).
    WindowUnfocused,
    /// Delivers off-thread Gaussian-blurred preview levels for the user's own paused screen-share
    /// tile while the window is unfocused (so the tile shows a smooth blurred snapshot + notice).
    LocalScreenPreviewBlurReady {
        /// Monotonic generation sequence preventing stale blur frames after refocusing.
        seq: u64,
        /// 4 progressive Gaussian blur mip levels computed off the UI thread.
        levels: Option<[iced::widget::image::Handle; 4]>,
    },
    /// Captures Unicode emoji text delivered by OS input (`Windows + .` panel) even if focus shifted or multi-codepoint.
    OsEmojiKeyCommitted(String),
    /// Captures the first printable character typed in an active chat when no input widget was focused yet,
    /// focusing the message composer seamlessly.
    UnfocusedChatKeyTyped(String),
    /// Opens a native OS Save dialog (`rfd`) to download/save an image to any chosen folder.
    SaveImageAs {
        /// Cached local file path to copy from.
        source_path: String,
        /// Suggested filename.
        suggested_name: String,
    },
    /// Callback after saving an image to user-selected storage.
    SaveImageFinished(Result<String, String>),
    /// Copies an image file's pixels directly into the OS clipboard (`arboard`).
    CopyImageToClipboard(String),
    /// Safely opens an external `http://` or `https://` URL in the user's default browser.
    OpenExternalUrl(String),
    /// Callback when a YouTube/Instagram/TikTok/X link finishes unfurling metadata & thumbnail.
    LinkUnfurled(String, Option<UnfurledLinkCard>),
    /// Callback carrying the exact laid-out rectangle of the workspace body for horizontal tab slide.
    PaneSlideBoundsReady(u64, Option<iced::Rectangle>),
    /// Callback carrying the window screenshot of the outgoing tab for horizontal tab slide.
    PaneSlideScreenshotReady(u64, Option<iced::window::Screenshot>),
    /// Callback carrying the exact laid-out rectangle of the chat panel interior for vertical chat slide.
    ChatSlideBoundsReady(u64, Option<iced::Rectangle>),
    /// Callback carrying the window screenshot of the outgoing chat for vertical chat slide.
    ChatSlideScreenshotReady(u64, Option<iced::window::Screenshot>),
    /// Silent background prefetch of another conversation's messages & participants for zero-pop chat slides.
    ConvPrefetched(
        String,
        Result<(Vec<MensajeDto>, Vec<ParticipanteDto>), String>,
    ),

    // ---------------- ATOMIC SELF-UPDATER (GITHUB RELEASES) ----------------
    /// Queries GitHub Releases for a newer stable version (`manual == true` shows feedback when up to date or offline).
    CheckForUpdates {
        /// Whether initiated explicitly by the user from "Mi Perfil".
        manual: bool,
    },
    /// Callback carrying the GitHub Releases check result.
    UpdateCheckFinished {
        /// Whether initiated explicitly by the user.
        manual: bool,
        /// `Ok(Some(release))` if a newer version is available, `Ok(None)` if up to date.
        result: Result<Option<UpdateReleaseInfo>, String>,
    },
    /// Starts streaming download, SHA-256 + PE verification, atomic swap, and auto-relaunch.
    StartAppUpdate,
    /// Lightweight UI refresh tick active ONLY while an update download/install is in progress.
    UpdateProgressTick,
    /// Callback when download + atomic install finishes (`Ok(())` triggers clean exit after spawning new exe).
    UpdateInstallFinished(Result<(), String>),
    /// Dismisses the floating update prompt for the current session (remains accessible in "Mi Perfil").
    DismissUpdateBanner,

    // ---------------- CALL HEADER HERO MORPH, MODERATION, NOTIFICATIONS & CALENDAR SLIDE ----------------
    /// Opens the Group Info & Members modal from the top-left Call header pill using hero-morph zoom.
    OpenCallGroupInfoModal,
    /// Toggles local-only mute ("Silenciar para mí") for a specific peer in the call.
    ToggleLocalMutePeer(String),
    /// Kicks a participant from the current call (allowed for any group member; target can rejoin immediately).
    KickFromCall(String),
    /// Remotely mutes or unmutes a participant's microphone on their client (Admin/Owner only; target can unmute self).
    RemoteMuteCallParticipant {
        /// Target participant user ID.
        user_id: String,
        /// `true` to mute, `false` to unmute.
        muted: bool,
    },
    /// Remotely deafens or undeafens a participant on their client (Admin/Owner only; target can undeafen self).
    RemoteDeafenCallParticipant {
        /// Target participant user ID.
        user_id: String,
        /// `true` to deafen, `false` to undeafen.
        deafened: bool,
    },
    /// Updates the 10-level discrete temporary timeout duration slider (`0..=9`).
    TimeoutSliderChanged(u8),
    /// Applies a persistent temporary timeout (kicks from call + blocks rejoin & chat until expiry).
    ApplyMemberTimeout {
        /// Target group conversation ID.
        conv_id: String,
        /// Target member user ID.
        user_id: String,
        /// Discrete level (`0..=9`).
        level: u8,
    },
    /// Removes an active temporary timeout so the member can immediately chat and rejoin calls.
    LiftMemberTimeout {
        /// Target group conversation ID.
        conv_id: String,
        /// Target member user ID.
        user_id: String,
    },
    /// Mutes desktop notifications for a conversation for `duration_secs` (`None` = indefinitely).
    MuteConversationNotifications {
        /// Target conversation ID.
        conv_id: String,
        /// Duration in seconds (`None` = indefinite).
        duration_secs: Option<i64>,
    },
    /// Re-enables desktop notifications for a previously muted conversation.
    UnmuteConversationNotifications(String),

    /// Toggles global mute for all application sound effects (ringtone, notifications, call events).
    ToggleAppSoundsMuted,

    /// Toggles native Windows desktop notifications on/off globally.
    ToggleWindowsNotificationsEnabled,

    /// Opens a native file dialog to pick a custom audio file (`.mp3`, `.wav`, `.ogg`, `.flac`, `.m4a`)
    /// for the specified sound event slot.
    PickCustomSoundFile(echo_media::audio::AppSoundKind),

    /// Callback carrying the chosen file path (or `None` if canceled) for a custom sound slot.
    CustomSoundFilePicked(echo_media::audio::AppSoundKind, Option<PathBuf>),

    /// Callback reporting whether the chosen custom sound file decoded & installed cleanly.
    CustomSoundLoaded(echo_media::audio::AppSoundKind, Result<String, String>),

    /// Resets a sound event slot back to Echo's built-in default sound.
    ResetCustomSound(echo_media::audio::AppSoundKind),

    /// Plays a one-shot preview of a sound event slot (custom file or built-in default).
    PreviewAppSound(echo_media::audio::AppSoundKind),
    /// Async result after deleting an unseen message within 5 minutes.
    DeleteMessageFinished(Result<DeleteMessageResponse, String>),
    /// Callback carrying the exact laid-out rectangle of the monthly calendar grid for horizontal month slide.
    CalendarSlideBoundsReady(u64, Option<iced::Rectangle>),
    /// Callback carrying the window screenshot of the outgoing calendar month for horizontal slide.
    CalendarSlideScreenshotReady(u64, Option<iced::window::Screenshot>),
    /// Callback carrying the exact laid-out bounds of the composer emoji trigger button for hero-morph.
    EmojiPickerBoundsReady(u64, Option<iced::Rectangle>),
    /// Smoothly morphs the Emoji Picker closed back into the emoji trigger button.
    CloseEmojiPicker,
    /// Toggles the animated leftward-expanding message search bar in the active chat header.
    ToggleChatMsgSearch,
    /// Updates the live in-conversation message search query in the chat header.
    ChatMsgSearchChanged(String),
    /// Clears the in-conversation message search query and collapses the search pill back to the magnifier icon.
    CloseChatMsgSearch,
    /// Callback carrying the exact laid-out rectangle of a right-clicked conversation card or message bubble
    /// so its context menu morphs smoothly right beside it (open and close).
    ContextMenuBoundsReady(u64, ContextMenuTarget, Option<iced::Rectangle>),
    /// Opts in to watch a remote participant's screen share (animates unblur + unzoom and subscribes to live P2P stream).
    WatchRemoteScreen(String),
    /// Opts out of watching a remote participant's screen share (stops P2P video+audio packets and returns to blurred preview).
    UnwatchRemoteScreen(String),
    /// Toggles mute on a remote screen share's 640 kbps positional game/system audio stream.
    ToggleRemoteScreenAudioMute(String),
    /// Background blur pyramid ready for a remote screen share's lazy preview thumbnail.
    RemoteScreenPreviewBlurReady {
        /// Broadcaster user ID.
        user_id: String,
        /// Monotonic preview sequence to ignore stale results.
        seq: u64,
        /// 4-level progressive blur pyramid (`[light, medium, strong, 50% heavy]`).
        levels: Option<[iced::widget::image::Handle; 4]>,
    },
    /// Shows or hides the compact top-left floating banner inside fullscreen stream view (with smooth bounce).
    SetCallFullscreenBannerVisible(bool),
    /// Fires on transition when cursor enters/leaves the top edge of fullscreen stream view while the banner is hidden.
    SetCallFullscreenTopEdgeHover(bool),
    /// Toggles True OS Monitor Fullscreen (100% monitor, zero title bar / window chrome).
    ToggleCallOsFullscreen,
    /// Toggles the optional real-time technical telemetry overlay ("Stats for Nerds") in Call / Fullscreen views.
    ToggleStreamStatsOverlay,
    /// Callback reporting whether the window was maximized right before entering True OS Monitor Fullscreen.
    EnterCallOsFullscreenChecked(bool),
    /// Shows or hides the Call Room bottom controls dock (`Retransmisión`, `Audio`, `Cámara`, `Controles`) with smooth bounce.
    SetCallDockVisible(bool),
    /// Fires on transition when cursor enters/leaves the bottom edge of the Call Room while controls are hidden.
    SetCallDockBottomEdgeHover(bool),
    /// Asynchronous startup hardware probe result (GPU codecs, monitors, webcams, microphones, outputs)
    /// so window launch is never blocked by synchronous OS hardware enumeration.
    HardwareDevicesProbed(Box<HardwareProbeSnapshot>),
    /// Toggles plaintext visibility (`Eye` / `EyeOff`) of the password input(s) on the Login & Register views.
    ToggleAuthShowPassword,
    /// Explicitly prompts the user (`Save As...`) to download a non-image document attachment from the server
    /// to a chosen local path WITHOUT auto-downloading or executing it.
    SaveAttachmentFromServer {
        /// Server attachment path (`/api/v1/attachments/...`) or local path.
        remote_url: String,
        /// Original friendly filename suggested in the Save As dialog.
        file_name: String,
    },
    /// Async result after saving a user-confirmed document attachment to disk.
    AttachmentSavedResult(Result<String, String>),
    /// Cleanly restarts the Echo application when the user presses `Ctrl+R` while the app window is focused.
    RestartApplication,
    /// Startup multi-server STUN NAT diagnostic completed asynchronously on a background thread.
    StartupNatDiagnosed(echo_net::p2p::LocalNatDiagnosis),
    /// Dismisses the startup conflicting-NAT warning modal for the current session.
    DismissNatConflictAlert,

    // ---------------- LOCAL VAULT, ENCRYPTED BACKUPS & MULTI-DONOR HISTORY SYNC ----------------
    /// Loaded the authenticated user's 256-bit account-bound backup secret from `echo-server`.
    AccountBackupKeyLoaded(Result<AccountBackupKeyResponse, String>),
    /// Opens an OS file dialog on the Login screen to select an `.echobackup` file to import right after sign-in.
    PickLoginBackupFile,
    /// Callback when the user chose (or canceled) an `.echobackup` file on the Login screen.
    LoginBackupFilePicked(Option<PathBuf>),
    /// Clears the queued `.echobackup` file on the Login screen.
    ClearLoginBackupFile,
    /// Opens an OS Save dialog in Settings -> Backups & Storage to export an encrypted `.echobackup` archive.
    ExportEncryptedBackupRequested,
    /// Callback carrying the user-chosen destination path for `.echobackup` export.
    ExportBackupPathPicked(Option<PathBuf>),
    /// Async completion result of the crash-safe `.echobackup` export.
    ExportBackupFinished(Result<BackupExportSummary, String>),
    /// Opens an OS Open dialog in Settings -> Backups & Storage to import an encrypted `.echobackup` archive.
    ImportEncryptedBackupRequested,
    /// Callback carrying the user-chosen `.echobackup` archive to import.
    ImportBackupPathPicked(Option<PathBuf>),
    /// Async completion result of the crash-safe atomic `.echobackup` import.
    ImportBackupFinished(Result<BackupImportSummary, String>),
    /// Opens `%LOCALAPPDATA%\EchoChat\vault_<user_id>` directly in Windows Explorer.
    OpenLocalVaultFolder,
    /// Async completion callback for Store-and-Forward delivery ACKs (`POST /api/v1/messages/ack`).
    MessagesAckFinished(Result<AckMessagesResponse, String>),
    /// Requests conversation history from online members of `conversacion_id` (redundant multi-donor E2EE sync).
    RequestConversationHistory(String),
    /// Accepts an incoming history sync offer from another member (queues as Active or Standby Failover Donor).
    AcceptHistorySyncOffer(String),
    /// Dismisses/ignores an incoming history sync offer locally.
    DeclineHistorySyncOffer(String),
    /// Cancels an active outgoing or donor history sync transfer (`request_id`).
    CancelActiveHistorySync(String),
}
