//! Elm / MVU Application root for `echo-ui` over `iced` (`wgpu`), `echo-net` (HTTPS + WSS + E2EE P2P UDP),
//! and `echo-media` (`cpal` ringtone & 2D/3D HRTF audio, `nokhwa` webcams, `xcap` screen share).

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, NaiveDate, Utc};
use echo_domain::spatial::Position3D;
use echo_media::audio::{
    list_available_microphones, list_available_output_devices, AppSoundKind, CallAudioTxSink,
    PeerMixParams, ScreenAudioTxSink, RINGTONE_INCOMING, RINGTONE_OUTGOING, RINGTONE_SILENT,
};
use echo_media::capture::{
    decode_jpeg_to_rgba, dismiss_incoming_call_notification, drain_desktop_notification_actions,
    drain_windows_ime_commits, enable_windows_emoji_ime, list_available_monitors,
    list_available_webcams, local_decoder_capability_mask, show_desktop_notification_rich,
    show_incoming_call_notification, update_windows_ime_caret_position, DesktopNotificationAction,
    EncodedPacketSink, ScreenCaptureHandle, WatcherCapsFn, WatchersCheckFn, WebcamCaptureHandle,
};
use echo_net::client::{compute_sha256_hex, EchoApiClient};
use echo_net::p2p::{P2pIncomingMedia, P2pMediaSession};
use echo_net::protocol::{
    ActiveCallRoomDto, AuthChallengeResponse, AuthResponse, AuthStepResponse,
    ExpulsionTemporalDto, WsPacket,
};
use echo_net::ws::{WsClientEvent, WsConnectionHandle};
use echo_storage::models::{ConfiguracionDispositivoRecord, MensajeDetail, UsuarioRecord};
use echo_unfurl::{extract_urls_from_text, is_rich_social_platform, unfurl_social_link};
use iced::event;
use iced::keyboard;
use iced::mouse;
use iced::widget::{
    column, container, image as iced_image, mouse_area, row, scrollable, stack, text, text_input,
    Space,
};
use iced::{window, Alignment, Element, Length, Subscription, Task, Theme};
use image::AnimationDecoder;
use tracing::{info, warn};
use uuid::Uuid;

use crate::message::{
    ActiveWorkspacePane, ContextMenuTarget, EchoUiMessage, EditableResolutionAxis,
};
use crate::session::{
    attachment_cache_dir, avatar_cache_dir, clear_saved_session, clear_workspace_cache,
    custom_sounds_dir, save_session, save_workspace_cache_active_conv_async,
    save_workspace_cache_snapshot_async, unfurl_cache_dir, SavedSession, DEFAULT_SERVER_URL,
};
use crate::slide_transition::{slide_transition, SlideAxis};
use crate::spring::{DampedSpring, SpringConfig};
use crate::state::{
    build_blurred_backdrop_levels, build_circular_avatar_handle, build_rounded_chat_image_handle,
    crop_screenshot_to_handle, dto_to_mensaje, dto_to_participante, dto_to_usuario,
    is_safe_inline_image_name, prepare_avatar_png_bytes, probe_hardware_devices,
    round_rgba_corners, ActiveCallDropdown, ActiveMediaChunkTx, ActiveModal, CallPipState,
    CallSessionPhase, DecodedGifFrames, DonorHistorySyncState, EchoUiState, FriendMorphSection,
    FriendMorphSource, ImageLightboxState, IncomingHistorySyncOffer, LiveVideoFrame,
    ModalOriginRect, ModalSourceKind, NestedMemberMorphSource, OutgoingHistorySyncState,
    PendingAuthChallenge, PendingCalendarSlide, PendingChatSlide, PendingPaneSlide,
    PendingSyncMedia, SendingMessageAnimation, SettingsCategory, StagedAttachment,
    MAX_ATTACHMENT_BYTES, TIMEOUT_LEVELS,
};
use crate::vault::{
    decrypt_history_sync_frame, encrypt_history_sync_frame, HistorySyncFrame, HistorySyncKeypair,
    LocalDeliveryStatus, HISTORY_SYNC_MEDIA_CHUNK_BYTES,
};
use crate::theme::{
    acoustic_resonance_theme, modal_card_style, obsidian_backdrop_style,
    sidebar_drawer_scrim_style, ACCENT_RESONANCE_CYAN, TEXT_PRIMARY,
};
use crate::updater::{
    check_for_update, download_and_install_update, AppUpdateState, UpdateProgressTracker,
};
use crate::views::auth_view::render_auth_screen;
use crate::views::calendar_panel::render_calendar_view;
use crate::views::call_overlay::render_call_ringing_overlay;
use crate::views::chat_feed::{
    render_chat_workspace, render_emoji_picker_overlay, render_sending_flight_overlay,
};
use crate::views::friends_panel::render_friends_view;
use crate::views::media_overlay::{
    render_call_fullscreen_overlay, render_chat_autoscroll_overlay, render_image_lightbox,
};
use crate::views::modals::{
    render_active_modal, render_context_menu_overlay, render_nat_conflict_overlay,
    render_nested_user_modal, render_update_overlay,
};
use crate::views::settings_panel::render_settings_view;
use crate::views::sidebar::{render_sidebar, render_top_nav_island};
use crate::views::spatial_room::{
    render_active_call_dropdown_overlay, render_spatial_room_view,
};

/// Low-frequency clock refresh interval to keep relative timestamps (`Hoy`, `Ayer`, `HH:MM`) accurate live.
const CLOCK_REFRESH_INTERVAL: Duration = Duration::from_secs(30);
/// Active call / ringing realtime poll interval (~30 Hz for audio/video/P2P smoothness).
const CALL_POLL_INTERVAL: Duration = Duration::from_millis(33);
/// Re-transmit `WsPacket::CallInvite` every 3 s while ringing so brief reconnects/launches never miss calls.
const OUTGOING_CALL_RETRY_INTERVAL: Duration = Duration::from_secs(3);
/// Automatically end unanswered outgoing calls after 45 s.
const OUTGOING_CALL_TIMEOUT: Duration = Duration::from_secs(45);
/// Auto-hangup a solo surviving participant after 3 minutes alone with zero other peers.
const SOLO_ACTIVE_CALL_TIMEOUT: Duration = Duration::from_secs(180);
/// Auto-dismiss an `IncomingRinging` call if the caller stops refreshing invites for 18 s (e.g. caller crashed).
const INCOMING_CALL_STALE_TIMEOUT: Duration = Duration::from_secs(18);
/// Fast `P2pOffer` + UDP hole-punch retry cadence during the initial handshake phase (first 5 retries).
const P2P_OFFER_INITIAL_RETRY_INTERVAL: Duration = Duration::from_secs(2);
/// Steady-state self-healing `P2pOffer` retry cadence for any peer not yet connected (never gives up!).
const P2P_OFFER_STEADY_RETRY_INTERVAL: Duration = Duration::from_secs(5);
/// Minimum cooldown between replying to incoming `P2pOffer` frames from the same peer.
const P2P_OFFER_REPLY_COOLDOWN: Duration = Duration::from_millis(1_200);
/// Idle authenticated WebSocket & Windows IME emoji drain interval when focused.
const IDLE_WS_POLL_INTERVAL: Duration = Duration::from_millis(60);
/// Ultra-low-power background WebSocket drain interval when the window is unfocused.
const UNFOCUSED_IDLE_WS_POLL_INTERVAL: Duration = Duration::from_millis(120);
/// Periodic background update check interval against GitHub Releases (4 hours).
const UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(4 * 3600);

/// Zero-overhead atomic cursor coordinates updated inside `event::listen_with` (without emitting UI messages)
/// so middle-click auto-scroll locks onto the exact pixel clicked on the very first frame.
static LAST_CURSOR_X_BITS: AtomicU32 = AtomicU32::new(0);
static LAST_CURSOR_Y_BITS: AtomicU32 = AtomicU32::new(0);

/// Root MVU application structure for Echo Chat.
#[derive(Debug, Default)]
pub struct EchoApp {
    state: EchoUiState,
}

impl EchoApp {
    /// Boots `EchoApp` with ZERO demo data and ZERO blocking OS hardware probes.
    /// When a saved session exists, boots straight into the authenticated workspace (zero login flash)
    /// while validating the token, syncing live data, and probing GPU/audio/display hardware in parallel.
    pub fn new() -> (Self, Task<EchoUiMessage>) {
        let mut state = EchoUiState::new_boot();
        let mut tasks = Vec::new();

        // Probe GPU codecs, monitors, webcams, microphones, and outputs asynchronously.
        // If `hardware_cache.json` already hydrated Frame 0, defer the live OS probe by 800 ms
        // so launch rendering & network sync get 100% of CPU/GPU bandwidth with zero hitching!
        let hw_already_cached = !state.available_monitors.is_empty();
        tasks.push(Task::perform(
            async move {
                if hw_already_cached {
                    tokio::time::sleep(Duration::from_millis(800)).await;
                }
                tokio::task::spawn_blocking(probe_hardware_devices)
                    .await
                    .ok()
            },
            |opt| {
                if let Some(probe) = opt {
                    EchoUiMessage::HardwareDevicesProbed(Box::new(probe))
                } else {
                    EchoUiMessage::ModalSurfaceClicked
                }
            },
        ));

        if state.auth_validating_saved_session {
            // Spawn the real-time WebSocket immediately in parallel with `/auth/me` so incoming
            // calls & crash-recovery orphan sweeps run in <100 ms even if `/auth/me` hits a blip.
            // (If `/auth/me` rejects the saved token, `clear_for_logout()` cleanly closes the WS.)
            if state.ws.is_none() {
                if let Some(tok) = state.api.token().map(str::to_owned) {
                    state.ws = Some(WsConnectionHandle::spawn(state.api.ws_url(), tok));
                }
            }
            let api_me = state.api.clone();
            tasks.push(Task::perform(
                async move { api_me.me().await },
                EchoUiMessage::SavedSessionValidated,
            ));

            // Kick off online workspace sync immediately in parallel with `/auth/me`
            // so fresh messages arrive in 1 RTT instead of 2 serial RTTs.
            let api_sync = state.api.clone();
            tasks.push(Task::perform(
                async move { api_sync.sync_workspace().await },
                EchoUiMessage::WorkspaceSynced,
            ));

            // Fetch/refresh this account's 256-bit backup encryption key in parallel.
            let api_bk = state.api.clone();
            tasks.push(Task::perform(
                async move { api_bk.fetch_account_backup_key().await },
                EchoUiMessage::AccountBackupKeyLoaded,
            ));

            // Hydrate cached avatars from local disk immediately for Frame 0 chats.
            for url in state.uncached_avatar_urls() {
                tasks.push(spawn_download_avatar(state.api.clone(), url));
            }
        }

        // Defer automatic GitHub update check by 3 s so launch TLS/HTTP stays 100% dedicated to Echo sync.
        tasks.push(Task::perform(
            async {
                tokio::time::sleep(Duration::from_secs(3)).await;
            },
            |()| EchoUiMessage::CheckForUpdates { manual: false },
        ));

        // Non-blocking startup 2-STUN NAT check (0 open router ports, 0 bytes on Echo server)
        // so users behind Symmetric NAT / CGNAT are notified immediately at launch.
        tasks.push(Task::perform(
            async {
                tokio::time::sleep(Duration::from_millis(450)).await;
                tokio::task::spawn_blocking(echo_net::p2p::detect_local_nat_diagnosis)
                    .await
                    .ok()
            },
            |opt| {
                if let Some(diag) = opt {
                    EchoUiMessage::StartupNatDiagnosed(diag)
                } else {
                    EchoUiMessage::ModalSurfaceClicked
                }
            },
        ));
        (Self { state }, Task::batch(tasks))
    }

    /// Returns the native window title.
    #[must_use]
    pub fn title(&self) -> String {
        if self.state.is_authenticated && !self.state.local_user.nombre.is_empty() {
            format!("Echo — {}", self.state.local_user.nombre)
        } else {
            "Echo".to_owned()
        }
    }

    /// Returns the custom **Echo Glass** GPU theme.
    #[must_use]
    pub fn theme(&self) -> Theme {
        acoustic_resonance_theme()
    }

    /// Returns the user-configured global UI & text accessibility scale factor (`0.85..=1.45`).
    #[must_use]
    pub fn scale_factor(&self) -> f64 {
        f64::from(self.state.ui_scale_factor.clamp(0.85, 1.45))
    }

    /// Pure unidirectional state reducer (`Message -> State + Async Task -> View`).
    pub fn update(&mut self, message: EchoUiMessage) -> Task<EchoUiMessage> {
        let task = self.update_inner(message);
        self.state.sync_call_pill_springs();
        task
    }

    #[allow(clippy::too_many_lines)]
    fn update_inner(&mut self, message: EchoUiMessage) -> Task<EchoUiMessage> {
        match message {
            // ---------------- AUTHENTICATION & PERSISTENT SESSION ----------------
            EchoUiMessage::SwitchAuthTab(tab) => {
                self.state.auth_tab = tab;
                self.state.auth_error = None;
            }
            EchoUiMessage::ServerUrlChanged(url) => {
                self.state.server_url_input = url;
            }
            EchoUiMessage::AuthNameChanged(val) => {
                self.state.auth_name_input = val;
            }
            EchoUiMessage::AuthHandleChanged(val) => {
                self.state.auth_handle_input = val;
            }
            EchoUiMessage::AuthEmailChanged(val) => {
                self.state.auth_email_input = val;
            }
            EchoUiMessage::AuthPasswordChanged(val) => {
                self.state.auth_password_input = val;
            }
            EchoUiMessage::AuthPasswordConfirmChanged(val) => {
                self.state.auth_password_confirm_input = val;
            }
            EchoUiMessage::ToggleAuthShowPassword => {
                self.state.auth_show_password = !self.state.auth_show_password;
            }
            EchoUiMessage::HardwareDevicesProbed(probe) => {
                self.state.apply_hardware_probe(*probe);
            }
            EchoUiMessage::RestartApplication => {
                if !self.state.window_is_focused {
                    return Task::none();
                }
                self.state.teardown_call_media();
                if let Some(ws) = self.state.ws.take() {
                    ws.disconnect();
                }
                if let Ok(exe) = std::env::current_exe() {
                    let mut cmd = std::process::Command::new(exe);
                    if let Ok(cwd) = std::env::current_dir() {
                        cmd.current_dir(cwd);
                    }
                    if cmd.spawn().is_ok() {
                        return iced::exit();
                    }
                }
            }
            EchoUiMessage::AuthBioChanged(val) => {
                self.state.auth_bio_input = val;
            }
            EchoUiMessage::AuthColorSelected(hex) => {
                self.state.auth_color_input = hex;
                self.state.auth_avatar_file = None;
                self.state.auth_avatar_preview_handle = None;
            }
            EchoUiMessage::PickAuthAvatarFile => {
                return Task::perform(pick_image_with_rfd(), EchoUiMessage::AuthAvatarFilePicked);
            }
            EchoUiMessage::AuthAvatarFilePicked(path_opt) => {
                if let Some(path) = path_opt {
                    if let Some(handle) = build_circular_avatar_handle(&path) {
                        self.state.auth_avatar_preview_handle = Some(handle);
                        self.state.auth_avatar_file = Some(path);
                        self.state.auth_error = None;
                    } else {
                        self.state.auth_error = Some(
                            "No se pudo leer esa imagen. Elige un archivo PNG, JPG, WebP o GIF válido."
                                .to_owned(),
                        );
                    }
                }
            }
            EchoUiMessage::ClearAuthAvatarFile => {
                self.state.auth_avatar_file = None;
                self.state.auth_avatar_preview_handle = None;
            }
            EchoUiMessage::SubmitLogin => {
                return self.handle_submit_login();
            }
            EchoUiMessage::SubmitRegister => {
                return self.handle_submit_register();
            }
            EchoUiMessage::AuthStepResult(res) => {
                return self.handle_auth_step_result(res);
            }
            EchoUiMessage::AuthVerifyCodeInputChanged(val) => {
                self.state.auth_verify_code_input =
                    val.chars().filter(char::is_ascii_digit).take(6).collect();
            }
            EchoUiMessage::SubmitAuthVerifyCode => {
                return self.handle_submit_verify_code();
            }
            EchoUiMessage::ResendAuthVerifyCode => {
                return self.handle_resend_verify_code();
            }
            EchoUiMessage::AuthResendResult(res) => {
                return self.handle_auth_resend_result(res);
            }
            EchoUiMessage::CancelAuthVerification => {
                self.state.auth_challenge = None;
                self.state.auth_verify_code_input.clear();
                self.state.auth_error = None;
                self.state.auth_busy = false;
            }
            EchoUiMessage::AuthResult(res) => {
                return self.handle_auth_result(res);
            }
            EchoUiMessage::SavedSessionValidated(res) => {
                return self.handle_saved_session_validated(res);
            }
            EchoUiMessage::LogoutRequested => {
                return self.handle_logout();
            }

            // ---------------- ONLINE SYNC & MEDIA CACHING ----------------
            EchoUiMessage::SyncWorkspaceNow => {
                return self.spawn_sync_workspace();
            }
            EchoUiMessage::WorkspaceSynced(res) => {
                return self.handle_workspace_synced(res);
            }
            EchoUiMessage::ActiveConvLoaded(conv_id, res) => {
                return self.handle_active_conv_loaded(&conv_id, res);
            }
            EchoUiMessage::LoadOlderMessages(conv_id) => {
                return self.spawn_load_older_messages(conv_id);
            }
            EchoUiMessage::OlderMessagesLoaded(conv_id, res) => {
                return self.handle_older_messages_loaded(&conv_id, res);
            }
            EchoUiMessage::ConvPrefetched(conv_id, res) => {
                if let Ok((msgs, parts)) = res {
                    let mapped_msgs: Vec<_> = msgs.into_iter().map(dto_to_mensaje).collect();
                    let mapped_parts: Vec<_> = parts.into_iter().map(dto_to_participante).collect();
                    self.state
                        .has_more_older_by_conv
                        .entry(conv_id.clone())
                        .or_insert(mapped_msgs.len() >= 50);
                    self.state
                        .cached_participants_by_conv
                        .insert(conv_id.clone(), mapped_parts);
                    let mut tasks = Vec::new();
                    self.persist_incoming_and_schedule_acks(&mapped_msgs, &mut tasks);
                    self.state.reload_conversation_from_vault(&conv_id);
                    self.state.merge_vault_previews_into_conversaciones();
                    if !tasks.is_empty() {
                        return Task::batch(tasks);
                    }
                }
            }
            EchoUiMessage::CheckForUpdates { manual } => {
                if matches!(
                    self.state.update_state,
                    AppUpdateState::Installing { .. } | AppUpdateState::Checking
                ) {
                    return Task::none();
                }
                if manual {
                    self.state.update_state = AppUpdateState::Checking;
                }
                return Task::perform(check_for_update(), move |result| {
                    EchoUiMessage::UpdateCheckFinished { manual, result }
                });
            }
            EchoUiMessage::UpdateCheckFinished { manual, result } => {
                if matches!(self.state.update_state, AppUpdateState::Installing { .. }) {
                    return Task::none();
                }
                match result {
                    Ok(Some(release)) => {
                        let already_dismissed_same = matches!(
                            &self.state.update_state,
                            AppUpdateState::Available {
                                release: prev,
                                dismissed_banner: true
                            } if prev.version == release.version
                        );
                        self.state.update_state = AppUpdateState::Available {
                            release: Box::new(release),
                            dismissed_banner: !manual && already_dismissed_same,
                        };
                    }
                    Ok(None) => {
                        self.state.update_state = if manual {
                            AppUpdateState::UpToDate
                        } else {
                            AppUpdateState::Idle
                        };
                    }
                    Err(err) => {
                        if manual {
                            self.state.update_state = AppUpdateState::Failed {
                                release: None,
                                error: err,
                            };
                        }
                    }
                }
            }
            EchoUiMessage::StartAppUpdate => {
                let release_opt = match &self.state.update_state {
                    AppUpdateState::Available { release, .. } => Some((**release).clone()),
                    AppUpdateState::Failed {
                        release: Some(release),
                        ..
                    } => Some((**release).clone()),
                    _ => None,
                };
                if let Some(release) = release_opt {
                    let tracker = Arc::new(UpdateProgressTracker::new(release.expected_size));
                    let rel_clone = release.clone();
                    let trk_clone = Arc::clone(&tracker);
                    self.state.update_state = AppUpdateState::Installing {
                        release: Box::new(release),
                        tracker,
                    };
                    return Task::perform(
                        download_and_install_update(rel_clone, trk_clone),
                        EchoUiMessage::UpdateInstallFinished,
                    );
                }
            }
            EchoUiMessage::UpdateProgressTick => {}
            EchoUiMessage::UpdateInstallFinished(res) => match res {
                Ok(()) => {
                    // The newly swapped executable has already been spawned cleanly!
                    // Tear down call audio/WebSocket gracefully and exit immediately so Windows
                    // releases the old image lock and the new process deletes `.old.exe`.
                    if let Some(ws) = self.state.ws.take() {
                        ws.disconnect();
                    }
                    self.state.teardown_call_media();
                    std::process::exit(0);
                }
                Err(err) => {
                    let prev_rel = match &self.state.update_state {
                        AppUpdateState::Installing { release, .. } => Some(release.clone()),
                        _ => None,
                    };
                    self.state.update_state = AppUpdateState::Failed {
                        release: prev_rel,
                        error: err,
                    };
                }
            },
            EchoUiMessage::DismissUpdateBanner => match &mut self.state.update_state {
                AppUpdateState::Available {
                    dismissed_banner, ..
                } => {
                    *dismissed_banner = true;
                }
                AppUpdateState::Failed { release, .. } => {
                    if let Some(rel) = release.take() {
                        self.state.update_state = AppUpdateState::Available {
                            release: rel,
                            dismissed_banner: true,
                        };
                    } else {
                        self.state.update_state = AppUpdateState::Idle;
                    }
                }
                _ => {}
            },
            EchoUiMessage::StartupNatDiagnosed(diag) => {
                if diag.is_conflicting() {
                    info!(
                        behavior = ?diag.behavior,
                        has_ipv6 = diag.has_ipv6,
                        "Startup NAT check detected conflicting Symmetric NAT / CGNAT (0 open ports)"
                    );
                }
                self.state.startup_nat_diagnosis = Some(diag);
            }
            EchoUiMessage::DismissNatConflictAlert => {
                self.state.nat_conflict_banner_dismissed = true;
            }
            EchoUiMessage::PaneSlideBoundsReady(seq, rect_opt) => {
                if let Some(ref mut pending) = self.state.pending_pane_slide {
                    if pending.seq == seq {
                        pending.bounds = rect_opt;
                        pending.bounds_ready = true;
                        if pending.bounds_ready && pending.screenshot_ready {
                            return self.commit_pending_pane_slide();
                        }
                    }
                }
            }
            EchoUiMessage::PaneSlideScreenshotReady(seq, shot_opt) => {
                if let Some(ref mut pending) = self.state.pending_pane_slide {
                    if pending.seq == seq {
                        pending.screenshot = shot_opt;
                        pending.screenshot_ready = true;
                        if pending.bounds_ready && pending.screenshot_ready {
                            return self.commit_pending_pane_slide();
                        }
                    }
                }
            }
            EchoUiMessage::ChatSlideBoundsReady(seq, rect_opt) => {
                if let Some(ref mut pending) = self.state.pending_chat_slide {
                    if pending.seq == seq {
                        pending.bounds = rect_opt;
                        pending.bounds_ready = true;
                        if pending.bounds_ready && pending.screenshot_ready {
                            return self.commit_pending_chat_slide();
                        }
                    }
                }
            }
            EchoUiMessage::ChatSlideScreenshotReady(seq, shot_opt) => {
                if let Some(ref mut pending) = self.state.pending_chat_slide {
                    if pending.seq == seq {
                        pending.screenshot = shot_opt;
                        pending.screenshot_ready = true;
                        if pending.bounds_ready && pending.screenshot_ready {
                            return self.commit_pending_chat_slide();
                        }
                    }
                }
            }
            EchoUiMessage::CalendarSlideBoundsReady(seq, rect_opt) => {
                if let Some(ref mut pending) = self.state.pending_calendar_slide {
                    if pending.seq == seq {
                        pending.bounds = rect_opt;
                        pending.bounds_ready = true;
                        if pending.bounds_ready && pending.screenshot_ready {
                            self.commit_pending_calendar_slide();
                        }
                    }
                }
            }
            EchoUiMessage::CalendarSlideScreenshotReady(seq, shot_opt) => {
                if let Some(ref mut pending) = self.state.pending_calendar_slide {
                    if pending.seq == seq {
                        pending.screenshot = shot_opt;
                        pending.screenshot_ready = true;
                        if pending.bounds_ready && pending.screenshot_ready {
                            self.commit_pending_calendar_slide();
                        }
                    }
                }
            }
            EchoUiMessage::AvatarCached(url, local_path_opt) => {
                if let Some(local_path) = local_path_opt {
                    self.state.cache_avatar_path(url, local_path);
                }
            }
            EchoUiMessage::AttachmentCached(url, local_path) => {
                let mut tasks = Vec::new();
                let mut effective_path = local_path.clone();

                // Durably ingest downloaded media into `%LOCALAPPDATA%\EchoChat\vault_<uid>\media\`
                // BEFORE confirming delivery ACK to `echo-server` (zero data loss!).
                if local_path.exists() && url.starts_with("/api/v1/attachments/") {
                    if let Some(ref vault) = self.state.local_vault {
                        let orig_name = local_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("media.bin");
                        if let Ok((_lname, vault_media_path, _sha)) =
                            vault.ingest_media_file(&url, orig_name, &local_path)
                        {
                            effective_path = vault_media_path;
                            // Media is now 100% durable inside the user's vault — safe to ACK!
                            if let Some(pending_ids) = self.state.pending_ack_media_msgs.remove(&url)
                            {
                                if !pending_ids.is_empty() {
                                    tasks.push(self.spawn_ack_messages(pending_ids));
                                }
                            }
                        }
                    }
                }

                let path_str = effective_path.display().to_string();
                let lower = path_str.to_lowercase();
                let url_lower = url.to_lowercase();
                let is_gif = lower.ends_with(".gif") || url_lower.ends_with(".gif");
                let is_raster_img = lower.ends_with(".png")
                    || lower.ends_with(".jpg")
                    || lower.ends_with(".jpeg")
                    || lower.ends_with(".webp")
                    || url_lower.ends_with(".png")
                    || url_lower.ends_with(".jpg")
                    || url_lower.ends_with(".jpeg")
                    || url_lower.ends_with(".webp");
                self.state
                    .attachment_cache
                    .insert(url, effective_path.clone());
                if is_gif && !self.state.gif_animations.contains_key(&path_str) {
                    self.state.gif_animations.insert(path_str.clone(), None);
                    tasks.push(spawn_decode_gif_frames(path_str, effective_path));
                } else if is_raster_img && !self.state.rounded_image_handles.contains_key(&path_str)
                {
                    self.state
                        .rounded_image_handles
                        .insert(path_str.clone(), None);
                    tasks.push(spawn_build_rounded_image(path_str, effective_path));
                }
                if !tasks.is_empty() {
                    return Task::batch(tasks);
                }
            }
            EchoUiMessage::GifDecoded(path_key, frames) => {
                if !frames.is_empty() {
                    // Cap decoded GIF animation memory in long-running sessions
                    if self.state.gif_animations.len() >= 24
                        && !self.state.gif_animations.contains_key(&path_key)
                    {
                        self.state.gif_animations.clear();
                    }
                    let total_ms: u64 = frames.iter().map(|(_, d)| *d).sum::<u64>().max(20);
                    self.state.gif_animations.insert(
                        path_key,
                        Some(DecodedGifFrames { frames, total_ms }),
                    );
                }
            }
            EchoUiMessage::RoundedImageReady(path_key, handle_opt) => {
                if let Some(handle) = handle_opt {
                    if self.state.rounded_image_handles.len() >= 120
                        && !self.state.rounded_image_handles.contains_key(&path_key)
                    {
                        self.state.rounded_image_handles.clear();
                    }
                    self.state
                        .rounded_image_handles
                        .insert(path_key, Some(handle));
                }
            }
            EchoUiMessage::ModalOriginBoundsRefreshed(rect_opt) => {
                if let Some(r) = rect_opt {
                    self.state.modal_origin.x = r.x;
                    self.state.modal_origin.y = r.y;
                    self.state.modal_origin.width = r.width.max(32.0);
                    self.state.modal_origin.height = r.height.max(28.0);
                }
            }
            EchoUiMessage::NestedModalOriginBoundsRefreshed(rect_opt) => {
                if let Some(r) = rect_opt {
                    self.state.nested_modal_origin.x = r.x;
                    self.state.nested_modal_origin.y = r.y;
                    self.state.nested_modal_origin.width = r.width.max(32.0);
                    self.state.nested_modal_origin.height = r.height.max(28.0);
                }
            }
            EchoUiMessage::ModalOriginBoundsReady(rect_opt) => {
                if let Some((_, ref mut origin)) = self.state.pending_modal_open {
                    if let Some(r) = rect_opt {
                        origin.x = r.x;
                        origin.y = r.y;
                        origin.width = r.width.max(32.0);
                        origin.height = r.height.max(28.0);
                    }
                    self.state.modal_origin = *origin;
                }
                if let Some(wid) = self.state.main_window_id {
                    return window::screenshot(wid).map(EchoUiMessage::ModalBackdropCaptured);
                }
                return window::get_latest().then(|id_opt| match id_opt {
                    Some(id) => window::screenshot(id).map(EchoUiMessage::ModalBackdropCaptured),
                    None => Task::done(EchoUiMessage::ModalBlurReady(None)),
                });
            }
            EchoUiMessage::ModalBackdropCaptured(shot) => {
                // Hide the original source widget & mount the 1:1 morph replica at the EXACT same frame
                // (zero flicker!) while erasing the source widget's physical-pixel rect inside the
                // screenshot BEFORE blurring so ZERO avatar/button ghost ever appears in the blur!
                let erase_origin = if let Some((modal, origin)) = self.state.pending_modal_open.take() {
                    self.state.modal_origin = origin;
                    self.state.hidden_morph_source = origin.source;
                    self.state.active_modal = modal;
                    self.state.modal_closing = false;
                    self.state.modal_spring = DampedSpring::new(0.0, SpringConfig::HERO_MORPH);
                    self.state.modal_spring.set_target(1.0);
                    self.state.last_animation_instant = None;
                    Some((origin, shot.scale_factor))
                } else {
                    Some((self.state.modal_origin, shot.scale_factor))
                };
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            build_blurred_backdrop_levels(
                                &shot.bytes,
                                shot.size.width,
                                shot.size.height,
                                erase_origin,
                            )
                        })
                        .await
                        .ok()
                        .flatten()
                    },
                    EchoUiMessage::ModalBlurReady,
                );
            }
            EchoUiMessage::ModalBlurReady(levels_opt) => {
                if !matches!(self.state.active_modal, ActiveModal::None) {
                    self.state.modal_blur_levels = levels_opt;
                } else if let Some((modal, origin)) = self.state.pending_modal_open.take() {
                    self.state.modal_blur_levels = levels_opt;
                    self.state.modal_origin = origin;
                    self.state.hidden_morph_source = origin.source;
                    self.state.active_modal = modal;
                    self.state.modal_closing = false;
                    self.state.modal_spring = DampedSpring::new(0.0, SpringConfig::HERO_MORPH);
                    self.state.modal_spring.set_target(1.0);
                    self.state.last_animation_instant = None;
                }
            }
            EchoUiMessage::NestedModalOriginBoundsReady(rect_opt) => {
                if let Some((_, ref mut origin)) = self.state.pending_nested_modal_open {
                    if let Some(r) = rect_opt {
                        origin.x = r.x;
                        origin.y = r.y;
                        origin.width = r.width.max(32.0);
                        origin.height = r.height.max(28.0);
                    }
                    self.state.nested_modal_origin = *origin;
                }
                if let Some(wid) = self.state.main_window_id {
                    return window::screenshot(wid).map(EchoUiMessage::NestedModalBackdropCaptured);
                }
                return window::get_latest().then(|id_opt| match id_opt {
                    Some(id) => {
                        window::screenshot(id).map(EchoUiMessage::NestedModalBackdropCaptured)
                    }
                    None => Task::done(EchoUiMessage::NestedModalBlurReady(None)),
                });
            }
            EchoUiMessage::NestedModalBackdropCaptured(shot) => {
                let erase_origin =
                    if let Some((user, origin)) = self.state.pending_nested_modal_open.take() {
                        self.state.nested_modal_origin = origin;
                        self.state.nested_member_hidden = true;
                        self.state.nested_user_modal = Some(user);
                        self.state.nested_modal_closing = false;
                        self.state.nested_modal_spring =
                            DampedSpring::new(0.0, SpringConfig::HERO_MORPH);
                        self.state.nested_modal_spring.set_target(1.0);
                        self.state.last_animation_instant = None;
                        Some((origin, shot.scale_factor))
                    } else {
                        Some((self.state.nested_modal_origin, shot.scale_factor))
                    };
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            build_blurred_backdrop_levels(
                                &shot.bytes,
                                shot.size.width,
                                shot.size.height,
                                erase_origin,
                            )
                        })
                        .await
                        .ok()
                        .flatten()
                    },
                    EchoUiMessage::NestedModalBlurReady,
                );
            }
            EchoUiMessage::NestedModalBlurReady(levels_opt) => {
                if self.state.nested_user_modal.is_some() {
                    self.state.nested_modal_blur_levels = levels_opt;
                } else if let Some((user, origin)) = self.state.pending_nested_modal_open.take() {
                    self.state.nested_modal_blur_levels = levels_opt;
                    self.state.nested_modal_origin = origin;
                    self.state.nested_member_hidden = true;
                    self.state.nested_user_modal = Some(user);
                    self.state.nested_modal_closing = false;
                    self.state.nested_modal_spring =
                        DampedSpring::new(0.0, SpringConfig::HERO_MORPH);
                    self.state.nested_modal_spring.set_target(1.0);
                    self.state.last_animation_instant = None;
                }
            }
            EchoUiMessage::ModalSurfaceClicked => {}
            EchoUiMessage::MediaUiTick => {
                self.refresh_live_clock_and_calendar_rollover();
                if self.state.is_recording_voice {
                    if let Some((elapsed, bars)) =
                        self.state.audio_engine.voice_recording_snapshot(64)
                    {
                        self.state.voice_record_elapsed_secs = elapsed;
                        self.state.voice_record_bars = bars;
                    }
                }
                self.state.active_voice_playback = self.state.audio_engine.voice_playback_status();
                if let Some((_, started)) = self.state.highlighted_message {
                    if started.elapsed() >= Duration::from_millis(2_200) {
                        self.state.highlighted_message = None;
                    }
                }
            }
            EchoUiMessage::MessageSentResult(res) => {
                return self.handle_message_sent_result(res);
            }
            EchoUiMessage::OptimisticMessageSent {
                optimistic_id,
                conv_id,
                fallback_caption,
                res,
            } => {
                return self.handle_optimistic_message_sent(
                    &optimistic_id,
                    &conv_id,
                    fallback_caption,
                    res,
                );
            }
            EchoUiMessage::SendFlightSrcBoundsReady(seq, rect_opt) => {
                if let Some(r) = rect_opt {
                    self.state.last_composer_rect = Some(r);
                }
                let fallback_src = iced::Rectangle {
                    x: (self.state.window_width * 0.28).max(48.0),
                    y: (self.state.window_height - 68.0).max(48.0),
                    width: (self.state.window_width * 0.55).max(200.0),
                    height: 36.0,
                };
                if let Some(flight) = self.state.sending_flight.as_mut() {
                    if flight.seq == seq {
                        flight.src_rect = rect_opt
                            .or(self.state.last_composer_rect)
                            .or(Some(fallback_src));
                        self.finalize_send_flight_if_ready();
                    }
                }
            }
            EchoUiMessage::SendFlightDstBoundsReady(seq, rect_opt) => {
                if let Some(flight) = self.state.sending_flight.as_mut() {
                    if flight.seq == seq {
                        if let Some(r) = rect_opt {
                            flight.dst_rect = Some(r);
                            self.finalize_send_flight_if_ready();
                        } else if flight.dst_retry_count < 2 {
                            flight.dst_retry_count += 1;
                            let target_id =
                                container::Id::new(format!("msg_bubble_{}", flight.message_id));
                            return scrollable::snap_to(
                                self.state.chat_scroll_id.clone(),
                                scrollable::RelativeOffset::END,
                            )
                            .chain(
                                container::visible_bounds(target_id)
                                    .map(move |r| EchoUiMessage::SendFlightDstBoundsReady(seq, r)),
                            );
                        } else {
                            // Filtered out (e.g. search active) or off-screen: settle cleanly so never hidden.
                            self.state.sending_flight = None;
                        }
                    }
                }
            }
            EchoUiMessage::NetworkActionResult(res) => {
                self.state.calendar_mutation_in_flight = false;
                match res {
                    Ok(maybe_conv_id) => {
                        self.state.status_banner = None;
                        if let Some(cid) = maybe_conv_id {
                            self.state.active_conversacion_id = cid;
                            let pane_task = self.transition_to_pane(ActiveWorkspacePane::ChatFeed);
                            return Task::batch([pane_task, self.spawn_sync_workspace()]);
                        }
                        return self.spawn_sync_workspace();
                    }
                    Err(err) => {
                        self.state.status_banner = Some(err);
                    }
                }
            }
            EchoUiMessage::UserInspectedResult(res) => match res {
                Ok(dto) => {
                    let user = dto_to_usuario(dto);
                    let mut tasks = Vec::new();
                    if let Some(url) = user.url_foto_perfil.clone() {
                        if url.starts_with("/api/v1/avatars/")
                            && !self.state.avatar_handles.contains_key(&url)
                        {
                            tasks.push(spawn_download_avatar(self.state.api.clone(), url));
                        }
                    }
                    self.state.modal_show_calendar = false;
                    self.state.modal_cal_year = self.state.now.year();
                    self.state.modal_cal_month = self.state.now.month();
                    self.state.modal_cal_day = self.state.now.day();
                    let origin = self.state.modal_origin;
                    tasks.push(self.open_modal_animated(ActiveModal::UserProfile(Box::new(user)), origin));
                    tasks.push(self.spawn_sync_workspace());
                    return Task::batch(tasks);
                }
                Err(err) => {
                    self.state.status_banner = Some(err);
                }
            },
            EchoUiMessage::UserInspectedRefreshResult(res) => match res {
                Ok(dto) => {
                    let fresh = dto_to_usuario(dto);
                    let mut tasks = Vec::new();
                    if let Some(url) = fresh.url_foto_perfil.clone() {
                        if url.starts_with("/api/v1/avatars/")
                            && !self.state.avatar_handles.contains_key(&url)
                        {
                            tasks.push(spawn_download_avatar(self.state.api.clone(), url));
                        }
                    }
                    if let Some(ref mut cur) = self.state.nested_user_modal {
                        if cur.id == fresh.id && !self.state.nested_modal_closing {
                            **cur = fresh.clone();
                        }
                    } else if let Some((ref mut cur, _)) = self.state.pending_nested_modal_open {
                        if cur.id == fresh.id {
                            **cur = fresh.clone();
                        }
                    }
                    if let Some(ref mut src) = self.state.nested_member_morph {
                        if src.user_id == fresh.id {
                            if fresh.url_foto_perfil.is_some() {
                                src.avatar_url = fresh.url_foto_perfil.clone();
                            }
                            src.status_id = fresh.estado_id.clone();
                            src.status_label = fresh.estado_nombre.clone();
                        }
                    }
                    if let ActiveModal::UserProfile(ref mut cur) = self.state.active_modal {
                        if cur.id == fresh.id && !self.state.modal_closing {
                            **cur = fresh.clone();
                        }
                    } else if let Some((ActiveModal::UserProfile(ref mut cur), _)) =
                        self.state.pending_modal_open
                    {
                        if cur.id == fresh.id {
                            **cur = fresh.clone();
                        }
                    }
                    if let Some(ref mut src) = self.state.active_friend_morph {
                        if src.user_id == fresh.id {
                            src.display_name = fresh.nombre.clone();
                            if fresh.url_foto_perfil.is_some() {
                                src.avatar_url = fresh.url_foto_perfil.clone();
                            }
                            if src.section == FriendMorphSection::Friend {
                                src.status_id = Some(fresh.estado_id.clone());
                                src.status_label = Some(fresh.estado_nombre.clone());
                                src.subtitle = fresh.descripcion.clone().unwrap_or_default();
                            }
                        }
                    }
                    tasks.push(self.spawn_sync_workspace());
                    return Task::batch(tasks);
                }
                Err(_) => {}
            },
            EchoUiMessage::PollRealtimeTick => {
                return self.handle_poll_realtime_tick();
            }

            // ---------------- REAL P2P CALLS, RINGTONE, WEBCAM & SCREEN SHARE ----------------
            EchoUiMessage::StartOutgoingCall { with_video } => {
                return self.handle_start_outgoing_call(with_video);
            }
            EchoUiMessage::JoinExistingCall { conversacion_id } => {
                return self.handle_join_existing_call(conversacion_id, false);
            }
            EchoUiMessage::AcceptIncomingCall => {
                dismiss_incoming_call_notification();
                return self.handle_accept_incoming_call();
            }
            EchoUiMessage::RejectIncomingCall => {
                dismiss_incoming_call_notification();
                self.handle_reject_incoming_call();
            }
            EchoUiMessage::HangupActiveCall => {
                let exit_fs = self.exit_call_os_fullscreen_task();
                self.handle_hangup_active_call();
                return exit_fs;
            }
            EchoUiMessage::RefreshWebcams => {
                self.state.available_webcams = list_available_webcams();
            }
            EchoUiMessage::SelectWebcam(cam_opt) => {
                self.handle_select_webcam(cam_opt);
                self.close_call_dropdown_animated();
            }
            EchoUiMessage::RefreshMicrophones => {
                self.state.available_microphones = list_available_microphones();
                self.state.available_audio_outputs = list_available_output_devices();
            }
            EchoUiMessage::SelectMicrophone(mic_opt) => {
                self.state.selected_microphone.clone_from(&mic_opt);
                self.state.audio_engine.select_microphone(mic_opt);
                self.close_call_dropdown_animated();
            }
            EchoUiMessage::SelectAudioOutput(dev_opt) => {
                self.state.selected_audio_output.clone_from(&dev_opt);
                self.state.audio_engine.select_output_device(dev_opt);
                self.close_call_dropdown_animated();
            }
            EchoUiMessage::SelectScreenMonitor(idx) => {
                if idx < self.state.available_monitors.len() {
                    self.state.selected_monitor_index = idx;
                    #[allow(clippy::cast_precision_loss)]
                    self.state.monitor_switch_spring.set_target(idx as f32);
                    self.state.last_animation_instant = None;

                    let mon = self.state.selected_monitor();
                    self.state.device_config.monitor_ancho_nativo = mon.width;
                    self.state.device_config.monitor_alto_nativo = mon.height;
                    // Never allow capture resolution above the selected monitor's native resolution
                    if self.state.device_config.res_captura_ancho > mon.width
                        || self.state.device_config.res_captura_alto > mon.height
                        || self.state.device_config.res_captura_alto < 720
                    {
                        self.state.device_config.res_captura_ancho = mon.width;
                        self.state.device_config.res_captura_alto = mon.height;
                    }
                    let allowed_fps = ConfiguracionDispositivoRecord::allowed_fps_for_refresh_rate(
                        mon.refresh_rate_hz,
                    );
                    if !allowed_fps.contains(&self.state.device_config.fps) {
                        self.state.device_config.fps = *allowed_fps.last().unwrap_or(&60);
                    }
                    self.state.custom_res_input =
                        self.state.device_config.res_captura_alto.to_string();
                    self.state.resolution_warning = None;
                    let _ = self
                        .state
                        .db
                        .save_configuracion_dispositivo(&self.state.device_config);
                    self.restart_screen_share_if_active();
                }
            }
            EchoUiMessage::RefreshCallDevices => {
                self.state.available_monitors = list_available_monitors();
                if self.state.selected_monitor_index >= self.state.available_monitors.len() {
                    self.state.selected_monitor_index = 0;
                    self.state.monitor_switch_spring.set_target(0.0);
                }
                self.state.available_microphones = list_available_microphones();
                self.state.available_audio_outputs = list_available_output_devices();
                self.state.available_webcams = list_available_webcams();
                self.state.active_input_audio_fmt = self.state.audio_engine.active_input_format();
                self.state.active_output_audio_fmt =
                    self.state.audio_engine.active_output_format();
                self.state.status_banner = Some("Dispositivos actualizados.".to_owned());
            }
            EchoUiMessage::ToggleSpatialPanel => {
                self.state.spatial_panel_open = !self.state.spatial_panel_open;
                self.state.spatial_panel_spring.set_target(
                    if self.state.spatial_panel_open {
                        1.0
                    } else {
                        0.0
                    },
                );
                self.state.sync_mosaic_tile_targets();
                self.state.last_animation_instant = None;
            }
            EchoUiMessage::ToggleCallDropdown(dd) => {
                if self.state.active_call_dropdown == dd && !self.state.call_dropdown_closing {
                    self.close_call_dropdown_animated();
                } else {
                    self.state.call_dropdown_seq = self.state.call_dropdown_seq.wrapping_add(1);
                    let seq = self.state.call_dropdown_seq;
                    if let Some(btn_id) = self.state.call_dropdown_btn_id(dd) {
                        return container::visible_bounds(btn_id).map(move |rect| {
                            EchoUiMessage::CallDropdownBoundsReady(seq, dd, rect)
                        });
                    }
                    self.open_call_dropdown_with_bounds(dd, None);
                }
            }
            EchoUiMessage::CallDropdownBoundsReady(seq, dd, rect_opt) => {
                if seq == self.state.call_dropdown_seq {
                    self.open_call_dropdown_with_bounds(dd, rect_opt);
                }
            }
            EchoUiMessage::CloseCallDropdown => {
                self.close_call_dropdown_animated();
            }
            EchoUiMessage::PipDragMoved { x, y } => {
                self.state.call_pip.dragging = true;
                self.state.call_pip.initialized = true;
                self.state.call_pip.spring_x.set_immediate(x);
                self.state.call_pip.spring_y.set_immediate(y);
            }
            EchoUiMessage::PipDragReleased {
                x,
                y,
                vx,
                vy,
                stage_w,
                stage_h,
            } => {
                let pip_w = self
                    .state
                    .call_pip
                    .width_px
                    .clamp(160.0, (stage_w * 0.45).clamp(180.0, 520.0));
                let pip_h = (pip_w * 9.0 / 16.0).clamp(90.0, (stage_h * 0.45).max(110.0));
                let corner = CallPipState::project_inertia_corner(
                    x, y, vx, vy, stage_w, stage_h, pip_w, pip_h,
                );
                let (tx, ty) =
                    CallPipState::snap_target_for_corner(corner, stage_w, stage_h, pip_w, pip_h);
                self.state.call_pip.corner = corner;
                self.state.call_pip.dragging = false;
                self.state.call_pip.initialized = true;
                self.state.call_pip.spring_x.set_immediate(x);
                self.state.call_pip.spring_y.set_immediate(y);
                self.state.call_pip.spring_x.set_velocity(vx * 0.65);
                self.state.call_pip.spring_y.set_velocity(vy * 0.65);
                self.state.call_pip.spring_x.set_target(tx);
                self.state.call_pip.spring_y.set_target(ty);
                self.state.last_animation_instant = None;
            }
            EchoUiMessage::PipResizeTo(new_w) => {
                self.state.call_pip.width_px = new_w.clamp(160.0, 520.0);
                // Re-snap cleanly to active corner if not currently dragging
                if !self.state.call_pip.dragging {
                    self.state.call_pip.initialized = false;
                }
            }
            EchoUiMessage::TogglePipHidden => {
                self.state.call_pip.hidden = !self.state.call_pip.hidden;
            }
            EchoUiMessage::SwapFullscreenAndPip => {
                self.state.call_pip.swapped = !self.state.call_pip.swapped;
                self.state.call_fullscreen_zoom = 1.0;
                self.state.call_fullscreen_pan_x = 0.0;
                self.state.call_fullscreen_pan_y = 0.0;
            }
            EchoUiMessage::OpenCallVideoFullscreen(target) => {
                if let crate::state::CallFullscreenTarget::RemoteScreen(ref uid) = target {
                    let entry = self.state.ensure_remote_screen_tile(uid);
                    entry.is_watching = true;
                    entry.watch_spring.set_target(1.0);
                    entry.last_bootstrap_pli_at = Some(Instant::now());
                    let saved_vol = entry.audio_volume_pct;
                    let saved_muted = entry.audio_muted;
                    self.state
                        .audio_engine
                        .set_remote_screen_audio_volume(uid, saved_vol);
                    self.state
                        .audio_engine
                        .set_remote_screen_audio_muted(uid, saved_muted);
                    if let Some(ref p2p) = self.state.p2p {
                        p2p.set_watching_remote_screen(uid, true);
                        if !self.state.remote_screen_frames.contains_key(uid) {
                            p2p.send_screen_pli(uid, 0);
                        }
                    }
                }
                self.state.call_fs_open_seq = self.state.call_fs_open_seq.wrapping_add(1);
                let fs_seq = self.state.call_fs_open_seq;
                let cached_origin = self
                    .state
                    .last_mosaic_stage_rect
                    .and_then(|stage| self.call_fullscreen_tile_rect(&target, stage));
                self.state.call_fullscreen_video = Some(target);
                self.state.call_fs_closing = false;
                self.state.call_fs_origin_rect = cached_origin;
                self.state.call_fs_zoom_spring = DampedSpring::new(0.0, SpringConfig::HERO_MORPH);
                if cached_origin.is_some() {
                    self.state.call_fs_zoom_spring.set_target(1.0);
                }
                self.state.call_fullscreen_zoom = 1.0;
                self.state.call_fullscreen_pan_x = 0.0;
                self.state.call_fullscreen_pan_y = 0.0;
                self.state.call_fs_banner_visible = true;
                self.state.call_fs_banner_spring =
                    DampedSpring::new(0.0, SpringConfig::EDGE_BOUNCE);
                self.state.call_fs_banner_spring.set_target(1.0);
                self.state.call_fs_top_hover = false;
                self.state.call_fs_top_chevron_spring =
                    DampedSpring::new(0.0, SpringConfig::EDGE_BOUNCE);
                self.state.last_animation_instant = None;
                self.state.call_pip.reset();
                self.close_call_dropdown_immediate();
                self.close_context_menu_immediate();
                self.state.sync_screen_share_preview_mode();
                self.state.sync_remote_decoder_resolutions();
                return container::visible_bounds(self.state.call_mosaic_stage_id.clone())
                    .map(move |r| EchoUiMessage::CallFullscreenStageBoundsReady(fs_seq, r));
            }
            EchoUiMessage::CallFullscreenStageBoundsReady(seq, rect_opt) => {
                if let Some(r) = rect_opt {
                    self.state.last_mosaic_stage_rect = Some(r);
                }
                if seq == self.state.call_fs_open_seq {
                    if let (Some(stage), Some(ref target)) =
                        (rect_opt, &self.state.call_fullscreen_video)
                    {
                        self.state.call_fs_origin_rect =
                            self.call_fullscreen_tile_rect(target, stage);
                    }
                    if !self.state.call_fs_closing {
                        self.state.call_fs_zoom_spring.set_target(1.0);
                    }
                }
            }
            EchoUiMessage::CloseCallVideoFullscreen => {
                let mut tasks = Vec::new();
                if let Some(ref target) = self.state.call_fullscreen_video {
                    if !self.state.call_fs_closing {
                        if let Some(stage) = self.state.last_mosaic_stage_rect {
                            self.state.call_fs_origin_rect =
                                self.call_fullscreen_tile_rect(target, stage);
                        }
                        self.state.call_fs_closing = true;
                        self.state.call_fs_zoom_spring.set_target(0.0);
                        self.state
                            .call_fs_banner_spring
                            .set_config(SpringConfig::SIDEBAR_GLIDE);
                        self.state.call_fs_banner_spring.set_target(0.0);
                        self.state.call_fs_top_hover = false;
                        self.state.call_fs_top_chevron_spring.set_target(0.0);
                        let fs_seq = self.state.call_fs_open_seq;
                        tasks.push(
                            container::visible_bounds(self.state.call_mosaic_stage_id.clone())
                                .map(move |r| {
                                    EchoUiMessage::CallFullscreenStageBoundsReady(fs_seq, r)
                                }),
                        );
                    }
                }
                tasks.push(self.exit_call_os_fullscreen_task());
                return Task::batch(tasks);
            }
            EchoUiMessage::ZoomCallFullscreen(delta) => {
                self.state.call_fullscreen_zoom =
                    (self.state.call_fullscreen_zoom + delta).clamp(1.0, 6.0);
                if self.state.call_fullscreen_zoom <= 1.001 {
                    self.state.call_fullscreen_zoom = 1.0;
                    self.state.call_fullscreen_pan_x = 0.0;
                    self.state.call_fullscreen_pan_y = 0.0;
                }
            }
            EchoUiMessage::PanCallFullscreen { dx, dy } => {
                if self.state.call_fullscreen_zoom <= 1.001 {
                    self.state.call_fullscreen_pan_x = 0.0;
                    self.state.call_fullscreen_pan_y = 0.0;
                } else {
                    let max_pan = (self.state.call_fullscreen_zoom * 2200.0).max(600.0);
                    self.state.call_fullscreen_pan_x =
                        (self.state.call_fullscreen_pan_x + dx).clamp(-max_pan, max_pan);
                    self.state.call_fullscreen_pan_y =
                        (self.state.call_fullscreen_pan_y + dy).clamp(-max_pan, max_pan);
                }
            }
            EchoUiMessage::ResetCallFullscreenZoom => {
                self.state.call_fullscreen_zoom = 1.0;
                self.state.call_fullscreen_pan_x = 0.0;
                self.state.call_fullscreen_pan_y = 0.0;
            }
            EchoUiMessage::SetCallFullscreenBannerVisible(visible) => {
                self.state.call_fs_banner_visible = visible;
                if visible {
                    self.state
                        .call_fs_banner_spring
                        .set_config(SpringConfig::EDGE_BOUNCE);
                    self.state.call_fs_banner_spring.set_target(1.0);
                    self.state.call_fs_top_hover = false;
                    self.state
                        .call_fs_top_chevron_spring
                        .set_config(SpringConfig::SIDEBAR_GLIDE);
                    self.state.call_fs_top_chevron_spring.set_target(0.0);
                } else {
                    self.state
                        .call_fs_banner_spring
                        .set_config(SpringConfig::SIDEBAR_GLIDE);
                    self.state.call_fs_banner_spring.set_target(0.0);
                }
                self.state.last_animation_instant = None;
            }
            EchoUiMessage::SetCallFullscreenTopEdgeHover(hovered) => {
                let want = hovered && !self.state.call_fs_banner_visible;
                if self.state.call_fs_top_hover != want {
                    self.state.call_fs_top_hover = want;
                    self.state.call_fs_top_chevron_spring.set_config(if want {
                        SpringConfig::EDGE_BOUNCE
                    } else {
                        SpringConfig::SIDEBAR_GLIDE
                    });
                    self.state
                        .call_fs_top_chevron_spring
                        .set_target(if want { 1.0 } else { 0.0 });
                    self.state.last_animation_instant = None;
                }
            }
            EchoUiMessage::ToggleStreamStatsOverlay => {
                self.state.show_stream_stats_overlay = !self.state.show_stream_stats_overlay;
            }
            EchoUiMessage::ToggleCallOsFullscreen => {
                if self.state.call_os_fullscreen {
                    self.state.call_fs_banner_visible = true;
                    self.state
                        .call_fs_banner_spring
                        .set_config(SpringConfig::EDGE_BOUNCE);
                    self.state.call_fs_banner_spring.set_target(1.0);
                    self.state.call_fs_top_hover = false;
                    self.state
                        .call_fs_top_chevron_spring
                        .set_config(SpringConfig::SIDEBAR_GLIDE);
                    self.state.call_fs_top_chevron_spring.set_target(0.0);
                    self.state.last_animation_instant = None;
                    return self.exit_call_os_fullscreen_task();
                }
                if self.state.call_fullscreen_video.is_some() {
                    if let Some(id) = self.state.main_window_id {
                        return window::get_maximized(id)
                            .map(EchoUiMessage::EnterCallOsFullscreenChecked);
                    }
                    return window::get_latest().then(|id_opt| match id_opt {
                        Some(id) => window::get_maximized(id)
                            .map(EchoUiMessage::EnterCallOsFullscreenChecked),
                        None => Task::done(EchoUiMessage::EnterCallOsFullscreenChecked(false)),
                    });
                }
            }
            EchoUiMessage::EnterCallOsFullscreenChecked(was_maximized) => {
                if self.state.call_fullscreen_video.is_none() {
                    return Task::none();
                }
                self.state.call_os_fs_was_maximized = was_maximized;
                self.state.call_os_fullscreen = true;
                // Auto-hide the floating top banner so 100% of the monitor shows pure video!
                self.state.call_fs_banner_visible = false;
                self.state
                    .call_fs_banner_spring
                    .set_config(SpringConfig::SIDEBAR_GLIDE);
                self.state.call_fs_banner_spring.set_target(0.0);
                self.state.call_fs_top_hover = false;
                self.state
                    .call_fs_top_chevron_spring
                    .set_config(SpringConfig::SIDEBAR_GLIDE);
                self.state.call_fs_top_chevron_spring.set_target(0.0);
                self.state.last_animation_instant = None;
                return self.apply_window_mode_task(window::Mode::Fullscreen);
            }
            EchoUiMessage::SetCallDockVisible(visible) => {
                self.state.call_dock_visible = visible;
                if visible {
                    self.state
                        .call_dock_spring
                        .set_config(SpringConfig::EDGE_BOUNCE);
                    self.state.call_dock_spring.set_target(1.0);
                    self.state.call_dock_bottom_hover = false;
                    self.state
                        .call_dock_chevron_spring
                        .set_config(SpringConfig::SIDEBAR_GLIDE);
                    self.state.call_dock_chevron_spring.set_target(0.0);
                } else {
                    self.close_call_dropdown_animated();
                    self.state
                        .call_dock_spring
                        .set_config(SpringConfig::SIDEBAR_GLIDE);
                    self.state.call_dock_spring.set_target(0.0);
                }
                self.state.last_animation_instant = None;
            }
            EchoUiMessage::SetCallDockBottomEdgeHover(hovered) => {
                let want = hovered && !self.state.call_dock_visible;
                if self.state.call_dock_bottom_hover != want {
                    self.state.call_dock_bottom_hover = want;
                    self.state.call_dock_chevron_spring.set_config(if want {
                        SpringConfig::EDGE_BOUNCE
                    } else {
                        SpringConfig::SIDEBAR_GLIDE
                    });
                    self.state
                        .call_dock_chevron_spring
                        .set_target(if want { 1.0 } else { 0.0 });
                    self.state.last_animation_instant = None;
                }
            }
            EchoUiMessage::ToggleEmojiPicker => {
                if self.state.emoji_picker_open && !self.state.emoji_picker_closing {
                    self.close_emoji_picker_animated();
                    return self.focus_composer_at_end_task();
                }
                self.state.emoji_picker_seq = self.state.emoji_picker_seq.wrapping_add(1);
                let seq = self.state.emoji_picker_seq;
                return container::visible_bounds(self.state.emoji_btn_id.clone())
                    .map(move |rect| EchoUiMessage::EmojiPickerBoundsReady(seq, rect));
            }
            EchoUiMessage::EmojiPickerBoundsReady(seq, rect_opt) => {
                if seq == self.state.emoji_picker_seq {
                    self.open_emoji_picker_with_bounds(rect_opt);
                }
            }
            EchoUiMessage::CloseEmojiPicker => {
                self.close_emoji_picker_animated();
                return self.focus_composer_at_end_task();
            }
            EchoUiMessage::ToggleChatMsgSearch => {
                self.state.chat_msg_search_open = !self.state.chat_msg_search_open;
                if self.state.chat_msg_search_open {
                    self.state.chat_msg_search_spring.set_target(1.0);
                    self.state.last_animation_instant = None;
                    return text_input::focus(self.state.chat_msg_search_input_id.clone());
                }
                self.state.chat_msg_search_query.clear();
                self.state.chat_msg_search_spring.set_target(0.0);
                self.state.last_animation_instant = None;
                return self.focus_composer_task();
            }
            EchoUiMessage::ChatMsgSearchChanged(q) => {
                self.state.chat_msg_search_query = q;
            }
            EchoUiMessage::CloseChatMsgSearch => {
                self.state.chat_msg_search_open = false;
                self.state.chat_msg_search_query.clear();
                self.state.chat_msg_search_spring.set_target(0.0);
                self.state.last_animation_instant = None;
                return self.focus_composer_task();
            }
            EchoUiMessage::SelectEmojiCategory(idx) => {
                self.state.emoji_category_idx = idx;
                self.state.emoji_search_query.clear();
            }
            EchoUiMessage::EmojiSearchChanged(q) => {
                self.state.emoji_search_query = q;
            }
            EchoUiMessage::InsertEmoji(em) => {
                self.state.composer_input.push_str(&em);
                if !self.state.emoji_picker_open {
                    return self.focus_composer_at_end_task();
                }
            }
            EchoUiMessage::SetHoveredImage(msg_id_opt) => {
                self.state.hovered_image_msg_id = msg_id_opt;
            }
            EchoUiMessage::OpenImageLightbox {
                file_path,
                file_name,
                size_bytes,
                format_label,
                source_msg_id,
            } => {
                self.close_context_menu_animated();
                let path_buf = PathBuf::from(file_path);
                let (natural_w, natural_h) = image::image_dimensions(&path_buf).unwrap_or((1280, 720));
                self.state.lightbox_open_seq = self.state.lightbox_open_seq.wrapping_add(1);
                let lb_seq = self.state.lightbox_open_seq;
                let has_source = source_msg_id.is_some();
                self.state.image_lightbox = Some(ImageLightboxState {
                    file_path: path_buf,
                    file_name,
                    size_bytes,
                    format_label,
                    source_msg_id: source_msg_id.clone(),
                    origin_rect: None,
                    bounds_ready: !has_source,
                    zoom: 1.0,
                    pan_x: 0.0,
                    pan_y: 0.0,
                    natural_w: natural_w.max(1),
                    natural_h: natural_h.max(1),
                });
                self.state.hovered_image_msg_id = None;
                self.state.lightbox_closing = false;
                self.state.lightbox_spring = DampedSpring::new(0.0, SpringConfig::HERO_MORPH);
                self.state.lightbox_banner_visible = true;
                self.state.lightbox_banner_spring =
                    DampedSpring::new(0.0, SpringConfig::EDGE_BOUNCE);
                self.state.lightbox_top_hover = false;
                self.state.lightbox_top_chevron_spring =
                    DampedSpring::new(0.0, SpringConfig::EDGE_BOUNCE);
                self.state.last_animation_instant = None;
                if let Some(mid) = source_msg_id {
                    return container::visible_bounds(ImageLightboxState::container_id_for(&mid))
                        .map(move |r| EchoUiMessage::LightboxOriginBoundsReady(lb_seq, r));
                }
                self.state.lightbox_spring.set_target(1.0);
                self.state.lightbox_banner_spring.set_target(1.0);
            }
            EchoUiMessage::LightboxOriginBoundsReady(seq, rect_opt) => {
                if seq == self.state.lightbox_open_seq {
                    if let Some(ref mut lb) = self.state.image_lightbox {
                        lb.origin_rect = rect_opt;
                        if !lb.bounds_ready {
                            lb.bounds_ready = true;
                            if !self.state.lightbox_closing {
                                self.state.lightbox_spring.set_target(1.0);
                                self.state.lightbox_banner_spring.set_target(1.0);
                                self.state.last_animation_instant = None;
                            }
                        }
                    }
                }
            }
            EchoUiMessage::SetLightboxBannerVisible(visible) => {
                self.state.lightbox_banner_visible = visible;
                if visible {
                    self.state
                        .lightbox_banner_spring
                        .set_config(SpringConfig::EDGE_BOUNCE);
                    self.state.lightbox_banner_spring.set_target(1.0);
                    self.state.lightbox_top_hover = false;
                    self.state
                        .lightbox_top_chevron_spring
                        .set_config(SpringConfig::SIDEBAR_GLIDE);
                    self.state.lightbox_top_chevron_spring.set_target(0.0);
                } else {
                    self.state
                        .lightbox_banner_spring
                        .set_config(SpringConfig::SIDEBAR_GLIDE);
                    self.state.lightbox_banner_spring.set_target(0.0);
                }
                self.state.last_animation_instant = None;
            }
            EchoUiMessage::SetLightboxTopEdgeHover(hovered) => {
                let want = hovered && !self.state.lightbox_banner_visible;
                if self.state.lightbox_top_hover != want {
                    self.state.lightbox_top_hover = want;
                    self.state.lightbox_top_chevron_spring.set_config(if want {
                        SpringConfig::EDGE_BOUNCE
                    } else {
                        SpringConfig::SIDEBAR_GLIDE
                    });
                    self.state
                        .lightbox_top_chevron_spring
                        .set_target(if want { 1.0 } else { 0.0 });
                    self.state.last_animation_instant = None;
                }
            }
            EchoUiMessage::ZoomImageLightbox(delta) => {
                if let Some(ref mut lb) = self.state.image_lightbox {
                    lb.zoom = (lb.zoom + delta).clamp(1.0, 6.0);
                    if lb.zoom <= 1.001 {
                        lb.zoom = 1.0;
                        lb.pan_x = 0.0;
                        lb.pan_y = 0.0;
                    }
                }
            }
            EchoUiMessage::PanImageLightbox { dx, dy } => {
                if let Some(ref mut lb) = self.state.image_lightbox {
                    if lb.zoom <= 1.001 {
                        lb.pan_x = 0.0;
                        lb.pan_y = 0.0;
                    } else {
                        let max_pan = (lb.zoom * 2200.0).max(600.0);
                        lb.pan_x = (lb.pan_x + dx).clamp(-max_pan, max_pan);
                        lb.pan_y = (lb.pan_y + dy).clamp(-max_pan, max_pan);
                    }
                }
            }
            EchoUiMessage::ResetImageLightboxZoom => {
                if let Some(ref mut lb) = self.state.image_lightbox {
                    lb.zoom = 1.0;
                    lb.pan_x = 0.0;
                    lb.pan_y = 0.0;
                }
            }
            EchoUiMessage::CloseImageLightbox => {
                let mut tasks = Vec::new();
                if let Some(ref lb) = self.state.image_lightbox {
                    if !self.state.lightbox_closing {
                        self.state.lightbox_closing = true;
                        self.state.lightbox_spring.set_target(0.0);
                        self.state
                            .lightbox_banner_spring
                            .set_config(SpringConfig::SIDEBAR_GLIDE);
                        self.state.lightbox_banner_spring.set_target(0.0);
                        self.state.lightbox_top_hover = false;
                        self.state.lightbox_top_chevron_spring.set_target(0.0);
                        self.state.last_animation_instant = None;
                        if let Some(ref mid) = lb.source_msg_id {
                            let lb_seq = self.state.lightbox_open_seq;
                            tasks.push(
                                container::visible_bounds(ImageLightboxState::container_id_for(mid))
                                    .map(move |r| {
                                        EchoUiMessage::LightboxOriginBoundsReady(lb_seq, r)
                                    }),
                            );
                        }
                    }
                }
                tasks.push(self.focus_composer_task());
                return Task::batch(tasks);
            }
            EchoUiMessage::WindowOpened(id) => {
                self.state.main_window_id = Some(id);
                return window::get_raw_id::<EchoUiMessage>(id)
                    .map(EchoUiMessage::WindowRawHandleReady);
            }
            EchoUiMessage::WindowRawHandleReady(raw_hwnd) => {
                if raw_hwnd != 0 {
                    self.state.native_window_raw_id = Some(raw_hwnd);
                    enable_windows_emoji_ime(raw_hwnd);
                    self.sync_windows_ime_caret();
                }
                return self.focus_composer_task();
            }
            EchoUiMessage::WindowFocused => {
                self.state.window_is_focused = true;
                self.state.local_screen_blur_seq =
                    self.state.local_screen_blur_seq.wrapping_add(1);
                self.state.local_screen_blur_levels = None;
                self.state.sync_screen_share_preview_mode();
                let mut tasks = Vec::new();
                if let Some(raw_hwnd) = self.state.native_window_raw_id {
                    enable_windows_emoji_ime(raw_hwnd);
                    self.sync_windows_ime_caret();
                } else {
                    tasks.push(window::get_latest().then(|id_opt| match id_opt {
                        Some(id) => window::get_raw_id::<EchoUiMessage>(id)
                            .map(EchoUiMessage::WindowRawHandleReady),
                        None => Task::none(),
                    }));
                }
                if self.can_autofocus_composer() {
                    tasks.push(self.focus_composer_task());
                }
                if !tasks.is_empty() {
                    return Task::batch(tasks);
                }
            }
            EchoUiMessage::WindowUnfocused => {
                self.state.window_is_focused = false;
                self.state.sync_screen_share_preview_mode();
                if self.state.screen_capture.is_some() {
                    if let Some((w, h, rgba)) = self.state.local_screen_last_rgba.clone() {
                        self.state.local_screen_blur_seq =
                            self.state.local_screen_blur_seq.wrapping_add(1);
                        let seq = self.state.local_screen_blur_seq;
                        return Task::perform(
                            async move {
                                crate::state::build_screen_preview_blur_levels(&rgba, w, h)
                            },
                            move |levels| EchoUiMessage::LocalScreenPreviewBlurReady { seq, levels },
                        );
                    }
                }
            }
            EchoUiMessage::OsEmojiKeyCommitted(txt) => {
                if self.can_accept_composer_text() && !txt.is_empty() {
                    self.state.composer_input.push_str(&txt);
                    return self.focus_composer_at_end_task();
                }
            }
            EchoUiMessage::UnfocusedChatKeyTyped(txt) => {
                if self.can_autofocus_composer() && !txt.is_empty() {
                    self.state.composer_input.push_str(&txt);
                    return self.focus_composer_at_end_task();
                }
            }
            EchoUiMessage::SaveImageAs {
                source_path,
                suggested_name,
            } => {
                self.close_context_menu_animated();
                return Task::perform(
                    save_image_dialog(PathBuf::from(source_path), suggested_name),
                    EchoUiMessage::SaveImageFinished,
                );
            }
            EchoUiMessage::SaveImageFinished(res) => match res {
                Ok(msg) => {
                    if !msg.is_empty() {
                        self.state.status_banner = Some(msg);
                    }
                }
                Err(err) => {
                    self.state.status_banner = Some(err);
                }
            },
            EchoUiMessage::CopyImageToClipboard(path_str) => {
                self.close_context_menu_animated();
                self.copy_image_file_to_clipboard(&path_str);
            }
            EchoUiMessage::OpenExternalUrl(url_str) => {
                open_safe_external_url(&url_str);
            }
            EchoUiMessage::LinkUnfurled(url_key, card_opt) => {
                if self.state.link_previews.len() >= 150
                    && !self.state.link_previews.contains_key(&url_key)
                {
                    self.state.link_previews.clear();
                }
                self.state.link_previews.insert(url_key, card_opt);
            }
            EchoUiMessage::ComposerPasted(pasted_full_text) => {
                return self.handle_composer_pasted(pasted_full_text);
            }
            EchoUiMessage::ClipboardImageDownloaded(res) => match res {
                Ok(path) => match StagedAttachment::from_path(path) {
                    Ok(staged) => {
                        self.state.staged_attachments.push(staged);
                        self.state.status_banner = None;
                    }
                    Err(err) => {
                        self.state.status_banner = Some(err);
                    }
                },
                Err(err) => {
                    self.state.status_banner = Some(err);
                }
            },

            // ---------------- CORE WORKSPACE, ANIMATIONS & RESPONSIVE ----------------
            EchoUiMessage::SwitchWorkspacePane(pane) => {
                if !matches!(self.state.active_modal, ActiveModal::None) {
                    self.close_all_modals_animated();
                }
                if pane == ActiveWorkspacePane::Settings {
                    let monitor_on = self.state.active_settings_category == SettingsCategory::Audio;
                    self.state.audio_engine.set_mic_monitor_active(monitor_on);
                    if !monitor_on {
                        self.state.live_mic_db = -100.0;
                        self.state.live_mic_gate_open = false;
                    }
                } else {
                    self.state.audio_engine.set_mic_monitor_active(false);
                    self.state.live_mic_db = -100.0;
                    self.state.live_mic_gate_open = false;
                }
                return self.transition_to_pane(pane);
            }
            EchoUiMessage::SelectSettingsCategory(cat) => {
                self.state.active_settings_category = cat;
                let monitor_on = self.state.active_pane == ActiveWorkspacePane::Settings
                    && cat == SettingsCategory::Audio;
                self.state.audio_engine.set_mic_monitor_active(monitor_on);
                if !monitor_on {
                    self.state.live_mic_db = -100.0;
                    self.state.live_mic_gate_open = false;
                }
            }
            EchoUiMessage::SetAppLanguage(lang) => {
                if self.state.language != lang {
                    self.state.language = lang;
                    self.state.persist_audio_prefs();
                }
            }
            EchoUiMessage::SetUiScaleFactor(scale) => {
                let clamped = (scale.clamp(0.85, 1.45) * 20.0).round() / 20.0;
                if (self.state.ui_scale_factor - clamped).abs() > 0.001 {
                    self.state.ui_scale_factor = clamped;
                    self.state.persist_audio_prefs();
                }
            }
            EchoUiMessage::ToggleLeftSidebar => {
                self.state.left_sidebar_open = !self.state.left_sidebar_open;
                self.state
                    .sidebar_spring
                    .set_target(if self.state.left_sidebar_open { 1.0 } else { 0.0 });
                self.state.last_animation_instant = None;
                self.state.sync_mosaic_tile_targets();
            }
            EchoUiMessage::WindowResized(width, height) => {
                let was_overlay = self.state.responsive().overlay_sidebar;
                self.state.window_width = width;
                self.state.window_height = height;
                // Snap responsive dimensions immediately during live drag-resize so layout & mosaic
                // slots stay locked to the actual window frame without trailing lag.
                self.state.smooth_window_w.set_immediate(width);
                self.state.smooth_window_h.set_immediate(height);
                // Do NOT reset `last_animation_instant` while springs are actively stepping;
                // resetting it on every resize event collapses `dt` to 2.7 ms and stalls animations!
                if self.state.last_animation_instant.is_none() {
                    self.state.last_animation_instant = Some(Instant::now());
                }
                self.state.viewport.viewport_height_px = (height - 220.0).max(240.0);
                self.state.last_composer_rect = None;
                self.state.last_mosaic_stage_rect = None;
                self.state.sending_flight = None;
                self.sync_windows_ime_caret();
                let is_now_overlay = crate::responsive::ResponsiveMetrics::compute(
                    width,
                    height,
                    self.state.sidebar_spring.value(),
                )
                .overlay_sidebar;
                if !was_overlay && is_now_overlay && self.state.left_sidebar_open {
                    self.state.left_sidebar_open = false;
                    self.state.sidebar_spring.set_target(0.0);
                }
                self.state.sync_mosaic_tile_targets();

                let mut tasks = Vec::new();
                // Keep fullscreen stream zoom-out target & PiP corner synced to the NEW window size!
                if self.state.call_fullscreen_video.is_some() {
                    if !self.state.call_pip.dragging {
                        self.state.call_pip.initialized = false;
                    }
                    let fs_seq = self.state.call_fs_open_seq;
                    tasks.push(
                        container::visible_bounds(self.state.call_mosaic_stage_id.clone())
                            .map(move |r| EchoUiMessage::CallFullscreenStageBoundsReady(fs_seq, r)),
                    );
                }
                // Keep fullscreen image lightbox zoom-out target synced to the NEW window size!
                if let Some(ref lb) = self.state.image_lightbox {
                    if let Some(ref mid) = lb.source_msg_id {
                        let lb_seq = self.state.lightbox_open_seq;
                        tasks.push(
                            container::visible_bounds(ImageLightboxState::container_id_for(mid))
                                .map(move |r| EchoUiMessage::LightboxOriginBoundsReady(lb_seq, r)),
                        );
                    }
                }
                // Keep any open hero-morph modal's return destination synced to the NEW window size!
                if !matches!(self.state.active_modal, ActiveModal::None) {
                    let source_id_opt = match self.state.modal_origin.source {
                        ModalSourceKind::MyProfileAvatar => {
                            Some(self.state.my_profile_btn_id.clone())
                        }
                        ModalSourceKind::NewChatButton => Some(self.state.new_chat_btn_id.clone()),
                        ModalSourceKind::ChatHeaderTitle => {
                            Some(self.state.chat_header_title_id.clone())
                        }
                        ModalSourceKind::CallHeaderTitle => {
                            Some(self.state.call_header_title_id.clone())
                        }
                        ModalSourceKind::FriendListUser => self
                            .state
                            .active_friend_morph
                            .as_ref()
                            .map(FriendMorphSource::container_id),
                        ModalSourceKind::GroupMemberRow
                        | ModalSourceKind::ExternalContact
                        | ModalSourceKind::None => None,
                    };
                    if let Some(cid) = source_id_opt {
                        tasks.push(
                            container::visible_bounds(cid)
                                .map(EchoUiMessage::ModalOriginBoundsRefreshed),
                        );
                    }
                }
                if self.state.nested_user_modal.is_some() {
                    if let Some(ref m) = self.state.nested_member_morph {
                        tasks.push(
                            container::visible_bounds(m.container_id())
                                .map(EchoUiMessage::NestedModalOriginBoundsRefreshed),
                        );
                    }
                }
                if !tasks.is_empty() {
                    return Task::batch(tasks);
                }
            }
            EchoUiMessage::AnimationFrame(now_inst) => {
                let dt = self
                    .state
                    .last_animation_instant
                    .map_or(1.0 / 360.0, |prev| {
                        now_inst
                            .saturating_duration_since(prev)
                            .as_secs_f32()
                            .clamp(0.000_05, 0.033_3)
                    });
                self.state.last_animation_instant = Some(now_inst);
                self.state.sidebar_spring.step(dt);
                self.state.inspector_spring.step(dt);
                self.state.modal_spring.step(dt);
                if self.state.modal_closing
                    && (self.state.modal_spring.value() <= 0.002
                        || self.state.modal_spring.is_at_rest())
                {
                    self.state.active_modal = ActiveModal::None;
                    self.state.modal_closing = false;
                    self.state.modal_blur_levels = None;
                    self.state.hidden_morph_source = ModalSourceKind::None;
                    self.state.active_friend_morph = None;
                    self.state.modal_spring = DampedSpring::new(0.0, SpringConfig::HERO_MORPH);
                }
                self.state.nested_modal_spring.step(dt);
                if self.state.nested_modal_closing
                    && (self.state.nested_modal_spring.value() <= 0.002
                        || self.state.nested_modal_spring.is_at_rest())
                {
                    self.state.nested_user_modal = None;
                    self.state.nested_modal_closing = false;
                    self.state.nested_modal_blur_levels = None;
                    self.state.nested_member_hidden = false;
                    self.state.nested_member_morph = None;
                    self.state.modal_show_calendar = false;
                    self.state.nested_modal_spring =
                        DampedSpring::new(0.0, SpringConfig::HERO_MORPH);
                }
                self.state.lightbox_spring.step(dt);
                self.state.lightbox_banner_spring.step(dt);
                self.state.lightbox_top_chevron_spring.step(dt);
                if self.state.lightbox_closing
                    && (self.state.lightbox_spring.value() <= 0.004
                        || self.state.lightbox_spring.is_at_rest())
                {
                    self.state.image_lightbox = None;
                    self.state.lightbox_closing = false;
                    self.state.lightbox_banner_visible = true;
                    self.state.lightbox_top_hover = false;
                    self.state.lightbox_spring = DampedSpring::new(0.0, SpringConfig::HERO_MORPH);
                    self.state.lightbox_banner_spring =
                        DampedSpring::new(0.0, SpringConfig::EDGE_BOUNCE);
                    self.state.lightbox_top_chevron_spring =
                        DampedSpring::new(0.0, SpringConfig::EDGE_BOUNCE);
                }
                self.state.reply_banner_spring.step(dt);
                if self.state.reply_target_id.is_none()
                    && self.state.reply_banner_spring.value() <= 0.02
                {
                    self.state.reply_banner_snapshot = None;
                    self.state.reply_banner_spring =
                        DampedSpring::new(0.0, SpringConfig::MODAL_POP);
                }
                self.state.nav_pill_spring.step(dt);
                self.state.nav_pill_alpha_spring.step(dt);
                self.state.call_pill_shift_spring.step(dt);
                self.state.call_pill_drop_spring.step(dt);
                self.state.call_fs_banner_spring.step(dt);
                self.state.call_fs_zoom_spring.step(dt);
                if self.state.call_fs_closing
                    && (self.state.call_fs_zoom_spring.value() <= 0.004
                        || self.state.call_fs_zoom_spring.is_at_rest())
                {
                    self.state.call_fullscreen_video = None;
                    self.state.call_fs_closing = false;
                    self.state.call_fs_origin_rect = None;
                    self.state.call_fullscreen_zoom = 1.0;
                    self.state.call_fullscreen_pan_x = 0.0;
                    self.state.call_fullscreen_pan_y = 0.0;
                    self.state.call_fs_banner_visible = true;
                    self.state.call_fs_banner_spring =
                        DampedSpring::new(1.0, SpringConfig::EDGE_BOUNCE);
                    self.state.call_fs_zoom_spring =
                        DampedSpring::new(0.0, SpringConfig::HERO_MORPH);
                    self.state.call_pip.reset();
                    self.state.sync_screen_share_preview_mode();
                    self.state.sync_remote_decoder_resolutions();
                }
                self.state.call_fs_top_chevron_spring.step(dt);
                self.state.call_dock_spring.step(dt);
                self.state.call_dock_chevron_spring.step(dt);
                self.state.smooth_window_w.step(dt);
                self.state.smooth_window_h.step(dt);
                self.state.call_mode_switch_spring.step(dt);
                self.state.monitor_switch_spring.step(dt);
                self.state.spatial_panel_spring.step(dt);
                self.state.call_dropdown_spring.step(dt);
                if self.state.call_dropdown_closing
                    && (self.state.call_dropdown_spring.value() <= 0.015
                        || self.state.call_dropdown_spring.is_at_rest())
                {
                    self.state.call_dropdown_visual = ActiveCallDropdown::None;
                    self.state.call_dropdown_closing = false;
                    self.state.call_dropdown_origin = None;
                    self.state.call_dropdown_spring =
                        DampedSpring::new(0.0, SpringConfig::DROPDOWN_MORPH);
                }
                self.state.emoji_picker_spring.step(dt);
                if self.state.emoji_picker_closing
                    && (self.state.emoji_picker_spring.value() <= 0.015
                        || self.state.emoji_picker_spring.is_at_rest())
                {
                    self.state.emoji_picker_open = false;
                    self.state.emoji_picker_closing = false;
                    self.state.emoji_picker_origin = None;
                    self.state.emoji_search_query.clear();
                    self.state.emoji_picker_spring =
                        DampedSpring::new(0.0, SpringConfig::DROPDOWN_MORPH);
                }
                self.state.context_menu_spring.step(dt);
                if self.state.context_menu_closing
                    && (self.state.context_menu_spring.value() <= 0.015
                        || self.state.context_menu_spring.is_at_rest())
                {
                    self.state.context_menu_visual = None;
                    self.state.context_menu_closing = false;
                    self.state.context_menu_origin = None;
                    self.state.context_menu_spring =
                        DampedSpring::new(0.0, SpringConfig::DROPDOWN_MORPH);
                }
                for tile in self.state.remote_screen_tiles.values_mut() {
                    tile.watch_spring.step(dt);
                }
                self.state.chat_msg_search_spring.step(dt);
                if self.state.call_fullscreen_video.is_some() && !self.state.call_pip.dragging {
                    self.state.call_pip.spring_x.step(dt);
                    self.state.call_pip.spring_y.step(dt);
                }
                if self.state.active_pane == ActiveWorkspacePane::SpatialRoom3D {
                    let levels = &self.state.speaking_levels;
                    for (uid, anim) in &mut self.state.call_tile_anims {
                        let is_speaking = levels.get(uid).copied().unwrap_or(0.0) > 0.08;
                        anim.step(dt, is_speaking);
                    }
                }
                let mut pane_slide_just_finished = false;
                self.state.pane_slide_spring.step(dt);
                if self.state.pane_slide_spring.is_at_rest()
                    && self.state.pane_slide_snapshot.is_some()
                {
                    self.state.pane_slide_snapshot = None;
                    pane_slide_just_finished = true;
                }
                self.state.chat_slide_spring.step(dt);
                if self.state.chat_slide_spring.is_at_rest()
                    && self.state.chat_slide_snapshot.is_some()
                {
                    self.state.chat_slide_snapshot = None;
                }
                self.state.calendar_slide_spring.step(dt);
                if self.state.calendar_slide_spring.is_at_rest()
                    && self.state.calendar_slide_snapshot.is_some()
                {
                    self.state.calendar_slide_snapshot = None;
                }
                if let Some(flight) = self.state.sending_flight.as_mut() {
                    if flight.bounds_ready {
                        flight.spring.step(dt);
                        if flight.spring.is_at_rest() {
                            self.state.sending_flight = None;
                        }
                    }
                }
                if !self.state.any_spring_active() {
                    self.state.last_animation_instant = None;
                }
                if pane_slide_just_finished
                    && self.state.active_pane == ActiveWorkspacePane::ChatFeed
                {
                    return self.focus_composer_at_end_task();
                }
            }
            EchoUiMessage::ClockTick => {
                self.refresh_live_clock_and_calendar_rollover();
                if self.state.is_authenticated {
                    return self.spawn_sync_workspace();
                }
            }
            EchoUiMessage::ChatFeedScrolled(offset_y, max_y) => {
                let new_y = offset_y.max(0.0);
                let clamped_max = max_y.max(0.0);
                self.state.viewport.scroll_offset_px = new_y;
                self.state.chat_scroll_max_y = clamped_max;
                // If the user manually scrolls upward away from the bottom while a message is
                // mid-flight, settle it cleanly into the scrollable rather than landing at a stale Y.
                if let Some(flight) = self.state.sending_flight.as_ref() {
                    if flight.bounds_ready
                        && flight.spring.value() > 0.05
                        && clamped_max > 4.0
                        && new_y < clamped_max - 4.0
                    {
                        self.state.sending_flight = None;
                    }
                }
                // Automatic lazy history pagination: when the user scrolls near the top of the
                // chat feed, seamlessly fetch the next 60 older messages from the server!
                if clamped_max > 60.0
                    && new_y <= 140.0
                    && self.state.active_cluster_filter.is_none()
                    && self.state.chat_msg_search_query.trim().is_empty()
                    && self.state.loading_older_conv.is_none()
                {
                    let conv_id = self.state.active_conversacion_id.clone();
                    if self
                        .state
                        .has_more_older_by_conv
                        .get(&conv_id)
                        .copied()
                        .unwrap_or(false)
                    {
                        return self.spawn_load_older_messages(conv_id);
                    }
                }
            }
            EchoUiMessage::StartChatAutoScroll(origin) => {
                if self.state.chat_autoscroll_active {
                    self.state.chat_autoscroll_active = false;
                    self.state.chat_autoscroll_origin = None;
                    self.state.chat_autoscroll_cursor = None;
                    self.state.chat_autoscroll_last_tick = None;
                } else if self.state.is_authenticated
                    && self.state.active_pane == ActiveWorkspacePane::ChatFeed
                    && matches!(self.state.active_modal, ActiveModal::None)
                    && self.state.active_context_menu.is_none()
                    && self.state.image_lightbox.is_none()
                    && self.state.call_fullscreen_video.is_none()
                {
                    self.state.chat_autoscroll_active = true;
                    self.state.chat_autoscroll_origin = Some(origin);
                    self.state.chat_autoscroll_cursor = Some(origin);
                    self.state.chat_autoscroll_last_tick = None;
                }
            }
            EchoUiMessage::ChatAutoScrollCursorMoved(pos) => {
                if self.state.chat_autoscroll_active {
                    if self.state.chat_autoscroll_origin.is_none() {
                        self.state.chat_autoscroll_origin = Some(pos);
                    }
                    self.state.chat_autoscroll_cursor = Some(pos);
                }
            }
            EchoUiMessage::ChatAutoScrollTick(now_inst) => {
                if !self.state.chat_autoscroll_active {
                    return Task::none();
                }
                let dt = self
                    .state
                    .chat_autoscroll_last_tick
                    .map_or(1.0 / 360.0, |prev| {
                        now_inst
                            .saturating_duration_since(prev)
                            .as_secs_f32()
                            .clamp(0.000_05, 0.05)
                    });
                self.state.chat_autoscroll_last_tick = Some(now_inst);

                if let (Some(origin), Some(cursor)) = (
                    self.state.chat_autoscroll_origin,
                    self.state.chat_autoscroll_cursor,
                ) {
                    let dy = cursor.y - origin.y;
                    let deadzone = 8.0_f32;
                    if dy.abs() > deadzone {
                        let mag = dy.abs() - deadzone;
                        // Smooth browser-like progressive speed: gentle near anchor, swift further away
                        let speed_px_per_sec = (mag * 3.8 + mag.powf(1.45) * 1.15).min(4500.0);
                        let delta = dy.signum() * speed_px_per_sec * dt;
                        if delta.abs() > 0.05 {
                            // `scroll_by` applies a relative delta directly inside Iced's authoritative
                            // Scrollable state (clamped safely within `[0, max_scroll]`) — ZERO teleport,
                            // ZERO stale offset after `snap_to(END)`, and ZERO jump to top at bottom!
                            return scrollable::scroll_by(
                                self.state.chat_scroll_id.clone(),
                                scrollable::AbsoluteOffset { x: 0.0, y: delta },
                            );
                        }
                    }
                }
            }
            EchoUiMessage::CancelChatAutoScroll => {
                self.state.chat_autoscroll_active = false;
                self.state.chat_autoscroll_origin = None;
                self.state.chat_autoscroll_cursor = None;
                self.state.chat_autoscroll_last_tick = None;
            }
            EchoUiMessage::SetModalCalendarView(show) => {
                self.state.modal_show_calendar = show;
                if show {
                    return self.spawn_sync_workspace();
                }
            }
            EchoUiMessage::NavigateModalCalendarMonth(delta) => {
                let total_months = self.state.modal_cal_year * 12
                    + i32::try_from(self.state.modal_cal_month).unwrap_or(11)
                    - 1
                    + delta;
                self.state.modal_cal_year = total_months.div_euclid(12);
                self.state.modal_cal_month =
                    u32::try_from(total_months.rem_euclid(12) + 1).unwrap_or(11);
                self.state.modal_cal_day = 1;
            }
            EchoUiMessage::SelectModalCalendarDay(day) => {
                self.state.modal_cal_day = day;
            }
            EchoUiMessage::CloseModal => {
                if self.state.chat_autoscroll_active {
                    self.state.chat_autoscroll_active = false;
                    self.state.chat_autoscroll_origin = None;
                    self.state.chat_autoscroll_cursor = None;
                    self.state.chat_autoscroll_last_tick = None;
                    return Task::none();
                }
                if self.state.is_recording_voice {
                    self.state.audio_engine.cancel_voice_note_recording();
                    self.state.is_recording_voice = false;
                    self.state.voice_record_elapsed_secs = 0.0;
                    self.state.voice_record_bars.clear();
                } else if self.state.active_context_menu.is_some()
                    || (self.state.context_menu_visual.is_some()
                        && !self.state.context_menu_closing)
                {
                    self.close_context_menu_animated();
                } else if let Some(ref lb) = self.state.image_lightbox {
                    if !self.state.lightbox_closing {
                        let source_mid = lb.source_msg_id.clone();
                        let lb_seq = self.state.lightbox_open_seq;
                        self.state.lightbox_closing = true;
                        self.state.lightbox_spring.set_target(0.0);
                        self.state
                            .lightbox_banner_spring
                            .set_config(SpringConfig::SIDEBAR_GLIDE);
                        self.state.lightbox_banner_spring.set_target(0.0);
                        self.state.lightbox_top_hover = false;
                        self.state.lightbox_top_chevron_spring.set_target(0.0);
                        self.state.last_animation_instant = None;
                        if let Some(mid) = source_mid {
                            return Task::batch([
                                container::visible_bounds(ImageLightboxState::container_id_for(
                                    &mid,
                                ))
                                .map(move |r| EchoUiMessage::LightboxOriginBoundsReady(lb_seq, r)),
                                self.focus_composer_task(),
                            ]);
                        }
                    }
                } else if self.state.active_call_dropdown != ActiveCallDropdown::None {
                    self.close_call_dropdown_animated();
                } else if self.state.call_fullscreen_video.is_some() {
                    if self.state.call_os_fullscreen {
                        // First Escape exits True OS Monitor Fullscreen cleanly and restores the compact banner
                        self.state.call_fs_banner_visible = true;
                        self.state
                            .call_fs_banner_spring
                            .set_config(SpringConfig::EDGE_BOUNCE);
                        self.state.call_fs_banner_spring.set_target(1.0);
                        self.state.call_fs_top_hover = false;
                        self.state
                            .call_fs_top_chevron_spring
                            .set_config(SpringConfig::SIDEBAR_GLIDE);
                        self.state.call_fs_top_chevron_spring.set_target(0.0);
                        self.state.last_animation_instant = None;
                        return self.exit_call_os_fullscreen_task();
                    }
                    if !self.state.call_fs_closing {
                        self.state.call_fs_closing = true;
                        self.state.call_fs_zoom_spring.set_target(0.0);
                        self.state
                            .call_fs_banner_spring
                            .set_config(SpringConfig::SIDEBAR_GLIDE);
                        self.state.call_fs_banner_spring.set_target(0.0);
                        self.state.call_fs_top_hover = false;
                        self.state.call_fs_top_chevron_spring.set_target(0.0);
                        self.state.last_animation_instant = None;
                    }
                } else if self.state.emoji_picker_open && !self.state.emoji_picker_closing {
                    self.close_emoji_picker_animated();
                } else if self.state.chat_msg_search_open {
                    self.state.chat_msg_search_open = false;
                    self.state.chat_msg_search_query.clear();
                    self.state.chat_msg_search_spring.set_target(0.0);
                    self.state.last_animation_instant = None;
                } else {
                    self.close_modal_animated();
                }
                self.state.status_banner = None;
                return self.focus_composer_task();
            }
            EchoUiMessage::OpenContextMenu(target) => {
                let mut load_task = Task::none();
                if let ContextMenuTarget::Conversation(ref cid) = target {
                    if self.state.active_conversacion_id != *cid {
                        self.state.active_conversacion_id = cid.clone();
                        load_task = self.spawn_load_active_conversation();
                    }
                }
                self.state.context_menu_seq = self.state.context_menu_seq.wrapping_add(1);
                let seq = self.state.context_menu_seq;
                let measure_id = match &target {
                    ContextMenuTarget::Conversation(cid) => {
                        Some(container::Id::new(format!("conv_card_{cid}")))
                    }
                    ContextMenuTarget::Message(mid) => {
                        Some(container::Id::new(format!("msg_bubble_{mid}")))
                    }
                    _ => None,
                };
                if let Some(id) = measure_id {
                    let t_clone = target;
                    let bounds_task = container::visible_bounds(id).map(move |rect| {
                        EchoUiMessage::ContextMenuBoundsReady(seq, t_clone.clone(), rect)
                    });
                    return Task::batch([load_task, bounds_task]);
                }
                let cx = f32::from_bits(LAST_CURSOR_X_BITS.load(Ordering::Relaxed));
                let cy = f32::from_bits(LAST_CURSOR_Y_BITS.load(Ordering::Relaxed));
                let origin = ModalOriginRect {
                    x: (cx - 6.0).max(8.0),
                    y: (cy - 6.0).max(8.0),
                    width: 12.0,
                    height: 12.0,
                    radius: 12.0,
                    source: ModalSourceKind::None,
                };
                self.open_context_menu_with_origin(target, origin);
                return load_task;
            }
            EchoUiMessage::ContextMenuBoundsReady(seq, target, rect_opt) => {
                if seq != self.state.context_menu_seq {
                    return Task::none();
                }
                let origin = if let Some(r) = rect_opt {
                    ModalOriginRect {
                        x: r.x,
                        y: r.y,
                        width: r.width,
                        height: r.height,
                        radius: 14.0,
                        source: ModalSourceKind::None,
                    }
                } else {
                    let cx = f32::from_bits(LAST_CURSOR_X_BITS.load(Ordering::Relaxed));
                    let cy = f32::from_bits(LAST_CURSOR_Y_BITS.load(Ordering::Relaxed));
                    ModalOriginRect {
                        x: (cx - 12.0).max(8.0),
                        y: (cy - 12.0).max(8.0),
                        width: 24.0,
                        height: 24.0,
                        radius: 12.0,
                        source: ModalSourceKind::None,
                    }
                };
                self.open_context_menu_with_origin(target, origin);
            }
            EchoUiMessage::CloseContextMenu => {
                self.close_context_menu_animated();
            }
            EchoUiMessage::WatchRemoteScreen(uid) => {
                let entry = self.state.ensure_remote_screen_tile(&uid);
                entry.is_watching = true;
                entry.watch_spring.set_target(1.0);
                entry.last_bootstrap_pli_at = Some(Instant::now());
                let saved_vol = entry.audio_volume_pct;
                let saved_muted = entry.audio_muted;
                self.state
                    .audio_engine
                    .set_remote_screen_audio_volume(&uid, saved_vol);
                self.state
                    .audio_engine
                    .set_remote_screen_audio_muted(&uid, saved_muted);
                self.state.last_animation_instant = None;
                if let Some(ref p2p) = self.state.p2p {
                    p2p.set_watching_remote_screen(&uid, true);
                    p2p.send_screen_pli(&uid, 0);
                }
                self.close_context_menu_animated();
                self.state.sync_remote_decoder_resolutions();
            }
            EchoUiMessage::UnwatchRemoteScreen(uid) => {
                if let Some(entry) = self.state.remote_screen_tiles.get_mut(&uid) {
                    entry.is_watching = false;
                    entry.watch_spring.set_target(0.0);
                    entry.last_bootstrap_pli_at = None;
                }
                self.state.last_animation_instant = None;
                self.state.remote_screen_frames.remove(&uid);
                self.state.remote_video_decoder.reset_screen_stream(&uid);
                self.state.audio_engine.clear_remote_screen_audio(&uid);
                if let Some(ref p2p) = self.state.p2p {
                    p2p.set_watching_remote_screen(&uid, false);
                }
                self.close_context_menu_animated();
                if matches!(
                    &self.state.call_fullscreen_video,
                    Some(crate::state::CallFullscreenTarget::RemoteScreen(cur)) if cur == &uid
                ) {
                    self.state.call_fullscreen_video = None;
                    self.state.call_pip.reset();
                    self.state.sync_remote_decoder_resolutions();
                    return self.exit_call_os_fullscreen_task();
                }
                self.state.sync_remote_decoder_resolutions();
            }
            EchoUiMessage::ToggleRemoteScreenAudioMute(uid) => {
                let entry = self.state.ensure_remote_screen_tile(&uid);
                entry.audio_muted = !entry.audio_muted;
                let muted = entry.audio_muted;
                self.state
                    .peer_audio_prefs
                    .entry(uid.clone())
                    .or_default()
                    .stream_muted = muted;
                self.state
                    .audio_engine
                    .set_remote_screen_audio_muted(&uid, muted);
                self.state.persist_audio_prefs();
            }
            EchoUiMessage::SetRemoteScreenAudioVolume {
                user_id,
                volume_pct,
            } => {
                let clamped = volume_pct.clamp(0.0, 200.0);
                let (unmuted_now, final_muted) = {
                    let entry = self.state.ensure_remote_screen_tile(&user_id);
                    entry.audio_volume_pct = clamped;
                    let mut unmuted = false;
                    if clamped > 0.5 && entry.audio_muted {
                        entry.audio_muted = false;
                        unmuted = true;
                    }
                    (unmuted, entry.audio_muted)
                };
                if unmuted_now {
                    self.state
                        .audio_engine
                        .set_remote_screen_audio_muted(&user_id, false);
                }
                let pref = self.state.peer_audio_prefs.entry(user_id.clone()).or_default();
                pref.stream_volume_pct = clamped;
                pref.stream_muted = final_muted;
                self.state
                    .audio_engine
                    .set_remote_screen_audio_volume(&user_id, clamped);
                self.state.persist_audio_prefs();
            }
            EchoUiMessage::RemoteScreenPreviewBlurReady {
                user_id,
                seq,
                levels,
            } => {
                if let Some(tile) = self.state.remote_screen_tiles.get_mut(&user_id) {
                    if tile.preview_seq == seq {
                        tile.preview_blur_levels = levels;
                    }
                }
            }
            EchoUiMessage::LocalScreenPreviewBlurReady { seq, levels } => {
                if self.state.local_screen_blur_seq == seq && !self.state.window_is_focused {
                    self.state.local_screen_blur_levels = levels;
                }
            }
            other => {
                return self.update_workspace_actions(other);
            }
        }
        Task::none()
    }

    /// Subscribes to keyboard shortcuts, Windows `Win + .` OS emoji input, window focus/resizes,
    /// clock ticks, VSync animation frames, and adaptive real-time WS/P2P/video polling.
    pub fn subscription(&self) -> Subscription<EchoUiMessage> {
        let input_sub = event::listen_with(|ev, status, _id| match ev {
            iced::Event::Window(window::Event::Focused) => Some(EchoUiMessage::WindowFocused),
            iced::Event::Window(window::Event::Unfocused) => Some(EchoUiMessage::WindowUnfocused),
            iced::Event::Mouse(mouse::Event::CursorMoved { position }) => {
                LAST_CURSOR_X_BITS.store(position.x.to_bits(), Ordering::Relaxed);
                LAST_CURSOR_Y_BITS.store(position.y.to_bits(), Ordering::Relaxed);
                None
            }
            iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Middle))
                if status == event::Status::Ignored =>
            {
                let origin = iced::Point::new(
                    f32::from_bits(LAST_CURSOR_X_BITS.load(Ordering::Relaxed)),
                    f32::from_bits(LAST_CURSOR_Y_BITS.load(Ordering::Relaxed)),
                );
                Some(EchoUiMessage::StartChatAutoScroll(origin))
            }
            iced::Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                modifiers,
                text,
                ..
            }) => {
                if key == keyboard::Key::Named(keyboard::key::Named::Escape) {
                    return Some(EchoUiMessage::CloseModal);
                }
                if modifiers.command() {
                    if let keyboard::Key::Character(ref c) = key {
                        if c.eq_ignore_ascii_case("r") && !modifiers.alt() && !modifiers.shift() {
                            return Some(EchoUiMessage::RestartApplication);
                        }
                        if c.eq_ignore_ascii_case("v") && status == event::Status::Ignored {
                            return Some(EchoUiMessage::HandleCtrlVPaste);
                        }
                        if c == "." {
                            return Some(EchoUiMessage::ToggleEmojiPicker);
                        }
                    }
                    return None;
                }
                if !modifiers.alt() {
                    if let Some(txt) = text {
                        let s = txt.as_str();
                        if contains_emoji_or_symbol(s) {
                            if status == event::Status::Ignored {
                                return Some(EchoUiMessage::OsEmojiKeyCommitted(s.to_owned()));
                            }
                            // `iced::widget::text_input` only inserts the first char of `text`
                            // when capturing a key event, dropping variation selectors / ZWJ tails.
                            let mut chars = s.chars();
                            let _ = chars.next();
                            let remainder = chars.as_str();
                            if !remainder.is_empty() {
                                return Some(EchoUiMessage::OsEmojiKeyCommitted(
                                    remainder.to_owned(),
                                ));
                            }
                        } else if status == event::Status::Ignored
                            && !s.is_empty()
                            && !s.chars().any(char::is_control)
                        {
                            return Some(EchoUiMessage::UnfocusedChatKeyTyped(s.to_owned()));
                        }
                    }
                }
                None
            }
            _ => None,
        });

        let open_sub = window::open_events().map(EchoUiMessage::WindowOpened);

        let resize_sub = window::resize_events()
            .map(|(_id, size)| EchoUiMessage::WindowResized(size.width, size.height));

        let clock_sub =
            iced::time::every(CLOCK_REFRESH_INTERVAL).map(|_| EchoUiMessage::ClockTick);

        let update_check_sub = iced::time::every(UPDATE_CHECK_INTERVAL)
            .map(|_| EchoUiMessage::CheckForUpdates { manual: false });

        let mut subs = vec![input_sub, open_sub, resize_sub, clock_sub, update_check_sub];

        if matches!(self.state.update_state, AppUpdateState::Installing { .. }) {
            subs.push(
                iced::time::every(Duration::from_millis(60))
                    .map(|_| EchoUiMessage::UpdateProgressTick),
            );
        }

        if self.state.any_spring_active() {
            if self.state.window_is_focused {
                subs.push(window::frames().map(EchoUiMessage::AnimationFrame));
            } else {
                // While unfocused (e.g. Echo visible on a 2nd monitor during a call), drive
                // spring updates at a calm 30 Hz instead of rapidly toggling `window::frames()`
                // on/off whenever speaking indicators animate — eliminating DWM/FreeSync flicker!
                subs.push(
                    iced::time::every(Duration::from_millis(33))
                        .map(EchoUiMessage::AnimationFrame),
                );
            }
        }

        if self.state.chat_autoscroll_active {
            subs.push(window::frames().map(EchoUiMessage::ChatAutoScrollTick));
        }

        if self.state.active_pane == ActiveWorkspacePane::Settings
            && self.state.active_settings_category == SettingsCategory::Audio
        {
            subs.push(
                iced::time::every(Duration::from_millis(33)).map(|_| EchoUiMessage::MicMeterTick),
            );
        }

        // Live 1-second UI tick for call duration, timeout countdowns, 2FA code timer,
        // and real-time midnight calendar rollover (`23:59 -> 00:00`).
        if self.state.auth_challenge.is_some()
            || matches!(self.state.call_phase, CallSessionPhase::Active { .. })
            || self.state.pending_screen_reconfig_at.is_some()
            || !self.state.active_timeouts.is_empty()
            || (self.state.is_authenticated
                && (self.state.active_pane == ActiveWorkspacePane::SocialCalendar
                    || self.state.modal_show_calendar))
        {
            subs.push(
                iced::time::every(Duration::from_secs(1)).map(|_| EchoUiMessage::MediaUiTick),
            );
        }

        if self.state.is_authenticated {
            let video_ui_visible = self.state.window_is_focused
                && (self.state.call_fullscreen_video.is_some()
                    || self.state.active_pane == ActiveWorkspacePane::SpatialRoom3D);
            let live_video_active = video_ui_visible
                && (self.state.screen_capture.is_some()
                    || self.state.webcam_capture.is_some()
                    || !self.state.remote_screen_frames.is_empty()
                    || !self.state.remote_webcam_frames.is_empty());

            if live_video_active {
                // Native monitor-synchronized video refresh (`window::frames()`) ONLY while Echo
                // is focused & displaying live video: eliminates Windows 15.6 ms timer quantization
                // so 120 FPS screen shares present at full native 120/144/240 Hz smoothly!
                subs.push(window::frames().map(|_| EchoUiMessage::PollRealtimeTick));
            } else {
                let poll_dur = if matches!(self.state.call_phase, CallSessionPhase::Idle) {
                    if self.state.window_is_focused {
                        IDLE_WS_POLL_INTERVAL
                    } else {
                        UNFOCUSED_IDLE_WS_POLL_INTERVAL
                    }
                } else {
                    CALL_POLL_INTERVAL
                };
                subs.push(iced::time::every(poll_dur).map(|_| EchoUiMessage::PollRealtimeTick));
            }

            let has_active_gif = !self.state.gif_animations.is_empty()
                && (self
                    .state
                    .image_lightbox
                    .as_ref()
                    .is_some_and(|lb| lb.format_label == "GIF")
                    || (self.state.active_pane == ActiveWorkspacePane::ChatFeed
                        && self.state.mensajes.iter().any(|m| {
                            m.parsed_attachment().is_some_and(|a| {
                                a.format_label() == "GIF"
                                    && self
                                        .state
                                        .attachment_cache
                                        .get(&a.file_path)
                                        .is_some_and(|p| {
                                            self.state
                                                .gif_animations
                                                .get(&p.display().to_string())
                                                .is_some_and(Option::is_some)
                                        })
                            })
                        })));
            let need_media_tick = self.state.window_is_focused
                && (self.state.is_recording_voice
                    || self
                        .state
                        .active_voice_playback
                        .as_ref()
                        .is_some_and(|p| p.is_playing)
                    || self.state.highlighted_message.is_some()
                    || has_active_gif);
            if need_media_tick {
                subs.push(
                    iced::time::every(Duration::from_millis(33)).map(|_| EchoUiMessage::MediaUiTick),
                );
            }
        }

        Subscription::batch(subs)
    }

    /// Renders either the Login/Registration screen or the full Responsive Floating-Island Workspace
    /// layered with modals, right-click context menus, incoming/outgoing call overlays, and status toasts.
    #[must_use]
    pub fn view(&self) -> Element<'_, EchoUiMessage> {
        if !self.state.is_authenticated {
            let mut auth_layers = vec![render_auth_screen(&self.state)];
            if let Some(update_ov) = render_update_overlay(&self.state) {
                auth_layers.push(update_ov);
            }
            if let Some(nat_ov) = render_nat_conflict_overlay(&self.state) {
                auth_layers.push(nat_ov);
            }
            return stack(auth_layers)
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
        }

        let metrics = self.state.responsive();
        let sidebar_t = self.state.sidebar_spring.value().clamp(0.0, 1.0);
        let animated_sidebar_w = metrics.sidebar_target_width * sidebar_t;

        let top_nav = render_top_nav_island(&self.state);
        let right_main_island_raw = match self.state.active_pane {
            ActiveWorkspacePane::ChatFeed => render_chat_workspace(&self.state),
            ActiveWorkspacePane::FriendsAndRequests => render_friends_view(&self.state),
            ActiveWorkspacePane::SpatialRoom3D => render_spatial_room_view(&self.state),
            ActiveWorkspacePane::SocialCalendar => render_calendar_view(&self.state),
            ActiveWorkspacePane::Settings => render_settings_view(&self.state),
        };

        // Apply horizontal top-tab slide transitions EXCLUSIVELY to the right panel so the left
        // conversation sidebar ("Mensajes") and top floating pills remain completely stationary.
        let pane_slide_progress = self.state.pane_slide_spring.value().clamp(0.0, 1.0);
        let right_main_island: Element<'_, EchoUiMessage> = container(slide_transition(
            right_main_island_raw,
            self.state.pane_slide_snapshot.clone(),
            pane_slide_progress,
            SlideAxis::Horizontal,
            self.state.pane_slide_dir,
        ))
        .id(self.state.workspace_body_id.clone())
        .width(Length::Fill)
        .height(Length::Fill)
        .into();

        let workspace_body: Element<'_, EchoUiMessage> = if metrics.overlay_sidebar {
            if animated_sidebar_w > 1.0 {
                let drawer_sidebar =
                    render_sidebar(&self.state, animated_sidebar_w, metrics.sidebar_target_width);
                let scrim = mouse_area(
                    container(Space::new(Length::Fill, Length::Fill))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .style(sidebar_drawer_scrim_style(0.55 * sidebar_t)),
                )
                .on_press(EchoUiMessage::ToggleLeftSidebar);

                let drawer_overlay = row![drawer_sidebar, Space::with_width(Length::Fill)]
                    .width(Length::Fill)
                    .height(Length::Fill);

                stack![right_main_island, scrim, drawer_overlay]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into()
            } else {
                right_main_island
            }
        } else {
            let mut two_islands_row = row![].width(Length::Fill).height(Length::Fill);
            if animated_sidebar_w > 1.0 {
                let left_sidebar_island =
                    render_sidebar(&self.state, animated_sidebar_w, metrics.sidebar_target_width);
                let animated_gap = metrics.island_gap * sidebar_t;
                two_islands_row = two_islands_row
                    .push(left_sidebar_island)
                    .push(Space::with_width(Length::Fixed(animated_gap)));
            }
            two_islands_row = two_islands_row.push(right_main_island);
            two_islands_row.into()
        };

        let inner_column = column![top_nav, workspace_body]
            .spacing(if metrics.overlay_sidebar { 8 } else { 12 })
            .padding([metrics.outer_pad_v, metrics.outer_pad_h])
            .width(Length::Fill)
            .height(Length::Fill);

        let centered_shell: Element<'_, EchoUiMessage> =
            if let Some(max_w) = metrics.workspace_max_width {
                container(inner_column)
                    .max_width(max_w)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into()
            } else {
                inner_column.into()
            };

        let mut layers: Vec<Element<'_, EchoUiMessage>> = vec![container(centered_shell)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .style(obsidian_backdrop_style)
            .into()];

        if let Some(call_fs) = render_call_fullscreen_overlay(&self.state) {
            layers.push(call_fs);
        }
        if let Some(autoscroll_ov) = render_chat_autoscroll_overlay(&self.state) {
            layers.push(autoscroll_ov);
        }
        if let Some(lightbox) = render_image_lightbox(&self.state) {
            layers.push(lightbox);
        }
        if let Some(call_dd) = render_active_call_dropdown_overlay(&self.state) {
            layers.push(call_dd);
        }
        if let Some(send_flight_ov) = render_sending_flight_overlay(&self.state) {
            layers.push(send_flight_ov);
        }
        if let Some(emoji_ov) = render_emoji_picker_overlay(&self.state) {
            layers.push(emoji_ov);
        }
        if let Some(modal) = render_active_modal(&self.state) {
            layers.push(modal);
        }
        if let Some(nested_modal) = render_nested_user_modal(&self.state) {
            layers.push(nested_modal);
        }
        if let Some(ctx) = render_context_menu_overlay(&self.state) {
            layers.push(ctx);
        }
        if let Some(call_ov) = render_call_ringing_overlay(&self.state) {
            layers.push(call_ov);
        }
        if let Some(ref banner) = self.state.status_banner {
            let toast = container(
                mouse_area(
                    container(
                        row![
                            text(banner).size(12).color(TEXT_PRIMARY),
                            Space::with_width(10),
                            text("(cerrar)").size(11).color(ACCENT_RESONANCE_CYAN),
                        ]
                        .align_y(Alignment::Center),
                    )
                    .padding([9, 16])
                    .clip(true)
                    .style(modal_card_style),
                )
                .on_press(EchoUiMessage::CloseModal),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(18)
            .align_x(Alignment::Center)
            .align_y(Alignment::End)
            .into();
            layers.push(toast);
        }
        if let Some(update_ov) = render_update_overlay(&self.state) {
            layers.push(update_ov);
        }
        if let Some(nat_ov) = render_nat_conflict_overlay(&self.state) {
            layers.push(nat_ov);
        }

        // Always return a `Stack` root (even when `layers.len() == 1`) so Iced's `Tree::diff`
        // NEVER recreates `layers[0]` or resets `Scrollable` offsets when overlays mount/unmount!
        stack(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    // =========================================================================
    // AUTHENTICATION HANDLERS
    // =========================================================================

    fn handle_submit_login(&mut self) -> Task<EchoUiMessage> {
        if self.state.auth_busy {
            return Task::none();
        }
        let email = self.state.auth_email_input.trim().to_owned();
        let password = self.state.auth_password_input.clone();
        if email.is_empty() || password.is_empty() {
            self.state.auth_error = Some("Introduce tu correo/@usuario y contraseña.".to_owned());
            return Task::none();
        }

        self.state.auth_busy = true;
        self.state.auth_error = None;
        self.state.server_url_input = DEFAULT_SERVER_URL.to_owned();
        let api = EchoApiClient::new(DEFAULT_SERVER_URL, None);

        Task::perform(
            async move { api.login(&email, &password).await },
            EchoUiMessage::AuthStepResult,
        )
    }

    fn handle_submit_register(&mut self) -> Task<EchoUiMessage> {
        if self.state.auth_busy {
            return Task::none();
        }
        let nombre = self.state.auth_name_input.trim().to_owned();
        let handle = self.state.auth_handle_input.trim().to_owned();
        let correo = self.state.auth_email_input.trim().to_owned();
        let pass = self.state.auth_password_input.clone();
        let pass_confirm = self.state.auth_password_confirm_input.clone();

        if nombre.len() < 2 {
            self.state.auth_error = Some("El nombre debe tener al menos 2 caracteres.".to_owned());
            return Task::none();
        }
        if handle.trim_start_matches('@').len() < 3 {
            self.state.auth_error =
                Some("El @usuario debe tener al menos 3 caracteres.".to_owned());
            return Task::none();
        }
        if !correo.contains('@') || !correo.contains('.') {
            self.state.auth_error = Some("Introduce un correo electrónico válido.".to_owned());
            return Task::none();
        }
        if pass.len() < 8 {
            self.state.auth_error =
                Some("La contraseña debe tener al menos 8 caracteres.".to_owned());
            return Task::none();
        }
        if pass != pass_confirm {
            self.state.auth_error = Some("Las contraseñas no coinciden.".to_owned());
            return Task::none();
        }

        self.state.auth_busy = true;
        self.state.auth_error = None;
        let bio = if self.state.auth_bio_input.trim().is_empty() {
            None
        } else {
            Some(self.state.auth_bio_input.trim().to_owned())
        };
        let color = self.state.auth_color_input.clone();
        self.state.server_url_input = DEFAULT_SERVER_URL.to_owned();
        let api = EchoApiClient::new(DEFAULT_SERVER_URL, None);

        Task::perform(
            async move {
                api.register(
                    &nombre,
                    &handle,
                    &correo,
                    &pass,
                    bio.as_deref(),
                    Some(&color),
                )
                .await
            },
            EchoUiMessage::AuthStepResult,
        )
    }

    fn handle_auth_step_result(
        &mut self,
        res: Result<AuthStepResponse, String>,
    ) -> Task<EchoUiMessage> {
        self.state.auth_busy = false;
        match res {
            Ok(AuthStepResponse::Challenge(ch)) => {
                self.state.auth_error = None;
                self.state.auth_verify_code_input.clear();
                self.state.auth_challenge = Some(PendingAuthChallenge {
                    challenge_id: ch.challenge_id,
                    email_masked: ch.email_masked,
                    expires_in_secs: ch.expires_in_secs,
                    purpose: ch.purpose,
                    created_at: Instant::now(),
                });
                Task::none()
            }
            Ok(AuthStepResponse::Authenticated(auth)) => self.handle_auth_result(Ok(auth)),
            Err(err) => {
                self.state.auth_error = Some(err);
                Task::none()
            }
        }
    }

    fn handle_submit_verify_code(&mut self) -> Task<EchoUiMessage> {
        if self.state.auth_busy {
            return Task::none();
        }
        let Some(challenge) = self.state.auth_challenge.clone() else {
            return Task::none();
        };
        let code = self.state.auth_verify_code_input.trim().to_owned();
        if code.len() != 6 {
            self.state.auth_error =
                Some("Introduce el código de 6 dígitos enviado a tu correo.".to_owned());
            return Task::none();
        }

        self.state.auth_busy = true;
        self.state.auth_error = None;
        let avatar_file = if challenge.purpose == "register" {
            self.state.auth_avatar_file.clone()
        } else {
            None
        };
        let api = EchoApiClient::new(DEFAULT_SERVER_URL, None);
        let base_url = api.base_url().to_owned();

        Task::perform(
            async move {
                let mut auth_resp = api.verify_auth_code(&challenge.challenge_id, &code).await?;
                if let Some(photo_path) = avatar_file {
                    let authed_api = EchoApiClient::new(&base_url, Some(auth_resp.token.clone()));
                    if let Ok(Ok(png_bytes)) =
                        tokio::task::spawn_blocking(move || prepare_avatar_png_bytes(&photo_path))
                            .await
                    {
                        if let Ok(av) = authed_api
                            .upload_avatar_bytes(png_bytes, "avatar.png")
                            .await
                        {
                            auth_resp.user.url_foto_perfil = Some(av.url_foto_perfil);
                        }
                    }
                }
                Ok(auth_resp)
            },
            EchoUiMessage::AuthResult,
        )
    }

    fn handle_resend_verify_code(&mut self) -> Task<EchoUiMessage> {
        if self.state.auth_busy {
            return Task::none();
        }
        let Some(challenge) = self.state.auth_challenge.clone() else {
            return Task::none();
        };
        self.state.auth_busy = true;
        self.state.auth_error = None;
        let api = EchoApiClient::new(DEFAULT_SERVER_URL, None);
        Task::perform(
            async move { api.resend_auth_code(&challenge.challenge_id).await },
            EchoUiMessage::AuthResendResult,
        )
    }

    fn handle_auth_resend_result(
        &mut self,
        res: Result<AuthChallengeResponse, String>,
    ) -> Task<EchoUiMessage> {
        self.state.auth_busy = false;
        match res {
            Ok(ch) => {
                self.state.auth_error = None;
                self.state.auth_verify_code_input.clear();
                self.state.auth_challenge = Some(PendingAuthChallenge {
                    challenge_id: ch.challenge_id,
                    email_masked: ch.email_masked,
                    expires_in_secs: ch.expires_in_secs,
                    purpose: ch.purpose,
                    created_at: Instant::now(),
                });
            }
            Err(err) => {
                self.state.auth_error = Some(err);
            }
        }
        Task::none()
    }

    fn handle_auth_result(&mut self, res: Result<AuthResponse, String>) -> Task<EchoUiMessage> {
        self.state.auth_busy = false;
        self.state.auth_validating_saved_session = false;
        match res {
            Ok(auth) => {
                let server_url = DEFAULT_SERVER_URL.to_owned();
                save_session(&SavedSession {
                    server_url: server_url.clone(),
                    token: auth.token.clone(),
                    user_id: auth.user.id.clone(),
                    cached_user: Some(auth.user.clone()),
                    backup_key_hex: None,
                });

                self.state.auth_error = None;
                self.state.auth_challenge = None;
                self.state.auth_verify_code_input.clear();
                self.state.auth_password_input.clear();
                self.state.auth_password_confirm_input.clear();
                self.state.auth_show_password = false;
                self.state.auth_avatar_file = None;
                self.state.auth_avatar_preview_handle = None;
                self.state.local_user = dto_to_usuario(auth.user);
                self.state.account_backup_key_hex = None;
                let uid = self.state.local_user.id.clone();
                self.state.init_local_vault_for_user(&uid);
                self.state.api = EchoApiClient::new(&server_url, Some(auth.token.clone()));
                self.state.ws = Some(WsConnectionHandle::spawn(
                    self.state.api.ws_url(),
                    auth.token,
                ));
                self.state.is_authenticated = true;
                info!(user = %self.state.local_user.id_publico, "Authenticated with echo-server");
                Task::batch([
                    self.spawn_sync_workspace(),
                    self.spawn_fetch_account_backup_key(),
                ])
            }
            Err(err) => {
                self.state.auth_error = Some(err);
                Task::none()
            }
        }
    }

    fn handle_saved_session_validated(
        &mut self,
        res: Result<echo_net::protocol::UsuarioDto, String>,
    ) -> Task<EchoUiMessage> {
        self.state.auth_validating_saved_session = false;
        self.state.auth_busy = false;
        match res {
            Ok(user_dto) => {
                if let Some(tok) = self.state.api.token().map(str::to_owned) {
                    save_session(&SavedSession {
                        server_url: DEFAULT_SERVER_URL.to_owned(),
                        token: tok.clone(),
                        user_id: user_dto.id.clone(),
                        cached_user: Some(user_dto.clone()),
                        backup_key_hex: self.state.account_backup_key_hex.clone(),
                    });
                    if self.state.ws.is_none() {
                        self.state.ws =
                            Some(WsConnectionHandle::spawn(self.state.api.ws_url(), tok));
                    }
                }
                self.state.local_user = dto_to_usuario(user_dto);
                let uid = self.state.local_user.id.clone();
                self.state.init_local_vault_for_user(&uid);
                self.state.is_authenticated = true;
                self.state.auth_error = None;
                info!(user = %self.state.local_user.id_publico, "Restored saved session");
                let mut tasks = vec![self.spawn_fetch_account_backup_key()];
                if self.state.conversaciones.is_empty() {
                    tasks.push(self.spawn_sync_workspace());
                }
                Task::batch(tasks)
            }
            Err(err) => {
                if is_auth_rejection_error(&err) {
                    clear_saved_session();
                    clear_workspace_cache();
                    self.state.clear_for_logout();
                    self.state.auth_error = Some(format!(
                        "Tu sesión anterior ha caducado o fue cerrada ({err}). Inicia sesión de nuevo."
                    ));
                } else {
                    self.state.status_banner = Some(
                        "Sin conexión temporal con el servidor; reintentando en segundo plano..."
                            .to_owned(),
                    );
                }
                Task::none()
            }
        }
    }

    fn handle_logout(&mut self) -> Task<EchoUiMessage> {
        let api = self.state.api.clone();
        clear_saved_session();
        clear_workspace_cache();
        self.state.clear_for_logout();
        Task::perform(
            async move {
                let _ = api.logout().await;
                Ok(None)
            },
            EchoUiMessage::NetworkActionResult,
        )
    }

    // =========================================================================
    // ONLINE SYNC, MESSAGES & MEDIA DOWNLOAD CACHING
    // =========================================================================

    fn spawn_sync_workspace(&self) -> Task<EchoUiMessage> {
        if !self.state.is_authenticated {
            return Task::none();
        }
        let api = self.state.api.clone();
        Task::perform(
            async move { api.sync_workspace().await },
            EchoUiMessage::WorkspaceSynced,
        )
    }

    fn spawn_load_active_conversation(&self) -> Task<EchoUiMessage> {
        if !self.state.is_authenticated || self.state.active_conversacion_id.is_empty() {
            return Task::none();
        }
        self.spawn_load_conversation(self.state.active_conversacion_id.clone())
    }

    fn spawn_load_conversation(&self, conv_id: String) -> Task<EchoUiMessage> {
        if !self.state.is_authenticated || conv_id.is_empty() {
            return Task::none();
        }
        let api = self.state.api.clone();
        let conv_id_cb = conv_id.clone();
        let tag = self.state.active_cluster_filter.clone();

        Task::perform(
            async move {
                let msgs = api.list_messages(&conv_id, tag.as_deref(), None).await?;
                let parts = api.list_participants(&conv_id).await?;
                Ok((msgs, parts))
            },
            move |res| EchoUiMessage::ActiveConvLoaded(conv_id_cb.clone(), res),
        )
    }

    fn spawn_prefetch_conversation(&self, conv_id: String) -> Task<EchoUiMessage> {
        if !self.state.is_authenticated || conv_id.is_empty() {
            return Task::none();
        }
        let api = self.state.api.clone();
        let conv_id_cb = conv_id.clone();
        Task::perform(
            async move {
                let msgs = api.list_messages(&conv_id, None, None).await?;
                let parts = api.list_participants(&conv_id).await?;
                Ok((msgs, parts))
            },
            move |res| EchoUiMessage::ConvPrefetched(conv_id_cb.clone(), res),
        )
    }

    fn handle_workspace_synced(
        &mut self,
        res: Result<echo_net::protocol::WorkspaceSnapshotDto, String>,
    ) -> Task<EchoUiMessage> {
        match res {
            Ok(snap) => {
                save_workspace_cache_snapshot_async(snap.clone());
                let delivery_failures = snap.errores_entrega.clone();
                let was_empty = self.state.active_conversacion_id.is_empty();
                self.state.apply_workspace_snapshot(snap);
                let mut tasks = Vec::new();

                if !delivery_failures.is_empty() {
                    let mut ack_failure_ids = Vec::with_capacity(delivery_failures.len());
                    for fail in &delivery_failures {
                        if let Some(ref vault) = self.state.local_vault {
                            vault.mark_message_expired(fail);
                        }
                        self.state.message_delivery_statuses.insert(
                            fail.message_id.clone(),
                            LocalDeliveryStatus::Expired(fail.recipient_name.clone()),
                        );
                        ack_failure_ids.push(fail.id.clone());
                    }
                    let api_f = self.state.api.clone();
                    tasks.push(Task::perform(
                        async move {
                            let _ = api_f.ack_delivery_failures(&ack_failure_ids).await;
                            Ok(None)
                        },
                        EchoUiMessage::NetworkActionResult,
                    ));
                }

                for url in self.state.uncached_avatar_urls() {
                    tasks.push(spawn_download_avatar(self.state.api.clone(), url));
                }
                if !self.state.active_conversacion_id.is_empty() {
                    let active_id = self.state.active_conversacion_id.clone();
                    self.state.reload_conversation_from_vault(&active_id);
                    tasks.push(self.spawn_load_active_conversation());
                    if was_empty && self.state.search_query.is_empty() {
                        tasks.push(self.focus_composer_task());
                    }
                    // Quietly prefetch other sidebar conversations to drain any pending
                    // ephemeral messages from the server into our durable local vault!
                    for c in self.state.conversaciones.iter().take(12) {
                        if c.id != self.state.active_conversacion_id
                            && !self.state.cached_messages_by_conv.contains_key(&c.id)
                        {
                            tasks.push(self.spawn_prefetch_conversation(c.id.clone()));
                        }
                    }
                } else {
                    self.state.mensajes.clear();
                    self.state.participantes.clear();
                    self.state.comparison_participantes.clear();
                }
                Task::batch(tasks)
            }
            Err(err) => {
                warn!(error = %err, "Workspace sync failed");
                self.state.status_banner = Some(err);
                Task::none()
            }
        }
    }

    fn spawn_load_older_messages(&mut self, conv_id: String) -> Task<EchoUiMessage> {
        if !self.state.is_authenticated
            || conv_id.is_empty()
            || self.state.loading_older_conv.is_some()
        {
            return Task::none();
        }
        let oldest_id = if conv_id == self.state.active_conversacion_id {
            self.state
                .mensajes
                .iter()
                .find(|m| !m.id.starts_with("optimistic_"))
                .map(|m| m.id.clone())
        } else {
            self.state
                .cached_messages_by_conv
                .get(&conv_id)
                .and_then(|list| {
                    list.iter()
                        .find(|m| !m.id.starts_with("optimistic_"))
                        .map(|m| m.id.clone())
                })
        };
        let Some(before_id) = oldest_id else {
            self.state.has_more_older_by_conv.insert(conv_id, false);
            return Task::none();
        };
        self.state.loading_older_conv = Some(conv_id.clone());
        let api = self.state.api.clone();
        let conv_cb = conv_id.clone();
        Task::perform(
            async move {
                api.list_messages_paged(&conv_id, None, None, Some(&before_id), Some(60), None)
                    .await
            },
            move |res| EchoUiMessage::OlderMessagesLoaded(conv_cb.clone(), res),
        )
    }

    fn handle_older_messages_loaded(
        &mut self,
        conv_id: &str,
        res: Result<Vec<echo_net::protocol::MensajeDto>, String>,
    ) -> Task<EchoUiMessage> {
        if self.state.loading_older_conv.as_deref() == Some(conv_id) {
            self.state.loading_older_conv = None;
        }
        let Ok(older_dtos) = res else {
            return Task::none();
        };
        let fetched_count = older_dtos.len();
        if fetched_count < 60 {
            self.state
                .has_more_older_by_conv
                .insert(conv_id.to_owned(), false);
        }
        if older_dtos.is_empty() {
            return Task::none();
        }
        let mapped_older: Vec<MensajeDetail> =
            older_dtos.into_iter().map(dto_to_mensaje).collect();
        let prev_len = self.state.mensajes.len();
        let mut tasks = Vec::new();
        self.persist_incoming_and_schedule_acks(&mapped_older, &mut tasks);
        self.state.reload_conversation_from_vault(conv_id);
        self.state.merge_vault_previews_into_conversaciones();

        if conv_id != self.state.active_conversacion_id {
            return if tasks.is_empty() {
                Task::none()
            } else {
                Task::batch(tasks)
            };
        }

        let added = self.state.mensajes.len().saturating_sub(prev_len);
        if added == 0 {
            self.state
                .has_more_older_by_conv
                .insert(conv_id.to_owned(), false);
            return if tasks.is_empty() {
                Task::none()
            } else {
                Task::batch(tasks)
            };
        }

        self.state.rebuild_known_users();

        // Keep viewport anchored near what the user was reading so prepending older history
        // doesn't snap back to y=0 and chain-load the entire database automatically.
        #[allow(clippy::cast_precision_loss)]
        let keep_y = self.state.viewport.scroll_offset_px + (added as f32 * 58.0);
        tasks.push(scrollable::scroll_to(
            self.state.chat_scroll_id.clone(),
            scrollable::AbsoluteOffset { x: 0.0, y: keep_y },
        ));
        for url in self.state.uncached_avatar_urls() {
            tasks.push(spawn_download_avatar(self.state.api.clone(), url));
        }
        Task::batch(tasks)
    }

    fn handle_active_conv_loaded(
        &mut self,
        conv_id: &str,
        res: Result<
            (
                Vec<echo_net::protocol::MensajeDto>,
                Vec<echo_net::protocol::ParticipanteDto>,
            ),
            String,
        >,
    ) -> Task<EchoUiMessage> {
        let Ok((msgs, parts)) = res else {
            return Task::none();
        };
        if conv_id == self.state.active_conversacion_id && self.state.active_cluster_filter.is_none()
        {
            save_workspace_cache_active_conv_async(
                conv_id.to_owned(),
                msgs.clone(),
                parts.clone(),
            );
        }
        let mapped_msgs: Vec<_> = msgs.into_iter().map(dto_to_mensaje).collect();
        let mapped_parts: Vec<_> = parts.into_iter().map(dto_to_participante).collect();
        if self.state.active_cluster_filter.is_none() {
            let initial_has_more = mapped_msgs.len() >= 50;
            self.state
                .has_more_older_by_conv
                .entry(conv_id.to_owned())
                .or_insert(initial_has_more);
        }

        let mut tasks = Vec::new();
        let prev_last_id = self.state.mensajes.last().map(|m| m.id.clone());
        let prev_empty = self.state.mensajes.is_empty();
        let prev_len = self.state.mensajes.len();

        // Persist all server messages durably into the local account vault & schedule Store-and-Forward ACKs!
        self.persist_incoming_and_schedule_acks(&mapped_msgs, &mut tasks);

        self.state
            .cached_participants_by_conv
            .insert(conv_id.to_owned(), mapped_parts.clone());

        // Reload strictly chronologically from local vault so server-purged delivered history
        // and newly arrived pending messages merge cleanly by exact send timestamp!
        self.state.reload_conversation_from_vault(conv_id);
        self.state.merge_vault_previews_into_conversaciones();

        if conv_id != self.state.active_conversacion_id {
            if conv_id == self.state.calendar_compare_conv_id {
                self.state.comparison_participantes = mapped_parts;
            }
            return if tasks.is_empty() {
                Task::none()
            } else {
                Task::batch(tasks)
            };
        }

        // Remap active send-flight message ID if its optimistic placeholder just got confirmed
        if let Some(flight) = self.state.sending_flight.as_mut() {
            if flight.message_id.starts_with("optimistic_") {
                if let Some(confirmed) = mapped_msgs
                    .iter()
                    .rev()
                    .take(12)
                    .find(|m| m.id_autor == self.state.local_user.id)
                {
                    if self.state.mensajes.iter().any(|m| m.id == confirmed.id) {
                        flight.message_id = confirmed.id.clone();
                    }
                }
            }
        }

        let new_last_id = self.state.mensajes.last().map(|m| m.id.clone());
        let msgs_unchanged = prev_len == self.state.mensajes.len() && prev_last_id == new_last_id;
        let should_snap_bottom = !msgs_unchanged && (prev_empty || prev_last_id != new_last_id);
        self.state.participantes = mapped_parts;
        if self.state.calendar_compare_conv_id == conv_id
            || self.state.calendar_compare_conv_id.is_empty()
        {
            self.state
                .comparison_participantes
                .clone_from(&self.state.participantes);
        }

        if !msgs_unchanged {
            self.state.rebuild_known_users();
        }

        for url in self.state.uncached_avatar_urls() {
            tasks.push(spawn_download_avatar(self.state.api.clone(), url));
        }

        // Download any remote attachments referenced in the loaded messages into local cache,
        // decode already-cached animated GIFs, and build rounded-corner GPU textures for images.
        // Check in-memory maps FIRST to avoid synchronous `Path::exists()` disk I/O mid-animation!
        for m in &self.state.mensajes {
            if let Some(att) = m.parsed_attachment() {
                let fmt = att.format_label();
                let is_gif = fmt == "GIF";
                let is_raster =
                    att.is_image && !is_gif && fmt != "SVG" && fmt != "HEIC" && fmt != "JPEG-XL";
                if att.file_path.starts_with("/api/v1/attachments/") {
                    if let Some(cached_path) = self.state.attachment_cache.get(&att.file_path) {
                        let key = cached_path.display().to_string();
                        let need_gif = is_gif && !self.state.gif_animations.contains_key(&key);
                        let need_raster =
                            is_raster && !self.state.rounded_image_handles.contains_key(&key);
                        if (need_gif || need_raster) && cached_path.exists() {
                            if need_gif {
                                self.state.gif_animations.insert(key.clone(), None);
                                tasks.push(spawn_decode_gif_frames(key, cached_path.clone()));
                            } else if need_raster {
                                self.state.rounded_image_handles.insert(key.clone(), None);
                                tasks.push(spawn_build_rounded_image(key, cached_path.clone()));
                            }
                        }
                    } else if should_auto_download_attachment(&att) {
                        tasks.push(spawn_download_attachment(
                            self.state.api.clone(),
                            att.file_path,
                            att.file_name,
                        ));
                    }
                } else {
                    let need_gif = is_gif && !self.state.gif_animations.contains_key(&att.file_path);
                    let need_raster =
                        is_raster && !self.state.rounded_image_handles.contains_key(&att.file_path);
                    if need_gif || need_raster {
                        let p = PathBuf::from(&att.file_path);
                        if p.exists() {
                            if need_gif {
                                self.state.gif_animations.insert(att.file_path.clone(), None);
                                tasks.push(spawn_decode_gif_frames(att.file_path, p));
                            } else if need_raster {
                                self.state
                                    .rounded_image_handles
                                    .insert(att.file_path.clone(), None);
                                tasks.push(spawn_build_rounded_image(att.file_path, p));
                            }
                        }
                    }
                }
            }
        }

        // Unfurl YouTube, Instagram, TikTok, and Twitter/X links asynchronously
        let urls_to_unfurl = self.collect_unfetched_social_urls();
        for url in urls_to_unfurl {
            self.state.link_previews.insert(url.clone(), None);
            tasks.push(spawn_unfurl_social_link(url));
        }

        if should_snap_bottom {
            tasks.push(scrollable::snap_to(
                self.state.chat_scroll_id.clone(),
                scrollable::RelativeOffset::END,
            ));
        }
        Task::batch(tasks)
    }

    fn handle_message_sent_result(
        &mut self,
        res: Result<echo_net::protocol::MensajeDto, String>,
    ) -> Task<EchoUiMessage> {
        match res {
            Ok(msg_dto) => {
                let detail = dto_to_mensaje(msg_dto);
                let msg_id = detail.id.clone();
                let conv_id = detail.id_conversacion.clone();
                let initial_status = self.initial_sent_delivery_status(&conv_id);
                let _ = self
                    .state
                    .persist_messages_to_vault(std::slice::from_ref(&detail), Some(initial_status));
                self.state.refresh_vault_stats();
                self.state.reload_conversation_from_vault(&conv_id);
                self.state.merge_vault_previews_into_conversaciones();

                let mut flight_task = Task::none();
                if conv_id == self.state.active_conversacion_id {
                    flight_task = self.start_send_flight_animation(msg_id);
                }

                let mut tasks = vec![
                    self.spawn_sync_workspace(),
                    flight_task,
                    self.focus_composer_task(),
                ];
                if let Some(att) = detail.parsed_attachment() {
                    if att.file_path.starts_with("/api/v1/attachments/")
                        && should_auto_download_attachment(&att)
                    {
                        if let Some(local_p) = self.state.attachment_cache.get(&att.file_path).cloned() {
                            let path_str = local_p.display().to_string();
                            let fmt = att.format_label();
                            if fmt == "GIF" && !self.state.gif_animations.contains_key(&path_str) {
                                self.state.gif_animations.insert(path_str.clone(), None);
                                tasks.push(spawn_decode_gif_frames(path_str, local_p));
                            } else if att.is_image
                                && fmt != "GIF"
                                && fmt != "SVG"
                                && fmt != "HEIC"
                                && fmt != "JPEG-XL"
                                && !self.state.rounded_image_handles.contains_key(&path_str)
                            {
                                self.state
                                    .rounded_image_handles
                                    .insert(path_str.clone(), None);
                                tasks.push(spawn_build_rounded_image(path_str, local_p));
                            }
                        } else {
                            tasks.push(spawn_download_attachment(
                                self.state.api.clone(),
                                att.file_path,
                                att.file_name,
                            ));
                        }
                    }
                } else {
                    for url in extract_urls_from_text(&detail.contenido) {
                        if is_rich_social_platform(&url)
                            && !self.state.link_previews.contains_key(&url)
                        {
                            self.state.link_previews.insert(url.clone(), None);
                            tasks.push(spawn_unfurl_social_link(url));
                        }
                    }
                }
                Task::batch(tasks)
            }
            Err(err) => {
                self.state.status_banner = Some(err);
                Task::none()
            }
        }
    }

    fn handle_optimistic_message_sent(
        &mut self,
        optimistic_id: &str,
        conv_id: &str,
        fallback_caption: String,
        res: Result<echo_net::protocol::MensajeDto, String>,
    ) -> Task<EchoUiMessage> {
        match res {
            Ok(msg_dto) => {
                let detail = dto_to_mensaje(msg_dto);
                let initial_status = self.initial_sent_delivery_status(&detail.id_conversacion);
                if let Some(cached) = self
                    .state
                    .cached_messages_by_conv
                    .get_mut(&detail.id_conversacion)
                {
                    cached.retain(|m| m.id != optimistic_id);
                }
                if detail.id_conversacion == self.state.active_conversacion_id {
                    self.state.mensajes.retain(|m| m.id != optimistic_id);
                }
                let _ = self
                    .state
                    .persist_messages_to_vault(std::slice::from_ref(&detail), Some(initial_status));
                self.state
                    .reload_conversation_from_vault(&detail.id_conversacion);
                self.state.merge_vault_previews_into_conversaciones();

                if let Some(flight) = self.state.sending_flight.as_mut() {
                    if flight.message_id == optimistic_id {
                        flight.message_id = detail.id.clone();
                    }
                }

                let mut tasks = vec![self.spawn_sync_workspace()];
                for url in extract_urls_from_text(&detail.contenido) {
                    if is_rich_social_platform(&url)
                        && !self.state.link_previews.contains_key(&url)
                    {
                        self.state.link_previews.insert(url.clone(), None);
                        tasks.push(spawn_unfurl_social_link(url));
                    }
                }
                Task::batch(tasks)
            }
            Err(err) => {
                if let Some(cached) = self.state.cached_messages_by_conv.get_mut(conv_id) {
                    cached.retain(|m| m.id != optimistic_id);
                }
                if conv_id == self.state.active_conversacion_id {
                    self.state.mensajes.retain(|m| m.id != optimistic_id);
                    if self.state.composer_input.is_empty() {
                        self.state.composer_input = fallback_caption;
                    }
                }
                if self
                    .state
                    .sending_flight
                    .as_ref()
                    .is_some_and(|f| f.message_id == optimistic_id)
                {
                    self.state.sending_flight = None;
                }
                self.state.status_banner = Some(err);
                Task::none()
            }
        }
    }

    // =========================================================================
    // REAL-TIME WEBSOCKET, RINGTONE, P2P MEDIA, WEBCAM & SCREEN SHARE LOOP
    // =========================================================================

    #[allow(clippy::too_many_lines)]
    fn handle_poll_realtime_tick(&mut self) -> Task<EchoUiMessage> {
        let was_os_fs = self.state.call_os_fullscreen;
        let was_os_max = self.state.call_os_fs_was_maximized;
        let mut need_sync = false;
        let mut need_scroll = false;
        let mut download_tasks = Vec::new();

        // 0. Drain any interactive Windows toast notification actions (Accept / Reject call, open chat)
        for act in drain_desktop_notification_actions() {
            match act {
                DesktopNotificationAction::AcceptCall { call_id, .. } => {
                    if matches!(
                        &self.state.call_phase,
                        CallSessionPhase::IncomingRinging { call_id: cur, .. } if cur == &call_id
                    ) {
                        dismiss_incoming_call_notification();
                        download_tasks.push(Task::done(EchoUiMessage::AcceptIncomingCall));
                        download_tasks.push(self.bring_main_window_to_front_task());
                    }
                }
                DesktopNotificationAction::RejectCall { call_id, .. } => {
                    if matches!(
                        &self.state.call_phase,
                        CallSessionPhase::IncomingRinging { call_id: cur, .. } if cur == &call_id
                    ) {
                        dismiss_incoming_call_notification();
                        download_tasks.push(Task::done(EchoUiMessage::RejectIncomingCall));
                    }
                }
                DesktopNotificationAction::OpenConversation { conv_id } => {
                    if !conv_id.is_empty()
                        && self
                            .state
                            .conversaciones
                            .iter()
                            .any(|c| c.id == conv_id)
                    {
                        download_tasks.push(Task::done(EchoUiMessage::SelectConversacion(conv_id)));
                    }
                    download_tasks.push(self.bring_main_window_to_front_task());
                }
            }
        }

        // 0b. Drain any emojis / Unicode text committed from the native Windows `Win + .` panel!
        let ime_commits = drain_windows_ime_commits();
        if !ime_commits.is_empty() && self.can_accept_composer_text() {
            for committed in ime_commits {
                self.state.composer_input.push_str(&committed);
            }
            download_tasks.push(self.focus_composer_at_end_task());
        }

        // 0b. Commit any debounced live screen-share setting changes once the 6 s anti-spam
        //     cooldown expires after the user's last dropdown selection.
        if let Some(due_at) = self.state.pending_screen_reconfig_at {
            if Instant::now() >= due_at {
                self.state.pending_screen_reconfig_at = None;
                self.commit_screen_share_reconfig_now();
            }
        }

        // 1. Self-heal WebSocket handle if authenticated & drain incoming WebSocket events
        self.ensure_ws_spawned();
        let ws_events = self
            .state
            .ws
            .as_ref()
            .map_or_else(Vec::new, WsConnectionHandle::drain_events);

        for ev in ws_events {
            match ev {
                WsClientEvent::Connected => {
                    self.state.ws_connected = true;
                    need_sync = true;
                    match self.state.call_phase.clone() {
                        CallSessionPhase::Idle => {
                            // Fresh-boot / post-crash orphan room sweep: immediately release any
                            // dead server call room left behind by a previous process crash!
                            if !self.state.local_user.id.is_empty() {
                                if let Some(ref ws) = self.state.ws {
                                    ws.send(WsPacket::CallHangup {
                                        call_id: String::new(),
                                        conversacion_id: "*".to_owned(),
                                        user_id: self.state.local_user.id.clone(),
                                    });
                                }
                            }
                        }
                        CallSessionPhase::OutgoingRinging { .. } => {
                            self.send_outgoing_call_invite();
                        }
                        CallSessionPhase::Active {
                            call_id,
                            conversacion_id,
                            ..
                        } => {
                            if let Some(ref ws) = self.state.ws {
                                ws.send(WsPacket::CallJoin {
                                    call_id: call_id.clone(),
                                    conversacion_id: conversacion_id.clone(),
                                    with_video: self.state.selected_webcam.is_some(),
                                });
                            }
                            let remote_ids: Vec<String> = self
                                .state
                                .spatial_avatars
                                .iter()
                                .filter(|p| p.user_id != self.state.local_user.id)
                                .map(|p| p.user_id.clone())
                                .collect();
                            for uid in remote_ids {
                                self.send_p2p_offer_to(&call_id, &conversacion_id, &uid);
                            }
                            self.broadcast_local_call_state();
                        }
                        CallSessionPhase::IncomingRinging { .. } => {}
                    }
                }
                WsClientEvent::Disconnected(_) => {
                    self.state.ws_connected = false;
                }
                WsClientEvent::Packet(pkt) => {
                    self.handle_ws_packet(
                        pkt,
                        &mut need_sync,
                        &mut need_scroll,
                        &mut download_tasks,
                    );
                }
            }
        }

        // 1b. Self-healing call signaling timers (3 s invite retry, 45 s unanswered timeout,
        //     18 s ghost incoming-call cleanup, and P2P UDP offer retries for unverified peers)
        match self.state.call_phase.clone() {
            CallSessionPhase::OutgoingRinging {
                call_id,
                conversacion_id,
                target_title,
                ..
            } => {
                if self
                    .state
                    .outgoing_ring_started_at
                    .is_some_and(|t| t.elapsed() >= OUTGOING_CALL_TIMEOUT)
                {
                    if let Some(ref ws) = self.state.ws {
                        ws.send(WsPacket::CallHangup {
                            call_id,
                            conversacion_id,
                            user_id: self.state.local_user.id.clone(),
                        });
                    }
                    self.state.teardown_call_media();
                    self.state.status_banner = Some(format!("Sin respuesta en {target_title}."));
                } else if self.state.ws_connected
                    && self
                        .state
                        .outgoing_last_invite_at
                        .map_or(true, |t| t.elapsed() >= OUTGOING_CALL_RETRY_INTERVAL)
                {
                    self.send_outgoing_call_invite();
                }
            }
            CallSessionPhase::IncomingRinging { .. } => {
                if self
                    .state
                    .incoming_ring_last_seen_at
                    .is_some_and(|t| t.elapsed() >= INCOMING_CALL_STALE_TIMEOUT)
                {
                    self.state.teardown_call_media();
                }
            }
            CallSessionPhase::Active {
                call_id,
                conversacion_id,
                ..
            } => {
                // Solo-survivor safety watchdog: keep survivor in the call so dropped peers can rejoin
                // with 1 click via the green "Unirse" button, auto-closing only after 3 min completely alone.
                if self.state.spatial_avatars.len() <= 1 {
                    let solo_since = *self
                        .state
                        .solo_active_since
                        .get_or_insert_with(Instant::now);
                    if solo_since.elapsed() >= SOLO_ACTIVE_CALL_TIMEOUT {
                        if let Some(ref ws) = self.state.ws {
                            ws.send(WsPacket::CallHangup {
                                call_id,
                                conversacion_id,
                                user_id: self.state.local_user.id.clone(),
                            });
                        }
                        self.state.teardown_call_media();
                        self.state.status_banner = Some(
                            "La llamada finalizó tras 3 minutos sin otros participantes."
                                .to_owned(),
                        );
                    }
                } else {
                    self.state.solo_active_since = None;
                    // Infinite self-healing mesh signaling: keep retrying P2pOffer for any peer whose
                    // direct UDP AND E2EE relay paths are not yet connected (NEVER stops after 4 attempts!).
                    if self.state.ws_connected {
                        if let Some(p2p) = self.state.p2p.clone() {
                            let remote_ids: Vec<String> = self
                                .state
                                .spatial_avatars
                                .iter()
                                .filter(|p| p.user_id != self.state.local_user.id)
                                .map(|p| p.user_id.clone())
                                .collect();
                            let now = Instant::now();
                            let mut punched = false;
                            for uid in remote_ids {
                                if p2p.has_connected_peer(&uid) {
                                    self.state.p2p_offer_retries.remove(&uid);
                                } else {
                                    let should_retry = match self.state.p2p_offer_retries.get(&uid)
                                    {
                                        Some(&(last_at, attempts)) => {
                                            let cadence = if attempts < 5 {
                                                P2P_OFFER_INITIAL_RETRY_INTERVAL
                                            } else {
                                                P2P_OFFER_STEADY_RETRY_INTERVAL
                                            };
                                            last_at.elapsed() >= cadence
                                        }
                                        None => true,
                                    };
                                    if should_retry {
                                        let next_attempts = self
                                            .state
                                            .p2p_offer_retries
                                            .get(&uid)
                                            .map_or(1, |&(_, a)| a.saturating_add(1));
                                        self.state
                                            .p2p_offer_retries
                                            .insert(uid.clone(), (now, next_attempts));
                                        self.send_p2p_offer_to(&call_id, &conversacion_id, &uid);
                                        punched = true;
                                    }
                                }
                            }
                            if punched {
                                p2p.punch_keepalive();
                            }
                        }
                    }
                }
            }
            CallSessionPhase::Idle => {}
        }

        // 2. Capture local webcam frame (zero-copy GPU texture handle + P2P send when active)
        if let Some(ref cam) = self.state.webcam_capture {
            if let Some(frame) = cam.take_latest_frame() {
                if matches!(self.state.call_phase, CallSessionPhase::Active { .. }) {
                    if let Some(ref p2p) = self.state.p2p {
                        p2p.send_video_jpeg(false, &frame.jpeg);
                    }
                }
                self.state.local_webcam_frame =
                    Some(LiveVideoFrame::from_rgba(frame.width, frame.height, frame.rgba));
            }
        }

        // 3. Local screen share preview (encoded HW packets are sent directly from the background
        //    GPU encoder thread to P2P UDP with zero UI-thread stalling!)
        if let Some(ref scr) = self.state.screen_capture {
            if let Some((w, h, rgba)) = scr.take_latest_preview() {
                let was_none = self.state.local_screen_frame.is_none();
                let need_snapshot = self.state.local_screen_last_rgba.is_none()
                    || self
                        .state
                        .local_screen_last_rgba_at
                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(250));
                if need_snapshot {
                    self.state.local_screen_last_rgba = Some((w, h, rgba.clone()));
                    self.state.local_screen_last_rgba_at = Some(Instant::now());
                }
                self.state.local_screen_frame = Some(LiveVideoFrame::from_rgba(w, h, rgba));
                if was_none {
                    self.state.sync_mosaic_tile_targets();
                }
            }
        }

        // 3b. Mirror live Windows native audio formats (sample rate / bit depth) & voice activity levels
        self.state.active_input_audio_fmt = self.state.audio_engine.active_input_format();
        self.state.active_output_audio_fmt = self.state.audio_engine.active_output_format();

        let (local_lvl, remote_lvls) = self.state.audio_engine.speaking_levels();
        self.state.speaking_levels = remote_lvls;
        if !self.state.local_user.id.is_empty() {
            self.state
                .speaking_levels
                .insert(self.state.local_user.id.clone(), local_lvl);
        }
        // Wake speaking springs whenever voice activity transitions so the tile tint & echo ring animate at 120+ FPS
        if self.state.active_pane == ActiveWorkspacePane::SpatialRoom3D {
            let levels = &self.state.speaking_levels;
            for (uid, anim) in &mut self.state.call_tile_anims {
                let talking = levels.get(uid).copied().unwrap_or(0.0) > 0.08;
                anim.speaking.set_target(if talking { 1.0 } else { 0.0 });
            }
        }

        // 4. Direct P2P Hi-Fi Audio RX + Hardware-Decoded Video RX pump during an Active Call
        //    (Outbound mic audio is sent every 10 ms directly from `echo-audio-tx` at native Windows Hz/bits!)
        if matches!(self.state.call_phase, CallSessionPhase::Active { .. }) {
            if let Some(ref p2p) = self.state.p2p {
                for incoming in p2p.drain_incoming() {
                    match incoming {
                        P2pIncomingMedia::AudioPcm {
                            user_id,
                            sample_rate_hz,
                            samples,
                        } => {
                            self.state
                                .audio_engine
                                .push_remote_pcm(&user_id, sample_rate_hz, &samples);
                        }
                        P2pIncomingMedia::WebcamFrame {
                            user_id,
                            jpeg_bytes,
                        } => {
                            self.state
                                .remote_video_decoder
                                .submit_packet(user_id, false, jpeg_bytes);
                        }
                        P2pIncomingMedia::ScreenFrame {
                            user_id,
                            jpeg_bytes,
                        } => {
                            if self
                                .state
                                .remote_screen_tiles
                                .get(&user_id)
                                .is_some_and(|t| t.is_watching)
                            {
                                self.state
                                    .remote_video_decoder
                                    .submit_packet(user_id, true, jpeg_bytes);
                            }
                        }
                        P2pIncomingMedia::ScreenAudio { user_id, packet } => {
                            if self
                                .state
                                .remote_screen_tiles
                                .get(&user_id)
                                .is_some_and(|t| t.is_watching)
                            {
                                self.state
                                    .audio_engine
                                    .push_remote_screen_audio(&user_id, &packet);
                            }
                        }
                        P2pIncomingMedia::ScreenPreview {
                            user_id,
                            jpeg_bytes,
                        } => {
                            if let Some((w, h, rgba)) = decode_jpeg_to_rgba(&jpeg_bytes) {
                                let preview = LiveVideoFrame::from_rgba(w, h, rgba.clone());
                                let is_new = !self.state.remote_screen_tiles.contains_key(&user_id);
                                let entry = self.state.ensure_remote_screen_tile(&user_id);
                                entry.preview_frame = Some(preview);
                                entry.preview_seq = entry.preview_seq.wrapping_add(1);
                                let seq = entry.preview_seq;
                                let uid_blur = user_id;
                                download_tasks.push(Task::perform(
                                    async move {
                                        crate::state::build_screen_preview_blur_levels(&rgba, w, h)
                                    },
                                    move |levels| EchoUiMessage::RemoteScreenPreviewBlurReady {
                                        user_id: uid_blur.clone(),
                                        seq,
                                        levels,
                                    },
                                ));
                                if is_new {
                                    self.state.sync_mosaic_tile_targets();
                                }
                            }
                        }
                        P2pIncomingMedia::ScreenWatchChanged { .. } => {
                            // Handled with zero-hop latency directly on `echo-p2p-rx` via `screen_pli_sink`!
                        }
                        P2pIncomingMedia::ScreenPliRequested { user_id: _ } => {
                            // Fallback only emitted when `screen_pli_sink` was not wired (already cooldown-guarded).
                            if let Some(ref scr) = self.state.screen_capture {
                                scr.request_keyframe();
                            }
                        }
                    }
                }
            }

            let mut screen_set_changed = false;
            for decoded in self.state.remote_video_decoder.drain_decoded() {
                let frame = LiveVideoFrame::from_rgba(decoded.width, decoded.height, decoded.rgba);
                if decoded.is_screen {
                    if self
                        .state
                        .remote_screen_tiles
                        .get(&decoded.user_id)
                        .is_some_and(|t| t.is_watching)
                    {
                        let is_new = !self
                            .state
                            .remote_screen_frames
                            .contains_key(&decoded.user_id);
                        self.state
                            .remote_screen_frames
                            .insert(decoded.user_id, frame);
                        if is_new {
                            screen_set_changed = true;
                        }
                    }
                } else {
                    self.state
                        .remote_webcam_frames
                        .insert(decoded.user_id, frame);
                }
            }
            if screen_set_changed {
                self.state.sync_mosaic_tile_targets();
            }

            // Self-healing remote stream bootstrap: if we are actively watching a peer's stream
            // (in mosaic or fullscreen) and haven't decoded the first live frame yet, re-send
            // `PKT_SCREEN_WATCH` + `PLI(0)` every 1.5 s so a dropped UDP packet never stalls video!
            if let Some(ref p2p) = self.state.p2p {
                let now = Instant::now();
                for (uid, tile) in &mut self.state.remote_screen_tiles {
                    if !tile.is_watching {
                        continue;
                    }
                    if self.state.remote_screen_frames.contains_key(uid) {
                        tile.last_bootstrap_pli_at = None;
                    } else if tile
                        .last_bootstrap_pli_at
                        .map_or(true, |t| t.elapsed() >= Duration::from_millis(1500))
                    {
                        tile.last_bootstrap_pli_at = Some(now);
                        p2p.set_watching_remote_screen(uid, true);
                        p2p.send_screen_pli(uid, 0);
                    }
                }
            }

            self.refresh_audio_mixer_gains();
        }

        if was_os_fs && self.state.call_fullscreen_video.is_none() {
            self.state.call_os_fullscreen = false;
            self.state.call_os_fs_was_maximized = false;
            download_tasks.push(self.restore_windowed_mode_task(was_os_max));
        }

        // Advance paced E2EE History Sync donor streaming (~1 batch/chunk per 70 ms -> <300 KB/s)
        self.step_active_donor_history_syncs();

        if need_sync {
            download_tasks.push(self.spawn_sync_workspace());
        }
        if need_scroll {
            download_tasks.push(scrollable::snap_to(
                self.state.chat_scroll_id.clone(),
                scrollable::RelativeOffset::END,
            ));
        }

        if download_tasks.is_empty() {
            Task::none()
        } else {
            Task::batch(download_tasks)
        }
    }

    #[allow(clippy::too_many_lines)]
    fn handle_ws_packet(
        &mut self,
        pkt: WsPacket,
        need_sync: &mut bool,
        need_scroll: &mut bool,
        download_tasks: &mut Vec<Task<EchoUiMessage>>,
    ) {
        match pkt {
            WsPacket::Authenticated { .. } | WsPacket::Pong | WsPacket::Ping | WsPacket::Auth { .. } => {}
            WsPacket::SyncRequired { .. } => {
                *need_sync = true;
            }
            WsPacket::NewMessage { mensaje } => {
                let detail = dto_to_mensaje(mensaje);
                // If this message belongs to a newly joined group not yet in our sidebar list,
                // immediately trigger a workspace sync so the group appears right away!
                if !self
                    .state
                    .conversaciones
                    .iter()
                    .any(|c| c.id == detail.id_conversacion)
                {
                    *need_sync = true;
                }
                // Trigger native Windows desktop notification + custom 1.1s WAV chime when chat
                // is NOT muted and user is NOT actively focused on this exact chat conversation.
                let is_incoming = detail.id_autor != self.state.local_user.id;
                let viewing_this_chat = self.state.window_is_focused
                    && self.state.active_pane == ActiveWorkspacePane::ChatFeed
                    && detail.id_conversacion == self.state.active_conversacion_id;
                let is_dnd = self.state.local_user.estado_id == "est_dnd";
                if is_incoming
                    && !viewing_this_chat
                    && !self.state.is_conversation_muted_now(&detail.id_conversacion)
                {
                    if !is_dnd && !self.state.is_deafened {
                        self.state.audio_engine.play_notification_sound();
                    }
                    if self.state.windows_notifications_enabled {
                        let conv_opt = self
                            .state
                            .conversaciones
                            .iter()
                            .find(|c| c.id == detail.id_conversacion);
                        let notif_title = match conv_opt {
                            Some(c) if c.es_grupo() => {
                                format!("{} · {}", detail.autor_nombre, c.titulo)
                            }
                            _ => detail.autor_nombre.clone(),
                        };
                        let notif_body = detail.plain_text_display();
                        let avatar_ref = match conv_opt {
                            Some(c)
                                if c.es_grupo()
                                    && c.url_foto
                                        .as_deref()
                                        .is_some_and(|u| u.starts_with("/api/v1/avatars/")) =>
                            {
                                c.url_foto.as_deref()
                            }
                            _ => self
                                .state
                                .todos_usuarios
                                .iter()
                                .find(|u| u.id == detail.id_autor)
                                .and_then(|u| u.url_foto_perfil.as_deref())
                                .or_else(|| conv_opt.and_then(|c| c.url_foto.as_deref())),
                        };
                        let avatar_path = self.resolve_notification_avatar_png(avatar_ref);
                        show_desktop_notification_rich(
                            &notif_title,
                            &notif_body,
                            avatar_path.as_deref(),
                            Some(&detail.id_conversacion),
                        );
                    }
                }

                let is_active_chat = detail.id_conversacion == self.state.active_conversacion_id;
                let msg_already_in_active =
                    is_active_chat && self.state.mensajes.iter().any(|m| m.id == detail.id);

                // Durably store into local account vault and schedule Store-and-Forward ACK!
                if is_incoming {
                    self.persist_incoming_and_schedule_acks(
                        std::slice::from_ref(&detail),
                        download_tasks,
                    );
                } else {
                    let st = self.initial_sent_delivery_status(&detail.id_conversacion);
                    let _ = self
                        .state
                        .persist_messages_to_vault(std::slice::from_ref(&detail), Some(st));
                }

                if !is_incoming && is_active_chat {
                    if let Some(slot) = self.state.mensajes.iter_mut().find(|m| {
                        m.id.starts_with("optimistic_") && m.contenido == detail.contenido
                    }) {
                        let old_id = slot.id.clone();
                        if let Some(flight) = self.state.sending_flight.as_mut() {
                            if flight.message_id == old_id {
                                flight.message_id = detail.id.clone();
                            }
                        }
                    }
                    self.state.mensajes.retain(|m| {
                        !(m.id.starts_with("optimistic_") && m.contenido == detail.contenido)
                    });
                }

                self.state
                    .reload_conversation_from_vault(&detail.id_conversacion);
                self.state.merge_vault_previews_into_conversaciones();

                if is_active_chat {
                    if !msg_already_in_active {
                        if detail.parsed_attachment().is_none() {
                            for url in extract_urls_from_text(&detail.contenido) {
                                if is_rich_social_platform(&url)
                                    && !self.state.link_previews.contains_key(&url)
                                {
                                    self.state.link_previews.insert(url.clone(), None);
                                    download_tasks.push(spawn_unfurl_social_link(url));
                                }
                            }
                        }
                        if is_incoming {
                            *need_scroll = true;
                        }
                    }
                    // Mark read immediately since user is viewing this chat
                    let api = self.state.api.clone();
                    let cid = self.state.active_conversacion_id.clone();
                    download_tasks.push(Task::perform(
                        async move {
                            let _ = api.mark_conversation(&cid, true).await;
                            Ok(None)
                        },
                        EchoUiMessage::NetworkActionResult,
                    ));
                } else {
                    *need_sync = true;
                }
            }
            WsPacket::CallInvite {
                call_id,
                conversacion_id,
                caller_id,
                caller_name,
                caller_avatar,
                with_video,
                audio_mode,
            } => {
                if caller_id == self.state.local_user.id
                    || self
                        .state
                        .local_timeout_remaining_secs(&conversacion_id)
                        .is_some()
                {
                    return;
                }
                if let Some(ref url) = caller_avatar {
                    if url.starts_with("/api/v1/avatars/")
                        && !self.state.avatar_handles.contains_key(url)
                    {
                        download_tasks.push(spawn_download_avatar(
                            self.state.api.clone(),
                            url.clone(),
                        ));
                    }
                }
                match self.state.call_phase.clone() {
                    CallSessionPhase::Idle => {
                        if self.state.windows_notifications_enabled
                            && !self.state.window_is_focused
                            && !self.state.is_conversation_muted_now(&conversacion_id)
                        {
                            let conv_opt = self
                                .state
                                .conversaciones
                                .iter()
                                .find(|c| c.id == conversacion_id);
                            let (toast_title, toast_body, avatar_ref) = match conv_opt {
                                Some(c) if c.es_grupo() => (
                                    format!("Llamada en {}", c.titulo),
                                    format!("{caller_name} inició una llamada"),
                                    c.url_foto
                                        .as_deref()
                                        .filter(|u| u.starts_with("/api/v1/avatars/"))
                                        .or(caller_avatar.as_deref())
                                        .or(c.url_foto.as_deref()),
                                ),
                                _ => (
                                    format!("Llamada entrante · {caller_name}"),
                                    "Pulsa Aceptar o Rechazar para responder.".to_owned(),
                                    caller_avatar.as_deref(),
                                ),
                            };
                            let avatar_path = self.resolve_notification_avatar_png(avatar_ref);
                            show_incoming_call_notification(
                                &toast_title,
                                &toast_body,
                                avatar_path.as_deref(),
                                &call_id,
                                &conversacion_id,
                            );
                        }
                        self.state.incoming_ring_last_seen_at = Some(Instant::now());
                        self.state.call_phase = CallSessionPhase::IncomingRinging {
                            call_id,
                            conversacion_id,
                            caller_id,
                            caller_name,
                            caller_avatar,
                            with_video,
                            audio_mode,
                        };
                        self.state.audio_engine.set_ringtone_mode(RINGTONE_INCOMING);
                    }
                    CallSessionPhase::IncomingRinging {
                        call_id: cur_cid, ..
                    } if cur_cid == call_id => {
                        // Refresh heartbeat watchdog silently (no duplicate ringtone/toast!)
                        self.state.incoming_ring_last_seen_at = Some(Instant::now());
                    }
                    CallSessionPhase::OutgoingRinging {
                        conversacion_id: cur_conv,
                        target_title,
                        ..
                    } if cur_conv == conversacion_id => {
                        // Simultaneous-calling glare OR joining an ongoing room in the exact same chat:
                        // automatically converge into the authoritative `call_id` immediately!
                        let _ = self.accept_call_into_active(
                            call_id,
                            conversacion_id,
                            caller_id,
                            caller_name,
                            caller_avatar,
                            audio_mode,
                            target_title,
                        );
                    }
                    CallSessionPhase::Active {
                        call_id: cur_cid,
                        conversacion_id: cur_conv,
                        ..
                    } if cur_conv == conversacion_id && cur_cid == call_id => {
                        // Re-announce presence & P2P offer if the caller reconnected/refreshed
                        if let Some(ref ws) = self.state.ws {
                            ws.send(WsPacket::CallJoin {
                                call_id: call_id.clone(),
                                conversacion_id: conversacion_id.clone(),
                                with_video: self.state.selected_webcam.is_some(),
                            });
                        }
                        self.send_p2p_offer_to(&call_id, &conversacion_id, &caller_id);
                        self.broadcast_local_call_state();
                    }
                    _ => {}
                }
            }
            WsPacket::CallJoin { .. } => {}
            WsPacket::CallRoomState {
                conversacion_id,
                room,
            } => {
                // 1. Update authoritative active-call map powering the unified green "Unirse" button!
                match &room {
                    Some(r) if !r.participants.is_empty() && !r.call_id.is_empty() => {
                        for p in &r.participants {
                            if let Some(ref url) = p.url_foto_perfil {
                                if url.starts_with("/api/v1/avatars/")
                                    && !self.state.avatar_handles.contains_key(url)
                                {
                                    download_tasks.push(spawn_download_avatar(
                                        self.state.api.clone(),
                                        url.clone(),
                                    ));
                                }
                            }
                        }
                        self.state
                            .active_calls_by_conv
                            .insert(conversacion_id.clone(), r.clone());
                    }
                    _ => {
                        self.state.active_calls_by_conv.remove(&conversacion_id);
                    }
                }

                // 2. Reconcile our active / ringing call phase against the authoritative server room!
                match room {
                    None => match &self.state.call_phase {
                        CallSessionPhase::IncomingRinging {
                            conversacion_id: cur_conv,
                            ..
                        } if cur_conv == &conversacion_id => {
                            self.state.teardown_call_media();
                        }
                        CallSessionPhase::OutgoingRinging {
                            conversacion_id: cur_conv,
                            ..
                        }
                        | CallSessionPhase::Active {
                            conversacion_id: cur_conv,
                            ..
                        } if cur_conv == &conversacion_id => {
                            self.state.teardown_call_media();
                            self.state.status_banner =
                                Some("La llamada ha finalizado.".to_owned());
                        }
                        _ => {}
                    },
                    Some(r) => {
                        let local_uid = self.state.local_user.id.clone();
                        let local_in_room = r.participants.iter().any(|p| p.user_id == local_uid);
                        match self.state.call_phase.clone() {
                            CallSessionPhase::OutgoingRinging {
                                call_id: cur_cid,
                                conversacion_id: cur_conv,
                                target_title,
                                ..
                            } if cur_conv == conversacion_id && local_in_room => {
                                // Converge onto authoritative `r.call_id` (prevents simultaneous-call split-brain
                                // even when the original initiator left and tried to start a new call!)
                                if r.call_id != cur_cid || r.participants.len() >= 2 {
                                    self.state.audio_engine.set_ringtone_mode(RINGTONE_SILENT);
                                    self.state.audio_engine.set_in_call(true);
                                    if r.audio_mode == "2D" || r.audio_mode == "3D" {
                                        self.state.device_config.modo_audio_llamada =
                                            r.audio_mode.clone();
                                    }
                                    self.state.call_started_at = Some(Instant::now());
                                    self.state.outgoing_ring_started_at = None;
                                    self.state.outgoing_last_invite_at = None;
                                    self.state.call_phase = CallSessionPhase::Active {
                                        call_id: r.call_id.clone(),
                                        conversacion_id: conversacion_id.clone(),
                                        title: target_title,
                                    };
                                    self.reconcile_active_call_roster(&r);
                                    self.broadcast_local_call_state();
                                }
                            }
                            CallSessionPhase::Active {
                                call_id: cur_cid,
                                conversacion_id: cur_conv,
                                title,
                            } if cur_conv == conversacion_id => {
                                if !local_in_room {
                                    self.state.teardown_call_media();
                                } else {
                                    if cur_cid != r.call_id {
                                        self.state.call_phase = CallSessionPhase::Active {
                                            call_id: r.call_id.clone(),
                                            conversacion_id: conversacion_id.clone(),
                                            title,
                                        };
                                    }
                                    self.reconcile_active_call_roster(&r);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            WsPacket::CallAccept {
                call_id,
                conversacion_id,
                user_id,
                user_name,
                user_handle,
                user_avatar,
            } => {
                if user_id == self.state.local_user.id {
                    return;
                }
                if let Some(ref url) = user_avatar {
                    if url.starts_with("/api/v1/avatars/")
                        && !self.state.avatar_handles.contains_key(url)
                    {
                        download_tasks.push(spawn_download_avatar(
                            self.state.api.clone(),
                            url.clone(),
                        ));
                    }
                }
                let matches_call = match &self.state.call_phase {
                    CallSessionPhase::OutgoingRinging { call_id: cid, .. }
                    | CallSessionPhase::Active { call_id: cid, .. } => cid == &call_id,
                    _ => false,
                };
                if matches_call {
                    if let CallSessionPhase::OutgoingRinging { target_title, .. } =
                        self.state.call_phase.clone()
                    {
                        self.state.audio_engine.set_ringtone_mode(RINGTONE_SILENT);
                        self.state.audio_engine.set_in_call(true);
                        self.state.call_started_at = Some(Instant::now());
                        self.state.outgoing_ring_started_at = None;
                        self.state.outgoing_last_invite_at = None;
                        self.state.solo_active_since = None;
                        self.state.call_phase = CallSessionPhase::Active {
                            call_id: call_id.clone(),
                            conversacion_id: conversacion_id.clone(),
                            title: target_title,
                        };
                    }
                    self.state.solo_active_since = None;
                    self.state.ensure_local_call_participant();
                    let was_present = self
                        .state
                        .spatial_avatars
                        .iter()
                        .any(|p| p.user_id == user_id);
                    self.state.upsert_remote_call_participant(
                        &user_id,
                        &user_name,
                        &user_handle,
                        user_avatar.as_deref(),
                    );
                    if !was_present {
                        self.state
                            .audio_engine
                            .play_app_sound(AppSoundKind::CallJoin);
                    }
                    // Send our direct P2P STUN/LAN + X25519 offer to the accepting peer
                    self.state
                        .p2p_offer_retries
                        .insert(user_id.clone(), (Instant::now(), 0));
                    self.send_p2p_offer_to(&call_id, &conversacion_id, &user_id);
                    self.broadcast_local_call_state();
                }
            }
            WsPacket::CallReject {
                call_id,
                conversacion_id,
                user_id,
            } => {
                if let CallSessionPhase::OutgoingRinging {
                    call_id: cid,
                    target_title,
                    ..
                } = self.state.call_phase.clone()
                {
                    if cid == call_id && user_id != self.state.local_user.id {
                        let is_group = self
                            .state
                            .conversaciones
                            .iter()
                            .find(|c| c.id == conversacion_id)
                            .is_some_and(echo_storage::models::ConversacionSummary::es_grupo);
                        if !is_group {
                            // Silence outgoing ringtone yet keep the 1-to-1 room open so the peer can
                            // still click the unified green "Unirse" button if they dismissed by mistake!
                            self.state.audio_engine.set_ringtone_mode(RINGTONE_SILENT);
                            self.state.audio_engine.set_in_call(true);
                            self.state.outgoing_ring_started_at = None;
                            self.state.outgoing_last_invite_at = None;
                            self.state.call_started_at = Some(Instant::now());
                            self.state.solo_active_since = Some(Instant::now());
                            self.state.call_phase = CallSessionPhase::Active {
                                call_id,
                                conversacion_id,
                                title: target_title.clone(),
                            };
                            self.state.status_banner = Some(format!(
                                "{target_title} rechazó la llamada. Puedes colgar o esperar a que se una."
                            ));
                        }
                    }
                }
            }
            WsPacket::CallHangup {
                call_id,
                conversacion_id,
                user_id,
            } => {
                if user_id == self.state.local_user.id {
                    return;
                }
                match &self.state.call_phase {
                    CallSessionPhase::IncomingRinging {
                        call_id: cid,
                        conversacion_id: cur_conv,
                        caller_id,
                        ..
                    } if cid == &call_id
                        || (cur_conv == &conversacion_id && caller_id == &user_id) =>
                    {
                        dismiss_incoming_call_notification();
                        self.state.teardown_call_media();
                    }
                    CallSessionPhase::Active {
                        call_id: cid,
                        conversacion_id: cur_conv,
                        ..
                    } if cid == &call_id
                        || (cur_conv == &conversacion_id && call_id.is_empty()) =>
                    {
                        self.remove_remote_call_peer(&user_id);
                        // NEVER kick the surviving participant out of the call (works for groups AND 1-to-1!):
                        // the survivor remains in Active while the departed peer gets the green "Unirse" button.
                        if self.state.spatial_avatars.len() <= 1 {
                            self.state
                                .solo_active_since
                                .get_or_insert_with(Instant::now);
                        }
                        self.state.sync_mosaic_tile_targets();
                    }
                    _ => {}
                }
            }
            WsPacket::P2pOffer {
                call_id,
                conversacion_id,
                from_user_id,
                to_user_id,
                public_addr,
                local_addr,
                ipv6_addr,
                x25519_pubkey_hex,
            } => {
                if to_user_id != self.state.local_user.id || from_user_id == self.state.local_user.id
                {
                    return;
                }
                let active_matches = matches!(
                    &self.state.call_phase,
                    CallSessionPhase::Active { call_id: cid, .. }
                    | CallSessionPhase::OutgoingRinging { call_id: cid, .. }
                        if cid == &call_id
                );
                if active_matches {
                    let mut key_new_or_rotated = false;
                    let mut peer_connected = false;
                    if let Some(ref p2p) = self.state.p2p {
                        key_new_or_rotated = p2p.register_peer_full(
                            &from_user_id,
                            public_addr.as_deref(),
                            local_addr.as_deref(),
                            ipv6_addr.as_deref(),
                            &x25519_pubkey_hex,
                        );
                        peer_connected = p2p.has_connected_peer(&from_user_id);
                    }
                    self.attach_p2p_to_screen_capture();
                    if let Some(ref scr) = self.state.screen_capture {
                        scr.request_preview_refresh();
                        scr.request_keyframe();
                    }
                    self.state
                        .audio_engine
                        .set_call_tx_sink(self.make_p2p_audio_sink());

                    let peer_was_missing = !self
                        .state
                        .spatial_avatars
                        .iter()
                        .any(|p| p.user_id == from_user_id);
                    if peer_was_missing {
                        let (name, handle, av) = self
                            .state
                            .todos_usuarios
                            .iter()
                            .find(|u| u.id == from_user_id)
                            .map_or_else(
                                || ("Participante".to_owned(), "usuario".to_owned(), None),
                                |u| {
                                    (
                                        u.nombre.clone(),
                                        u.id_publico.clone(),
                                        u.url_foto_perfil.clone(),
                                    )
                                },
                            );
                        self.state.upsert_remote_call_participant(
                            &from_user_id,
                            &name,
                            &handle,
                            av.as_deref(),
                        );
                        self.state
                            .audio_engine
                            .play_app_sound(AppSoundKind::CallJoin);
                        self.state.solo_active_since = None;
                    }

                    // Always echo back our P2pOffer when the peer is new, rotated keys (rejoined/restarted),
                    // or isn't connected yet (throttled at 1.2 s to prevent offer loops!).
                    let cooldown_ok = self
                        .state
                        .p2p_offer_last_replied_at
                        .get(&from_user_id)
                        .map_or(true, |t| t.elapsed() >= P2P_OFFER_REPLY_COOLDOWN);
                    if peer_was_missing || key_new_or_rotated || (!peer_connected && cooldown_ok) {
                        self.state
                            .p2p_offer_last_replied_at
                            .insert(from_user_id.clone(), Instant::now());
                        self.send_p2p_offer_to(&call_id, &conversacion_id, &from_user_id);
                        if self.state.screen_capture.is_some()
                            || self.state.webcam_capture.is_some()
                        {
                            self.broadcast_local_call_state();
                        }
                    }
                }
            }
            WsPacket::CallStateUpdate {
                call_id,
                user_id,
                x,
                z,
                is_muted,
                self_muted,
                server_muted,
                is_deafened,
                self_deafened,
                server_deafened,
                has_camera,
                is_sharing_screen,
                ..
            } => {
                if user_id == self.state.local_user.id {
                    return;
                }
                if matches!(&self.state.call_phase, CallSessionPhase::Active { call_id: cid, .. } if cid == &call_id)
                {
                    let room_id = self.state.spatial_room_id;
                    if let Some(peer) = self
                        .state
                        .spatial_avatars
                        .iter_mut()
                        .find(|p| p.user_id == user_id)
                    {
                        if let Ok(pos) = Position3D::try_new(room_id, x, 0.0, z) {
                            peer.position = pos;
                        }
                        // Backwards-compatible privacy default: if a legacy client sets `is_muted = true`
                        // without populating `self_muted`/`server_muted`, treat it as `self_muted` so nobody
                        // can ever force-unmute their microphone!
                        let eff_self_muted = if is_muted && !self_muted && !server_muted {
                            true
                        } else {
                            self_muted
                        };
                        let eff_self_deafened = if is_deafened && !self_deafened && !server_deafened {
                            true
                        } else {
                            self_deafened
                        };
                        peer.self_muted = eff_self_muted;
                        peer.server_muted = server_muted;
                        peer.is_muted = is_muted || eff_self_muted || server_muted;
                        peer.self_deafened = eff_self_deafened;
                        peer.server_deafened = server_deafened;
                        peer.is_deafened = is_deafened || eff_self_deafened || server_deafened;
                        peer.has_camera = has_camera;
                        peer.is_sharing_screen = is_sharing_screen;
                    }
                    if !has_camera {
                        self.state.remote_webcam_frames.remove(&user_id);
                    }
                    if is_sharing_screen {
                        let is_new = !self.state.remote_screen_tiles.contains_key(&user_id);
                        let _ = self.state.ensure_remote_screen_tile(&user_id);
                        if is_new {
                            self.state.sync_mosaic_tile_targets();
                        }
                    } else {
                        let removed_frame =
                            self.state.remote_screen_frames.remove(&user_id).is_some();
                        let removed_tile =
                            self.state.remote_screen_tiles.remove(&user_id).is_some();
                        self.state.remote_video_decoder.reset_screen_stream(&user_id);
                        self.state.audio_engine.clear_remote_screen_audio(&user_id);
                        if matches!(
                            &self.state.call_fullscreen_video,
                            Some(crate::state::CallFullscreenTarget::RemoteScreen(cur)) if cur == &user_id
                        ) {
                            self.state.call_fullscreen_video = None;
                            self.state.call_pip.reset();
                        }
                        if removed_frame || removed_tile {
                            self.state.sync_mosaic_tile_targets();
                        }
                    }
                    // Immediately update 3D binaural HRTF audio when a remote peer moves!
                    self.refresh_audio_mixer_gains();
                }
            }
            WsPacket::MessageDeleted {
                msg_id,
                conversacion_id,
                tombstone_text,
            } => {
                self.apply_message_deleted_tombstone(&msg_id, &conversacion_id, &tombstone_text);
                *need_sync = true;
            }
            WsPacket::CallModeration {
                conversacion_id,
                target_user_id,
                action,
                duration_secs,
                expira_en,
                ..
            } => {
                if action == "kick"
                    && self.state.call_context_conv_id() == conversacion_id
                    && !matches!(self.state.call_phase, CallSessionPhase::Idle)
                    && target_user_id != self.state.local_user.id
                {
                    let secs = duration_secs.unwrap_or(10).clamp(1, 30);
                    self.state.call_kick_cooldowns.insert(
                        target_user_id.clone(),
                        Instant::now() + Duration::from_secs(secs),
                    );
                }
                if target_user_id == self.state.local_user.id {
                    match action.as_str() {
                        "kick" => {
                            if self.state.call_context_conv_id() == conversacion_id
                                && !matches!(self.state.call_phase, CallSessionPhase::Idle)
                            {
                                self.state
                                    .audio_engine
                                    .play_app_sound(AppSoundKind::CallLeave);
                                self.handle_hangup_active_call();
                                self.state.status_banner = Some(
                                    "Te han echado de la llamada. Puedes volver a unirte cuando quieras."
                                        .to_owned(),
                                );
                            }
                        }
                        "timeout" => {
                            if self.state.call_context_conv_id() == conversacion_id
                                && !matches!(self.state.call_phase, CallSessionPhase::Idle)
                            {
                                self.state
                                    .audio_engine
                                    .play_app_sound(AppSoundKind::CallLeave);
                                self.handle_hangup_active_call();
                            }
                            let secs = duration_secs.unwrap_or(30);
                            self.state
                                .active_timeouts
                                .retain(|t| !(t.id_conversacion == conversacion_id && t.id_usuario == target_user_id));
                            self.state.active_timeouts.push(ExpulsionTemporalDto {
                                id_conversacion: conversacion_id,
                                id_usuario: target_user_id,
                                expira_en: expira_en.unwrap_or_default(),
                                segundos_restantes: secs,
                            });
                            self.state.timeouts_synced_at = Instant::now();
                            self.state.status_banner = Some(format!(
                                "Has sido expulsado temporalmente de este grupo durante {}.",
                                EchoUiState::format_countdown(secs)
                            ));
                        }
                        "lift_timeout" => {
                            self.state.active_timeouts.retain(|t| {
                                !(t.id_conversacion == conversacion_id
                                    && t.id_usuario == target_user_id)
                            });
                            self.state.status_banner = Some(
                                "Se ha retirado tu expulsión temporal. Ya puedes escribir y unirte a llamadas."
                                    .to_owned(),
                            );
                        }
                        "mute" => {
                            if let Some(local) = self
                                .state
                                .spatial_avatars
                                .iter_mut()
                                .find(|p| p.user_id == self.state.local_user.id)
                            {
                                // Server/admin mute NEVER overwrites `self_muted`!
                                local.server_muted = true;
                                local.is_muted = true;
                            }
                            self.state.audio_engine.set_mic_muted(true);
                            self.state
                                .audio_engine
                                .play_app_sound(AppSoundKind::MuteToggle);
                            self.broadcast_local_call_state();
                            self.state.status_banner = Some(
                                "Un administrador silenció tu micrófono. Puedes desilenciarte desde Controles."
                                    .to_owned(),
                            );
                        }
                        "unmute" => {
                            // STRICT PRIVACY INVARIANT: Remote "unmute" may ONLY lift an admin `server_muted`
                            // flag and MUST NEVER unmute a user who muted themselves (`self_muted == true`)!
                            let mut lifted_server_mute = false;
                            let mut still_muted = self.state.is_deafened;
                            if let Some(local) = self
                                .state
                                .spatial_avatars
                                .iter_mut()
                                .find(|p| p.user_id == self.state.local_user.id)
                            {
                                if local.server_muted {
                                    local.server_muted = false;
                                    lifted_server_mute = true;
                                }
                                still_muted = local.self_muted || local.server_muted || self.state.is_deafened;
                                local.is_muted = still_muted;
                            }
                            if lifted_server_mute {
                                self.state.audio_engine.set_mic_muted(still_muted);
                                self.state
                                    .audio_engine
                                    .play_app_sound(AppSoundKind::MuteToggle);
                                self.broadcast_local_call_state();
                            }
                        }
                        "deafen" => {
                            self.state.is_deafened = true;
                            if let Some(local) = self
                                .state
                                .spatial_avatars
                                .iter_mut()
                                .find(|p| p.user_id == self.state.local_user.id)
                            {
                                local.server_deafened = true;
                                local.server_muted = true;
                                local.is_deafened = true;
                                local.is_muted = true;
                            }
                            self.state.audio_engine.set_deafened(true);
                            self.state.audio_engine.set_mic_muted(true);
                            self.state
                                .audio_engine
                                .play_app_sound(AppSoundKind::DeafenToggle);
                            self.broadcast_local_call_state();
                            self.state.status_banner = Some(
                                "Un administrador te ha ensordecido. Puedes desensordecerte desde Controles."
                                    .to_owned(),
                            );
                        }
                        "undeafen" => {
                            // STRICT PRIVACY INVARIANT: Remote "undeafen" ONLY lifts `server_deafened`/`server_muted`,
                            // NEVER overriding `self_deafened` or `self_muted`!
                            let mut lifted = false;
                            let mut still_deafened = false;
                            let mut still_muted = false;
                            if let Some(local) = self
                                .state
                                .spatial_avatars
                                .iter_mut()
                                .find(|p| p.user_id == self.state.local_user.id)
                            {
                                if local.server_deafened {
                                    local.server_deafened = false;
                                    local.server_muted = false;
                                    lifted = true;
                                }
                                still_deafened = local.self_deafened || local.server_deafened;
                                still_muted = local.self_muted || local.server_muted || still_deafened;
                                local.is_deafened = still_deafened;
                                local.is_muted = still_muted;
                            }
                            if lifted {
                                self.state.is_deafened = still_deafened;
                                self.state.audio_engine.set_deafened(still_deafened);
                                self.state.audio_engine.set_mic_muted(still_muted);
                                self.state
                                    .audio_engine
                                    .play_app_sound(AppSoundKind::DeafenToggle);
                                self.broadcast_local_call_state();
                            }
                        }
                        _ => {}
                    }
                } else if matches!(action.as_str(), "timeout" | "lift_timeout") {
                    *need_sync = true;
                }
            }
            WsPacket::MessageDelivered {
                msg_id,
                ..
            } => {
                if let Some(ref vault) = self.state.local_vault {
                    vault.mark_message_delivered(&msg_id);
                }
                self.state
                    .message_delivery_statuses
                    .insert(msg_id, LocalDeliveryStatus::Delivered);
            }
            WsPacket::MessageDeliveryExpired { failure } => {
                if let Some(ref vault) = self.state.local_vault {
                    vault.mark_message_expired(&failure);
                }
                self.state.message_delivery_statuses.insert(
                    failure.message_id.clone(),
                    LocalDeliveryStatus::Expired(failure.recipient_name.clone()),
                );
                let fid = failure.id;
                let api_f = self.state.api.clone();
                download_tasks.push(Task::perform(
                    async move {
                        let _ = api_f.ack_delivery_failures(&[fid]).await;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                ));
            }
            WsPacket::HistorySyncOfferPrompt {
                request_id,
                conversacion_id,
                requester_id,
                requester_name,
                requester_pubkey_hex,
            } => {
                if requester_id != self.state.local_user.id
                    && !self
                        .state
                        .incoming_history_sync_offers
                        .iter()
                        .any(|o| o.request_id == request_id)
                {
                    self.state
                        .incoming_history_sync_offers
                        .push(IncomingHistorySyncOffer {
                            request_id,
                            conversacion_id,
                            requester_id,
                            requester_name,
                            requester_pubkey_hex,
                        });
                }
            }
            WsPacket::HistorySyncRoleAssigned {
                request_id,
                conversacion_id,
                role,
                standby_position,
                ..
            } => {
                self.handle_ws_history_sync_role_assigned(
                    &request_id,
                    &conversacion_id,
                    &role,
                    standby_position,
                );
            }
            WsPacket::HistorySyncDonorSelected {
                request_id,
                conversacion_id,
                donor_id,
                donor_name,
                donor_pubkey_hex,
                is_failover,
                standby_count,
            } => {
                self.handle_ws_history_sync_donor_selected(
                    &request_id,
                    &conversacion_id,
                    donor_id,
                    donor_name,
                    &donor_pubkey_hex,
                    is_failover,
                    standby_count,
                );
            }
            WsPacket::HistorySyncPayload {
                request_id,
                conversacion_id,
                from_user_id,
                to_user_id: _,
                seq,
                nonce_hex,
                ciphertext_hex,
            } => {
                self.handle_ws_history_sync_payload(
                    &request_id,
                    &conversacion_id,
                    &from_user_id,
                    seq,
                    &nonce_hex,
                    &ciphertext_hex,
                    download_tasks,
                );
            }
            WsPacket::HistorySyncCancel {
                request_id,
                conversacion_id: _,
                reason,
            } => {
                self.handle_ws_history_sync_cancel(&request_id, &reason);
            }
            WsPacket::HistorySyncRequest { .. } | WsPacket::HistorySyncAccept { .. } => {}
        }
    }

    fn ensure_ws_spawned(&mut self) {
        if self.state.is_authenticated && self.state.ws.is_none() {
            if let Some(tok) = self.state.api.token().map(str::to_owned) {
                self.state.ws = Some(WsConnectionHandle::spawn(self.state.api.ws_url(), tok));
            }
        }
    }

    fn send_outgoing_call_invite(&mut self) {
        let CallSessionPhase::OutgoingRinging {
            ref call_id,
            ref conversacion_id,
            with_video,
            ..
        } = self.state.call_phase
        else {
            return;
        };
        if let Some(ref ws) = self.state.ws {
            ws.send(WsPacket::CallInvite {
                call_id: call_id.clone(),
                conversacion_id: conversacion_id.clone(),
                caller_id: self.state.local_user.id.clone(),
                caller_name: self.state.local_user.nombre.clone(),
                caller_avatar: self.state.local_user.url_foto_perfil.clone(),
                with_video,
                audio_mode: self.state.device_config.modo_audio_llamada.clone(),
            });
            self.state.outgoing_last_invite_at = Some(Instant::now());
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn accept_call_into_active(
        &mut self,
        call_id: String,
        conversacion_id: String,
        peer_id: String,
        peer_name: String,
        peer_avatar: Option<String>,
        audio_mode: String,
        title: String,
    ) -> bool {
        if let Some(rem) = self.state.local_timeout_remaining_secs(&conversacion_id) {
            self.state.teardown_call_media();
            self.state.status_banner = Some(format!(
                "Estás expulsado temporalmente de este grupo. Podrás unirte en {}.",
                EchoUiState::format_countdown(rem)
            ));
            return false;
        }
        self.ensure_ws_spawned();
        self.state.audio_engine.set_ringtone_mode(RINGTONE_SILENT);

        // Reuse existing P2P session when auto-accepting simultaneous-calling glare, or start a fresh one
        if self.state.p2p.is_none() {
            match P2pMediaSession::start() {
                Ok(session) => {
                    self.configure_p2p_session(&session, &call_id);
                    self.state.p2p = Some(session);
                    self.state
                        .audio_engine
                        .set_call_tx_sink(self.make_p2p_audio_sink());
                    self.attach_p2p_to_screen_capture();
                    if let Some(ref scr) = self.state.screen_capture {
                        scr.request_preview_refresh();
                        scr.request_keyframe();
                    }
                }
                Err(err) => {
                    self.state.status_banner = Some(err);
                    self.state.teardown_call_media();
                    return false;
                }
            }
        }

        if audio_mode == "2D" || audio_mode == "3D" {
            self.state.device_config.modo_audio_llamada = audio_mode;
        }
        self.state.audio_engine.set_in_call(true);
        self.state.call_started_at = Some(Instant::now());
        self.state.outgoing_ring_started_at = None;
        self.state.outgoing_last_invite_at = None;
        self.state.incoming_ring_last_seen_at = None;
        self.state.solo_active_since = None;
        self.state.call_phase = CallSessionPhase::Active {
            call_id: call_id.clone(),
            conversacion_id: conversacion_id.clone(),
            title,
        };
        self.state.ensure_local_call_participant();
        let peer_handle = self
            .state
            .todos_usuarios
            .iter()
            .find(|u| u.id == peer_id)
            .map_or_else(|| "participante".to_owned(), |u| u.id_publico.clone());
        self.state.upsert_remote_call_participant(
            &peer_id,
            &peer_name,
            &peer_handle,
            peer_avatar.as_deref(),
        );

        // Also hydrate every other known participant if we already have the authoritative room roster
        if let Some(known_room) = self.state.active_call_for_conv(&conversacion_id).cloned() {
            for p in &known_room.participants {
                if p.user_id != self.state.local_user.id {
                    self.state.upsert_remote_call_participant(
                        &p.user_id,
                        &p.nombre,
                        &p.id_publico,
                        p.url_foto_perfil.as_deref(),
                    );
                }
            }
        }

        if let Some(ref ws) = self.state.ws {
            ws.send(WsPacket::CallAccept {
                call_id: call_id.clone(),
                conversacion_id: conversacion_id.clone(),
                user_id: self.state.local_user.id.clone(),
                user_name: self.state.local_user.nombre.clone(),
                user_handle: self.state.local_user.id_publico.clone(),
                user_avatar: self.state.local_user.url_foto_perfil.clone(),
            });
        }
        let remote_ids: Vec<String> = self
            .state
            .spatial_avatars
            .iter()
            .filter(|p| p.user_id != self.state.local_user.id)
            .map(|p| p.user_id.clone())
            .collect();
        let now = Instant::now();
        for uid in remote_ids {
            self.state.p2p_offer_retries.insert(uid.clone(), (now, 0));
            self.send_p2p_offer_to(&call_id, &conversacion_id, &uid);
        }
        self.broadcast_local_call_state();
        true
    }

    /// Removes a remote peer from the active call stage, P2P mesh, and screen/webcam state.
    fn remove_remote_call_peer(&mut self, user_id: &str) {
        let was_present = self
            .state
            .spatial_avatars
            .iter()
            .any(|p| p.user_id == user_id);
        self.state.spatial_avatars.retain(|p| p.user_id != user_id);
        if was_present && matches!(self.state.call_phase, CallSessionPhase::Active { .. }) {
            self.state
                .audio_engine
                .play_app_sound(AppSoundKind::CallLeave);
        }
        self.state.p2p_offer_retries.remove(user_id);
        self.state.p2p_offer_last_replied_at.remove(user_id);
        self.state.remote_webcam_frames.remove(user_id);
        self.state.remote_screen_frames.remove(user_id);
        self.state.remote_screen_tiles.remove(user_id);
        self.state.audio_engine.clear_remote_screen_audio(user_id);
        if matches!(
            &self.state.call_fullscreen_video,
            Some(crate::state::CallFullscreenTarget::RemoteScreen(cur)) if cur == user_id
        ) {
            self.state.call_fullscreen_video = None;
            self.state.call_pip.reset();
        }
        if let Some(ref p2p) = self.state.p2p {
            p2p.remove_peer(user_id);
        }
    }

    /// Reconciles `spatial_avatars` and the P2P mesh against an authoritative server `ActiveCallRoomDto`,
    /// guaranteeing every peer in the room exchanges `P2pOffer` and departed peers are cleaned up.
    fn reconcile_active_call_roster(&mut self, room: &ActiveCallRoomDto) {
        self.state.ensure_local_call_participant();
        let local_uid = self.state.local_user.id.clone();

        // 1. Remove any ghost remote peer no longer in the authoritative server roster
        let active_set: std::collections::HashSet<&str> = room
            .participants
            .iter()
            .map(|p| p.user_id.as_str())
            .collect();
        let stale_ids: Vec<String> = self
            .state
            .spatial_avatars
            .iter()
            .filter(|p| p.user_id != local_uid && !active_set.contains(p.user_id.as_str()))
            .map(|p| p.user_id.clone())
            .collect();
        for sid in stale_ids {
            self.remove_remote_call_peer(&sid);
        }

        // 2. Upsert every remote participant and send P2pOffer to anyone not yet connected in P2P
        let mut peers_needing_offer = Vec::new();
        let mut any_new_peer = false;
        for p in &room.participants {
            if p.user_id == local_uid {
                continue;
            }
            let was_present = self
                .state
                .spatial_avatars
                .iter()
                .any(|av| av.user_id == p.user_id);
            if !was_present {
                any_new_peer = true;
            }
            self.state.upsert_remote_call_participant(
                &p.user_id,
                &p.nombre,
                &p.id_publico,
                p.url_foto_perfil.as_deref(),
            );
            let is_connected = self
                .state
                .p2p
                .as_ref()
                .is_some_and(|p2p| p2p.has_connected_peer(&p.user_id));
            if !was_present || !is_connected {
                peers_needing_offer.push(p.user_id.clone());
            }
        }
        if any_new_peer {
            self.state
                .audio_engine
                .play_app_sound(AppSoundKind::CallJoin);
        }

        if self.state.spatial_avatars.len() >= 2 {
            self.state.solo_active_since = None;
        } else {
            self.state
                .solo_active_since
                .get_or_insert_with(Instant::now);
        }

        let now = Instant::now();
        for uid in peers_needing_offer {
            let cooldown_ok = self
                .state
                .p2p_offer_retries
                .get(&uid)
                .map_or(true, |&(last, _)| last.elapsed() >= P2P_OFFER_REPLY_COOLDOWN);
            if cooldown_ok {
                self.state
                    .p2p_offer_retries
                    .entry(uid.clone())
                    .and_modify(|(t, _)| *t = now)
                    .or_insert((now, 0));
                self.send_p2p_offer_to(&room.call_id, &room.conversacion_id, &uid);
            }
        }
        self.state.sync_mosaic_tile_targets();
    }

    /// Joins the single ongoing active call in `conversacion_id` without creating a second call
    /// or re-ringing existing participants (powers the unified green "Unirse" button in groups & 1-on-1).
    fn handle_join_existing_call(
        &mut self,
        conversacion_id: String,
        with_video: bool,
    ) -> Task<EchoUiMessage> {
        if let Some(rem) = self.state.local_timeout_remaining_secs(&conversacion_id) {
            self.state.status_banner = Some(format!(
                "Estás expulsado temporalmente de este grupo. Podrás unirte en {}.",
                EchoUiState::format_countdown(rem)
            ));
            return Task::none();
        }
        if self.state.is_local_in_call_for_conv(&conversacion_id) {
            return self.transition_to_pane(ActiveWorkspacePane::SpatialRoom3D);
        }
        let Some(room) = self.state.active_call_for_conv(&conversacion_id).cloned() else {
            self.state.status_banner = Some("La llamada ya ha finalizado.".to_owned());
            return Task::none();
        };

        // Never occupy two calls simultaneously: cleanly leave any other active/outgoing call first!
        match &self.state.call_phase {
            CallSessionPhase::Active { .. } | CallSessionPhase::OutgoingRinging { .. } => {
                self.handle_hangup_active_call();
            }
            CallSessionPhase::IncomingRinging {
                conversacion_id: ring_conv,
                ..
            } => {
                if ring_conv != &conversacion_id {
                    self.handle_reject_incoming_call();
                } else {
                    self.state.audio_engine.set_ringtone_mode(RINGTONE_SILENT);
                    self.state.incoming_ring_last_seen_at = None;
                }
            }
            CallSessionPhase::Idle => {}
        }

        self.ensure_ws_spawned();
        self.state.audio_engine.set_ringtone_mode(RINGTONE_SILENT);

        match P2pMediaSession::start() {
            Ok(session) => {
                self.configure_p2p_session(&session, &room.call_id);
                self.state.p2p = Some(session);
                self.state
                    .audio_engine
                    .set_call_tx_sink(self.make_p2p_audio_sink());
                self.attach_p2p_to_screen_capture();
                if let Some(ref scr) = self.state.screen_capture {
                    scr.request_preview_refresh();
                    scr.request_keyframe();
                }
            }
            Err(err) => {
                self.state.status_banner = Some(err);
                self.state.teardown_call_media();
                return Task::none();
            }
        }

        if room.audio_mode == "2D" || room.audio_mode == "3D" {
            self.state.device_config.modo_audio_llamada = room.audio_mode.clone();
        }
        let title = self
            .state
            .conversaciones
            .iter()
            .find(|c| c.id == conversacion_id)
            .map_or_else(|| "Llamada".to_owned(), |c| c.titulo.clone());

        self.state.audio_engine.set_in_call(true);
        self.state.call_started_at = Some(Instant::now());
        self.state.outgoing_ring_started_at = None;
        self.state.outgoing_last_invite_at = None;
        self.state.incoming_ring_last_seen_at = None;
        self.state.solo_active_since = None;
        self.state.call_phase = CallSessionPhase::Active {
            call_id: room.call_id.clone(),
            conversacion_id: conversacion_id.clone(),
            title,
        };
        self.state.ensure_local_call_participant();

        let mut download_tasks = Vec::new();
        for p in &room.participants {
            if p.user_id != self.state.local_user.id {
                if let Some(ref url) = p.url_foto_perfil {
                    if url.starts_with("/api/v1/avatars/")
                        && !self.state.avatar_handles.contains_key(url)
                    {
                        download_tasks.push(spawn_download_avatar(
                            self.state.api.clone(),
                            url.clone(),
                        ));
                    }
                }
                self.state.upsert_remote_call_participant(
                    &p.user_id,
                    &p.nombre,
                    &p.id_publico,
                    p.url_foto_perfil.as_deref(),
                );
            }
        }

        if with_video {
            if let Some(cam_idx) = self.state.selected_webcam {
                self.handle_select_webcam(Some(cam_idx));
            }
        }

        if let Some(ref ws) = self.state.ws {
            ws.send(WsPacket::CallJoin {
                call_id: room.call_id.clone(),
                conversacion_id: conversacion_id.clone(),
                with_video: self.state.selected_webcam.is_some(),
            });
        }
        let now = Instant::now();
        for p in &room.participants {
            if p.user_id != self.state.local_user.id {
                self.state
                    .p2p_offer_retries
                    .insert(p.user_id.clone(), (now, 0));
                self.send_p2p_offer_to(&room.call_id, &conversacion_id, &p.user_id);
            }
        }
        self.broadcast_local_call_state();

        let nav_task = self.transition_to_pane(ActiveWorkspacePane::SpatialRoom3D);
        if download_tasks.is_empty() {
            nav_task
        } else {
            download_tasks.push(nav_task);
            Task::batch(download_tasks)
        }
    }

    fn handle_start_outgoing_call(&mut self, with_video: bool) -> Task<EchoUiMessage> {
        let Some(conv) = self.state.active_conversacion().cloned() else {
            self.state.status_banner =
                Some("Selecciona primero una conversación o amigo para llamar.".to_owned());
            return Task::none();
        };
        if let Some(rem) = self.state.local_timeout_remaining_secs(&conv.id) {
            self.state.status_banner = Some(format!(
                "Estás expulsado temporalmente de este grupo. Podrás unirte en {}.",
                EchoUiState::format_countdown(rem)
            ));
            return Task::none();
        }
        // Single-call invariant: if already in THIS conversation's call, jump right back to it!
        if self.state.is_local_in_call_for_conv(&conv.id) {
            return self.transition_to_pane(ActiveWorkspacePane::SpatialRoom3D);
        }
        // Single-call invariant: if a call is ALREADY active in this conversation, ALWAYS join it instead of splitting!
        if self.state.active_call_for_conv(&conv.id).is_some() {
            return self.handle_join_existing_call(conv.id, with_video);
        }
        // If currently in another conversation's call, hang up cleanly before starting a new call!
        if !matches!(self.state.call_phase, CallSessionPhase::Idle) {
            self.handle_hangup_active_call();
        }
        self.ensure_ws_spawned();

        let call_id = format!("call_{}", Uuid::now_v7().simple());
        match P2pMediaSession::start() {
            Ok(session) => {
                self.configure_p2p_session(&session, &call_id);
                self.state.p2p = Some(session);
                self.state
                    .audio_engine
                    .set_call_tx_sink(self.make_p2p_audio_sink());
                self.attach_p2p_to_screen_capture();
                if let Some(ref scr) = self.state.screen_capture {
                    scr.request_preview_refresh();
                    scr.request_keyframe();
                }
            }
            Err(err) => {
                self.state.status_banner = Some(err);
                return Task::none();
            }
        }

        self.state.outgoing_ring_started_at = Some(Instant::now());
        self.state.outgoing_last_invite_at = None;
        self.state.solo_active_since = None;
        self.state.call_phase = CallSessionPhase::OutgoingRinging {
            call_id,
            conversacion_id: conv.id,
            target_title: conv.titulo,
            with_video,
        };
        self.state.ensure_local_call_participant();
        self.state.audio_engine.set_ringtone_mode(RINGTONE_OUTGOING);

        // If user clicked Video call and already has a webcam chosen, start it; otherwise stay camera-off until user selects one!
        if with_video {
            if let Some(cam_idx) = self.state.selected_webcam {
                self.handle_select_webcam(Some(cam_idx));
            }
        }

        self.send_outgoing_call_invite();
        if !self.state.ws_connected {
            self.state.status_banner =
                Some("Conectando con el servidor para iniciar la llamada...".to_owned());
        }
        self.transition_to_pane(ActiveWorkspacePane::SpatialRoom3D)
    }

    fn handle_accept_incoming_call(&mut self) -> Task<EchoUiMessage> {
        let CallSessionPhase::IncomingRinging {
            call_id,
            conversacion_id,
            caller_id,
            caller_name,
            caller_avatar,
            audio_mode,
            ..
        } = self.state.call_phase.clone()
        else {
            return Task::none();
        };

        let title = self
            .state
            .conversaciones
            .iter()
            .find(|c| c.id == conversacion_id)
            .map_or_else(|| caller_name.clone(), |c| c.titulo.clone());

        if self.accept_call_into_active(
            call_id,
            conversacion_id,
            caller_id,
            caller_name,
            caller_avatar,
            audio_mode,
            title,
        ) {
            self.transition_to_pane(ActiveWorkspacePane::SpatialRoom3D)
        } else {
            Task::none()
        }
    }

    fn handle_reject_incoming_call(&mut self) {
        if let CallSessionPhase::IncomingRinging {
            call_id,
            conversacion_id,
            ..
        } = self.state.call_phase.clone()
        {
            if let Some(ref ws) = self.state.ws {
                ws.send(WsPacket::CallReject {
                    call_id,
                    conversacion_id,
                    user_id: self.state.local_user.id.clone(),
                });
            }
        }
        self.state.teardown_call_media();
    }

    fn handle_hangup_active_call(&mut self) {
        match self.state.call_phase.clone() {
            CallSessionPhase::OutgoingRinging {
                call_id,
                conversacion_id,
                ..
            }
            | CallSessionPhase::Active {
                call_id,
                conversacion_id,
                ..
            } => {
                if let Some(ref ws) = self.state.ws {
                    ws.send(WsPacket::CallHangup {
                        call_id,
                        conversacion_id,
                        user_id: self.state.local_user.id.clone(),
                    });
                }
            }
            CallSessionPhase::IncomingRinging { .. } => {
                self.handle_reject_incoming_call();
                return;
            }
            CallSessionPhase::Idle => {}
        }
        self.state.teardown_call_media();
    }

    fn handle_select_webcam(&mut self, cam_opt: Option<u32>) {
        if let Some(prev) = self.state.webcam_capture.take() {
            prev.stop();
        }
        self.state.local_webcam_frame = None;
        self.state.selected_webcam = cam_opt;

        if let Some(idx) = cam_opt {
            match WebcamCaptureHandle::start(idx) {
                Ok(handle) => {
                    self.state.webcam_capture = Some(handle);
                }
                Err(err) => {
                    self.state.selected_webcam = None;
                    self.state.status_banner = Some(err);
                }
            }
        }

        if let Some(local) = self
            .state
            .spatial_avatars
            .iter_mut()
            .find(|p| p.user_id == self.state.local_user.id)
        {
            local.has_camera = self.state.selected_webcam.is_some();
        }
        self.broadcast_local_call_state();
    }

    fn send_p2p_offer_to(&self, call_id: &str, conversacion_id: &str, to_user_id: &str) {
        let (Some(ref ws), Some(ref p2p)) = (&self.state.ws, &self.state.p2p) else {
            return;
        };
        ws.send(WsPacket::P2pOffer {
            call_id: call_id.to_owned(),
            conversacion_id: conversacion_id.to_owned(),
            from_user_id: self.state.local_user.id.clone(),
            to_user_id: to_user_id.to_owned(),
            public_addr: p2p.public_addr.clone(),
            local_addr: p2p.local_addr.clone(),
            ipv6_addr: p2p.ipv6_addr.clone(),
            x25519_pubkey_hex: p2p.public_key_hex.clone(),
        });
    }

    fn broadcast_local_call_state(&self) {
        let CallSessionPhase::Active {
            ref call_id,
            ref conversacion_id,
            ..
        } = self.state.call_phase
        else {
            return;
        };
        let Some(ref ws) = self.state.ws else {
            return;
        };
        let local = self
            .state
            .spatial_avatars
            .iter()
            .find(|p| p.user_id == self.state.local_user.id);
        let (
            x,
            z,
            is_muted,
            self_muted,
            server_muted,
            self_deafened,
            server_deafened,
            has_camera,
            is_sharing_screen,
        ) = local.map_or(
            (
                0.0,
                0.0,
                false,
                false,
                false,
                self.state.is_deafened,
                false,
                self.state.selected_webcam.is_some(),
                self.state.screen_capture.is_some(),
            ),
            |p| {
                (
                    p.position.x,
                    p.position.z,
                    p.is_muted,
                    p.self_muted,
                    p.server_muted,
                    p.self_deafened,
                    p.server_deafened,
                    p.has_camera,
                    p.is_sharing_screen,
                )
            },
        );
        ws.send(WsPacket::CallStateUpdate {
            call_id: call_id.clone(),
            conversacion_id: conversacion_id.clone(),
            user_id: self.state.local_user.id.clone(),
            x,
            z,
            is_muted,
            self_muted,
            server_muted,
            is_deafened: self.state.is_deafened,
            self_deafened,
            server_deafened,
            has_camera,
            is_sharing_screen,
        });
    }

    fn refresh_audio_mixer_gains(&self) {
        /// Clean voice playback baseline boost (`+2 dB`) so calls sound clear and full at 100%,
        /// while still giving a full extra `2.0×` (+6 dB) when a user boosts someone to 200%.
        const VOICE_RX_BASELINE_GAIN: f32 = 1.25;
        let is_3d = self.state.device_config.modo_audio_llamada == "3D";
        let mut mix_map = HashMap::new();

        if is_3d {
            /// Crisp close-range 3D presence boost so nearby friends sound loud & clear, while
            /// realistic inverse-distance attenuation + true binaural HRTF (ITD, head-shadow LPF,
            /// rear-pinna cue, and subtle distant room cue) create genuine 360° depth!
            const SPATIAL_3D_NEAR_BOOST: f32 = 1.12;
            for (peer, cue) in self.state.compute_active_binaural_cues() {
                let vol = if self.state.locally_muted_peers.contains(&peer.user_id) {
                    0.0
                } else {
                    (peer.volume_pct / 100.0).clamp(0.0, 2.0)
                        * VOICE_RX_BASELINE_GAIN
                        * SPATIAL_3D_NEAR_BOOST
                };
                let sin_az = cue.azimuth_radians.sin().clamp(-1.0, 1.0);
                let cos_az = cue.azimuth_radians.cos().clamp(-1.0, 1.0);

                // Realistic near-vs-far dynamic range across the 21.2 m radar:
                // <= 1.8 m = 1.00 (loud & clear), 6 m = ~0.34, opposite corners (21.2 m) = 0.10 (-20 dB)!
                let dist_atten = cue.gain_attenuation.clamp(0.10, 1.0);

                // Front-vs-behind pinna cue: sounds behind the listener (+Z, cos_az < 0) experience
                // outer-ear high-frequency shadowing (down to ~3.6 kHz) & subtle -1.5 dB presence dip.
                let behind_factor = (-cos_az).max(0.0).powf(1.2);
                let pinna_gain = 1.0 - 0.16 * behind_factor;
                let pinna_cutoff_hz = 20_000.0 - 16_400.0 * behind_factor;

                // Strong binaural ILD panning (~12 dB contralateral shadow at ±90°!)
                // combined with Woodworth ITD microsecond delay in RemotePeerStream!
                let pan = sin_az * 0.91;
                let left_ild = ((1.0 - pan).max(0.06)).powf(0.62);
                let right_ild = ((1.0 + pan).max(0.06)).powf(0.62);

                let total_atten = dist_atten * pinna_gain * vol;
                let left_gain = left_ild * total_atten;
                let right_gain = right_ild * total_atten;

                // Contralateral head-shadow low-pass filter: far ear rolls off down to ~1.7 kHz at ±90°
                let head_shadow_l_hz = 20_000.0 - 18_300.0 * sin_az.max(0.0);
                let head_shadow_r_hz = 20_000.0 - 18_300.0 * (-sin_az).max(0.0);
                let lp_cutoff_l_hz = head_shadow_l_hz
                    .min(pinna_cutoff_hz)
                    .min(cue.air_absorption_cutoff_hz)
                    .clamp(1_400.0, 20_000.0);
                let lp_cutoff_r_hz = head_shadow_r_hz
                    .min(pinna_cutoff_hz)
                    .min(cue.air_absorption_cutoff_hz)
                    .clamp(1_400.0, 20_000.0);

                // Distance-scaled subtle early reflections (0% when close, ~16% across the room)
                let room_send = ((cue.distance_m - 2.0) / 14.0).clamp(0.0, 1.0) * 0.16;

                mix_map.insert(
                    peer.user_id.clone(),
                    PeerMixParams {
                        left_gain,
                        right_gain,
                        itd_seconds: cue.itd_seconds,
                        lp_cutoff_l_hz,
                        lp_cutoff_r_hz,
                        room_send,
                    },
                );
            }
        } else {
            for peer in &self.state.spatial_avatars {
                if peer.user_id == self.state.local_user.id {
                    continue;
                }
                let vol = if self.state.locally_muted_peers.contains(&peer.user_id) {
                    0.0
                } else {
                    (peer.volume_pct / 100.0).clamp(0.0, 2.0) * VOICE_RX_BASELINE_GAIN
                };
                mix_map.insert(
                    peer.user_id.clone(),
                    PeerMixParams {
                        left_gain: vol,
                        right_gain: vol,
                        itd_seconds: 0.0,
                        lp_cutoff_l_hz: 20_000.0,
                        lp_cutoff_r_hz: 20_000.0,
                        room_send: 0.0,
                    },
                );
            }
        }

        self.state.audio_engine.update_peer_mix(mix_map);
    }

    // =========================================================================
    // PROFILE, CHAT, GROUPS, FRIENDS, HARDWARE & CALENDAR ACTIONS
    // =========================================================================

    #[allow(clippy::too_many_lines)]
    fn update_workspace_actions(&mut self, message: EchoUiMessage) -> Task<EchoUiMessage> {
        match message {
            EchoUiMessage::OpenMyProfileModal => {
                self.close_context_menu_animated();
                self.state.nested_user_modal = None;
                self.state.nested_modal_closing = false;
                self.state.nested_modal_blur_levels = None;
                self.state.pending_nested_modal_open = None;
                self.state.nested_member_hidden = false;
                self.state.nested_member_morph = None;
                self.state.profile_name_input = self.state.local_user.nombre.clone();
                self.state.profile_handle_input = self.state.local_user.id_publico.clone();
                self.state.profile_email_input = self.state.local_user.correo.clone();
                self.state.profile_bio_input = self
                    .state
                    .local_user
                    .descripcion
                    .clone()
                    .unwrap_or_default();
                self.state.profile_color_input = self
                    .state
                    .local_user
                    .url_foto_perfil
                    .clone()
                    .unwrap_or_else(|| "#6366F1".to_owned());
                self.state.profile_avatar_uploading = false;
                self.state.profile_avatar_feedback = None;
                let origin = self.clicked_origin(
                    self.state.window_width * 0.5 - 64.0,
                    34.0,
                    40.0,
                    40.0,
                    20.0,
                    ModalSourceKind::MyProfileAvatar,
                );
                return self.open_modal_animated(ActiveModal::MyProfile, origin);
            }
            EchoUiMessage::ProfileNameChanged(val) => {
                self.state.profile_name_input = val;
            }
            EchoUiMessage::ProfileHandleChanged(val) => {
                self.state.profile_handle_input = val;
            }
            EchoUiMessage::ProfileEmailChanged(val) => {
                self.state.profile_email_input = val;
            }
            EchoUiMessage::ProfileBioChanged(val) => {
                self.state.profile_bio_input = val;
            }
            EchoUiMessage::ProfileColorSelected(hex) => {
                self.state.profile_color_input = hex;
                self.state.profile_avatar_feedback = None;
            }
            EchoUiMessage::PickProfileAvatarFile => {
                if self.state.profile_avatar_uploading {
                    return Task::none();
                }
                return Task::perform(pick_image_with_rfd(), EchoUiMessage::ProfileAvatarFilePicked);
            }
            EchoUiMessage::ProfileAvatarFilePicked(Some(path)) => {
                self.state.profile_avatar_uploading = true;
                self.state.profile_avatar_feedback = None;
                let api = self.state.api.clone();
                return Task::perform(
                    async move {
                        let png_bytes = tokio::task::spawn_blocking(move || {
                            prepare_avatar_png_bytes(&path)
                        })
                        .await
                        .map_err(|_| "Error procesando la imagen de perfil.".to_owned())??;
                        let uploaded = api
                            .upload_avatar_bytes(png_bytes.clone(), "avatar.png")
                            .await?;
                        Ok((uploaded.url_foto_perfil, png_bytes))
                    },
                    EchoUiMessage::ProfileAvatarUploaded,
                );
            }
            EchoUiMessage::ProfileAvatarFilePicked(None) => {}
            EchoUiMessage::ProfileAvatarUploaded(res) => {
                self.state.profile_avatar_uploading = false;
                match res {
                    Ok((new_url, png_bytes)) => {
                        // Sync BOTH local_user AND profile_color_input so clicking "Guardar Cambios"
                        // preserves the newly uploaded photo instead of reverting it to the old hex color!
                        self.state.local_user.url_foto_perfil = Some(new_url.clone());
                        self.state.profile_color_input = new_url.clone();
                        self.state.profile_avatar_feedback =
                            Some((false, "Foto de perfil actualizada.".to_owned()));
                        self.state.status_banner = None;

                        // Cache the uploaded PNG immediately on disk & GPU so it renders on frame 0
                        let fname = new_url
                            .rsplit('/')
                            .next()
                            .unwrap_or("avatar.png")
                            .replace(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '_', "_");
                        let dest = avatar_cache_dir().join(fname);
                        if std::fs::write(&dest, &png_bytes).is_ok() {
                            self.state.cache_avatar_path(new_url.clone(), dest);
                        }
                        for node in &mut self.state.spatial_avatars {
                            if node.user_id == self.state.local_user.id {
                                node.color_hex.clone_from(&new_url);
                            }
                        }
                        self.state.rebuild_known_users();
                        return self.spawn_sync_workspace();
                    }
                    Err(err) => {
                        self.state.profile_avatar_feedback = Some((true, err.clone()));
                        self.state.status_banner = Some(err);
                    }
                }
            }
            EchoUiMessage::SaveMyProfileSubmitted => {
                if self.state.profile_avatar_uploading {
                    self.state.profile_avatar_feedback = Some((
                        true,
                        "Espera un segundo a que termine de subirse tu foto de perfil.".to_owned(),
                    ));
                    return Task::none();
                }
                let api = self.state.api.clone();
                let nombre = self.state.profile_name_input.clone();
                let handle = self.state.profile_handle_input.clone();
                let correo = self.state.profile_email_input.clone();
                let bio = self.state.profile_bio_input.clone();
                let estado_id = self.state.local_user.estado_id.clone();
                let color = self.state.profile_color_input.clone();
                self.close_modal_animated();
                return Task::perform(
                    async move {
                        let _ = api
                            .update_profile(&nombre, &handle, &correo, &bio, &estado_id, &color)
                            .await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::ChangeLocalStatus(estado_id) => {
                let api = self.state.api.clone();
                return Task::perform(
                    async move {
                        api.update_status(&estado_id).await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::InspectUserByHandle(handle) => {
                self.close_context_menu_animated();
                if matches!(self.state.active_modal, ActiveModal::None) || self.state.modal_closing {
                    self.state.active_friend_morph = None;
                    self.state.modal_origin = self.clicked_origin(
                        self.state.window_width * 0.5,
                        self.state.window_height * 0.35,
                        180.0,
                        44.0,
                        14.0,
                        ModalSourceKind::ExternalContact,
                    );
                }
                let api = self.state.api.clone();
                return Task::perform(
                    async move { api.inspect_user(&handle).await },
                    EchoUiMessage::UserInspectedResult,
                );
            }
            EchoUiMessage::InspectUserById(uid) => {
                self.close_context_menu_animated();
                if matches!(self.state.active_modal, ActiveModal::None) || self.state.modal_closing {
                    self.state.active_friend_morph = None;
                    self.state.modal_origin = self.clicked_origin(
                        self.state.window_width * 0.5,
                        self.state.window_height * 0.35,
                        180.0,
                        44.0,
                        14.0,
                        ModalSourceKind::ExternalContact,
                    );
                }
                let api = self.state.api.clone();
                return Task::perform(
                    async move { api.inspect_user(&uid).await },
                    EchoUiMessage::UserInspectedResult,
                );
            }
            EchoUiMessage::InspectFriendListUser { user_id, section } => {
                self.close_context_menu_animated();
                let local_pair: Option<(UsuarioRecord, FriendMorphSource)> = match section {
                    FriendMorphSection::Friend => self
                        .state
                        .amigos
                        .iter()
                        .find(|f| f.amigo.id == user_id)
                        .map(|item| {
                            let src = FriendMorphSource {
                                section,
                                user_id: item.amigo.id.clone(),
                                display_name: item.amigo.nombre.clone(),
                                handle: item.amigo.id_publico.clone(),
                                avatar_url: item.amigo.url_foto_perfil.clone(),
                                initials: item.amigo.initials(),
                                status_id: Some(item.amigo.estado_id.clone()),
                                status_label: Some(item.amigo.estado_nombre.clone()),
                                subtitle: item.amigo.descripcion.clone().unwrap_or_default(),
                                subtitle_size: 12,
                            };
                            (item.amigo.clone(), src)
                        }),
                    FriendMorphSection::PendingRequest => self
                        .state
                        .solicitudes_pendientes
                        .iter()
                        .find(|r| r.id_solicitante == user_id)
                        .map(|req| {
                            let cached = self
                                .state
                                .todos_usuarios
                                .iter()
                                .find(|u| u.id == req.id_solicitante);
                            let avatar_url = req
                                .url_foto_solicitante
                                .clone()
                                .or_else(|| cached.and_then(|u| u.url_foto_perfil.clone()))
                                .or_else(|| Some("#A855F7".to_owned()));
                            let initials: String = req
                                .nombre_solicitante
                                .split_whitespace()
                                .filter_map(|w| w.chars().next())
                                .take(2)
                                .collect::<String>()
                                .to_uppercase();
                            let user = cached.cloned().unwrap_or_else(|| UsuarioRecord {
                                id: req.id_solicitante.clone(),
                                nombre: req.nombre_solicitante.clone(),
                                correo: String::new(),
                                fecha_creacion: String::new(),
                                descripcion: req.descripcion_solicitante.clone(),
                                estado_id: "est_online".to_owned(),
                                estado_nombre: "En línea".to_owned(),
                                url_foto_perfil: avatar_url.clone(),
                                id_publico: req.id_publico_solicitante.clone(),
                                ultima_conexion: None,
                            });
                            let src = FriendMorphSource {
                                section,
                                user_id: req.id_solicitante.clone(),
                                display_name: req.nombre_solicitante.clone(),
                                handle: req.id_publico_solicitante.clone(),
                                avatar_url,
                                initials,
                                status_id: None,
                                status_label: None,
                                subtitle: req
                                    .descripcion_solicitante
                                    .clone()
                                    .unwrap_or_else(|| "Quiere conectar contigo".to_owned()),
                                subtitle_size: 12,
                            };
                            (user, src)
                        }),
                    FriendMorphSection::SentRequest => self
                        .state
                        .solicitudes_enviadas
                        .iter()
                        .find(|r| r.id_solicitado == user_id)
                        .map(|req| {
                            let cached = self
                                .state
                                .todos_usuarios
                                .iter()
                                .find(|u| u.id == req.id_solicitado);
                            let avatar_url = req
                                .url_foto_solicitado
                                .clone()
                                .or_else(|| cached.and_then(|u| u.url_foto_perfil.clone()))
                                .or_else(|| Some("#38BDF8".to_owned()));
                            let initials: String = req
                                .nombre_solicitado
                                .split_whitespace()
                                .filter_map(|w| w.chars().next())
                                .take(2)
                                .collect::<String>()
                                .to_uppercase();
                            let user = cached.cloned().unwrap_or_else(|| UsuarioRecord {
                                id: req.id_solicitado.clone(),
                                nombre: req.nombre_solicitado.clone(),
                                correo: String::new(),
                                fecha_creacion: String::new(),
                                descripcion: None,
                                estado_id: "est_offline".to_owned(),
                                estado_nombre: "Desconectado".to_owned(),
                                url_foto_perfil: avatar_url.clone(),
                                id_publico: req.id_publico_solicitado.clone(),
                                ultima_conexion: None,
                            });
                            let src = FriendMorphSource {
                                section,
                                user_id: req.id_solicitado.clone(),
                                display_name: req.nombre_solicitado.clone(),
                                handle: req.id_publico_solicitado.clone(),
                                avatar_url,
                                initials,
                                status_id: None,
                                status_label: None,
                                subtitle: format!("Solicitud enviada • {}", req.fecha_envio),
                                subtitle_size: 11,
                            };
                            (user, src)
                        }),
                };

                let api = self.state.api.clone();
                if let Some((local_user, morph_src)) = local_pair {
                    let mut tasks = Vec::new();
                    if let Some(url) = local_user.url_foto_perfil.clone() {
                        if url.starts_with("/api/v1/avatars/")
                            && !self.state.avatar_handles.contains_key(&url)
                        {
                            tasks.push(spawn_download_avatar(self.state.api.clone(), url));
                        }
                    }
                    self.state.active_friend_morph = Some(morph_src);
                    self.state.modal_show_calendar = false;
                    self.state.modal_cal_year = self.state.now.year();
                    self.state.modal_cal_month = self.state.now.month();
                    self.state.modal_cal_day = self.state.now.day();
                    let fallback_origin = self.clicked_origin(
                        self.state.window_width * 0.4,
                        self.state.window_height * 0.35,
                        260.0,
                        44.0,
                        8.0,
                        ModalSourceKind::FriendListUser,
                    );
                    tasks.push(self.open_modal_animated(
                        ActiveModal::UserProfile(Box::new(local_user)),
                        fallback_origin,
                    ));
                    tasks.push(Task::perform(
                        async move { api.inspect_user(&user_id).await },
                        EchoUiMessage::UserInspectedRefreshResult,
                    ));
                    return Task::batch(tasks);
                }

                self.state.active_friend_morph = None;
                self.state.modal_origin = self.clicked_origin(
                    self.state.window_width * 0.5,
                    self.state.window_height * 0.35,
                    180.0,
                    44.0,
                    14.0,
                    ModalSourceKind::ExternalContact,
                );
                return Task::perform(
                    async move { api.inspect_user(&user_id).await },
                    EchoUiMessage::UserInspectedResult,
                );
            }
            EchoUiMessage::InspectGroupMemberUser(uid) => {
                self.close_context_menu_animated();
                let part_opt = self
                    .state
                    .participantes
                    .iter()
                    .find(|p| p.usuario.id == uid)
                    .cloned();
                let api = self.state.api.clone();
                if let Some(part) = part_opt {
                    let is_self = part.usuario.id == self.state.local_user.id;
                    let in_active_call = self
                        .state
                        .spatial_avatars
                        .iter()
                        .any(|a| a.user_id == part.usuario.id)
                        && self.state.call_context_conv_id() == self.state.active_conversacion_id;
                    let display_name = if is_self {
                        format!("{} (Tú)", part.usuario.nombre)
                    } else {
                        part.usuario.nombre.clone()
                    };
                    let morph_src = NestedMemberMorphSource {
                        user_id: part.usuario.id.clone(),
                        display_name,
                        handle: part.usuario.id_publico.clone(),
                        role_label: part.rol_nombre.clone(),
                        status_id: part.usuario.estado_id.clone(),
                        status_label: part.usuario.estado_nombre.clone(),
                        role_level: part.nivel_rol(),
                        avatar_url: part.usuario.url_foto_perfil.clone(),
                        initials: part.usuario.initials(),
                        in_active_call,
                    };

                    let mut tasks = Vec::new();
                    if let Some(url) = part.usuario.url_foto_perfil.clone() {
                        if url.starts_with("/api/v1/avatars/")
                            && !self.state.avatar_handles.contains_key(&url)
                        {
                            tasks.push(spawn_download_avatar(self.state.api.clone(), url));
                        }
                    }

                    let row_cid = morph_src.container_id();
                    self.state.nested_member_morph = Some(morph_src);
                    self.state.nested_member_hidden = false;
                    self.state.modal_show_calendar = false;
                    self.state.modal_cal_year = self.state.now.year();
                    self.state.modal_cal_month = self.state.now.month();
                    self.state.modal_cal_day = self.state.now.day();

                    let fallback_origin = self.clicked_origin(
                        self.state.window_width * 0.45,
                        self.state.window_height * 0.45,
                        240.0,
                        40.0,
                        8.0,
                        ModalSourceKind::GroupMemberRow,
                    );
                    self.state.pending_nested_modal_open =
                        Some((Box::new(part.usuario), fallback_origin));

                    tasks.push(
                        container::visible_bounds(row_cid)
                            .map(EchoUiMessage::NestedModalOriginBoundsReady),
                    );
                    tasks.push(Task::perform(
                        async move { api.inspect_user(&uid).await },
                        EchoUiMessage::UserInspectedRefreshResult,
                    ));
                    return Task::batch(tasks);
                }

                return Task::perform(
                    async move { api.inspect_user(&uid).await },
                    EchoUiMessage::UserInspectedResult,
                );
            }
            EchoUiMessage::SelectConversacion(conv_id) => {
                let effective_pane = self
                    .state
                    .pending_pane_slide
                    .as_ref()
                    .map_or(self.state.active_pane, |p| p.target_pane);
                let current_conv_id = self
                    .state
                    .pending_chat_slide
                    .as_ref()
                    .map_or(self.state.active_conversacion_id.clone(), |p| {
                        p.target_conv_id.clone()
                    });

                if self.state.responsive().overlay_sidebar && self.state.left_sidebar_open {
                    self.state.left_sidebar_open = false;
                    self.state.sidebar_spring.set_target(0.0);
                    self.state.last_animation_instant = None;
                }

                // If currently on ChatFeed and switching to a different chat, animate a vertical slide
                // strictly INSIDE the right chat panel (UP for lower chat, DOWN for upper chat).
                if effective_pane == ActiveWorkspacePane::ChatFeed
                    && !current_conv_id.is_empty()
                    && current_conv_id != conv_id
                {
                    let old_idx = self
                        .state
                        .conversaciones
                        .iter()
                        .position(|c| c.id == current_conv_id);
                    let new_idx = self
                        .state
                        .conversaciones
                        .iter()
                        .position(|c| c.id == conv_id);
                    let direction = match (old_idx, new_idx) {
                        (Some(o), Some(n)) if n < o => -1.0_f32, // Moving UP in list -> slide DOWN
                        _ => 1.0_f32,                            // Moving DOWN in list -> slide UP
                    };
                    return self.start_chat_slide_to(conv_id, direction);
                }

                // Coming from another top tab (Friends / Calendar / Call) or re-clicking active chat:
                // swap conversation data immediately and trigger horizontal tab slide if needed.
                self.apply_selected_conversation_data(&conv_id);
                let api = self.state.api.clone();
                let cid = conv_id.clone();
                let mark_task = Task::perform(
                    async move {
                        let _ = api.mark_conversation(&cid, true).await;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
                let mut tasks = vec![self.spawn_load_active_conversation(), mark_task];
                if effective_pane != ActiveWorkspacePane::ChatFeed {
                    tasks.push(self.transition_to_pane(ActiveWorkspacePane::ChatFeed));
                } else {
                    tasks.push(self.focus_composer_at_end_task());
                }
                return Task::batch(tasks);
            }
            EchoUiMessage::MarkConversationRead(conv_id) => {
                self.close_context_menu_animated();
                let api = self.state.api.clone();
                return Task::perform(
                    async move {
                        api.mark_conversation(&conv_id, true).await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::MarkConversationUnread(conv_id) => {
                self.close_context_menu_animated();
                let api = self.state.api.clone();
                return Task::perform(
                    async move {
                        api.mark_conversation(&conv_id, false).await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::SearchQueryChanged(query) => {
                self.state.search_query = query;
            }
            EchoUiMessage::FilterByClusterTag(tag_opt) => {
                self.close_context_menu_animated();
                if self.state.active_cluster_filter == tag_opt {
                    self.state.active_cluster_filter = None;
                } else {
                    self.state.active_cluster_filter = tag_opt;
                }
                let active_cid = self.state.active_conversacion_id.clone();
                self.state.reload_conversation_from_vault(&active_cid);
                return self.spawn_load_active_conversation();
            }
            EchoUiMessage::ToggleRightInspector => {
                self.close_context_menu_animated();
                let modal_task = self.open_group_info_modal_from(ModalSourceKind::ChatHeaderTitle);
                return Task::batch([modal_task, self.spawn_sync_workspace()]);
            }
            EchoUiMessage::OpenCallGroupInfoModal => {
                self.close_context_menu_animated();
                let call_cid = self.state.call_context_conv_id().to_owned();
                let mut tasks = Vec::new();
                if !call_cid.is_empty() && self.state.active_conversacion_id != call_cid {
                    self.state.active_conversacion_id = call_cid;
                    tasks.push(self.spawn_load_active_conversation());
                }
                tasks.push(self.open_group_info_modal_from(ModalSourceKind::CallHeaderTitle));
                tasks.push(self.spawn_sync_workspace());
                return Task::batch(tasks);
            }
            EchoUiMessage::ToggleNewGroupForm => {
                self.close_context_menu_animated();
                let origin = self.clicked_origin(
                    280.0,
                    102.0,
                    80.0,
                    30.0,
                    10.0,
                    ModalSourceKind::NewChatButton,
                );
                return self.open_modal_animated(ActiveModal::CreateGroupOrChat, origin);
            }
            EchoUiMessage::NewGroupNameChanged(val) => {
                self.state.new_group_name = val;
            }
            EchoUiMessage::NewGroupDescChanged(val) => {
                self.state.new_group_desc = val;
            }
            EchoUiMessage::ToggleSelectGroupMember(uid) => {
                if self.state.selected_group_members.contains(&uid) {
                    self.state.selected_group_members.remove(&uid);
                } else {
                    self.state.selected_group_members.insert(uid);
                }
            }
            EchoUiMessage::CreateGroupSubmitted => {
                return self.handle_create_group();
            }
            EchoUiMessage::OpenNativeFilePicker => {
                return Task::perform(pick_files_with_rfd(), EchoUiMessage::NativeFilesPicked);
            }
            EchoUiMessage::SubmitMessage => {
                return self.handle_submit_message();
            }
            EchoUiMessage::StartVoiceRecording => {
                if !self.state.active_conversacion_id.is_empty() && !self.state.is_recording_voice {
                    self.state.audio_engine.start_voice_note_recording(
                        self.state.device_config.audio_sample_rate_hz,
                        self.state.device_config.audio_bit_depth,
                    );
                    self.state.is_recording_voice = true;
                    self.state.voice_record_elapsed_secs = 0.0;
                    self.state.voice_record_bars.clear();
                    self.state.active_voice_playback = None;
                }
            }
            EchoUiMessage::CancelVoiceRecording => {
                self.state.audio_engine.cancel_voice_note_recording();
                self.state.is_recording_voice = false;
                self.state.voice_record_elapsed_secs = 0.0;
                self.state.voice_record_bars.clear();
                return self.focus_composer_task();
            }
            EchoUiMessage::FinishAndSendVoiceRecording => {
                return self.handle_finish_and_send_voice_note();
            }
            EchoUiMessage::TogglePlayVoiceNote { msg_id, file_path } => {
                let p = PathBuf::from(&file_path);
                if !p.exists() {
                    self.state.status_banner =
                        Some("El audio todavía se está descargando...".to_owned());
                    return Task::none();
                }
                self.state
                    .audio_engine
                    .set_voice_playback_speed(self.state.voice_playback_speed);
                match self.state.audio_engine.toggle_play_voice_note(&msg_id, &p) {
                    Ok(_) => {
                        self.state.active_voice_playback =
                            self.state.audio_engine.voice_playback_status();
                    }
                    Err(err) => {
                        self.state.status_banner = Some(err);
                    }
                }
            }
            EchoUiMessage::SeekVoiceNote {
                msg_id,
                file_path,
                progress,
            } => {
                let p = PathBuf::from(&file_path);
                if !p.exists() {
                    return Task::none();
                }
                self.state
                    .audio_engine
                    .set_voice_playback_speed(self.state.voice_playback_speed);
                match self
                    .state
                    .audio_engine
                    .seek_voice_note(&msg_id, &p, progress)
                {
                    Ok(_) => {
                        self.state.active_voice_playback =
                            self.state.audio_engine.voice_playback_status();
                    }
                    Err(err) => {
                        self.state.status_banner = Some(err);
                    }
                }
            }
            EchoUiMessage::CycleVoicePlaybackSpeed => {
                const SPEEDS: [f32; 6] = [1.0, 1.1, 1.25, 1.5, 2.0, 2.5];
                let cur = self.state.voice_playback_speed;
                let next = SPEEDS
                    .iter()
                    .copied()
                    .find(|&s| s > cur + 0.02)
                    .unwrap_or(SPEEDS[0]);
                self.state.voice_playback_speed = next;
                self.state.audio_engine.set_voice_playback_speed(next);
            }
            EchoUiMessage::JumpToMessage(target_id) => {
                return self.handle_jump_to_message(&target_id);
            }
            other => {
                return self.update_group_social_and_media(other);
            }
        }
        Task::none()
    }

    #[allow(clippy::too_many_lines)]
    fn update_group_social_and_media(&mut self, message: EchoUiMessage) -> Task<EchoUiMessage> {
        match message {
            EchoUiMessage::EditGroupNameChanged(val) => {
                self.state.edit_group_name_input = val;
            }
            EchoUiMessage::EditGroupDescChanged(val) => {
                self.state.edit_group_desc_input = val;
            }
            EchoUiMessage::EditGroupColorSelected(hex) => {
                self.state.edit_group_color_input = hex;
            }
            EchoUiMessage::SaveGroupInfoSubmitted => {
                let api = self.state.api.clone();
                let cid = self.state.active_conversacion_id.clone();
                let name = self.state.edit_group_name_input.clone();
                let desc = self.state.edit_group_desc_input.clone();
                let color = self.state.edit_group_color_input.clone();
                return Task::perform(
                    async move {
                        api.update_conversation(&cid, &name, &desc, &color).await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::AddMemberToActiveGroup(uid) => {
                let api = self.state.api.clone();
                let cid = self.state.active_conversacion_id.clone();
                return Task::perform(
                    async move {
                        api.add_member(&cid, &uid).await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::PromoteMemberToAdmin(uid) => {
                self.close_context_menu_animated();
                let api = self.state.api.clone();
                let cid = self.state.active_conversacion_id.clone();
                return Task::perform(
                    async move {
                        api.change_member_role(&cid, &uid, "rol_admin").await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::DemoteAdminToMember(uid) => {
                self.close_context_menu_animated();
                let api = self.state.api.clone();
                let cid = self.state.active_conversacion_id.clone();
                return Task::perform(
                    async move {
                        api.change_member_role(&cid, &uid, "rol_member").await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::TransferGroupOwnership(uid) => {
                self.close_context_menu_animated();
                let api = self.state.api.clone();
                let cid = self.state.active_conversacion_id.clone();
                return Task::perform(
                    async move {
                        api.change_member_role(&cid, &uid, "rol_owner").await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::ExpelMemberFromActiveGroup(target_uid) => {
                self.close_context_menu_animated();
                let api = self.state.api.clone();
                let cid = self.state.active_conversacion_id.clone();
                return Task::perform(
                    async move {
                        api.kick_member(&cid, &target_uid).await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::DeleteActiveGroupForAll => {
                self.close_context_menu_animated();
                self.close_modal_animated();
                let api = self.state.api.clone();
                let cid = self.state.active_conversacion_id.clone();
                return Task::perform(
                    async move {
                        api.delete_group(&cid).await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::LeaveActiveGroup => {
                self.close_context_menu_animated();
                self.close_modal_animated();
                let api = self.state.api.clone();
                let cid = self.state.active_conversacion_id.clone();
                return Task::perform(
                    async move {
                        api.leave_conversation(&cid).await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::ComposerInputChanged(val) => {
                self.state.composer_input = val;
            }
            EchoUiMessage::SelectMentionAutocomplete(handle) => {
                self.complete_mention_in_composer(&handle);
                return self.focus_composer_at_end_task();
            }
            EchoUiMessage::NativeFilesPicked(paths) => {
                for path in paths {
                    match StagedAttachment::from_path(path) {
                        Ok(staged) => {
                            self.state.staged_attachments.push(staged);
                        }
                        Err(err) => {
                            self.state.status_banner = Some(err);
                        }
                    }
                }
            }
            EchoUiMessage::HandleCtrlVPaste => {
                if self.state.is_authenticated
                    && self.state.active_pane == ActiveWorkspacePane::ChatFeed
                    && matches!(self.state.active_modal, ActiveModal::None)
                    && self.state.image_lightbox.is_none()
                    && self.state.call_fullscreen_video.is_none()
                {
                    return self.handle_ctrl_v_clipboard_paste(true);
                }
            }
            EchoUiMessage::RemoveStagedAttachment(idx) => {
                if idx < self.state.staged_attachments.len() {
                    self.state.staged_attachments.remove(idx);
                }
            }
            EchoUiMessage::OpenAttachmentPath(_path_str) => {
                // Security hardening: Echo NEVER executes or launches received attachments on the client.
                self.state.status_banner = Some(
                    "Por seguridad, Echo nunca ejecuta archivos recibidos. Usa 'Guardar archivo' para descargarlo."
                        .to_owned(),
                );
            }
            EchoUiMessage::SaveAttachmentFromServer {
                remote_url,
                file_name,
            } => {
                let api = self.state.api.clone();
                return Task::perform(
                    save_attachment_explicit_dialog(api, remote_url, file_name),
                    EchoUiMessage::AttachmentSavedResult,
                );
            }
            EchoUiMessage::AttachmentSavedResult(res) => match res {
                Ok(msg) if !msg.is_empty() => {
                    self.state.status_banner = Some(msg);
                }
                Ok(_) => {}
                Err(err) => {
                    self.state.status_banner = Some(err);
                }
            },
            EchoUiMessage::CopyMessageText(txt) => {
                self.close_context_menu_animated();
                if let Ok(mut cb) = arboard::Clipboard::new() {
                    let _ = cb.set_text(txt);
                }
            }
            EchoUiMessage::DeleteMessage(msg_id) => {
                self.close_context_menu_animated();
                let api = self.state.api.clone();
                return Task::perform(
                    async move { api.delete_message(&msg_id).await },
                    EchoUiMessage::DeleteMessageFinished,
                );
            }
            EchoUiMessage::DeleteMessageFinished(res) => match res {
                Ok(resp) => {
                    self.apply_message_deleted_tombstone(
                        &resp.msg_id,
                        &resp.conversacion_id,
                        &resp.tombstone_text,
                    );
                    return self.spawn_sync_workspace();
                }
                Err(err) => {
                    self.state.status_banner = Some(err);
                }
            },
            EchoUiMessage::MuteConversationNotifications {
                conv_id,
                duration_secs,
            } => {
                self.close_context_menu_animated();
                let until_unix = duration_secs.map(|s| Local::now().timestamp().saturating_add(s));
                self.state
                    .muted_conversations
                    .insert(conv_id.clone(), until_unix);
                let _ = self.state.db.set_conversation_mute(&conv_id, until_unix);
                self.state.status_banner = Some("Notificaciones silenciadas para este chat.".to_owned());
            }
            EchoUiMessage::UnmuteConversationNotifications(conv_id) => {
                self.close_context_menu_animated();
                self.state.muted_conversations.remove(&conv_id);
                let _ = self.state.db.clear_conversation_mute(&conv_id);
                self.state.status_banner = Some("Notificaciones reactivadas para este chat.".to_owned());
            }
            EchoUiMessage::ToggleAppSoundsMuted => {
                self.state.app_sounds_muted = !self.state.app_sounds_muted;
                self.state
                    .audio_engine
                    .set_app_sounds_muted(self.state.app_sounds_muted);
                self.state.persist_audio_prefs();
            }
            EchoUiMessage::ToggleWindowsNotificationsEnabled => {
                self.state.windows_notifications_enabled =
                    !self.state.windows_notifications_enabled;
                self.state.persist_audio_prefs();
            }
            EchoUiMessage::PickCustomSoundFile(kind) => {
                self.state.sound_feedback = None;
                return Task::perform(pick_audio_file_with_rfd(kind.display_label()), move |p| {
                    EchoUiMessage::CustomSoundFilePicked(kind, p)
                });
            }
            EchoUiMessage::CustomSoundFilePicked(kind, Some(src_path)) => {
                let engine = self.state.audio_engine.clone();
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let ext = src_path
                                .extension()
                                .and_then(|e| e.to_str())
                                .map(str::to_ascii_lowercase)
                                .filter(|e| {
                                    matches!(
                                        e.as_str(),
                                        "wav" | "mp3" | "ogg" | "flac" | "m4a" | "aac" | "wma"
                                    )
                                })
                                .unwrap_or_else(|| "wav".to_owned());
                            let orig_stem = src_path
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .unwrap_or("custom")
                                .chars()
                                .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                                .take(32)
                                .collect::<String>();
                            let clean_stem = if orig_stem.is_empty() {
                                "custom".to_owned()
                            } else {
                                orig_stem
                            };
                            let dst = custom_sounds_dir()
                                .join(format!("{}_{}.{}", kind.storage_key(), clean_stem, ext));
                            engine.set_custom_sound_file(kind, Some(&src_path))?;
                            std::fs::copy(&src_path, &dst).map_err(|e| {
                                format!("No se pudo copiar el sonido a Echo: {e}")
                            })?;
                            Ok(dst.to_string_lossy().into_owned())
                        })
                        .await
                        .unwrap_or_else(|e| Err(format!("Error interno decodificando audio: {e}")))
                    },
                    move |res| EchoUiMessage::CustomSoundLoaded(kind, res),
                );
            }
            EchoUiMessage::CustomSoundFilePicked(_, None) => {}
            EchoUiMessage::CustomSoundLoaded(kind, res) => match res {
                Ok(saved_path) => {
                    self.state
                        .custom_sound_paths
                        .insert(kind.storage_key().to_owned(), saved_path);
                    self.state.persist_audio_prefs();
                    self.state.sound_feedback = Some((
                        false,
                        format!(
                            "Sonido personalizado guardado para '{}'.",
                            kind.display_label()
                        ),
                    ));
                    self.state.audio_engine.preview_app_sound(kind);
                }
                Err(err) => {
                    self.state.sound_feedback = Some((true, err));
                }
            },
            EchoUiMessage::ResetCustomSound(kind) => {
                if let Some(old_path) = self.state.custom_sound_paths.remove(kind.storage_key()) {
                    let _ = std::fs::remove_file(old_path);
                }
                let _ = self.state.audio_engine.set_custom_sound_file(kind, None);
                self.state.persist_audio_prefs();
                self.state.sound_feedback = Some((
                    false,
                    format!(
                        "Sonido restaurado por defecto para '{}'.",
                        kind.display_label()
                    ),
                ));
            }
            EchoUiMessage::PreviewAppSound(kind) => {
                self.state.audio_engine.preview_app_sound(kind);
            }
            EchoUiMessage::SetReplyTarget(target) => {
                self.close_context_menu_animated();
                if let Some(ref rid) = target {
                    let target_msg = self.state.mensajes.iter().find(|m| &m.id == rid);
                    let author = target_msg
                        .map_or("mensaje", |m| m.autor_nombre.as_str())
                        .to_owned();
                    let snippet = target_msg.map_or_else(String::new, |m| {
                        format_reply_banner_snippet(&m.contenido)
                    });
                    self.state.reply_banner_snapshot = Some((author, snippet));
                    self.state.reply_target_id = target;
                    self.state.reply_banner_spring.set_target(1.0);
                } else {
                    self.state.reply_target_id = None;
                    self.state.reply_banner_spring.set_target(0.0);
                }
                self.state.last_animation_instant = None;
                return self.focus_composer_task();
            }
            EchoUiMessage::InsertMentionHandle(handle) => {
                self.close_context_menu_animated();
                self.append_token_to_composer(&format!("@{handle}"));
                return self.focus_composer_at_end_task();
            }
            EchoUiMessage::InsertClusterTag(tag) => {
                self.close_context_menu_animated();
                self.append_token_to_composer(&tag);
                return self.focus_composer_at_end_task();
            }
            EchoUiMessage::FriendHandleInputChanged(val) => {
                self.state.friend_handle_input = val;
            }
            EchoUiMessage::SendFriendRequestSubmitted => {
                let handle = self.state.friend_handle_input.trim().to_owned();
                if handle.is_empty() {
                    return Task::none();
                }
                self.state.friend_handle_input.clear();
                let api = self.state.api.clone();
                return Task::perform(
                    async move {
                        api.send_friend_request(&handle).await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::SendFriendRequestToHandle(handle) => {
                let api = self.state.api.clone();
                return Task::perform(
                    async move {
                        api.send_friend_request(&handle).await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::AcceptFriendRequest(requester_id) => {
                let api = self.state.api.clone();
                return Task::perform(
                    async move {
                        api.accept_friend_request(&requester_id).await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::RejectFriendRequest(requester_id) => {
                let api = self.state.api.clone();
                return Task::perform(
                    async move {
                        api.reject_or_cancel_request(&requester_id).await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::CancelSentFriendRequest(target_id) => {
                let api = self.state.api.clone();
                return Task::perform(
                    async move {
                        api.reject_or_cancel_request(&target_id).await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::RemoveFriend(friend_id) => {
                if matches!(self.state.active_modal, ActiveModal::UserProfile(_)) {
                    self.close_modal_animated();
                }
                let api = self.state.api.clone();
                return Task::perform(
                    async move {
                        api.remove_friend(&friend_id).await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::OpenFriendDirectChat(friend_uid) => {
                self.close_all_modals_animated();
                self.close_context_menu_animated();
                return self.open_or_create_friend_dm(&friend_uid);
            }
            other => {
                return self.update_call_hardware_and_calendar(other);
            }
        }
        Task::none()
    }

    #[allow(clippy::too_many_lines)]
    fn update_call_hardware_and_calendar(
        &mut self,
        message: EchoUiMessage,
    ) -> Task<EchoUiMessage> {
        match message {
            EchoUiMessage::SetCallAudioMode(mode) => {
                let is_3d = mode == "3D";
                self.state.device_config.modo_audio_llamada = mode;
                self.state
                    .call_mode_switch_spring
                    .set_target(if is_3d { 1.0 } else { 0.0 });
                self.state.sync_mosaic_tile_targets();
                self.state.last_animation_instant = None;
                let _ = self
                    .state
                    .db
                    .save_configuracion_dispositivo(&self.state.device_config);
                self.refresh_audio_mixer_gains();
            }
            EchoUiMessage::SetParticipantVolume {
                user_id,
                volume_pct,
            } => {
                let clamped = volume_pct.clamp(0.0, 200.0);
                if user_id == self.state.local_user.id {
                    self.state.mic_volume_pct = clamped;
                    self.state.audio_engine.set_mic_gain_pct(clamped);
                } else {
                    self.state
                        .peer_audio_prefs
                        .entry(user_id.clone())
                        .or_default()
                        .voice_volume_pct = clamped;
                }
                if let Some(peer) = self
                    .state
                    .spatial_avatars
                    .iter_mut()
                    .find(|p| p.user_id == user_id)
                {
                    peer.volume_pct = clamped;
                }
                self.state.persist_audio_prefs();
                self.refresh_audio_mixer_gains();
            }
            EchoUiMessage::ToggleNoiseSuppression => {
                self.state.noise_suppression_enabled = !self.state.noise_suppression_enabled;
                self.state
                    .audio_engine
                    .set_noise_suppression_enabled(self.state.noise_suppression_enabled);
                self.state.persist_audio_prefs();
            }
            EchoUiMessage::ToggleInputSensitivityAuto => {
                self.state.input_sensitivity_auto = !self.state.input_sensitivity_auto;
                self.state.audio_engine.set_input_sensitivity(
                    self.state.input_sensitivity_auto,
                    self.state.input_sensitivity_db,
                );
                self.state.persist_audio_prefs();
            }
            EchoUiMessage::InputSensitivityDbChanged(db) => {
                let clamped = db.clamp(-100.0, 0.0);
                self.state.input_sensitivity_auto = false;
                self.state.input_sensitivity_db = clamped;
                self.state.audio_engine.set_input_sensitivity(false, clamped);
                self.state.persist_audio_prefs();
            }
            EchoUiMessage::MicMeterTick => {
                if self.state.active_pane == ActiveWorkspacePane::Settings
                    && self.state.active_settings_category == SettingsCategory::Audio
                {
                    self.state.live_mic_db = self.state.audio_engine.live_mic_level_db();
                    self.state.live_mic_gate_open = self.state.audio_engine.live_mic_gate_open();
                } else {
                    self.state.audio_engine.set_mic_monitor_active(false);
                }
            }
            EchoUiMessage::MoveSpatialAvatarTo { x, z } => {
                self.state.ensure_local_call_participant();
                self.set_local_avatar_position(x, z);
                // Update local binaural 3D HRTF audio IMMEDIATELY on every mouse pixel (0 ms lag!),
                // while coalescing WS network broadcasts to ~25 Hz (40 ms) so fast sweeps never trip
                // server WS rate limits and final drag release always flushes cleanly.
                self.refresh_audio_mixer_gains();
                let should_send = self
                    .state
                    .last_call_state_broadcast_at
                    .map_or(true, |t| t.elapsed() >= Duration::from_millis(40));
                if should_send {
                    self.state.last_call_state_broadcast_at = Some(Instant::now());
                    self.broadcast_local_call_state();
                }
            }
            EchoUiMessage::FlushSpatialAvatarPosition => {
                self.state.last_call_state_broadcast_at = Some(Instant::now());
                self.broadcast_local_call_state();
                self.refresh_audio_mixer_gains();
            }
            EchoUiMessage::NudgeSpatialAvatar { dx, dz } => {
                self.state.ensure_local_call_participant();
                self.nudge_local_avatar(dx, dz);
                self.state.last_call_state_broadcast_at = Some(Instant::now());
                self.broadcast_local_call_state();
                self.refresh_audio_mixer_gains();
            }
            EchoUiMessage::SimulateFriendsMovement => {}
            EchoUiMessage::ToggleLocalMute => {
                self.state.ensure_local_call_participant();
                let mut new_muted = false;
                if let Some(p) = self
                    .state
                    .spatial_avatars
                    .iter_mut()
                    .find(|a| a.user_id == self.state.local_user.id)
                {
                    if self.state.is_deafened {
                        // Unmuting while deafened automatically undeafens too (Discord convention)
                        self.state.is_deafened = false;
                        self.state.audio_engine.set_deafened(false);
                        p.self_deafened = false;
                        p.server_deafened = false;
                        p.is_deafened = false;
                        p.self_muted = false;
                        p.server_muted = false;
                        p.is_muted = false;
                    } else if p.is_muted {
                        // Clear whichever mute(s) are active so user regains mic immediately
                        p.self_muted = false;
                        p.server_muted = false;
                        p.is_muted = false;
                    } else {
                        // User explicitly mutes themselves -> strictly private `self_muted`!
                        p.self_muted = true;
                        p.is_muted = true;
                    }
                    new_muted = p.is_muted;
                }
                self.state.audio_engine.set_mic_muted(new_muted);
                self.state
                    .audio_engine
                    .play_app_sound(AppSoundKind::MuteToggle);
                self.broadcast_local_call_state();
            }
            EchoUiMessage::ToggleLocalDeafen => {
                self.state.ensure_local_call_participant();
                self.state.is_deafened = !self.state.is_deafened;
                let new_deafened = self.state.is_deafened;
                let mut new_muted = false;
                if let Some(p) = self
                    .state
                    .spatial_avatars
                    .iter_mut()
                    .find(|a| a.user_id == self.state.local_user.id)
                {
                    if new_deafened {
                        self.state.pre_deafen_muted = p.self_muted;
                        p.self_deafened = true;
                        p.is_deafened = true;
                        p.self_muted = true;
                        p.is_muted = true;
                    } else {
                        p.self_deafened = false;
                        p.server_deafened = false;
                        p.is_deafened = false;
                        p.self_muted = self.state.pre_deafen_muted;
                        p.is_muted = p.self_muted || p.server_muted;
                    }
                    new_muted = p.is_muted;
                }
                self.state.audio_engine.set_deafened(new_deafened);
                self.state.audio_engine.set_mic_muted(new_muted);
                self.state
                    .audio_engine
                    .play_app_sound(AppSoundKind::DeafenToggle);
                self.broadcast_local_call_state();
            }
            EchoUiMessage::ToggleLocalMutePeer(uid) => {
                let now_muted = if self.state.locally_muted_peers.contains(&uid) {
                    self.state.locally_muted_peers.remove(&uid);
                    false
                } else {
                    self.state.locally_muted_peers.insert(uid.clone());
                    true
                };
                self.state
                    .peer_audio_prefs
                    .entry(uid)
                    .or_default()
                    .voice_muted = now_muted;
                self.state.persist_audio_prefs();
                self.refresh_audio_mixer_gains();
            }
            EchoUiMessage::KickFromCall(target_id) => {
                if self.state.kick_cooldown_remaining_secs(&target_id).is_some() {
                    return Task::none();
                }
                self.close_context_menu_animated();
                self.state
                    .call_kick_cooldowns
                    .insert(target_id.clone(), Instant::now() + Duration::from_secs(10));
                self.send_call_moderation_ws(&target_id, "kick");
            }
            EchoUiMessage::RemoteMuteCallParticipant { user_id, muted } => {
                self.close_context_menu_animated();
                // Strict privacy guard: NEVER send "unmute" unless the target is actually `server_muted`!
                if !muted {
                    let is_server_muted = self
                        .state
                        .spatial_avatars
                        .iter()
                        .find(|p| p.user_id == user_id)
                        .is_some_and(|p| p.server_muted);
                    if !is_server_muted {
                        return Task::none();
                    }
                }
                self.send_call_moderation_ws(&user_id, if muted { "mute" } else { "unmute" });
            }
            EchoUiMessage::RemoteDeafenCallParticipant { user_id, deafened } => {
                self.close_context_menu_animated();
                if !deafened {
                    let is_server_deafened = self
                        .state
                        .spatial_avatars
                        .iter()
                        .find(|p| p.user_id == user_id)
                        .is_some_and(|p| p.server_deafened);
                    if !is_server_deafened {
                        return Task::none();
                    }
                }
                self.send_call_moderation_ws(
                    &user_id,
                    if deafened { "deafen" } else { "undeafen" },
                );
            }
            EchoUiMessage::TimeoutSliderChanged(level) => {
                self.state.timeout_slider_level = level.min(9);
            }
            EchoUiMessage::ApplyMemberTimeout {
                conv_id,
                user_id,
                level,
            } => {
                self.close_context_menu_animated();
                let (duration_secs, label) = TIMEOUT_LEVELS[usize::from(level.min(9))];
                let api = self.state.api.clone();
                return Task::perform(
                    async move {
                        api.apply_member_timeout(&conv_id, &user_id, duration_secs)
                            .await?;
                        Ok(Some(format!(
                            "Expulsión temporal aplicada ({label})."
                        )))
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::LiftMemberTimeout { conv_id, user_id } => {
                self.close_context_menu_animated();
                let api = self.state.api.clone();
                return Task::perform(
                    async move {
                        api.lift_member_timeout(&conv_id, &user_id).await?;
                        Ok(Some("Expulsión temporal eliminada.".to_owned()))
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::ToggleLocalScreenShare => {
                self.state.ensure_local_call_participant();
                let starting = self.state.screen_capture.is_none();
                if starting {
                    let cfg = &self.state.device_config;
                    let sink = self.make_p2p_screen_sink();
                    let preview_sink = self.make_p2p_screen_preview_sink();
                    let watchers_check = self.make_p2p_screen_watchers_check();
                    let watcher_caps = self.make_p2p_screen_watcher_caps();
                    match ScreenCaptureHandle::start(
                        self.state.selected_monitor_index,
                        cfg.res_captura_ancho,
                        cfg.res_captura_alto,
                        cfg.fps,
                        cfg.bitrate_mbps,
                        &cfg.codec_preferido,
                        sink,
                        preview_sink,
                        watchers_check,
                        watcher_caps,
                    ) {
                        Ok(handle) => {
                            if let Some(ref p2p) = self.state.p2p {
                                p2p.set_screen_bitrate_mbps(cfg.bitrate_mbps);
                                let kf_flag = handle.keyframe_flag();
                                p2p.set_screen_pli_sink(Some(Arc::new(move || {
                                    kf_flag.store(true, Ordering::Relaxed);
                                })));
                                let p2p_reset = Arc::clone(p2p);
                                handle.set_stream_reset_callback(Some(Arc::new(move || {
                                    p2p_reset.clear_tx_screen_cache();
                                })));
                                let p2p_cong = Arc::clone(p2p);
                                handle.set_congestion_bitrate_fn(Some(Arc::new(move |cfg_br| {
                                    p2p_cong.effective_screen_bitrate_mbps(cfg_br)
                                })));
                            }
                            self.state.screen_capture = Some(handle);
                            self.state.sync_screen_share_preview_mode();
                            self.state.audio_engine.set_screen_audio_capture(
                                true,
                                self.make_p2p_screen_audio_sink(),
                            );
                        }
                        Err(err) => {
                            self.state.status_banner = Some(err);
                            return Task::none();
                        }
                    }
                } else {
                    if let Some(prev) = self.state.screen_capture.take() {
                        prev.stop();
                    }
                    self.state.pending_screen_reconfig_at = None;
                    self.state.audio_engine.set_screen_audio_capture(false, None);
                    if let Some(ref p2p) = self.state.p2p {
                        p2p.set_screen_pli_sink(None);
                        p2p.clear_screen_watchers();
                        p2p.reset_screen_telemetry_peaks();
                    }
                    self.state.local_screen_frame = None;
                    self.state.local_screen_last_rgba = None;
                    self.state.local_screen_last_rgba_at = None;
                    self.state.local_screen_blur_levels = None;
                    self.state.local_screen_blur_seq =
                        self.state.local_screen_blur_seq.wrapping_add(1);
                    self.state.sync_mosaic_tile_targets();
                }
                if let Some(p) = self
                    .state
                    .spatial_avatars
                    .iter_mut()
                    .find(|a| a.user_id == self.state.local_user.id)
                {
                    p.is_sharing_screen = self.state.screen_capture.is_some();
                }
                self.broadcast_local_call_state();
            }
            EchoUiMessage::SelectPreferredCodec(codec) => {
                self.state.device_config.codec_preferido = codec;
                self.close_call_dropdown_animated();
                let _ = self
                    .state
                    .db
                    .save_configuracion_dispositivo(&self.state.device_config);
                self.restart_screen_share_if_active();
            }
            EchoUiMessage::SelectNativeMonitorProfile(mw, mh) => {
                self.state.device_config.monitor_ancho_nativo = mw;
                self.state.device_config.monitor_alto_nativo = mh;
                self.state.device_config.res_captura_ancho = mw;
                self.state.device_config.res_captura_alto = mh;
                self.state.custom_res_input = mh.to_string();
                self.state.resolution_warning = None;
                let _ = self
                    .state
                    .db
                    .save_configuracion_dispositivo(&self.state.device_config);
                self.restart_screen_share_if_active();
            }
            EchoUiMessage::SelectResolutionPreset(pw, ph) => {
                let mon = self.state.selected_monitor();
                self.state.custom_resolution_enabled = false;
                self.state.device_config.res_captura_ancho = pw.min(mon.width);
                self.state.device_config.res_captura_alto = ph.clamp(720, mon.height.max(720));
                self.state.resolution_warning = None;
                self.close_call_dropdown_animated();
                let _ = self
                    .state
                    .db
                    .save_configuracion_dispositivo(&self.state.device_config);
                self.restart_screen_share_if_active();
            }
            EchoUiMessage::ToggleCustomResolutionMode => {
                self.state.custom_resolution_enabled = !self.state.custom_resolution_enabled;
                self.state.custom_res_input = match self.state.editable_res_axis {
                    EditableResolutionAxis::VerticalHeight => {
                        self.state.device_config.res_captura_alto.to_string()
                    }
                    EditableResolutionAxis::HorizontalWidth => {
                        self.state.device_config.res_captura_ancho.to_string()
                    }
                };
            }
            EchoUiMessage::SelectEditableResolutionAxis(axis) => {
                self.state.editable_res_axis = axis;
                self.state.custom_res_input = match axis {
                    EditableResolutionAxis::VerticalHeight => {
                        self.state.device_config.res_captura_alto.to_string()
                    }
                    EditableResolutionAxis::HorizontalWidth => {
                        self.state.device_config.res_captura_ancho.to_string()
                    }
                };
            }
            EchoUiMessage::CustomResolutionInputChanged(val) => {
                self.state.custom_res_input = val;
            }
            EchoUiMessage::ApplyCustomResolution => {
                let raw_val = self
                    .state
                    .custom_res_input
                    .trim()
                    .parse::<u32>()
                    .unwrap_or(0);
                let (w, h, was_clamped) = match self.state.editable_res_axis {
                    EditableResolutionAxis::VerticalHeight => {
                        self.state.device_config.compute_from_height(raw_val)
                    }
                    EditableResolutionAxis::HorizontalWidth => {
                        self.state.device_config.compute_from_width(raw_val)
                    }
                };
                self.state.device_config.res_captura_ancho = w;
                self.state.device_config.res_captura_alto = h;
                self.state.custom_res_input = match self.state.editable_res_axis {
                    EditableResolutionAxis::VerticalHeight => h.to_string(),
                    EditableResolutionAxis::HorizontalWidth => w.to_string(),
                };
                self.state.resolution_warning = if was_clamped {
                    Some(format!(
                        "Rango permitido: entre 720p y la resolución nativa del monitor. Ajustado a {w}×{h}."
                    ))
                } else {
                    self.close_call_dropdown_animated();
                    None
                };
                let _ = self
                    .state
                    .db
                    .save_configuracion_dispositivo(&self.state.device_config);
                self.restart_screen_share_if_active();
            }
            EchoUiMessage::SelectCaptureFps(fps) => {
                let mon = self.state.selected_monitor();
                let allowed = ConfiguracionDispositivoRecord::allowed_fps_for_refresh_rate(
                    mon.refresh_rate_hz,
                );
                let max_fps = *allowed.last().unwrap_or(&60);
                self.state.device_config.fps = fps.clamp(24, max_fps);
                self.close_call_dropdown_animated();
                let _ = self
                    .state
                    .db
                    .save_configuracion_dispositivo(&self.state.device_config);
                self.restart_screen_share_if_active();
            }
            EchoUiMessage::SelectCaptureBitrateMbps(br) => {
                self.state.device_config.bitrate_mbps = br.clamp(6, 100);
                self.close_call_dropdown_animated();
                let _ = self
                    .state
                    .db
                    .save_configuracion_dispositivo(&self.state.device_config);
                self.restart_screen_share_if_active();
            }
            EchoUiMessage::SelectAudioSampleRate(hz) => {
                self.state.device_config.audio_sample_rate_hz = hz;
                let _ = self
                    .state
                    .db
                    .save_configuracion_dispositivo(&self.state.device_config);
                self.state.audio_engine.set_audio_quality(
                    self.state.device_config.audio_sample_rate_hz,
                    self.state.device_config.audio_bit_depth,
                );
            }
            EchoUiMessage::SelectAudioBitDepth(bits) => {
                self.state.device_config.audio_bit_depth = bits;
                let _ = self
                    .state
                    .db
                    .save_configuracion_dispositivo(&self.state.device_config);
                self.state.audio_engine.set_audio_quality(
                    self.state.device_config.audio_sample_rate_hz,
                    self.state.device_config.audio_bit_depth,
                );
            }
            EchoUiMessage::SpringPhysicsTick(dt) => {
                self.state.sidebar_spring.step(dt);
                self.state.inspector_spring.step(dt);
                if let Some(flight) = self.state.sending_flight.as_mut() {
                    if flight.bounds_ready {
                        flight.spring.step(dt);
                        if flight.spring.is_at_rest() {
                            self.state.sending_flight = None;
                        }
                    }
                }
            }
            other => {
                return self.update_calendar_actions(other);
            }
        }
        Task::none()
    }

    #[allow(clippy::too_many_lines)]
    fn update_calendar_actions(&mut self, message: EchoUiMessage) -> Task<EchoUiMessage> {
        match message {
            EchoUiMessage::SelectWeeklyScheduleTab(hid) => {
                self.state.load_horario_into_editor(&hid);
            }
            EchoUiMessage::WeeklyScheduleNameChanged(val) => {
                self.state.horario_name_input = val;
            }
            EchoUiMessage::WeeklyScheduleStartChanged(val) => {
                self.state.horario_start_input = val;
            }
            EchoUiMessage::WeeklyScheduleEndChanged(val) => {
                self.state.horario_end_input = val;
            }
            EchoUiMessage::ToggleWeeklyScheduleDay(code) => {
                if self.state.horario_days_set.contains(&code) {
                    self.state.horario_days_set.remove(&code);
                } else {
                    self.state.horario_days_set.insert(code);
                }
            }
            EchoUiMessage::CreateWeeklyScheduleSubmitted => {
                if !self.try_begin_calendar_mutation() {
                    return Task::none();
                }
                let api = self.state.api.clone();
                return Task::perform(
                    async move {
                        let _ = api
                            .create_schedule("Nueva Rutina", "L,M,X,J,V", "10:00", "14:00")
                            .await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::SaveActiveWeeklySchedule => {
                if !self.try_begin_calendar_mutation() {
                    return Task::none();
                }
                let ordered_days: Vec<&str> = ["L", "M", "X", "J", "V", "S", "D"]
                    .into_iter()
                    .filter(|c| self.state.horario_days_set.contains(*c))
                    .collect();
                let dias_csv = ordered_days.join(",");
                let api = self.state.api.clone();
                let selected_id = self.state.selected_horario_id.clone();
                let name = self.state.horario_name_input.clone();
                let start = self.state.horario_start_input.clone();
                let end = self.state.horario_end_input.clone();

                return Task::perform(
                    async move {
                        if selected_id.is_empty() {
                            let _ = api.create_schedule(&name, &dias_csv, &start, &end).await?;
                        } else {
                            api.update_schedule(&selected_id, &name, &dias_csv, &start, &end)
                                .await?;
                        }
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::DeleteWeeklySchedule(hid) => {
                let has_own_schedule = self
                    .state
                    .horarios_semanales
                    .iter()
                    .any(|h| h.id_usuario == self.state.local_user.id && h.id == hid);
                if hid.trim().is_empty() || !has_own_schedule {
                    self.state.status_banner = Some(
                        "No hay ningún horario recurrente añadido para eliminar.".to_owned(),
                    );
                    return Task::none();
                }
                if !self.try_begin_calendar_mutation() {
                    return Task::none();
                }
                self.state.selected_horario_id.clear();
                let api = self.state.api.clone();
                return Task::perform(
                    async move {
                        api.delete_schedule(&hid).await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::NavigateCalendarMonth(delta) => {
                return self.transition_calendar_month(delta);
            }
            EchoUiMessage::SelectCalendarDay(day) => {
                self.state.selected_calendar_day = day;
                let date_str = format!(
                    "{:04}-{:02}-{:02}",
                    self.state.calendar_year, self.state.calendar_month, day
                );
                if self.state.busy_all_day {
                    self.state.busy_start_input = format!("{date_str} 00:00");
                    self.state.busy_end_input = format!("{date_str} 23:59");
                } else {
                    self.state.busy_start_input = format!("{date_str} 11:00");
                    self.state.busy_end_input = format!("{date_str} 13:00");
                }
            }
            EchoUiMessage::ToggleBusyAllDay => {
                self.state.busy_all_day = !self.state.busy_all_day;
                let date_str = format!(
                    "{:04}-{:02}-{:02}",
                    self.state.calendar_year,
                    self.state.calendar_month,
                    self.state.selected_calendar_day
                );
                if self.state.busy_all_day {
                    self.state.busy_start_input = format!("{date_str} 00:00");
                    self.state.busy_end_input = format!("{date_str} 23:59");
                } else {
                    self.state.busy_start_input = format!("{date_str} 11:00");
                    self.state.busy_end_input = format!("{date_str} 13:00");
                }
            }
            EchoUiMessage::SelectCalendarComparisonTarget(conv_id) => {
                self.state.calendar_compare_conv_id.clone_from(&conv_id);
                let api = self.state.api.clone();
                let conv_id_cb = conv_id.clone();
                return Task::perform(
                    async move {
                        let parts = api.list_participants(&conv_id).await?;
                        Ok((Vec::new(), parts))
                    },
                    move |res| EchoUiMessage::ActiveConvLoaded(conv_id_cb.clone(), res),
                );
            }
            EchoUiMessage::BusyStartChanged(val) => {
                self.state.busy_start_input = val;
            }
            EchoUiMessage::BusyEndChanged(val) => {
                self.state.busy_end_input = val;
            }
            EchoUiMessage::BusyReasonChanged(val) => {
                self.state.busy_reason_input = val;
            }
            EchoUiMessage::AddBusyDateSubmitted => {
                let start = self.state.busy_start_input.trim().to_owned();
                let end = self.state.busy_end_input.trim().to_owned();
                let reason = self.state.busy_reason_input.clone();
                let date_prefix = start.get(0..10).unwrap_or("");
                let Ok(parsed_day) = NaiveDate::parse_from_str(date_prefix, "%Y-%m-%d") else {
                    self.state.status_banner = Some(
                        "Formato de fecha inválido (usa YYYY-MM-DD HH:MM).".to_owned(),
                    );
                    return Task::none();
                };
                self.refresh_live_clock_and_calendar_rollover();
                let today_guard = self.state.server_today.max(Local::now().date_naive());
                if parsed_day < today_guard {
                    self.state.status_banner = Some(
                        "No puedes añadir eventos en fechas pasadas.".to_owned(),
                    );
                    return Task::none();
                }
                if let Some(conflict) = self.state.busy_date_conflict_reason(&start, &end) {
                    self.state.status_banner = Some(conflict);
                    return Task::none();
                }
                if !self.try_begin_calendar_mutation() {
                    return Task::none();
                }
                let api = self.state.api.clone();
                self.state.busy_reason_input.clear();
                return Task::perform(
                    async move {
                        api.create_busy_date(&start, &end, &reason).await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::DeleteBusyDate(busy_id) => {
                if !self.try_begin_calendar_mutation() {
                    return Task::none();
                }
                let api = self.state.api.clone();
                return Task::perform(
                    async move {
                        api.delete_busy_date(&busy_id).await?;
                        Ok(None)
                    },
                    EchoUiMessage::NetworkActionResult,
                );
            }
            EchoUiMessage::ToggleCalendarIntegration(_prov_id) => {
                self.state.status_banner = Some(
                    "Las integraciones OAuth de calendario externo se configuran en tu servidor."
                        .to_owned(),
                );
            }
            other => {
                return self.update_vault_and_sync_actions(other);
            }
        }
        Task::none()
    }

    #[allow(clippy::too_many_lines)]
    fn update_vault_and_sync_actions(&mut self, message: EchoUiMessage) -> Task<EchoUiMessage> {
        match message {
            EchoUiMessage::AccountBackupKeyLoaded(res) => match res {
                Ok(resp) => {
                    if !resp.backup_key_hex.is_empty() {
                        self.state.account_backup_key_hex = Some(resp.backup_key_hex.clone());
                        if let Some(tok) = self.state.api.token().map(str::to_owned) {
                            let cached_dto = Some(echo_net::protocol::UsuarioDto {
                                id: self.state.local_user.id.clone(),
                                nombre: self.state.local_user.nombre.clone(),
                                correo: self.state.local_user.correo.clone(),
                                fecha_creacion: self.state.local_user.fecha_creacion.clone(),
                                descripcion: self.state.local_user.descripcion.clone(),
                                estado_id: self.state.local_user.estado_id.clone(),
                                estado_nombre: self.state.local_user.estado_nombre.clone(),
                                url_foto_perfil: self.state.local_user.url_foto_perfil.clone(),
                                id_publico: self.state.local_user.id_publico.clone(),
                                ultima_conexion: self.state.local_user.ultima_conexion.clone(),
                            });
                            save_session(&SavedSession {
                                server_url: DEFAULT_SERVER_URL.to_owned(),
                                token: tok,
                                user_id: self.state.local_user.id.clone(),
                                cached_user: cached_dto,
                                backup_key_hex: Some(resp.backup_key_hex),
                            });
                        }
                        // If the user queued an `.echobackup` on the Login screen, import it NOW!
                        if let Some(queued_path) = self.state.login_import_backup_path.take() {
                            return self.spawn_import_backup(queued_path);
                        }
                    }
                }
                Err(err) => {
                    warn!(error = %err, "Failed to fetch account backup key");
                    if self.state.login_import_backup_path.is_some() {
                        self.state.status_banner = Some(format!(
                            "No se pudo obtener la clave de copia de seguridad para importar: {err}"
                        ));
                    }
                }
            },
            EchoUiMessage::PickLoginBackupFile => {
                return Task::perform(
                    pick_backup_open_dialog(),
                    EchoUiMessage::LoginBackupFilePicked,
                );
            }
            EchoUiMessage::LoginBackupFilePicked(path_opt) => {
                if let Some(p) = path_opt {
                    self.state.login_import_backup_path = Some(p);
                }
            }
            EchoUiMessage::ClearLoginBackupFile => {
                self.state.login_import_backup_path = None;
            }
            EchoUiMessage::ExportEncryptedBackupRequested => {
                if self.state.backup_busy {
                    return Task::none();
                }
                let handle = self
                    .state
                    .local_user
                    .id_publico
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                    .collect::<String>();
                let date_str = Local::now().format("%Y%m%d_%H%M").to_string();
                let suggested = format!(
                    "echo_backup_{}_{date_str}.echobackup",
                    if handle.is_empty() { "cuenta" } else { &handle }
                );
                return Task::perform(
                    pick_backup_save_dialog(suggested),
                    EchoUiMessage::ExportBackupPathPicked,
                );
            }
            EchoUiMessage::ExportBackupPathPicked(path_opt) => {
                if let Some(dest) = path_opt {
                    return self.spawn_export_backup(dest);
                }
            }
            EchoUiMessage::ExportBackupFinished(res) => {
                self.state.backup_busy = false;
                self.state.refresh_vault_stats();
                match res {
                    Ok(summary) => {
                        let size_str = crate::state::format_file_size(summary.archive_bytes);
                        let msg = if self.state.language == crate::i18n::AppLanguage::En {
                            format!(
                                "Encrypted backup saved ({} messages, {} media files, {size_str}).",
                                summary.messages, summary.media_files
                            )
                        } else {
                            format!(
                                "Copia cifrada guardada ({} mensajes, {} archivos, {size_str}).",
                                summary.messages, summary.media_files
                            )
                        };
                        self.state.backup_feedback = Some((false, msg.clone()));
                        self.state.status_banner = Some(msg);
                    }
                    Err(err) => {
                        self.state.backup_feedback = Some((true, err.clone()));
                        self.state.status_banner = Some(err);
                    }
                }
            }
            EchoUiMessage::ImportEncryptedBackupRequested => {
                if self.state.backup_busy {
                    return Task::none();
                }
                return Task::perform(
                    pick_backup_open_dialog(),
                    EchoUiMessage::ImportBackupPathPicked,
                );
            }
            EchoUiMessage::ImportBackupPathPicked(path_opt) => {
                if let Some(src) = path_opt {
                    return self.spawn_import_backup(src);
                }
            }
            EchoUiMessage::ImportBackupFinished(res) => {
                self.state.backup_busy = false;
                match res {
                    Ok(summary) => {
                        self.state.reload_all_cached_conversations_from_vault();
                        let msg = if self.state.language == crate::i18n::AppLanguage::En {
                            format!(
                                "Backup imported cleanly ({} new messages, {} already present, {} media files).",
                                summary.imported_messages,
                                summary.skipped_duplicates,
                                summary.imported_media_files
                            )
                        } else {
                            format!(
                                "Copia importada con éxito ({} mensajes nuevos, {} ya existentes, {} archivos).",
                                summary.imported_messages,
                                summary.skipped_duplicates,
                                summary.imported_media_files
                            )
                        };
                        self.state.backup_feedback = Some((false, msg.clone()));
                        self.state.status_banner = Some(msg);
                        // Rebuild rounded textures / GIF frames for any newly imported images in active chat
                        let mut media_tasks = Vec::new();
                        for m in &self.state.mensajes {
                            if let Some(att) = m.parsed_attachment() {
                                if let Some(p) = self.state.attachment_cache.get(&att.file_path).cloned() {
                                    let key = p.display().to_string();
                                    let fmt = att.format_label();
                                    if fmt == "GIF" && !self.state.gif_animations.contains_key(&key) {
                                        self.state.gif_animations.insert(key.clone(), None);
                                        media_tasks.push(spawn_decode_gif_frames(key, p));
                                    } else if att.is_image
                                        && fmt != "GIF"
                                        && fmt != "SVG"
                                        && fmt != "HEIC"
                                        && fmt != "JPEG-XL"
                                        && !self.state.rounded_image_handles.contains_key(&key)
                                    {
                                        self.state.rounded_image_handles.insert(key.clone(), None);
                                        media_tasks.push(spawn_build_rounded_image(key, p));
                                    }
                                }
                            }
                        }
                        if !media_tasks.is_empty() {
                            return Task::batch(media_tasks);
                        }
                    }
                    Err(err) => {
                        self.state.backup_feedback = Some((true, err.clone()));
                        self.state.status_banner = Some(err);
                    }
                }
            }
            EchoUiMessage::OpenLocalVaultFolder => {
                if let Some(ref vault) = self.state.local_vault {
                    open_folder_in_explorer(vault.vault_dir());
                } else {
                    open_folder_in_explorer(&crate::session::app_data_dir());
                }
            }
            EchoUiMessage::MessagesAckFinished(res) => {
                if let Err(err) = res {
                    warn!(error = %err, "Store-and-forward message ACK failed (will retry on next sync)");
                }
            }
            EchoUiMessage::RequestConversationHistory(conv_id) => {
                self.close_context_menu_animated();
                if conv_id.trim().is_empty() || !self.state.ws_connected {
                    self.state.status_banner = Some(
                        self.state
                            .tr(
                                "Necesitas conexión activa para solicitar el historial a los miembros en línea.",
                                "An active connection is required to request history from online members.",
                            )
                            .to_owned(),
                    );
                    return Task::none();
                }
                if self.state.outgoing_history_sync.is_some() {
                    self.state.status_banner = Some(
                        self.state
                            .tr(
                                "Ya hay una solicitud de historial en curso.",
                                "A history sync request is already in progress.",
                            )
                            .to_owned(),
                    );
                    return Task::none();
                }
                let request_id = Uuid::now_v7().to_string();
                let keypair = HistorySyncKeypair::generate();
                let pubkey_hex = keypair.public_key_hex.clone();
                self.state.outgoing_history_sync = Some(OutgoingHistorySyncState {
                    request_id: request_id.clone(),
                    conversacion_id: conv_id.clone(),
                    keypair,
                    active_donor_id: None,
                    active_donor_name: None,
                    cipher: None,
                    tx_seq: 0,
                    standby_count: 0,
                    status_note: self
                        .state
                        .tr(
                            "Esperando a que algún miembro conectado acepte compartir su historial...",
                            "Waiting for an online member to accept sharing their history...",
                        )
                        .to_owned(),
                    received_msgs: 0,
                    expected_msgs: 0,
                    incoming_media: HashMap::new(),
                });
                if let Some(ref ws) = self.state.ws {
                    ws.send(WsPacket::HistorySyncRequest {
                        request_id,
                        conversacion_id: conv_id,
                        requester_pubkey_hex: pubkey_hex,
                    });
                }
            }
            EchoUiMessage::AcceptHistorySyncOffer(request_id) => {
                let Some(pos) = self
                    .state
                    .incoming_history_sync_offers
                    .iter()
                    .position(|o| o.request_id == request_id)
                else {
                    return Task::none();
                };
                let offer = self.state.incoming_history_sync_offers.remove(pos);
                let keypair = HistorySyncKeypair::generate();
                let pubkey_hex = keypair.public_key_hex.clone();
                let Ok(cipher) =
                    keypair.derive_cipher(&offer.request_id, &offer.requester_pubkey_hex)
                else {
                    self.state.status_banner =
                        Some("Clave cifrada de sincronización inválida.".to_owned());
                    return Task::none();
                };
                self.state.donor_history_syncs.insert(
                    offer.request_id.clone(),
                    DonorHistorySyncState {
                        request_id: offer.request_id.clone(),
                        conversacion_id: offer.conversacion_id.clone(),
                        requester_id: offer.requester_id,
                        requester_name: offer.requester_name,
                        keypair,
                        cipher,
                        is_active: false,
                        standby_position: 1,
                        tx_seq: 0,
                        manifest_windows: VecDeque::new(),
                        records_by_id: HashMap::new(),
                        pending_messages: VecDeque::new(),
                        pending_media_files: VecDeque::new(),
                        active_media_tx: None,
                        awaiting_want_reply: false,
                        total_sent: 0,
                        last_tx_at: None,
                    },
                );
                if let Some(ref ws) = self.state.ws {
                    ws.send(WsPacket::HistorySyncAccept {
                        request_id: offer.request_id,
                        conversacion_id: offer.conversacion_id,
                        donor_pubkey_hex: pubkey_hex,
                    });
                }
            }
            EchoUiMessage::DeclineHistorySyncOffer(request_id) => {
                self.state
                    .incoming_history_sync_offers
                    .retain(|o| o.request_id != request_id);
            }
            EchoUiMessage::CancelActiveHistorySync(request_id) => {
                let mut conv_id_opt = None;
                if self
                    .state
                    .outgoing_history_sync
                    .as_ref()
                    .is_some_and(|s| s.request_id == request_id)
                {
                    if let Some(out) = self.state.outgoing_history_sync.take() {
                        conv_id_opt = Some(out.conversacion_id);
                    }
                } else if let Some(donor) = self.state.donor_history_syncs.remove(&request_id) {
                    conv_id_opt = Some(donor.conversacion_id);
                }
                if let Some(cid) = conv_id_opt {
                    if let Some(ref ws) = self.state.ws {
                        ws.send(WsPacket::HistorySyncCancel {
                            request_id,
                            conversacion_id: cid,
                            reason: "cancelled".to_owned(),
                        });
                    }
                }
            }
            _ => {}
        }
        Task::none()
    }

    // =========================================================================
    // STORE-AND-FORWARD ACK, ENCRYPTED BACKUP & MULTI-DONOR E2EE HISTORY SYNC
    // =========================================================================

    fn initial_sent_delivery_status(&self, conv_id: &str) -> LocalDeliveryStatus {
        let total = self
            .state
            .conversaciones
            .iter()
            .find(|c| c.id == conv_id)
            .map_or(2, |c| c.total_participantes);
        if total <= 1 {
            LocalDeliveryStatus::Delivered
        } else {
            LocalDeliveryStatus::Pending
        }
    }

    fn spawn_fetch_account_backup_key(&self) -> Task<EchoUiMessage> {
        if !self.state.is_authenticated {
            return Task::none();
        }
        let api = self.state.api.clone();
        Task::perform(
            async move { api.fetch_account_backup_key().await },
            EchoUiMessage::AccountBackupKeyLoaded,
        )
    }

    fn spawn_ack_messages(&self, message_ids: Vec<String>) -> Task<EchoUiMessage> {
        if !self.state.is_authenticated || message_ids.is_empty() {
            return Task::none();
        }
        let api = self.state.api.clone();
        Task::perform(
            async move { api.ack_messages(&message_ids).await },
            EchoUiMessage::MessagesAckFinished,
        )
    }

    /// Persists server-received messages durably into `%LOCALAPPDATA%\EchoChat\vault_<uid>\history.db`
    /// and schedules Store-and-Forward delivery ACKs ONLY after local persistence succeeds
    /// (deferring ACK for inline images & voice notes until their file is durably saved into `vault/media/`!).
    fn persist_incoming_and_schedule_acks(
        &mut self,
        msgs: &[MensajeDetail],
        out_tasks: &mut Vec<Task<EchoUiMessage>>,
    ) {
        if msgs.is_empty() {
            return;
        }
        if !self.state.persist_messages_to_vault(msgs, None) {
            return;
        }
        let vault_media_dir = self
            .state
            .local_vault
            .as_ref()
            .map(|v| v.media_dir().to_path_buf());

        let mut ready_acks = Vec::new();
        let mut scheduled_downloads = BTreeSet::new();

        for msg in msgs {
            if msg.id_autor == self.state.local_user.id || msg.id.starts_with("optimistic_") {
                continue;
            }
            if let Some(att) = msg.parsed_attachment() {
                if att.file_path.starts_with("/api/v1/attachments/")
                    && should_auto_download_attachment(&att)
                {
                    let already_in_vault = self
                        .state
                        .attachment_cache
                        .get(&att.file_path)
                        .is_some_and(|p| {
                            vault_media_dir
                                .as_ref()
                                .is_some_and(|dir| p.starts_with(dir))
                                && p.exists()
                        });
                    if already_in_vault {
                        ready_acks.push(msg.id.clone());
                    } else {
                        let entry = self
                            .state
                            .pending_ack_media_msgs
                            .entry(att.file_path.clone())
                            .or_default();
                        if !entry.contains(&msg.id) {
                            entry.push(msg.id.clone());
                        }
                        if scheduled_downloads.insert(att.file_path.clone()) {
                            out_tasks.push(spawn_download_attachment(
                                self.state.api.clone(),
                                att.file_path,
                                att.file_name,
                            ));
                        }
                    }
                    continue;
                }
            }
            ready_acks.push(msg.id.clone());
        }

        if !ready_acks.is_empty() {
            out_tasks.push(self.spawn_ack_messages(ready_acks));
        }
    }

    fn spawn_export_backup(&mut self, dest_path: PathBuf) -> Task<EchoUiMessage> {
        let Some(vault) = self.state.local_vault.clone() else {
            self.state.backup_feedback = Some((
                true,
                "La bóveda local de tu cuenta todavía no está inicializada.".to_owned(),
            ));
            return Task::none();
        };
        let Some(secret_hex) = self.state.account_backup_key_hex.clone() else {
            self.state.backup_feedback = Some((
                true,
                "Sincronizando la clave de seguridad de tu cuenta... Inténtalo en un instante."
                    .to_owned(),
            ));
            return self.spawn_fetch_account_backup_key();
        };
        self.state.backup_busy = true;
        self.state.backup_feedback = Some((
            false,
            self.state
                .tr(
                    "Cifrando y guardando copia de seguridad...",
                    "Encrypting and writing backup archive...",
                )
                .to_owned(),
        ));
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    vault.export_encrypted_backup(&dest_path, &secret_hex)
                })
                .await
                .map_err(|e| format!("Error interno durante la exportación: {e}"))?
            },
            EchoUiMessage::ExportBackupFinished,
        )
    }

    fn spawn_import_backup(&mut self, src_path: PathBuf) -> Task<EchoUiMessage> {
        let Some(vault) = self.state.local_vault.clone() else {
            self.state.backup_feedback = Some((
                true,
                "La bóveda local de tu cuenta todavía no está inicializada.".to_owned(),
            ));
            return Task::none();
        };
        let Some(secret_hex) = self.state.account_backup_key_hex.clone() else {
            self.state.login_import_backup_path = Some(src_path);
            self.state.backup_feedback = Some((
                false,
                "Obteniendo clave de cuenta antes de importar...".to_owned(),
            ));
            return self.spawn_fetch_account_backup_key();
        };
        self.state.backup_busy = true;
        self.state.backup_feedback = Some((
            false,
            self.state
                .tr(
                    "Verificando integridad criptográfica e importando mensajes...",
                    "Verifying cryptographic integrity and importing messages...",
                )
                .to_owned(),
        ));
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    vault.import_encrypted_backup(&src_path, &secret_hex)
                })
                .await
                .map_err(|e| format!("Error interno durante la importación: {e}"))?
            },
            EchoUiMessage::ImportBackupFinished,
        )
    }

    fn handle_ws_history_sync_role_assigned(
        &mut self,
        request_id: &str,
        conversacion_id: &str,
        role: &str,
        standby_position: usize,
    ) {
        if role == "standby" {
            if let Some(donor) = self.state.donor_history_syncs.get_mut(request_id) {
                donor.is_active = false;
                donor.standby_position = standby_position.max(1);
            }
            return;
        }
        if role == "active" || role == "failover_active" {
            let local_records = self
                .state
                .local_vault
                .as_ref()
                .map(|v| v.load_conversation_messages(conversacion_id))
                .unwrap_or_default();

            let mut records_by_id = HashMap::with_capacity(local_records.len());
            let mut all_ids = Vec::with_capacity(local_records.len());
            for rec in local_records {
                all_ids.push(rec.id.clone());
                records_by_id.insert(rec.id.clone(), rec);
            }

            let mut windows = VecDeque::new();
            for chunk in all_ids.chunks(350) {
                windows.push_back(chunk.to_vec());
            }

            if let Some(donor) = self.state.donor_history_syncs.get_mut(request_id) {
                donor.is_active = true;
                donor.standby_position = 0;
                donor.records_by_id = records_by_id;
                donor.manifest_windows = windows;
                donor.pending_messages.clear();
                donor.pending_media_files.clear();
                donor.active_media_tx = None;
                donor.awaiting_want_reply = false;
            }
            self.send_next_donor_manifest_window(request_id);
        }
    }

    fn handle_ws_history_sync_donor_selected(
        &mut self,
        request_id: &str,
        _conversacion_id: &str,
        donor_id: String,
        donor_name: String,
        donor_pubkey_hex: &str,
        failover: bool,
        standby_count: usize,
    ) {
        let Some(ref mut out) = self.state.outgoing_history_sync else {
            return;
        };
        if out.request_id != request_id {
            return;
        }
        match out.keypair.derive_cipher(request_id, donor_pubkey_hex) {
            Ok(cipher) => {
                out.active_donor_id = Some(donor_id);
                out.active_donor_name = Some(donor_name.clone());
                out.cipher = Some(cipher);
                out.standby_count = standby_count;
                // Discard any half-transferred media chunks from a dropped previous donor;
                // already-committed SQLite messages & completed media stay 100% intact!
                out.incoming_media.clear();
                out.status_note = if failover {
                    if self.state.language == crate::i18n::AppLanguage::En {
                        format!(
                            "Previous donor disconnected — seamlessly resuming via {donor_name}..."
                        )
                    } else {
                        format!(
                            "El donante anterior se desconectó — continuando automáticamente con {donor_name}..."
                        )
                    }
                } else if self.state.language == crate::i18n::AppLanguage::En {
                    format!("Syncing encrypted history from {donor_name}...")
                } else {
                    format!("Sincronizando historial cifrado desde {donor_name}...")
                };
            }
            Err(err) => {
                out.status_note = err;
            }
        }
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    fn handle_ws_history_sync_payload(
        &mut self,
        request_id: &str,
        conversacion_id: &str,
        from_user_id: &str,
        seq: u64,
        nonce_hex: &str,
        ciphertext_hex: &str,
        download_tasks: &mut Vec<Task<EchoUiMessage>>,
    ) {
        // Case A: We are the REQUESTER receiving from our active Donor
        if self
            .state
            .outgoing_history_sync
            .as_ref()
            .is_some_and(|o| o.request_id == request_id)
        {
            let frame_res = self
                .state
                .outgoing_history_sync
                .as_ref()
                .and_then(|o| {
                    if o.active_donor_id.as_deref() != Some(from_user_id) {
                        return None;
                    }
                    o.cipher.as_ref().map(|c| {
                        decrypt_history_sync_frame(
                            c,
                            request_id,
                            conversacion_id,
                            seq,
                            nonce_hex,
                            ciphertext_hex,
                        )
                    })
                });
            let Some(Ok(frame)) = frame_res else {
                return;
            };
            match frame {
                HistorySyncFrame::Manifest { message_ids } => {
                    let existing = self
                        .state
                        .local_vault
                        .as_ref()
                        .map(|v| v.list_message_ids_in_conv(conversacion_id))
                        .unwrap_or_default();
                    let missing_ids: Vec<String> = message_ids
                        .into_iter()
                        .filter(|id| !existing.contains(id))
                        .collect();
                    if let Some(ref mut out) = self.state.outgoing_history_sync {
                        out.expected_msgs = out.expected_msgs.saturating_add(missing_ids.len());
                        if let (Some(ref cipher), Some(ref donor_id)) =
                            (&out.cipher, &out.active_donor_id)
                        {
                            out.tx_seq = out.tx_seq.saturating_add(1);
                            let reply_seq = out.tx_seq;
                            if let Ok((n_hex, ct_hex)) = encrypt_history_sync_frame(
                                cipher,
                                request_id,
                                conversacion_id,
                                reply_seq,
                                &HistorySyncFrame::WantMessages { missing_ids },
                            ) {
                                if let Some(ref ws) = self.state.ws {
                                    ws.send(WsPacket::HistorySyncPayload {
                                        request_id: request_id.to_owned(),
                                        conversacion_id: conversacion_id.to_owned(),
                                        from_user_id: self.state.local_user.id.clone(),
                                        to_user_id: donor_id.clone(),
                                        seq: reply_seq,
                                        nonce_hex: n_hex,
                                        ciphertext_hex: ct_hex,
                                    });
                                }
                            }
                        }
                    }
                }
                HistorySyncFrame::MessageBatch { messages } => {
                    if let Some(ref vault) = self.state.local_vault {
                        if let Ok((inserted, _)) = vault.upsert_messages_atomic(&messages) {
                            if let Some(ref mut out) = self.state.outgoing_history_sync {
                                out.received_msgs = out.received_msgs.saturating_add(inserted);
                                let donor_name = out
                                    .active_donor_name
                                    .as_deref()
                                    .unwrap_or("donante");
                                out.status_note = if self.state.language
                                    == crate::i18n::AppLanguage::En
                                {
                                    format!(
                                        "Received {} messages from {donor_name}...",
                                        out.received_msgs
                                    )
                                } else {
                                    format!(
                                        "Recibidos {} mensajes desde {donor_name}...",
                                        out.received_msgs
                                    )
                                };
                            }
                            self.state.reload_conversation_from_vault(conversacion_id);
                            self.state.merge_vault_previews_into_conversaciones();
                        }
                    }
                }
                HistorySyncFrame::MediaChunk {
                    media_ref,
                    file_name,
                    sha256,
                    chunk_idx,
                    total_chunks,
                    data_hex,
                } => {
                    if total_chunks == 0 || total_chunks > 1024 || chunk_idx >= total_chunks {
                        return;
                    }
                    let Ok(chunk_bytes) = hex::decode(&data_hex) else {
                        return;
                    };
                    let completed_file = if let Some(ref mut out) = self.state.outgoing_history_sync
                    {
                        let buf = out
                            .incoming_media
                            .entry(media_ref.clone())
                            .or_insert_with(|| PendingSyncMedia {
                                file_name: file_name.clone(),
                                sha256: sha256.clone(),
                                total_chunks,
                                chunks: HashMap::new(),
                            });
                        buf.chunks.insert(chunk_idx, chunk_bytes);
                        if buf.chunks.len() == total_chunks as usize {
                            out.incoming_media.remove(&media_ref)
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some(done) = completed_file {
                        let mut full = Vec::new();
                        let mut ok = true;
                        for idx in 0..done.total_chunks {
                            if let Some(part) = done.chunks.get(&idx) {
                                full.extend_from_slice(part);
                            } else {
                                ok = false;
                                break;
                            }
                        }
                        if ok && compute_sha256_hex(&full) == done.sha256 {
                            if let Some(ref vault) = self.state.local_vault {
                                if let Ok((_lname, local_path, _)) =
                                    vault.store_media_bytes(&media_ref, &done.file_name, &full)
                                {
                                    let path_str = local_path.display().to_string();
                                    let lower = path_str.to_lowercase();
                                    self.state
                                        .attachment_cache
                                        .insert(media_ref, local_path.clone());
                                    if lower.ends_with(".gif")
                                        && !self.state.gif_animations.contains_key(&path_str)
                                    {
                                        self.state.gif_animations.insert(path_str.clone(), None);
                                        download_tasks
                                            .push(spawn_decode_gif_frames(path_str, local_path));
                                    } else if (lower.ends_with(".png")
                                        || lower.ends_with(".jpg")
                                        || lower.ends_with(".jpeg")
                                        || lower.ends_with(".webp"))
                                        && !self.state.rounded_image_handles.contains_key(&path_str)
                                    {
                                        self.state
                                            .rounded_image_handles
                                            .insert(path_str.clone(), None);
                                        download_tasks
                                            .push(spawn_build_rounded_image(path_str, local_path));
                                    }
                                }
                            }
                        }
                    }
                }
                HistorySyncFrame::Complete { total_sent: _ } => {
                    let received = self
                        .state
                        .outgoing_history_sync
                        .as_ref()
                        .map_or(0, |o| o.received_msgs);
                    self.state.outgoing_history_sync = None;
                    self.state.reload_all_cached_conversations_from_vault();
                    if let Some(ref ws) = self.state.ws {
                        ws.send(WsPacket::HistorySyncCancel {
                            request_id: request_id.to_owned(),
                            conversacion_id: conversacion_id.to_owned(),
                            reason: "completed".to_owned(),
                        });
                    }
                    self.state.status_banner = Some(
                        if self.state.language == crate::i18n::AppLanguage::En {
                            format!(
                                "Conversation history synced ({received} new messages merged chronologically)."
                            )
                        } else {
                            format!(
                                "Historial sincronizado ({received} mensajes nuevos fusionados cronológicamente)."
                            )
                        },
                    );
                }
                HistorySyncFrame::WantMessages { .. } => {}
            }
            return;
        }

        // Case B: We are the ACTIVE DONOR receiving `WantMessages` from the Requester
        let frame_res = self
            .state
            .donor_history_syncs
            .get(request_id)
            .and_then(|d| {
                if !d.is_active || d.requester_id != from_user_id {
                    return None;
                }
                Some(decrypt_history_sync_frame(
                    &d.cipher,
                    request_id,
                    conversacion_id,
                    seq,
                    nonce_hex,
                    ciphertext_hex,
                ))
            });
        let Some(Ok(HistorySyncFrame::WantMessages { missing_ids })) = frame_res else {
            return;
        };

        let media_dir_opt = self
            .state
            .local_vault
            .as_ref()
            .map(|v| v.media_dir().to_path_buf());
        let mut need_next_window = false;
        if let Some(donor) = self.state.donor_history_syncs.get_mut(request_id) {
            donor.awaiting_want_reply = false;
            let mut seen_media = BTreeSet::new();
            for mid in missing_ids {
                if let Some(rec) = donor.records_by_id.get(&mid).cloned() {
                    if let (Some(ref mref), Some(ref lname), Some(ref mdir)) =
                        (&rec.media_ref, &rec.media_local_name, &media_dir_opt)
                    {
                        let full_p = mdir.join(lname);
                        if full_p.exists() && seen_media.insert(mref.clone()) {
                            let orig_name = rec
                                .to_detail()
                                .parsed_attachment()
                                .map_or_else(|| lname.clone(), |a| a.file_name);
                            donor
                                .pending_media_files
                                .push_back((mref.clone(), orig_name, full_p));
                        }
                    }
                    donor.pending_messages.push_back(rec);
                }
            }
            if donor.pending_messages.is_empty()
                && donor.pending_media_files.is_empty()
                && donor.active_media_tx.is_none()
            {
                need_next_window = true;
            }
        }
        if need_next_window {
            self.send_next_donor_manifest_window(request_id);
        }
    }

    fn handle_ws_history_sync_cancel(&mut self, request_id: &str, reason: &str) {
        self.state
            .incoming_history_sync_offers
            .retain(|o| o.request_id != request_id);

        if let Some(donor) = self.state.donor_history_syncs.remove(request_id) {
            if reason == "completed" && donor.total_sent > 0 {
                self.state.status_banner = Some(
                    if self.state.language == crate::i18n::AppLanguage::En {
                        format!(
                            "Finished sharing history ({} messages) with {}.",
                            donor.total_sent, donor.requester_name
                        )
                    } else {
                        format!(
                            "Historial compartido con {} ({} mensajes enviados).",
                            donor.requester_name, donor.total_sent
                        )
                    },
                );
            }
        }

        if self
            .state
            .outgoing_history_sync
            .as_ref()
            .is_some_and(|o| o.request_id == request_id)
        {
            let prev = self.state.outgoing_history_sync.take();
            if reason != "completed" {
                let got = prev.map_or(0, |o| o.received_msgs);
                self.state.status_banner = Some(
                    if reason == "all_donors_disconnected" {
                        if self.state.language == crate::i18n::AppLanguage::En {
                            format!(
                                "All donors disconnected ({got} messages were already saved safely). Request again when someone reconnects."
                            )
                        } else {
                            format!(
                                "Todos los donantes se desconectaron ({got} mensajes ya quedaron guardados). Vuelve a solicitarlo cuando alguien se conecte."
                            )
                        }
                    } else if self.state.language == crate::i18n::AppLanguage::En {
                        "History sync cancelled.".to_owned()
                    } else {
                        "Sincronización de historial cancelada.".to_owned()
                    },
                );
            }
        }
    }

    fn send_next_donor_manifest_window(&mut self, request_id: &str) {
        let local_uid = self.state.local_user.id.clone();
        let ws_opt = self.state.ws.clone();
        let Some(ws) = ws_opt else {
            return;
        };
        let mut finished = false;
        if let Some(donor) = self.state.donor_history_syncs.get_mut(request_id) {
            if !donor.is_active {
                return;
            }
            if let Some(window_ids) = donor.manifest_windows.pop_front() {
                donor.tx_seq = donor.tx_seq.saturating_add(1);
                let seq = donor.tx_seq;
                if let Ok((n_hex, ct_hex)) = encrypt_history_sync_frame(
                    &donor.cipher,
                    &donor.request_id,
                    &donor.conversacion_id,
                    seq,
                    &HistorySyncFrame::Manifest {
                        message_ids: window_ids,
                    },
                ) {
                    donor.awaiting_want_reply = true;
                    ws.send(WsPacket::HistorySyncPayload {
                        request_id: donor.request_id.clone(),
                        conversacion_id: donor.conversacion_id.clone(),
                        from_user_id: local_uid,
                        to_user_id: donor.requester_id.clone(),
                        seq,
                        nonce_hex: n_hex,
                        ciphertext_hex: ct_hex,
                    });
                }
            } else {
                donor.tx_seq = donor.tx_seq.saturating_add(1);
                let seq = donor.tx_seq;
                if let Ok((n_hex, ct_hex)) = encrypt_history_sync_frame(
                    &donor.cipher,
                    &donor.request_id,
                    &donor.conversacion_id,
                    seq,
                    &HistorySyncFrame::Complete {
                        total_sent: donor.total_sent,
                    },
                ) {
                    ws.send(WsPacket::HistorySyncPayload {
                        request_id: donor.request_id.clone(),
                        conversacion_id: donor.conversacion_id.clone(),
                        from_user_id: local_uid,
                        to_user_id: donor.requester_id.clone(),
                        seq,
                        nonce_hex: n_hex,
                        ciphertext_hex: ct_hex,
                    });
                }
                finished = true;
            }
        }
        if finished {
            self.state.donor_history_syncs.remove(request_id);
        }
    }

    fn step_active_donor_history_syncs(&mut self) {
        if self.state.donor_history_syncs.is_empty() || !self.state.ws_connected {
            return;
        }
        let Some(ws) = self.state.ws.clone() else {
            return;
        };
        let local_uid = self.state.local_user.id.clone();
        let req_ids: Vec<String> = self.state.donor_history_syncs.keys().cloned().collect();
        let mut advance_window_ids = Vec::new();

        for rid in req_ids {
            let Some(donor) = self.state.donor_history_syncs.get_mut(&rid) else {
                continue;
            };
            if !donor.is_active || donor.awaiting_want_reply {
                continue;
            }
            // Gentle pacing (~15 frames/s max -> <330 KB/s) so Mini-PC NIC stays completely breezy
            if donor
                .last_tx_at
                .is_some_and(|t| t.elapsed() < Duration::from_millis(65))
            {
                continue;
            }

            // 1. Stream queued historical messages in size-bounded batches (<22 KB JSON -> <46 KB hex)
            if !donor.pending_messages.is_empty() {
                let mut batch = Vec::with_capacity(8);
                let mut approx_bytes = 64_usize;
                while batch.len() < 8 {
                    let Some(front) = donor.pending_messages.front() else {
                        break;
                    };
                    let est = front.contenido.len() + 360;
                    if !batch.is_empty() && approx_bytes + est > 20_000 {
                        break;
                    }
                    if let Some(item) = donor.pending_messages.pop_front() {
                        approx_bytes += est;
                        batch.push(item);
                    }
                }
                if !batch.is_empty() {
                    let count = batch.len();
                    donor.tx_seq = donor.tx_seq.saturating_add(1);
                    let seq = donor.tx_seq;
                    if let Ok((n_hex, ct_hex)) = encrypt_history_sync_frame(
                        &donor.cipher,
                        &donor.request_id,
                        &donor.conversacion_id,
                        seq,
                        &HistorySyncFrame::MessageBatch { messages: batch },
                    ) {
                        ws.send(WsPacket::HistorySyncPayload {
                            request_id: donor.request_id.clone(),
                            conversacion_id: donor.conversacion_id.clone(),
                            from_user_id: local_uid.clone(),
                            to_user_id: donor.requester_id.clone(),
                            seq,
                            nonce_hex: n_hex,
                            ciphertext_hex: ct_hex,
                        });
                        donor.total_sent = donor.total_sent.saturating_add(count);
                        donor.last_tx_at = Some(Instant::now());
                    }
                }
                continue;
            }

            // 2. Stream queued local media files (images / voice notes) in 22 KB E2EE chunks
            if donor.active_media_tx.is_none() {
                while let Some((mref, fname, path)) = donor.pending_media_files.pop_front() {
                    if let Ok(raw) = std::fs::read(&path) {
                        if !raw.is_empty() && raw.len() <= MAX_ATTACHMENT_BYTES as usize {
                            let sha256 = compute_sha256_hex(&raw);
                            let total_chunks = u32::try_from(
                                raw.len().div_ceil(HISTORY_SYNC_MEDIA_CHUNK_BYTES),
                            )
                            .unwrap_or(1)
                            .max(1);
                            donor.active_media_tx = Some(ActiveMediaChunkTx {
                                media_ref: mref,
                                file_name: fname,
                                sha256,
                                raw_bytes: raw,
                                next_chunk_idx: 0,
                                total_chunks,
                            });
                            break;
                        }
                    }
                }
            }

            if let Some(ref mut mtx) = donor.active_media_tx {
                let idx = mtx.next_chunk_idx;
                let start = (idx as usize) * HISTORY_SYNC_MEDIA_CHUNK_BYTES;
                let end = (start + HISTORY_SYNC_MEDIA_CHUNK_BYTES).min(mtx.raw_bytes.len());
                let slice = &mtx.raw_bytes[start..end];
                donor.tx_seq = donor.tx_seq.saturating_add(1);
                let seq = donor.tx_seq;
                if let Ok((n_hex, ct_hex)) = encrypt_history_sync_frame(
                    &donor.cipher,
                    &donor.request_id,
                    &donor.conversacion_id,
                    seq,
                    &HistorySyncFrame::MediaChunk {
                        media_ref: mtx.media_ref.clone(),
                        file_name: mtx.file_name.clone(),
                        sha256: mtx.sha256.clone(),
                        chunk_idx: idx,
                        total_chunks: mtx.total_chunks,
                        data_hex: hex::encode(slice),
                    },
                ) {
                    ws.send(WsPacket::HistorySyncPayload {
                        request_id: donor.request_id.clone(),
                        conversacion_id: donor.conversacion_id.clone(),
                        from_user_id: local_uid.clone(),
                        to_user_id: donor.requester_id.clone(),
                        seq,
                        nonce_hex: n_hex,
                        ciphertext_hex: ct_hex,
                    });
                    donor.last_tx_at = Some(Instant::now());
                }
                mtx.next_chunk_idx = mtx.next_chunk_idx.saturating_add(1);
                if mtx.next_chunk_idx >= mtx.total_chunks {
                    donor.active_media_tx = None;
                }
                continue;
            }

            // 3. Window complete -> negotiate next 350-ID manifest window (or emit Complete!)
            advance_window_ids.push(rid);
        }

        for rid in advance_window_ids {
            self.send_next_donor_manifest_window(&rid);
        }
    }

    // =========================================================================
    // HELPERS
    // =========================================================================

    /// Anti-spam gate for calendar mutations: prevents concurrent overlapping HTTP requests and
    /// ignores rapid duplicate clicks within a 650 ms window.
    fn try_begin_calendar_mutation(&mut self) -> bool {
        if self.state.calendar_mutation_in_flight {
            return false;
        }
        if self
            .state
            .last_calendar_mutation_at
            .is_some_and(|t| t.elapsed() < Duration::from_millis(650))
        {
            return false;
        }
        self.state.calendar_mutation_in_flight = true;
        self.state.last_calendar_mutation_at = Some(Instant::now());
        true
    }

    /// Keeps `state.now` and `state.server_today` synchronized to the exact second so
    /// crossing `23:59:59 -> 00:00:00` while viewing the calendar immediately rolls over to the
    /// new day, marks the previous day as past (blocking new events while keeping deletion open),
    /// and updates default busy-date inputs if they pointed at yesterday.
    fn refresh_live_clock_and_calendar_rollover(&mut self) {
        let now_local = Local::now();
        let prev_today = self.state.server_today;
        self.state.now = now_local;
        let local_today = now_local.date_naive();
        if local_today > self.state.server_today {
            self.state.server_today = local_today;
            let prev_str = prev_today.format("%Y-%m-%d").to_string();
            let today_str = local_today.format("%Y-%m-%d").to_string();
            if self.state.busy_start_input.starts_with(&prev_str) {
                self.state.busy_start_input =
                    self.state.busy_start_input.replacen(&prev_str, &today_str, 1);
            }
            if self.state.busy_end_input.starts_with(&prev_str) {
                self.state.busy_end_input =
                    self.state.busy_end_input.replacen(&prev_str, &today_str, 1);
            }
            if self.state.calendar_year == prev_today.year()
                && self.state.calendar_month == prev_today.month()
                && self.state.selected_calendar_day == prev_today.day()
            {
                self.state.calendar_year = local_today.year();
                self.state.calendar_month = local_today.month();
                self.state.selected_calendar_day = local_today.day();
            }
        }
    }

    fn configure_p2p_session(&self, session: &Arc<P2pMediaSession>, _call_id: &str) {
        // Advertise real hardware decoder capabilities (e.g. RTX 2060 -> H264|HEVC, RX 7800/7900 -> H264|HEVC|AV1)
        session.set_local_decoder_caps(local_decoder_capability_mask());
        // Sync Token-Bucket pacer ceiling with configured screen-share bitrate from frame 0
        session.set_screen_bitrate_mbps(self.state.device_config.bitrate_mbps);

        // Zero-hop RX callback: decrypted 100% Pure-P2P voice goes straight to `echo-audio-cpal`!
        let audio_rx = self.state.audio_engine.clone();
        session.set_audio_rx_sink(Some(Arc::new(
            move |uid: &str, sample_rate_hz: u32, samples: &[f32]| {
                audio_rx.push_remote_pcm(uid, sample_rate_hz, samples);
            },
        )));

        // Zero-hop RX callback: spatial screen-share audio goes straight to `echo-audio-cpal`!
        let screen_audio_rx = self.state.audio_engine.clone();
        session.set_screen_audio_rx_sink(Some(Arc::new(move |uid: &str, packet: &[u8]| {
            screen_audio_rx.push_remote_screen_audio(uid, packet);
        })));

        // Zero-hop RX callback: completed, gap-checked screen frames go straight to echo-hw-decode!
        let decoder_rx = self.state.remote_video_decoder.clone();
        session.set_screen_frame_rx_sink(Some(Arc::new(move |uid: String, wire_bytes: Vec<u8>| {
            decoder_rx.submit_packet(uid, true, wire_bytes);
        })));

        // Zero-hop PLI callback: decoder requests immediate IDR / codec step-down straight over P2P UDP!
        let p2p_pli = Arc::clone(session);
        self.state
            .remote_video_decoder
            .set_pli_sink(Some(Arc::new(move |uid: &str, failed_codec: u8| {
                p2p_pli.send_screen_pli(uid, failed_codec);
            })));
    }

    fn attach_p2p_to_screen_capture(&self) {
        if let Some(ref scr) = self.state.screen_capture {
            scr.set_packet_sink(self.make_p2p_screen_sink());
            scr.set_preview_transport(
                self.make_p2p_screen_preview_sink(),
                self.make_p2p_screen_watchers_check(),
                self.make_p2p_screen_watcher_caps(),
            );
            if let Some(ref p2p) = self.state.p2p {
                p2p.set_screen_bitrate_mbps(self.state.device_config.bitrate_mbps);
                let kf_flag = scr.keyframe_flag();
                p2p.set_screen_pli_sink(Some(Arc::new(move || {
                    kf_flag.store(true, Ordering::Relaxed);
                })));
                let p2p_reset = Arc::clone(p2p);
                scr.set_stream_reset_callback(Some(Arc::new(move || {
                    p2p_reset.clear_tx_screen_cache();
                })));
                let p2p_cong = Arc::clone(p2p);
                scr.set_congestion_bitrate_fn(Some(Arc::new(move |cfg_br| {
                    p2p_cong.effective_screen_bitrate_mbps(cfg_br)
                })));
            }
            self.state
                .audio_engine
                .set_screen_audio_capture(true, self.make_p2p_screen_audio_sink());
        }
    }

    fn make_p2p_screen_sink(&self) -> Option<EncodedPacketSink> {
        let p2p = self.state.p2p.as_ref().map(Arc::clone)?;
        Some(Arc::new(move |wire_bytes: &[u8]| {
            p2p.send_video_jpeg(true, wire_bytes);
        }))
    }

    fn make_p2p_screen_preview_sink(&self) -> Option<EncodedPacketSink> {
        let p2p = self.state.p2p.as_ref().map(Arc::clone)?;
        Some(Arc::new(move |jpeg_bytes: &[u8]| {
            p2p.send_screen_preview(jpeg_bytes);
        }))
    }

    fn make_p2p_screen_watchers_check(&self) -> Option<WatchersCheckFn> {
        let p2p = self.state.p2p.as_ref().map(Arc::clone)?;
        Some(Arc::new(move || p2p.has_screen_watchers()))
    }

    fn make_p2p_screen_watcher_caps(&self) -> Option<WatcherCapsFn> {
        let p2p = self.state.p2p.as_ref().map(Arc::clone)?;
        Some(Arc::new(move || p2p.common_watcher_codec_caps()))
    }

    fn make_p2p_screen_audio_sink(&self) -> Option<ScreenAudioTxSink> {
        let p2p = self.state.p2p.as_ref().map(Arc::clone)?;
        Some(Arc::new(move |pkt: &[u8]| {
            p2p.send_screen_audio(pkt);
        }))
    }

    fn make_p2p_audio_sink(&self) -> Option<CallAudioTxSink> {
        let p2p = self.state.p2p.as_ref().map(Arc::clone)?;
        Some(Arc::new(move |sr_hz: u32, bits: u32, samples: &[f32]| {
            p2p.send_audio_hifi(sr_hz, bits, samples);
        }))
    }

    fn restart_screen_share_if_active(&mut self) {
        // Anti-spam 6-second trailing debounce: if a user rapidly changes FPS, bitrate, codec, or
        // resolution while live, reset the 6 s countdown on every click so only ONE clean,
        // GPU-fenced hardware encoder rebuild executes after they finish picking settings!
        if self.state.screen_capture.is_some() {
            self.state.pending_screen_reconfig_at = Some(Instant::now() + Duration::from_secs(6));
        }
    }

    fn commit_screen_share_reconfig_now(&mut self) {
        if let Some(ref handle) = self.state.screen_capture {
            let cfg = &self.state.device_config;
            if let Some(ref p2p) = self.state.p2p {
                p2p.set_screen_bitrate_mbps(cfg.bitrate_mbps);
            }
            handle.update_config(
                self.state.selected_monitor_index,
                cfg.res_captura_ancho,
                cfg.res_captura_alto,
                cfg.fps,
                cfg.bitrate_mbps,
                &cfg.codec_preferido,
            );
            self.state.sync_screen_share_preview_mode();
        }
    }

    fn handle_composer_pasted(&mut self, new_text: String) -> Task<EchoUiMessage> {
        // When the user presses Ctrl+V inside the focused composer, check clipboard for
        // images (e.g. "Copiar imagen" from Chrome/Edge/Firefox) or Explorer files FIRST!
        let media_task = self.try_paste_clipboard_media_only();
        match media_task {
            ClipboardPasteOutcome::Staged => return Task::none(),
            ClipboardPasteOutcome::AsyncTask(t) => return t,
            ClipboardPasteOutcome::NoMedia => {}
        }
        // Otherwise normal text/emoji paste!
        self.state.composer_input = new_text;
        Task::none()
    }

    fn handle_ctrl_v_clipboard_paste(&mut self, allow_text_append: bool) -> Task<EchoUiMessage> {
        match self.try_paste_clipboard_media_only() {
            ClipboardPasteOutcome::Staged => return Task::none(),
            ClipboardPasteOutcome::AsyncTask(t) => return t,
            ClipboardPasteOutcome::NoMedia => {}
        }

        if allow_text_append {
            if let Ok(mut clipboard) = arboard::Clipboard::new() {
                if let Ok(text_clip) = clipboard.get_text() {
                    let trimmed = text_clip.trim();
                    if !trimmed.is_empty() && !self.state.composer_input.ends_with(trimmed) {
                        self.state.composer_input.push_str(trimmed);
                    }
                }
            }
        }
        Task::none()
    }

    fn try_paste_clipboard_media_only(&mut self) -> ClipboardPasteOutcome {
        let Ok(mut clipboard) = arboard::Clipboard::new() else {
            return ClipboardPasteOutcome::NoMedia;
        };

        // 1. Files copied from Windows Explorer (`CF_HDROP`)
        if let Ok(file_list) = clipboard.get().file_list() {
            if !file_list.is_empty() {
                let mut touched = false;
                for path in file_list {
                    if path.is_file() {
                        touched = true;
                        match StagedAttachment::from_path(path) {
                            Ok(staged) => {
                                self.state.staged_attachments.push(staged);
                                self.state.status_banner = None;
                            }
                            Err(err) => {
                                self.state.status_banner = Some(err);
                            }
                        }
                    }
                }
                if touched {
                    return ClipboardPasteOutcome::Staged;
                }
            }
        }

        // 2. Bitmap / DIB image copied from web browser ("Copiar imagen") or screenshot tool
        if let Ok(img_data) = clipboard.get_image() {
            let dir = attachment_cache_dir();
            let ts = Local::now().format("%Y%m%d_%H%M%S").to_string();
            let w = u32::try_from(img_data.width).unwrap_or(0);
            let h = u32::try_from(img_data.height).unwrap_or(0);
            if w > 0 && h > 0 {
                if let Some(rgba_img) =
                    image::RgbaImage::from_raw(w, h, img_data.bytes.into_owned())
                {
                    let png_dest = dir.join(format!("clipboard_{ts}.png"));
                    if rgba_img.save(&png_dest).is_ok() {
                        // If uncompressed PNG exceeds 15 MB, automatically fall back to crisp JPEG
                        let final_dest = if std::fs::metadata(&png_dest)
                            .is_ok_and(|m| m.len() > MAX_ATTACHMENT_BYTES)
                        {
                            let _ = std::fs::remove_file(&png_dest);
                            let jpg_dest = dir.join(format!("clipboard_{ts}.jpg"));
                            let dyn_img = image::DynamicImage::ImageRgba8(rgba_img);
                            if dyn_img
                                .to_rgb8()
                                .save_with_format(&jpg_dest, image::ImageFormat::Jpeg)
                                .is_ok()
                            {
                                jpg_dest
                            } else {
                                png_dest
                            }
                        } else {
                            png_dest
                        };

                        match StagedAttachment::from_path(final_dest) {
                            Ok(staged) => {
                                self.state.staged_attachments.push(staged);
                                self.state.status_banner = None;
                                return ClipboardPasteOutcome::Staged;
                            }
                            Err(err) => {
                                self.state.status_banner = Some(err);
                                return ClipboardPasteOutcome::Staged;
                            }
                        }
                    }
                }
            }
        }

        // 3. Browser HTML clipboard containing `<img src="https://...">` when plain text is empty
        let plain_empty = clipboard
            .get_text()
            .map_or(true, |t| t.trim().is_empty());
        if plain_empty {
            if let Ok(html) = clipboard.get().html() {
                if let Some(img_url) = extract_img_src_from_html(&html) {
                    return ClipboardPasteOutcome::AsyncTask(Task::perform(
                        download_clipboard_image_url(img_url),
                        EchoUiMessage::ClipboardImageDownloaded,
                    ));
                }
            }
        }

        // 4. Plain-text file path copied as string
        if let Ok(text_clip) = clipboard.get_text() {
            let mut staged_any_file = false;
            for line in text_clip.lines() {
                let trimmed = line.trim().trim_matches('"');
                if !trimmed.is_empty() {
                    let candidate = PathBuf::from(trimmed);
                    if candidate.is_file() {
                        staged_any_file = true;
                        match StagedAttachment::from_path(candidate) {
                            Ok(staged) => {
                                self.state.staged_attachments.push(staged);
                                self.state.status_banner = None;
                            }
                            Err(err) => {
                                self.state.status_banner = Some(err);
                            }
                        }
                    }
                }
            }
            if staged_any_file {
                return ClipboardPasteOutcome::Staged;
            }
        }

        ClipboardPasteOutcome::NoMedia
    }

    fn copy_image_file_to_clipboard(&mut self, path_str: &str) {
        let path = PathBuf::from(path_str);
        let Ok(img) = image::open(&path) else {
            self.state.status_banner =
                Some("No se pudo decodificar la imagen para copiarla al portapapeles.".to_owned());
            return;
        };
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        let data = arboard::ImageData {
            width: usize::try_from(w).unwrap_or(0),
            height: usize::try_from(h).unwrap_or(0),
            bytes: Cow::Owned(rgba.into_raw()),
        };
        match arboard::Clipboard::new().and_then(|mut cb| cb.set_image(data)) {
            Ok(()) => {
                self.state.status_banner = Some("Imagen copiada al portapapeles.".to_owned());
            }
            Err(_) => {
                self.state.status_banner =
                    Some("No se pudo copiar la imagen al portapapeles.".to_owned());
            }
        }
    }

    fn collect_unfetched_social_urls(&self) -> Vec<String> {
        let mut urls = Vec::new();
        for m in &self.state.mensajes {
            if m.parsed_attachment().is_some() {
                continue;
            }
            for u in extract_urls_from_text(&m.contenido) {
                if is_rich_social_platform(&u)
                    && !self.state.link_previews.contains_key(&u)
                    && !urls.iter().any(|existing: &String| existing == &u)
                {
                    urls.push(u);
                }
            }
        }
        urls
    }

    fn clicked_origin(
        &self,
        fallback_cx: f32,
        fallback_cy: f32,
        width: f32,
        height: f32,
        radius: f32,
        source: ModalSourceKind,
    ) -> ModalOriginRect {
        let raw_x = f32::from_bits(LAST_CURSOR_X_BITS.load(Ordering::Relaxed));
        let raw_y = f32::from_bits(LAST_CURSOR_Y_BITS.load(Ordering::Relaxed));
        let has_cursor = raw_x > 1.0 || raw_y > 1.0;
        let cx = if has_cursor { raw_x } else { fallback_cx }
            .clamp(width * 0.5 + 8.0, (self.state.window_width - width * 0.5 - 8.0).max(40.0));
        let cy = if has_cursor { raw_y } else { fallback_cy }
            .clamp(height * 0.5 + 8.0, (self.state.window_height - height * 0.5 - 8.0).max(40.0));
        ModalOriginRect {
            x: (cx - width * 0.5).max(0.0),
            y: (cy - height * 0.5).max(0.0),
            width,
            height,
            radius,
            source,
        }
    }

    fn open_modal_animated(
        &mut self,
        modal: ActiveModal,
        fallback_origin: ModalOriginRect,
    ) -> Task<EchoUiMessage> {
        // If already displaying a modal (e.g. switching from UserProfile -> MyProfile),
        // keep the existing blurred backdrop intact instead of screenshotting the previous modal.
        if !matches!(self.state.active_modal, ActiveModal::None) && !self.state.modal_closing {
            self.state.active_modal = modal;
            self.state.modal_spring.set_target(1.0);
            self.state.last_animation_instant = None;
            return Task::none();
        }

        if fallback_origin.source != ModalSourceKind::FriendListUser {
            self.state.active_friend_morph = None;
        }

        let source_id_opt = match fallback_origin.source {
            ModalSourceKind::MyProfileAvatar => Some(self.state.my_profile_btn_id.clone()),
            ModalSourceKind::NewChatButton => Some(self.state.new_chat_btn_id.clone()),
            ModalSourceKind::ChatHeaderTitle => Some(self.state.chat_header_title_id.clone()),
            ModalSourceKind::CallHeaderTitle => Some(self.state.call_header_title_id.clone()),
            ModalSourceKind::FriendListUser => self
                .state
                .active_friend_morph
                .as_ref()
                .map(FriendMorphSource::container_id),
            ModalSourceKind::GroupMemberRow
            | ModalSourceKind::ExternalContact
            | ModalSourceKind::None => None,
        };

        self.state.pending_modal_open = Some((modal, fallback_origin));
        if let Some(cid) = source_id_opt {
            // Step 1: Query exact pixel-perfect layout bounds of the clicked widget!
            container::visible_bounds(cid).map(EchoUiMessage::ModalOriginBoundsReady)
        } else {
            Task::done(EchoUiMessage::ModalOriginBoundsReady(None))
        }
    }

    fn close_modal_animated(&mut self) {
        // If a nested UserProfile modal is open on top of GroupInfoAndMembers, close ONLY the
        // nested modal with its reverse hero-morph back into the member row while keeping
        // GroupInfoAndMembers open underneath!
        if self.state.pending_nested_modal_open.take().is_some()
            && self.state.nested_user_modal.is_none()
        {
            self.state.nested_member_hidden = false;
            self.state.nested_member_morph = None;
            return;
        }
        if self.state.nested_user_modal.is_some() {
            if !self.state.nested_modal_closing {
                self.state.nested_modal_closing = true;
                self.state.nested_modal_spring.set_target(0.0);
                self.state.last_animation_instant = None;
            }
            return;
        }
        if self.state.pending_modal_open.take().is_some()
            && matches!(self.state.active_modal, ActiveModal::None)
        {
            self.state.hidden_morph_source = ModalSourceKind::None;
            self.state.active_friend_morph = None;
        }
        if !matches!(self.state.active_modal, ActiveModal::None) {
            if matches!(self.state.active_modal, ActiveModal::MyProfile) {
                self.state.audio_engine.set_mic_monitor_active(false);
                self.state.live_mic_db = -100.0;
                self.state.live_mic_gate_open = false;
            }
            self.state.modal_closing = true;
            self.state.modal_spring.set_target(0.0);
            self.state.last_animation_instant = None;
        }
    }

    fn close_all_modals_animated(&mut self) {
        if self.state.pending_nested_modal_open.take().is_some()
            && self.state.nested_user_modal.is_none()
        {
            self.state.nested_member_hidden = false;
            self.state.nested_member_morph = None;
        }
        if self.state.nested_user_modal.is_some() {
            self.state.nested_modal_closing = true;
            self.state.nested_modal_spring.set_target(0.0);
            self.state.last_animation_instant = None;
        }
        if self.state.pending_modal_open.take().is_some()
            && matches!(self.state.active_modal, ActiveModal::None)
        {
            self.state.hidden_morph_source = ModalSourceKind::None;
            self.state.active_friend_morph = None;
        }
        if !matches!(self.state.active_modal, ActiveModal::None) {
            if matches!(self.state.active_modal, ActiveModal::MyProfile) {
                self.state.audio_engine.set_mic_monitor_active(false);
                self.state.live_mic_db = -100.0;
                self.state.live_mic_gate_open = false;
            }
            self.state.modal_closing = true;
            self.state.modal_spring.set_target(0.0);
            self.state.last_animation_instant = None;
        }
    }

    fn open_group_info_modal_from(&mut self, source: ModalSourceKind) -> Task<EchoUiMessage> {
        if let Some((title, desc, color)) = self.state.active_conversacion().map(|c| {
            (
                c.titulo.clone(),
                c.descripcion.clone().unwrap_or_default(),
                c.url_foto
                    .clone()
                    .unwrap_or_else(|| "#6366F1".to_owned()),
            )
        }) {
            self.state.edit_group_name_input = title;
            self.state.edit_group_desc_input = desc;
            self.state.edit_group_color_input = color;
        }
        self.state.modal_show_calendar = false;
        self.state.modal_cal_year = self.state.now.year();
        self.state.modal_cal_month = self.state.now.month();
        self.state.modal_cal_day = self.state.now.day();
        let origin = self.clicked_origin(480.0, 104.0, 180.0, 48.0, 10.0, source);
        self.open_modal_animated(ActiveModal::GroupInfoAndMembers, origin)
    }

    fn send_call_moderation_ws(&self, target_user_id: &str, action: &str) {
        let Some(ref ws) = self.state.ws else {
            return;
        };
        let call_id = match &self.state.call_phase {
            CallSessionPhase::Active { call_id, .. }
            | CallSessionPhase::OutgoingRinging { call_id, .. }
            | CallSessionPhase::IncomingRinging { call_id, .. } => call_id.clone(),
            CallSessionPhase::Idle => String::new(),
        };
        let conv_id = self.state.call_context_conv_id().to_owned();
        if conv_id.is_empty() {
            return;
        }
        ws.send(WsPacket::CallModeration {
            call_id,
            conversacion_id: conv_id,
            actor_id: self.state.local_user.id.clone(),
            target_user_id: target_user_id.to_owned(),
            action: action.to_owned(),
            duration_secs: None,
            expira_en: None,
        });
    }

    fn apply_message_deleted_tombstone(
        &mut self,
        msg_id: &str,
        conversacion_id: &str,
        tombstone_text: &str,
    ) {
        if let Some(ref vault) = self.state.local_vault {
            vault.apply_message_deleted_tombstone(msg_id, tombstone_text);
        }
        self.state
            .message_delivery_statuses
            .insert(msg_id.to_owned(), LocalDeliveryStatus::Deleted);
        for m in &mut self.state.mensajes {
            if m.id == msg_id {
                m.id_tipo_mensaje = "tipo_eliminado".to_owned();
                m.tipo_mensaje_nombre = "Eliminado".to_owned();
                m.contenido = tombstone_text.to_owned();
                m.etiquetas_cluster.clear();
            }
        }
        if let Some(cached) = self.state.cached_messages_by_conv.get_mut(conversacion_id) {
            for m in cached {
                if m.id == msg_id {
                    m.id_tipo_mensaje = "tipo_eliminado".to_owned();
                    m.tipo_mensaje_nombre = "Eliminado".to_owned();
                    m.contenido = tombstone_text.to_owned();
                    m.etiquetas_cluster.clear();
                }
            }
        }
    }

    fn transition_calendar_month(&mut self, delta: i32) -> Task<EchoUiMessage> {
        if delta == 0 {
            return Task::none();
        }
        let base_year = self
            .state
            .pending_calendar_slide
            .as_ref()
            .map_or(self.state.calendar_year, |p| p.target_year);
        let base_month = self
            .state
            .pending_calendar_slide
            .as_ref()
            .map_or(self.state.calendar_month, |p| p.target_month);

        let total_months =
            base_year * 12 + i32::try_from(base_month).unwrap_or(11) - 1 + delta;
        let target_year = total_months.div_euclid(12);
        let target_month = u32::try_from(total_months.rem_euclid(12) + 1).unwrap_or(11);
        let direction = if delta > 0 { 1.0_f32 } else { -1.0_f32 };

        self.state.calendar_slide_seq = self.state.calendar_slide_seq.wrapping_add(1);
        let seq = self.state.calendar_slide_seq;
        self.state.pending_calendar_slide = Some(PendingCalendarSlide {
            seq,
            target_year,
            target_month,
            direction,
            bounds: None,
            bounds_ready: false,
            screenshot: None,
            screenshot_ready: false,
        });

        let bounds_task = container::visible_bounds(self.state.calendar_grid_container_id.clone())
            .map(move |rect| EchoUiMessage::CalendarSlideBoundsReady(seq, rect));
        let shot_task = if let Some(wid) = self.state.main_window_id {
            window::screenshot(wid)
                .map(move |shot| EchoUiMessage::CalendarSlideScreenshotReady(seq, Some(shot)))
        } else {
            window::get_latest().then(move |id_opt| match id_opt {
                Some(id) => window::screenshot(id)
                    .map(move |shot| EchoUiMessage::CalendarSlideScreenshotReady(seq, Some(shot))),
                None => Task::done(EchoUiMessage::CalendarSlideScreenshotReady(seq, None)),
            })
        };

        Task::batch([bounds_task, shot_task])
    }

    fn commit_pending_calendar_slide(&mut self) {
        let Some(pending) = self.state.pending_calendar_slide.take() else {
            return;
        };
        let cropped = match (pending.bounds, pending.screenshot) {
            (Some(rect), Some(shot)) => crop_screenshot_to_handle(
                &shot.bytes,
                shot.size.width,
                shot.size.height,
                shot.scale_factor,
                rect,
            ),
            _ => None,
        };
        self.state.calendar_year = pending.target_year;
        self.state.calendar_month = pending.target_month;
        self.state.selected_calendar_day = 1;
        self.state.calendar_slide_snapshot = cropped;
        self.state.calendar_slide_dir = pending.direction;
        self.state.calendar_slide_spring = DampedSpring::new(0.0, SpringConfig::SLIDE_GLIDE);
        self.state.calendar_slide_spring.set_target(1.0);
        self.state.last_animation_instant = None;
    }

    fn handle_create_group(&mut self) -> Task<EchoUiMessage> {
        let mut members = vec![self.state.local_user.id.clone()];
        for uid in &self.state.selected_group_members {
            if !members.contains(uid) {
                members.push(uid.clone());
            }
        }
        let group_name = if self.state.new_group_name.trim().is_empty() {
            format!("Grupo ({})", members.len())
        } else {
            self.state.new_group_name.trim().to_owned()
        };
        let group_desc = self.state.new_group_desc.trim().to_owned();

        self.state.new_group_name.clear();
        self.state.new_group_desc.clear();
        self.state.selected_group_members.clear();
        self.close_modal_animated();

        let api = self.state.api.clone();
        Task::perform(
            async move {
                let cid = api
                    .create_conversation(&group_name, &group_desc, true, &members)
                    .await?;
                Ok(Some(cid))
            },
            EchoUiMessage::NetworkActionResult,
        )
    }

    fn handle_submit_message(&mut self) -> Task<EchoUiMessage> {
        if self.state.active_conversacion_id.is_empty() {
            return Task::none();
        }
        let conv_id = self.state.active_conversacion_id.clone();
        let caption = self.state.composer_input.trim().to_owned();

        // Never send anything when pressing Enter with an empty or whitespace-only message!
        if caption.is_empty() && self.state.staged_attachments.is_empty() {
            return self.focus_composer_task();
        }

        let reply_to = self.state.reply_target_id.take();
        if reply_to.is_some() {
            self.state.reply_banner_spring.set_target(0.0);
            self.state.last_animation_instant = None;
        }
        let api = self.state.api.clone();

        let (reply_author, reply_preview) = reply_to
            .as_deref()
            .and_then(|rid| self.state.mensajes.iter().find(|m| m.id == rid))
            .map_or((None, None), |m| {
                (
                    Some(m.autor_nombre.clone()),
                    Some(m.plain_text_display().chars().take(120).collect::<String>()),
                )
            });

        if !self.state.staged_attachments.is_empty() {
            let staged_list: Vec<StagedAttachment> =
                self.state.staged_attachments.drain(..).collect();
            self.state.composer_input.clear();

            let mut tasks = vec![self.focus_composer_task()];
            for (idx, staged) in staged_list.into_iter().enumerate() {
                let api_c = api.clone();
                let cid = conv_id.clone();
                let vault_opt = self.state.local_vault.clone();
                let item_caption = if idx == 0 {
                    caption.clone()
                } else {
                    String::new()
                };
                let r_to = if idx == 0 { reply_to.clone() } else { None };
                let r_auth = if idx == 0 { reply_author.clone() } else { None };
                let r_prev = if idx == 0 { reply_preview.clone() } else { None };
                tasks.push(Task::perform(
                    async move {
                        let up = api_c.upload_attachment(&cid, &staged.source_path).await?;
                        if let Some(vault) = vault_opt {
                            let _ = vault.ingest_media_file(
                                &up.url,
                                &up.file_name,
                                &staged.source_path,
                            );
                        }
                        let tipo_id = if up.is_image { "medios" } else { "documento" };
                        let payload = format!(
                            "ATTACHMENT|{}|{}|{}|{}",
                            up.url, up.file_name, up.size_bytes, item_caption
                        );
                        api_c
                            .send_message_with_reply_hint(
                                &cid,
                                &payload,
                                r_to.as_deref(),
                                tipo_id,
                                r_auth.as_deref(),
                                r_prev.as_deref(),
                            )
                            .await
                    },
                    EchoUiMessage::MessageSentResult,
                ));
            }
            return Task::batch(tasks);
        }

        let tipo = if reply_to.is_some() {
            "tipo_hilo"
        } else {
            "tipo_texto"
        };

        let optimistic_id = format!("optimistic_{}", Uuid::new_v4());
        let optimistic_msg = MensajeDetail {
            id: optimistic_id.clone(),
            id_autor: self.state.local_user.id.clone(),
            autor_nombre: self.state.local_user.nombre.clone(),
            autor_id_publico: self.state.local_user.id_publico.clone(),
            id_conversacion: conv_id.clone(),
            contenido: caption.clone(),
            fecha_envio: Utc::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            id_mensaje_respondido: reply_to.clone(),
            respuesta_autor_nombre: reply_author.clone(),
            respuesta_contenido_preview: reply_preview.clone(),
            id_tipo_mensaje: tipo.to_owned(),
            tipo_mensaje_nombre: if reply_to.is_some() {
                "Hilo".to_owned()
            } else {
                "Texto".to_owned()
            },
            etiquetas_cluster: Vec::new(),
        };

        if let Some(cached) = self.state.cached_messages_by_conv.get_mut(&conv_id) {
            cached.push(optimistic_msg.clone());
        }
        self.state.mensajes.push(optimistic_msg);
        self.state.composer_input.clear();

        let flight_task = self.start_send_flight_animation(optimistic_id.clone());
        let conv_id_req = conv_id.clone();
        let caption_req = caption.clone();
        let send_task = Task::perform(
            async move {
                api.send_message_with_reply_hint(
                    &conv_id_req,
                    &caption_req,
                    reply_to.as_deref(),
                    tipo,
                    reply_author.as_deref(),
                    reply_preview.as_deref(),
                )
                .await
            },
            move |res| EchoUiMessage::OptimisticMessageSent {
                optimistic_id: optimistic_id.clone(),
                conv_id: conv_id.clone(),
                fallback_caption: caption.clone(),
                res,
            },
        );
        Task::batch([flight_task, send_task, self.focus_composer_task()])
    }

    fn handle_finish_and_send_voice_note(&mut self) -> Task<EchoUiMessage> {
        self.state.is_recording_voice = false;
        self.state.voice_record_elapsed_secs = 0.0;
        self.state.voice_record_bars.clear();

        if self.state.active_conversacion_id.is_empty() {
            self.state.audio_engine.cancel_voice_note_recording();
            return Task::none();
        }
        let Some(recorded) = self.state.audio_engine.finish_voice_note_recording() else {
            return self.focus_composer_task();
        };
        if recorded.wav_bytes.is_empty()
            || u64::try_from(recorded.wav_bytes.len()).unwrap_or(u64::MAX) > MAX_ATTACHMENT_BYTES
        {
            self.state.status_banner =
                Some("La nota de voz superó el límite de 15 MB o quedó vacía.".to_owned());
            return self.focus_composer_task();
        }

        let conv_id = self.state.active_conversacion_id.clone();
        let reply_to = self.state.reply_target_id.take();
        if reply_to.is_some() {
            self.state.reply_banner_spring.set_target(0.0);
            self.state.last_animation_instant = None;
        }
        let api = self.state.api.clone();

        let ts = Local::now().format("%Y%m%d_%H%M%S").to_string();
        let file_name = format!("nota_voz_{ts}.wav");
        let local_wav_path = attachment_cache_dir().join(&file_name);
        if std::fs::write(&local_wav_path, &recorded.wav_bytes).is_err() {
            self.state.status_banner =
                Some("No se pudo guardar temporalmente la nota de voz.".to_owned());
            return self.focus_composer_task();
        }

        let bars_csv: String = recorded
            .waveform_bars
            .iter()
            .map(|&b| {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let pct = (b.clamp(0.08, 1.0) * 100.0).round() as u8;
                pct.to_string()
            })
            .collect::<Vec<_>>()
            .join(",");

        let voice_meta = format!(
            "VOICE_NOTE|{:.1}|{}|{}|{}",
            recorded.duration_secs, recorded.sample_rate_hz, recorded.bit_depth, bars_csv
        );

        let (reply_author, reply_preview) = reply_to
            .as_deref()
            .and_then(|rid| self.state.mensajes.iter().find(|m| m.id == rid))
            .map_or((None, None), |m| {
                (
                    Some(m.autor_nombre.clone()),
                    Some(m.plain_text_display().chars().take(120).collect::<String>()),
                )
            });
        let vault_opt = self.state.local_vault.clone();

        let send_task = Task::perform(
            async move {
                let up = api.upload_attachment(&conv_id, &local_wav_path).await?;
                if let Some(vault) = vault_opt {
                    let _ = vault.ingest_media_file(&up.url, &file_name, &local_wav_path);
                }
                let payload = format!(
                    "ATTACHMENT|{}|{}|{}|{}",
                    up.url, file_name, up.size_bytes, voice_meta
                );
                api.send_message_with_reply_hint(
                    &conv_id,
                    &payload,
                    reply_to.as_deref(),
                    "documento",
                    reply_author.as_deref(),
                    reply_preview.as_deref(),
                )
                .await
            },
            EchoUiMessage::MessageSentResult,
        );
        Task::batch([send_task, self.focus_composer_task()])
    }

    fn handle_jump_to_message(&mut self, target_id: &str) -> Task<EchoUiMessage> {
        if !self.state.chat_msg_search_query.is_empty() {
            self.state.chat_msg_search_query.clear();
        }
        let Some(target_idx) = self.state.mensajes.iter().position(|m| m.id == target_id) else {
            self.state.status_banner =
                Some("El mensaje original no está visible en el filtro actual.".to_owned());
            return Task::none();
        };

        // Estimate cumulative height of each message so the scroll offset lands right on the target!
        let mut heights: Vec<f32> = Vec::with_capacity(self.state.mensajes.len());
        let mut total_h = 0.0_f32;
        for m in &self.state.mensajes {
            let h = if let Some(att) = m.parsed_attachment() {
                if att.is_image {
                    280.0
                } else if att.is_voice_or_audio() {
                    104.0
                } else {
                    108.0
                }
            } else if extract_urls_from_text(&m.contenido)
                .iter()
                .any(|u| is_rich_social_platform(u))
            {
                260.0
            } else {
                let extra_reply = if m.id_mensaje_respondido.is_some() {
                    48.0
                } else {
                    0.0
                };
                #[allow(clippy::cast_precision_loss)]
                let lines = ((m.contenido.chars().count() as f32) / 48.0).ceil().max(1.0);
                66.0 + lines * 20.0 + extra_reply
            };
            heights.push(h);
            total_h += h;
        }

        let before_h: f32 = heights.iter().take(target_idx).sum();
        let target_h = heights.get(target_idx).copied().unwrap_or(80.0);
        let viewport_h = self.state.viewport.viewport_height_px.max(300.0);
        let max_scroll = (total_h - viewport_h).max(1.0);
        // Center target message in the viewport
        let desired_top = (before_h + target_h * 0.5 - viewport_h * 0.5).clamp(0.0, max_scroll);
        let rel_y = (desired_top / max_scroll).clamp(0.0, 1.0);

        self.state.highlighted_message = Some((target_id.to_owned(), Instant::now()));
        scrollable::snap_to(
            self.state.chat_scroll_id.clone(),
            scrollable::RelativeOffset { x: 0.0, y: rel_y },
        )
    }

    fn can_accept_composer_text(&self) -> bool {
        self.state.is_authenticated
            && self.state.active_pane == ActiveWorkspacePane::ChatFeed
            && !self.state.active_conversacion_id.is_empty()
            && matches!(self.state.active_modal, ActiveModal::None)
            && self.state.image_lightbox.is_none()
            && self.state.call_fullscreen_video.is_none()
    }

    fn can_autofocus_composer(&self) -> bool {
        self.can_accept_composer_text()
            && !self.state.emoji_picker_open
            && !self.state.chat_msg_search_open
            && self.state.active_context_menu.is_none()
    }

    fn focus_composer_task(&self) -> Task<EchoUiMessage> {
        if self.can_autofocus_composer() {
            text_input::focus(self.state.composer_input_id.clone())
        } else {
            Task::none()
        }
    }

    fn focus_composer_at_end_task(&self) -> Task<EchoUiMessage> {
        if self.can_accept_composer_text() {
            Task::batch([
                text_input::focus(self.state.composer_input_id.clone()),
                text_input::move_cursor_to_end(self.state.composer_input_id.clone()),
            ])
        } else {
            Task::none()
        }
    }

    fn sync_windows_ime_caret(&self) {
        if let Some(raw_hwnd) = self.state.native_window_raw_id {
            #[allow(clippy::cast_possible_truncation)]
            let x = (self.state.window_width * 0.42) as i32;
            #[allow(clippy::cast_possible_truncation)]
            let y = (self.state.window_height - 76.0).max(80.0) as i32;
            update_windows_ime_caret_position(raw_hwnd, x, y);
        }
    }

    fn open_call_dropdown_with_bounds(
        &mut self,
        dd: ActiveCallDropdown,
        rect_opt: Option<iced::Rectangle>,
    ) {
        self.state.call_dropdown_origin = rect_opt.map(|r| ModalOriginRect {
            x: r.x,
            y: r.y,
            width: r.width.max(76.0),
            height: r.height.max(36.0),
            radius: 10.0,
            source: ModalSourceKind::None,
        });
        self.state.active_call_dropdown = dd;
        self.state.call_dropdown_visual = dd;
        self.state.call_dropdown_closing = false;
        self.state.call_dropdown_spring = DampedSpring::new(0.0, SpringConfig::DROPDOWN_MORPH);
        self.state.call_dropdown_spring.set_target(1.0);
        self.state.last_animation_instant = None;
    }

    fn close_call_dropdown_animated(&mut self) {
        self.state.active_call_dropdown = ActiveCallDropdown::None;
        if self.state.call_dropdown_visual != ActiveCallDropdown::None {
            self.state.call_dropdown_closing = true;
            self.state.call_dropdown_spring.set_target(0.0);
            self.state.last_animation_instant = None;
        }
    }

    fn close_call_dropdown_immediate(&mut self) {
        self.state.active_call_dropdown = ActiveCallDropdown::None;
        self.state.call_dropdown_visual = ActiveCallDropdown::None;
        self.state.call_dropdown_closing = false;
        self.state.call_dropdown_origin = None;
        self.state.call_dropdown_spring = DampedSpring::new(0.0, SpringConfig::DROPDOWN_MORPH);
    }

    fn open_emoji_picker_with_bounds(&mut self, rect_opt: Option<iced::Rectangle>) {
        self.state.emoji_picker_origin = rect_opt.map(|r| ModalOriginRect {
            x: r.x,
            y: r.y,
            width: r.width.max(32.0),
            height: r.height.max(32.0),
            radius: 18.0,
            source: ModalSourceKind::None,
        });
        self.state.emoji_picker_open = true;
        self.state.emoji_picker_closing = false;
        self.state.emoji_picker_spring = DampedSpring::new(0.0, SpringConfig::DROPDOWN_MORPH);
        self.state.emoji_picker_spring.set_target(1.0);
        self.state.last_animation_instant = None;
    }

    fn close_emoji_picker_animated(&mut self) {
        if self.state.emoji_picker_open || self.state.emoji_picker_spring.value() > 0.015 {
            self.state.emoji_picker_closing = true;
            self.state.emoji_picker_spring.set_target(0.0);
            self.state.last_animation_instant = None;
        }
    }

    fn close_emoji_picker_immediate(&mut self) {
        self.state.emoji_picker_open = false;
        self.state.emoji_picker_closing = false;
        self.state.emoji_picker_origin = None;
        self.state.emoji_search_query.clear();
        self.state.emoji_picker_spring = DampedSpring::new(0.0, SpringConfig::DROPDOWN_MORPH);
    }

    fn open_context_menu_with_origin(
        &mut self,
        target: ContextMenuTarget,
        origin: ModalOriginRect,
    ) {
        self.state.active_context_menu = Some(target.clone());
        self.state.context_menu_visual = Some(target);
        self.state.context_menu_closing = false;
        self.state.context_menu_origin = Some(origin);
        self.state.context_menu_spring = DampedSpring::new(0.0, SpringConfig::DROPDOWN_MORPH);
        self.state.context_menu_spring.set_target(1.0);
        self.state.last_animation_instant = None;
    }

    fn close_context_menu_animated(&mut self) {
        self.state.active_context_menu = None;
        if self.state.context_menu_visual.is_some()
            || self.state.context_menu_spring.value() > 0.015
        {
            self.state.context_menu_closing = true;
            self.state.context_menu_spring.set_target(0.0);
            self.state.last_animation_instant = None;
        }
    }

    fn close_context_menu_immediate(&mut self) {
        self.state.active_context_menu = None;
        self.state.context_menu_visual = None;
        self.state.context_menu_closing = false;
        self.state.context_menu_origin = None;
        self.state.context_menu_spring = DampedSpring::new(0.0, SpringConfig::DROPDOWN_MORPH);
    }

    fn apply_window_mode_task(&self, mode: window::Mode) -> Task<EchoUiMessage> {
        if let Some(id) = self.state.main_window_id {
            window::change_mode(id, mode)
        } else {
            window::get_latest().then(move |id_opt| match id_opt {
                Some(id) => window::change_mode(id, mode),
                None => Task::none(),
            })
        }
    }

    fn restore_windowed_mode_task(&self, restore_maximized: bool) -> Task<EchoUiMessage> {
        if let Some(id) = self.state.main_window_id {
            let to_win = window::change_mode(id, window::Mode::Windowed);
            if restore_maximized {
                to_win.chain(window::maximize(id, true))
            } else {
                to_win
            }
        } else {
            window::get_latest().then(move |id_opt| match id_opt {
                Some(id) => {
                    let to_win = window::change_mode(id, window::Mode::Windowed);
                    if restore_maximized {
                        to_win.chain(window::maximize(id, true))
                    } else {
                        to_win
                    }
                }
                None => Task::none(),
            })
        }
    }

    fn call_fullscreen_tile_rect(
        &self,
        target: &crate::state::CallFullscreenTarget,
        stage: iced::Rectangle,
    ) -> Option<iced::Rectangle> {
        let key: Cow<'_, str> = match target {
            crate::state::CallFullscreenTarget::LocalScreen => Cow::Borrowed("__screen_local__"),
            crate::state::CallFullscreenTarget::RemoteScreen(uid) => {
                Cow::Owned(format!("__screen_{uid}__"))
            }
            crate::state::CallFullscreenTarget::LocalWebcam => {
                if self.state.local_user.id.is_empty() {
                    Cow::Borrowed("__local_preview__")
                } else {
                    Cow::Borrowed(self.state.local_user.id.as_str())
                }
            }
            crate::state::CallFullscreenTarget::RemoteWebcam(uid) => Cow::Borrowed(uid.as_str()),
        };
        let anim = self.state.call_tile_anims.get(key.as_ref())?;
        let norm = iced::Rectangle {
            x: anim.x.target(),
            y: anim.y.target(),
            width: anim.w.target(),
            height: anim.h.target(),
        };
        let gap = 10.0_f32;
        Some(iced::Rectangle {
            x: stage.x + norm.x * stage.width + gap * 0.5,
            y: stage.y + norm.y * stage.height + gap * 0.5,
            width: (norm.width * stage.width - gap).max(48.0),
            height: (norm.height * stage.height - gap).max(48.0),
        })
    }

    fn bring_main_window_to_front_task(&self) -> Task<EchoUiMessage> {
        if let Some(wid) = self.state.main_window_id {
            Task::batch([window::minimize(wid, false), window::gain_focus(wid)])
        } else {
            window::get_latest().then(|id_opt| match id_opt {
                Some(id) => Task::batch([window::minimize(id, false), window::gain_focus(id)]),
                None => Task::none(),
            })
        }
    }

    /// Resolves a local filesystem image path for a Windows toast `appLogoOverride` avatar.
    /// Returns the downloaded profile/group photo when cached, or generates a crisp cached 128×128
    /// solid-color PNG matching the user/group's signature accent color so Windows toasts ALWAYS
    /// display a clean identity badge instead of a generic system icon.
    fn resolve_notification_avatar_png(&self, avatar_ref: Option<&str>) -> Option<PathBuf> {
        if let Some(raw) = avatar_ref {
            let trimmed = raw.trim();
            if trimmed.starts_with("/api/v1/avatars/") {
                let fname = trimmed.rsplit('/').next().unwrap_or("");
                if !fname.is_empty() {
                    let candidate = avatar_cache_dir().join(fname);
                    if candidate.exists() {
                        return Some(candidate);
                    }
                }
            }
            if trimmed.starts_with('#') && trimmed.len() == 7 {
                let hex_key = &trimmed[1..];
                if let (Ok(r), Ok(g), Ok(b)) = (
                    u8::from_str_radix(&hex_key[0..2], 16),
                    u8::from_str_radix(&hex_key[2..4], 16),
                    u8::from_str_radix(&hex_key[4..6], 16),
                ) {
                    let dir = crate::session::app_data_dir()
                        .join("cache")
                        .join("notif_avatars");
                    let _ = std::fs::create_dir_all(&dir);
                    let path = dir.join(format!("color_{}.png", hex_key.to_ascii_lowercase()));
                    if !path.exists() {
                        let img = image::RgbaImage::from_pixel(128, 128, image::Rgba([r, g, b, 255]));
                        let _ = img.save(&path);
                    }
                    if path.exists() {
                        return Some(path);
                    }
                }
            }
        }
        // Fallback: save Echo's embedded brand PNG once so notifications never show a blank icon
        let dir = crate::session::app_data_dir()
            .join("cache")
            .join("notif_avatars");
        let _ = std::fs::create_dir_all(&dir);
        let fallback = dir.join("echo_default.png");
        if !fallback.exists() {
            let _ = std::fs::write(&fallback, crate::APP_ICON_PNG);
        }
        fallback.exists().then_some(fallback)
    }

    fn exit_call_os_fullscreen_task(&mut self) -> Task<EchoUiMessage> {
        if !self.state.call_os_fullscreen {
            return Task::none();
        }
        self.state.call_os_fullscreen = false;
        let restore_max = self.state.call_os_fs_was_maximized;
        self.state.call_os_fs_was_maximized = false;
        self.restore_windowed_mode_task(restore_max)
    }

    fn start_send_flight_animation(&mut self, message_id: String) -> Task<EchoUiMessage> {
        self.state.sending_flight_seq = self.state.sending_flight_seq.wrapping_add(1);
        let seq = self.state.sending_flight_seq;
        let bubble_cid = container::Id::new(format!("msg_bubble_{message_id}"));
        let spring = DampedSpring::new(0.0, SpringConfig::MESSAGE_SEND);
        self.state.sending_flight = Some(SendingMessageAnimation {
            seq,
            message_id,
            conversacion_id: self.state.active_conversacion_id.clone(),
            src_rect: self.state.last_composer_rect,
            dst_rect: None,
            bounds_ready: false,
            dst_retry_count: 0,
            spring,
        });
        self.state.last_animation_instant = None;

        // First snap the chat scrollable to the bottom so the new destination row is laid out
        // and visible, then query exact logical window bounds for BOTH the composer text box
        // and the destination message bubble.
        let composer_cid = self.state.composer_box_id.clone();
        scrollable::snap_to(
            self.state.chat_scroll_id.clone(),
            scrollable::RelativeOffset::END,
        )
        .chain(Task::batch([
            container::visible_bounds(composer_cid)
                .map(move |r| EchoUiMessage::SendFlightSrcBoundsReady(seq, r)),
            container::visible_bounds(bubble_cid)
                .map(move |r| EchoUiMessage::SendFlightDstBoundsReady(seq, r)),
        ]))
    }

    fn finalize_send_flight_if_ready(&mut self) {
        let Some(flight) = self.state.sending_flight.as_mut() else {
            return;
        };
        if flight.bounds_ready {
            return;
        }
        let Some(src) = flight.src_rect.or(self.state.last_composer_rect) else {
            return;
        };
        let Some(dst) = flight.dst_rect else {
            return;
        };
        flight.src_rect = Some(src);
        let dist = (dst.x - src.x).hypot(dst.y - src.y);
        // Adapt spring speed gently to flight distance: crisp (~330ms) in full chats,
        // graceful (~450ms) when soaring 800px from composer to the top of a brand-new empty chat.
        let omega = (15.5 - ((dist - 150.0).max(0.0) / 700.0) * 4.0).clamp(11.2, 15.5);
        let cfg = SpringConfig {
            angular_frequency: omega,
            damping_ratio: 0.96,
            rest_epsilon: 0.000_8,
        };
        let mut spring = DampedSpring::new(0.0, cfg);
        spring.set_target(1.0);
        flight.spring = spring;
        flight.bounds_ready = true;
        self.state.last_animation_instant = None;
    }

    fn complete_mention_in_composer(&mut self, handle: &str) {
        let trimmed_end = self.state.composer_input.trim_end();
        if let Some(last_at_idx) = trimmed_end.rfind('@') {
            self.state.composer_input.truncate(last_at_idx);
        }
        self.state.composer_input.push('@');
        self.state.composer_input.push_str(handle);
        self.state.composer_input.push(' ');
    }

    fn sync_nav_pill_spring(&mut self, target_pane: ActiveWorkspacePane) {
        let from_pane = self
            .state
            .pending_pane_slide
            .as_ref()
            .map_or(self.state.active_pane, |p| p.target_pane);

        if target_pane == ActiveWorkspacePane::SpatialRoom3D {
            self.state.nav_pill_spring.set_target(3.35);
            self.state.nav_pill_alpha_spring.set_target(0.0);
        } else {
            #[allow(clippy::cast_precision_loss)]
            let target_idx = target_pane.tab_order() as f32;
            if from_pane == ActiveWorkspacePane::SpatialRoom3D
                && self.state.nav_pill_alpha_spring.value() < 0.25
            {
                self.state.nav_pill_spring = DampedSpring::new(3.35, SpringConfig::NAV_PILL_GLIDE);
            }
            self.state.nav_pill_spring.set_target(target_idx);
            self.state.nav_pill_alpha_spring.set_target(1.0);
        }
        self.state.last_animation_instant = None;
    }

    fn transition_to_pane(&mut self, target_pane: ActiveWorkspacePane) -> Task<EchoUiMessage> {
        let from_pane = self
            .state
            .pending_pane_slide
            .as_ref()
            .map_or(self.state.active_pane, |p| p.target_pane);
        self.sync_nav_pill_spring(target_pane);
        self.close_context_menu_immediate();
        self.close_call_dropdown_immediate();
        self.close_emoji_picker_immediate();
        self.state.sending_flight = None;
        self.state.status_banner = None;
        if target_pane == ActiveWorkspacePane::SpatialRoom3D {
            self.state.sync_mosaic_tile_targets();
        }

        if target_pane == from_pane {
            self.state.sync_screen_share_preview_mode();
            return if target_pane == ActiveWorkspacePane::ChatFeed {
                self.focus_composer_task()
            } else {
                Task::none()
            };
        }

        // Right tab (higher tab_order) -> slide right-to-left (`+1.0`).
        // Left tab (lower tab_order) -> slide left-to-right (`-1.0`).
        let direction = if target_pane.tab_order() > from_pane.tab_order() {
            1.0_f32
        } else {
            -1.0_f32
        };

        self.state.pane_slide_seq = self.state.pane_slide_seq.wrapping_add(1);
        let seq = self.state.pane_slide_seq;
        self.state.pending_pane_slide = Some(PendingPaneSlide {
            seq,
            target_pane,
            direction,
            bounds: None,
            bounds_ready: false,
            screenshot: None,
            screenshot_ready: false,
        });

        let bounds_task = container::visible_bounds(self.state.workspace_body_id.clone())
            .map(move |rect| EchoUiMessage::PaneSlideBoundsReady(seq, rect));
        let shot_task = if let Some(wid) = self.state.main_window_id {
            window::screenshot(wid)
                .map(move |shot| EchoUiMessage::PaneSlideScreenshotReady(seq, Some(shot)))
        } else {
            window::get_latest().then(move |id_opt| match id_opt {
                Some(id) => window::screenshot(id)
                    .map(move |shot| EchoUiMessage::PaneSlideScreenshotReady(seq, Some(shot))),
                None => Task::done(EchoUiMessage::PaneSlideScreenshotReady(seq, None)),
            })
        };

        Task::batch([bounds_task, shot_task])
    }

    fn commit_pending_pane_slide(&mut self) -> Task<EchoUiMessage> {
        let Some(pending) = self.state.pending_pane_slide.take() else {
            return Task::none();
        };

        let cropped = match (pending.bounds, pending.screenshot) {
            (Some(rect), Some(shot)) => crop_screenshot_to_handle(
                &shot.bytes,
                shot.size.width,
                shot.size.height,
                shot.scale_factor,
                rect,
            ),
            _ => None,
        };

        self.state.active_pane = pending.target_pane;
        self.state.chat_slide_snapshot = None;
        self.state.chat_slide_spring = DampedSpring::new(1.0, SpringConfig::SLIDE_GLIDE);
        self.state.pane_slide_snapshot = cropped;
        self.state.pane_slide_dir = pending.direction;
        self.state.pane_slide_spring = DampedSpring::new(0.0, SpringConfig::SLIDE_GLIDE);
        self.state.pane_slide_spring.set_target(1.0);
        self.state.last_animation_instant = None;
        self.state.sync_screen_share_preview_mode();

        if pending.target_pane == ActiveWorkspacePane::ChatFeed {
            scrollable::snap_to(
                self.state.chat_scroll_id.clone(),
                scrollable::RelativeOffset::END,
            )
        } else {
            Task::none()
        }
    }

    fn apply_selected_conversation_data(&mut self, conv_id: &str) {
        // Save outgoing chat into RAM cache before switching
        if !self.state.active_conversacion_id.is_empty()
            && self.state.active_cluster_filter.is_none()
            && !self.state.mensajes.is_empty()
        {
            self.state.cached_messages_by_conv.insert(
                self.state.active_conversacion_id.clone(),
                self.state.mensajes.clone(),
            );
            if !self.state.participantes.is_empty() {
                self.state.cached_participants_by_conv.insert(
                    self.state.active_conversacion_id.clone(),
                    self.state.participantes.clone(),
                );
            }
        }

        self.state.active_conversacion_id = conv_id.to_owned();
        self.state.active_cluster_filter = None;
        self.state.reply_target_id = None;
        self.state.reply_banner_snapshot = None;
        self.state.reply_banner_spring = DampedSpring::new(0.0, SpringConfig::MODAL_POP);
        self.close_context_menu_immediate();
        self.state.sending_flight = None;
        self.close_emoji_picker_immediate();
        self.state.chat_msg_search_open = false;
        self.state.chat_msg_search_query.clear();
        self.state.chat_msg_search_spring = DampedSpring::new(0.0, SpringConfig::SNAPPY_DRAWER);

        if let Some(c) = self
            .state
            .conversaciones
            .iter_mut()
            .find(|c| c.id == conv_id)
        {
            c.mensajes_no_leidos = 0;
        }

        if self.state.local_vault.is_some() {
            self.state.reload_conversation_from_vault(conv_id);
        } else {
            self.state.mensajes = self
                .state
                .cached_messages_by_conv
                .get(conv_id)
                .cloned()
                .unwrap_or_default();
        }
        self.state.participantes = self
            .state
            .cached_participants_by_conv
            .get(conv_id)
            .cloned()
            .unwrap_or_default();

        let mut clusters = BTreeSet::new();
        for m in &self.state.mensajes {
            for tag in &m.etiquetas_cluster {
                clusters.insert(tag.clone());
            }
        }
        self.state.available_clusters = clusters.into_iter().collect();
        self.state.rebuild_known_users();
    }

    fn start_chat_slide_to(&mut self, target_conv_id: String, direction: f32) -> Task<EchoUiMessage> {
        self.state.chat_slide_seq = self.state.chat_slide_seq.wrapping_add(1);
        let seq = self.state.chat_slide_seq;
        self.state.pending_chat_slide = Some(PendingChatSlide {
            seq,
            target_conv_id: target_conv_id.clone(),
            direction,
            bounds: None,
            bounds_ready: false,
            screenshot: None,
            screenshot_ready: false,
        });

        let bounds_task = container::visible_bounds(self.state.chat_slide_container_id.clone())
            .map(move |rect| EchoUiMessage::ChatSlideBoundsReady(seq, rect));
        let shot_task = if let Some(wid) = self.state.main_window_id {
            window::screenshot(wid)
                .map(move |shot| EchoUiMessage::ChatSlideScreenshotReady(seq, Some(shot)))
        } else {
            window::get_latest().then(move |id_opt| match id_opt {
                Some(id) => window::screenshot(id)
                    .map(move |shot| EchoUiMessage::ChatSlideScreenshotReady(seq, Some(shot))),
                None => Task::done(EchoUiMessage::ChatSlideScreenshotReady(seq, None)),
            })
        };

        let load_task = self.spawn_load_conversation(target_conv_id.clone());
        let api = self.state.api.clone();
        let mark_task = Task::perform(
            async move {
                let _ = api.mark_conversation(&target_conv_id, true).await;
                Ok(None)
            },
            EchoUiMessage::NetworkActionResult,
        );

        Task::batch([bounds_task, shot_task, load_task, mark_task])
    }

    fn commit_pending_chat_slide(&mut self) -> Task<EchoUiMessage> {
        let Some(pending) = self.state.pending_chat_slide.take() else {
            return Task::none();
        };

        let cropped = match (pending.bounds, pending.screenshot) {
            (Some(rect), Some(shot)) => crop_screenshot_to_handle(
                &shot.bytes,
                shot.size.width,
                shot.size.height,
                shot.scale_factor,
                rect,
            ),
            _ => None,
        };

        self.apply_selected_conversation_data(&pending.target_conv_id);
        self.state.active_pane = ActiveWorkspacePane::ChatFeed;
        self.state.chat_slide_snapshot = cropped;
        self.state.chat_slide_dir = pending.direction;
        self.state.chat_slide_spring = DampedSpring::new(0.0, SpringConfig::SLIDE_GLIDE);
        self.state.chat_slide_spring.set_target(1.0);
        self.state.last_animation_instant = None;

        Task::batch([
            scrollable::snap_to(
                self.state.chat_scroll_id.clone(),
                scrollable::RelativeOffset::END,
            ),
            self.focus_composer_at_end_task(),
        ])
    }

    fn open_or_create_friend_dm(&mut self, friend_uid: &str) -> Task<EchoUiMessage> {
        let friend_name = self
            .state
            .todos_usuarios
            .iter()
            .find(|u| u.id == friend_uid)
            .map_or_else(|| "Chat Directo".to_owned(), |u| u.nombre.clone());

        if let Some(existing) = self
            .state
            .conversaciones
            .iter()
            .find(|c| !c.es_grupo() && c.titulo.eq_ignore_ascii_case(&friend_name))
            .cloned()
        {
            self.apply_selected_conversation_data(&existing.id);
            let pane_task = self.transition_to_pane(ActiveWorkspacePane::ChatFeed);
            return Task::batch([
                pane_task,
                self.spawn_load_active_conversation(),
                self.focus_composer_at_end_task(),
            ]);
        }

        let api = self.state.api.clone();
        let members = vec![self.state.local_user.id.clone(), friend_uid.to_owned()];
        Task::perform(
            async move {
                let cid = api
                    .create_conversation(&friend_name, "Conversación directa", false, &members)
                    .await?;
                Ok(Some(cid))
            },
            EchoUiMessage::NetworkActionResult,
        )
    }

    fn append_token_to_composer(&mut self, token: &str) {
        if !self.state.composer_input.is_empty() && !self.state.composer_input.ends_with(' ') {
            self.state.composer_input.push(' ');
        }
        self.state.composer_input.push_str(token);
        self.state.composer_input.push(' ');
    }

    fn set_local_avatar_position(&mut self, x: f32, z: f32) {
        let room_id = self.state.spatial_room_id;
        let local_id = self.state.local_user.id.clone();
        if let Some(p) = self
            .state
            .spatial_avatars
            .iter_mut()
            .find(|a| a.user_id == local_id)
        {
            if let Ok(new_pos) = Position3D::try_new(room_id, x, p.position.y, z) {
                p.position = new_pos;
            }
        }
    }

    fn nudge_local_avatar(&mut self, dx: f32, dz: f32) {
        let room_id = self.state.spatial_room_id;
        let local_id = self.state.local_user.id.clone();
        if let Some(p) = self
            .state
            .spatial_avatars
            .iter_mut()
            .find(|a| a.user_id == local_id)
        {
            if let Ok(new_pos) =
                Position3D::try_new(room_id, p.position.x + dx, p.position.y, p.position.z + dz)
            {
                p.position = new_pos;
            }
        }
    }
}

fn spawn_download_avatar(api: EchoApiClient, server_url: String) -> Task<EchoUiMessage> {
    let fname = server_url
        .rsplit('/')
        .next()
        .unwrap_or("avatar.png")
        .replace(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '_', "_");
    let dest = avatar_cache_dir().join(fname);

    Task::perform(
        async move {
            let mut ready = dest.exists()
                && tokio::fs::metadata(&dest)
                    .await
                    .is_ok_and(|m| m.len() > 0);
            if !ready {
                if let Ok(bytes) = api.download_bytes(&server_url).await {
                    if !bytes.is_empty() {
                        let tmp = dest.with_extension("tmp");
                        if tokio::fs::write(&tmp, &bytes).await.is_ok() {
                            if tokio::fs::rename(&tmp, &dest).await.is_ok() {
                                ready = true;
                            } else if tokio::fs::write(&dest, &bytes).await.is_ok() {
                                let _ = tokio::fs::remove_file(&tmp).await;
                                ready = true;
                            }
                        }
                    }
                }
            }
            (server_url, ready.then_some(dest))
        },
        |(url, path_opt)| EchoUiMessage::AvatarCached(url, path_opt),
    )
}

fn spawn_decode_gif_frames(path_key: String, local_path: PathBuf) -> Task<EchoUiMessage> {
    Task::perform(
        async move {
            let frames = tokio::task::spawn_blocking(move || decode_gif_animation_frames(&local_path))
                .await
                .unwrap_or_default();
            (path_key, frames)
        },
        |(k, frames)| EchoUiMessage::GifDecoded(k, frames),
    )
}

fn decode_gif_animation_frames(path: &std::path::Path) -> Vec<(iced_image::Handle, u64)> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let reader = std::io::BufReader::new(file);
    let Ok(decoder) = image::codecs::gif::GifDecoder::new(reader) else {
        return Vec::new();
    };
    let Ok(raw_frames) = decoder.into_frames().collect_frames() else {
        return Vec::new();
    };
    if raw_frames.len() <= 1 {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(raw_frames.len().min(240));
    for f in raw_frames.into_iter().take(240) {
        let (num, den) = f.delay().numer_denom_ms();
        let raw_ms = if den == 0 {
            100_u64
        } else {
            u64::from(num) / u64::from(den)
        };
        // Per browser GIF89a spec, delays < 20ms default to 100ms
        let delay_ms = if raw_ms < 20 { 100 } else { raw_ms.min(5_000) };

        let buf = f.into_buffer();
        let (w, h) = buf.dimensions();
        let mut final_buf = if w > 480 {
            let new_h = ((u64::from(h) * 480) / u64::from(w.max(1))).max(1) as u32;
            image::imageops::resize(&buf, 480, new_h, image::imageops::FilterType::Triangle)
        } else {
            buf
        };
        let (fw, fh) = final_buf.dimensions();
        #[allow(clippy::cast_precision_loss)]
        let radius = (18.0 * (fw as f32 / 320.0)).clamp(12.0, 36.0);
        round_rgba_corners(final_buf.as_mut(), fw, fh, radius);
        let handle = iced_image::Handle::from_rgba(fw, fh, final_buf.into_raw());
        out.push((handle, delay_ms));
    }
    out
}

fn spawn_build_rounded_image(path_key: String, local_path: PathBuf) -> Task<EchoUiMessage> {
    Task::perform(
        async move {
            let handle =
                tokio::task::spawn_blocking(move || build_rounded_chat_image_handle(&local_path))
                    .await
                    .ok()
                    .flatten();
            (path_key, handle)
        },
        |(k, h)| EchoUiMessage::RoundedImageReady(k, h),
    )
}

fn format_reply_banner_snippet(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix("ATTACHMENT|") {
        let mut parts = rest.splitn(4, '|');
        let _path = parts.next();
        let fname = parts.next().unwrap_or("Archivo");
        let _sz = parts.next();
        let cap = parts.next().unwrap_or("");
        if let Some(vrest) = cap.strip_prefix("VOICE_NOTE|") {
            let secs = vrest
                .split('|')
                .next()
                .and_then(|s| s.parse::<f32>().ok())
                .unwrap_or(0.0);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let s = secs.round() as u32;
            format!("Nota de voz ({}:{:02})", s / 60, s % 60)
        } else if cap.trim().is_empty() {
            format!("[Adjunto: {fname}]")
        } else {
            format!("[{fname}] {cap}")
        }
    } else {
        raw.chars().take(72).collect()
    }
}

/// Returns `true` when an error returned by `/api/v1/auth/me` represents an explicit server
/// authentication rejection (revoked/expired/invalid token) rather than a transient network blip.
fn is_auth_rejection_error(err: &str) -> bool {
    let lower = err.to_lowercase();
    if lower.starts_with("no se pudo verificar la sesión:") {
        return false;
    }
    lower.contains("401")
        || lower.contains("403")
        || lower.contains("sesión")
        || lower.contains("token")
        || lower.contains("inválid")
        || lower.contains("expir")
        || lower.contains("autoriz")
        || lower.contains("revoca")
}

/// Returns `true` ONLY for safe inline raster images (`PNG`, `JPG`, `WebP`, `GIF`, `BMP`, `ICO`)
/// and Echo `.wav` voice notes. Arbitrary documents/archives/binaries are NEVER auto-downloaded
/// to the client and are only fetched when the user explicitly clicks "Guardar archivo".
fn should_auto_download_attachment(att: &echo_storage::models::ParsedAttachment) -> bool {
    att.voice_note_meta().is_some() || (att.is_image && is_safe_inline_image_name(&att.file_name))
}

/// Prompts the user with a native `Save As...` dialog and streams the requested attachment bytes
/// straight to the user-chosen file path WITHOUT ever executing or launching it.
async fn save_attachment_explicit_dialog(
    api: EchoApiClient,
    remote_url: String,
    file_name: String,
) -> Result<String, String> {
    let safe_suggested: String = file_name
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0'))
        .take(120)
        .collect();
    let suggested = if safe_suggested.trim().is_empty() {
        "archivo".to_owned()
    } else {
        safe_suggested
    };

    let Some(dest_handle) = rfd::AsyncFileDialog::new()
        .set_title("Guardar archivo adjunto (solo descarga, no se ejecuta)")
        .set_file_name(&suggested)
        .save_file()
        .await
    else {
        return Ok(String::new());
    };

    let bytes = if remote_url.starts_with("/api/v1/attachments/") {
        api.download_bytes(&remote_url).await?
    } else {
        let local_path = PathBuf::from(&remote_url);
        tokio::fs::read(&local_path)
            .await
            .map_err(|_| "El archivo local ya no está disponible.".to_owned())?
    };

    if bytes.len() as u64 > MAX_ATTACHMENT_BYTES {
        return Err("Descarga bloqueada: el archivo supera el límite de 15 MB.".to_owned());
    }

    tokio::fs::write(dest_handle.path(), &bytes)
        .await
        .map_err(|e| format!("No se pudo guardar el archivo: {e}"))?;

    Ok(format!("Archivo guardado de forma segura: {suggested}"))
}

fn spawn_download_attachment(
    api: EchoApiClient,
    server_url: String,
    file_name: String,
) -> Task<EchoUiMessage> {
    let safe_id = server_url
        .rsplit('/')
        .next()
        .unwrap_or("att")
        .replace(|c: char| !c.is_ascii_alphanumeric() && c != '_', "_");
    let safe_name = file_name
        .replace(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '_' && c != '-', "_");
    let dest = attachment_cache_dir().join(format!("{safe_id}_{safe_name}"));

    Task::perform(
        async move {
            if !dest.exists() {
                if let Ok(bytes) = api.download_bytes(&server_url).await {
                    let _ = tokio::fs::write(&dest, bytes).await;
                }
            }
            (server_url, dest)
        },
        |(url, path)| EchoUiMessage::AttachmentCached(url, path),
    )
}

async fn pick_files_with_rfd() -> Vec<PathBuf> {
    let files = rfd::AsyncFileDialog::new()
        .set_title("Adjuntar imágenes o archivos desde el PC")
        .pick_files()
        .await;

    files.map_or_else(Vec::new, |list| {
        list.into_iter()
            .map(|handle| handle.path().to_path_buf())
            .collect()
    })
}

async fn pick_image_with_rfd() -> Option<PathBuf> {
    let file = rfd::AsyncFileDialog::new()
        .set_title("Seleccionar foto de perfil (PNG, JPG, WEBP, GIF)")
        .add_filter("Imágenes", &["png", "jpg", "jpeg", "webp", "gif"])
        .pick_file()
        .await?;
    Some(file.path().to_path_buf())
}

async fn pick_audio_file_with_rfd(slot_label: &'static str) -> Option<PathBuf> {
    let file = rfd::AsyncFileDialog::new()
        .set_title(format!("Elegir sonido para: {slot_label}"))
        .add_filter(
            "Audio (WAV, MP3, OGG, FLAC, M4A)",
            &["wav", "mp3", "ogg", "flac", "m4a", "aac", "wma"],
        )
        .pick_file()
        .await?;
    Some(file.path().to_path_buf())
}

async fn pick_backup_open_dialog() -> Option<PathBuf> {
    let file = rfd::AsyncFileDialog::new()
        .set_title("Seleccionar copia de seguridad cifrada (.echobackup)")
        .add_filter("Echo Backup (.echobackup)", &["echobackup"])
        .pick_file()
        .await?;
    Some(file.path().to_path_buf())
}

async fn pick_backup_save_dialog(suggested_name: String) -> Option<PathBuf> {
    let file = rfd::AsyncFileDialog::new()
        .set_title("Guardar copia de seguridad cifrada (.echobackup)")
        .set_file_name(&suggested_name)
        .add_filter("Echo Backup (.echobackup)", &["echobackup"])
        .save_file()
        .await?;
    Some(file.path().to_path_buf())
}

fn open_folder_in_explorer(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer").arg(dir).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(dir).spawn();
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
    }
}

enum ClipboardPasteOutcome {
    Staged,
    AsyncTask(Task<EchoUiMessage>),
    NoMedia,
}

fn spawn_unfurl_social_link(url: String) -> Task<EchoUiMessage> {
    let cache_dir = unfurl_cache_dir();
    Task::perform(
        async move {
            let card = unfurl_social_link(&url, &cache_dir).await;
            (url, card)
        },
        |(u, card)| EchoUiMessage::LinkUnfurled(u, card),
    )
}

async fn save_image_dialog(source_path: PathBuf, suggested_name: String) -> Result<String, String> {
    let Some(dest_handle) = rfd::AsyncFileDialog::new()
        .set_title("Guardar imagen como...")
        .set_file_name(&suggested_name)
        .save_file()
        .await
    else {
        return Ok(String::new());
    };
    tokio::fs::copy(&source_path, dest_handle.path())
        .await
        .map_err(|e| format!("No se pudo guardar la imagen: {e}"))?;
    Ok(format!("Imagen guardada en {}", dest_handle.path().display()))
}

fn contains_emoji_or_symbol(s: &str) -> bool {
    s.chars().any(|c| {
        let cp = c as u32;
        matches!(
            cp,
            0x00A9
                | 0x00AE
                | 0x200D
                | 0x203C
                | 0x2049
                | 0x20E3
                | 0x2122
                | 0x2139
                | 0x2190..=0x21FF
                | 0x2300..=0x23FF
                | 0x25A0..=0x25FF
                | 0x2600..=0x27BF
                | 0x2934..=0x2935
                | 0x2B00..=0x2BFF
                | 0x3030
                | 0x303D
                | 0x3297
                | 0x3299
                | 0xFE0F
                | 0x1F000..=0x1FAFF
        )
    })
}

fn open_safe_external_url(raw_url: &str) {
    let Ok(parsed) = url::Url::parse(raw_url.trim()) else {
        return;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return;
    }
    let clean = parsed.as_str();
    if clean.contains(['\n', '\r', '"']) {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        // `rundll32 url.dll,FileProtocolHandler <url>` invokes Win32 `ShellExecuteW` directly
        // without cmd.exe shell parsing, so URLs with `?`, `&`, `=` open cleanly in the default browser
        // (unlike `explorer.exe`, which falls back to opening the Documents folder).
        let _ = std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", clean])
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(clean).spawn();
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(clean).spawn();
    }
}

fn extract_img_src_from_html(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let img_pos = lower.find("<img")?;
    let rest_low = &lower[img_pos..];
    let rest_orig = &html[img_pos..];
    let src_pos = rest_low.find("src=")?;
    let after = &rest_orig[src_pos + 4..];
    let quote = after.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let inner = &after[1..];
    let end = inner.find(quote)?;
    let candidate = inner[..end].replace("&amp;", "&");
    if candidate.starts_with("https://") || candidate.starts_with("http://") {
        Some(candidate)
    } else {
        None
    }
}

async fn download_clipboard_image_url(url_str: String) -> Result<PathBuf, String> {
    let parsed = url::Url::parse(&url_str)
        .map_err(|_| "Enlace de imagen copiado inválido.".to_owned())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Solo se permiten enlaces HTTP/HTTPS para imágenes.".to_owned());
    }
    if let Some(host) = parsed.host_str() {
        let low = host.to_ascii_lowercase();
        let is_local = low == "localhost"
            || low.ends_with(".local")
            || host.parse::<std::net::IpAddr>().is_ok_and(|ip| match ip {
                std::net::IpAddr::V4(v4) => {
                    v4.is_private()
                        || v4.is_loopback()
                        || v4.is_link_local()
                        || v4.is_unspecified()
                }
                std::net::IpAddr::V6(v6) => {
                    v6.is_loopback() || v6.is_unspecified() || (v6.segments()[0] & 0xfe00) == 0xfc00
                }
            });
        if is_local {
            return Err("Por seguridad no se descargan imágenes desde direcciones privadas locales.".to_owned());
        }
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|e| format!("Error iniciando descarga: {e}"))?;
    let resp = client
        .get(&url_str)
        .send()
        .await
        .map_err(|e| format!("No se pudo descargar la imagen copiada: {e}"))?;
    if !resp.status().is_success() {
        return Err("El servidor web rechazó la descarga de la imagen copiada.".to_owned());
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Error leyendo imagen copiada: {e}"))?;
    if bytes.is_empty() || u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_ATTACHMENT_BYTES {
        return Err("La imagen copiada supera el límite máximo de 15 MB.".to_owned());
    }
    let ext = match image::guess_format(&bytes) {
        Ok(image::ImageFormat::Png) => "png",
        Ok(image::ImageFormat::Jpeg) => "jpg",
        Ok(image::ImageFormat::WebP) => "webp",
        Ok(image::ImageFormat::Gif) => "gif",
        _ => {
            if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0x0A {
                "jxl"
            } else if std::str::from_utf8(&bytes).is_ok_and(|s| s.to_ascii_lowercase().contains("<svg")) {
                "svg"
            } else {
                return Err("El enlace copiado no es una imagen compatible.".to_owned());
            }
        }
    };
    let ts = Local::now().format("%Y%m%d_%H%M%S").to_string();
    let dest = attachment_cache_dir().join(format!("web_{ts}.{ext}"));
    tokio::fs::write(&dest, &bytes)
        .await
        .map_err(|e| format!("No se pudo guardar la imagen temporal: {e}"))?;
    Ok(dest)
}
