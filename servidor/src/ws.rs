//! Ultra-lightweight WebSocket hub for real-time chat push, presence, call ringing,
//! and verified P2P UDP/X25519 signaling (zero media bytes ever touch the server).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, RwLock};
use tracing::{debug, warn};

use crate::db::ServerDb;
use crate::models::WsPacket;
use crate::security::{is_valid_hex_64, MAX_WS_PAYLOAD_BYTES};

/// Bounded per-connection outgoing queue size (prevents slow-loris / OOM DoS by hostile clients).
const WS_OUTBOUND_CHANNEL_CAP: usize = 256;
/// Maximum simultaneous WebSocket connections allowed per authenticated user.
const MAX_WS_CONNS_PER_USER: usize = 8;
/// Maximum incoming WebSocket frames permitted per second per connection.
const MAX_WS_FRAMES_PER_SEC: usize = 60;
/// Maximum sensitive call-invite / moderation frames permitted per 10 seconds per connection.
const MAX_WS_MOD_FRAMES_PER_10S: usize = 16;

type ClientTx = mpsc::Sender<String>;

struct ActiveCallRoom {
    participants: HashSet<String>,
    started_multi_at: Option<Instant>,
    peak_participants: usize,
    initiator_id: String,
}

/// Concurrent registry of connected authenticated user WebSocket sessions and live call rooms.
#[derive(Default)]
pub struct WsHub {
    connections: RwLock<HashMap<String, Vec<(u64, ClientTx)>>>,
    next_conn_id: std::sync::atomic::AtomicU64,
    call_rooms: RwLock<HashMap<String, ActiveCallRoom>>,
}

impl WsHub {
    /// Registers a new WebSocket sender for `user_id` and returns its unique connection ID.
    /// Evicts the oldest socket if the user exceeds `MAX_WS_CONNS_PER_USER`.
    pub async fn register(&self, user_id: &str, tx: ClientTx) -> u64 {
        let id = self
            .next_conn_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut map = self.connections.write().await;
        let list = map.entry(user_id.to_owned()).or_default();
        while list.len() >= MAX_WS_CONNS_PER_USER {
            list.remove(0);
        }
        list.push((id, tx));
        id
    }

    /// Removes a closed WebSocket connection and returns `true` if the user has no remaining connections.
    pub async fn unregister(&self, user_id: &str, conn_id: u64) -> bool {
        let mut map = self.connections.write().await;
        if let Some(list) = map.get_mut(user_id) {
            list.retain(|(id, _)| *id != conn_id);
            if list.is_empty() {
                map.remove(user_id);
                return true;
            }
            return false;
        }
        true
    }

    /// Records that `user_id` joined (or is active in) a call inside `conv_id`.
    /// Starts the authoritative call timer once at least 2 participants are present.
    pub async fn record_call_join(&self, conv_id: &str, user_id: &str) {
        let mut rooms = self.call_rooms.write().await;
        let room = rooms
            .entry(conv_id.to_owned())
            .or_insert_with(|| ActiveCallRoom {
                participants: HashSet::new(),
                started_multi_at: None,
                peak_participants: 0,
                initiator_id: user_id.to_owned(),
            });
        room.participants.insert(user_id.to_owned());
        room.peak_participants = room.peak_participants.max(room.participants.len());
        if room.participants.len() >= 2 && room.started_multi_at.is_none() {
            room.started_multi_at = Some(Instant::now());
        }
    }

    /// Records that `user_id` left a call in `conv_id`.
    /// When an established multi-user call drops from `>= 2` to `<= 1` participants, returns
    /// `Some((author_id, duration_secs, peak_participants))` exactly once so the server persists a chat log.
    pub async fn record_call_leave(
        &self,
        conv_id: &str,
        user_id: &str,
    ) -> Option<(String, u64, usize)> {
        let mut rooms = self.call_rooms.write().await;
        let room = rooms.get_mut(conv_id)?;
        room.participants.remove(user_id);

        let result = if room.participants.len() <= 1 {
            if let Some(started) = room.started_multi_at.take() {
                let dur_secs = started.elapsed().as_secs().max(1);
                let peak = room.peak_participants.max(2);
                let author = if room.initiator_id.is_empty() {
                    user_id.to_owned()
                } else {
                    room.initiator_id.clone()
                };
                room.peak_participants = room.participants.len();
                Some((author, dur_secs, peak))
            } else {
                None
            }
        } else {
            None
        };

        if room.participants.is_empty() {
            rooms.remove(conv_id);
        }
        result
    }

    /// Removes a newly-offline user from every active call room and returns all ended multi-user call logs.
    pub async fn record_user_disconnected(&self, user_id: &str) -> Vec<(String, String, u64, usize)> {
        let affected_convs: Vec<String> = {
            let rooms = self.call_rooms.read().await;
            rooms
                .iter()
                .filter(|(_, r)| r.participants.contains(user_id))
                .map(|(cid, _)| cid.clone())
                .collect()
        };
        let mut ended = Vec::new();
        for cid in affected_convs {
            if let Some((author, dur, peak)) = self.record_call_leave(&cid, user_id).await {
                ended.push((cid, author, dur, peak));
            }
        }
        ended
    }

    /// Sends a serialized [`WsPacket`] to all active devices of a single `user_id`.
    pub async fn send_to_user(&self, user_id: &str, packet: &WsPacket) {
        let Ok(json) = serde_json::to_string(packet) else {
            return;
        };
        let map = self.connections.read().await;
        if let Some(list) = map.get(user_id) {
            for (_, tx) in list {
                let _ = tx.try_send(json.clone());
            }
        }
    }

    /// Sends a serialized [`WsPacket`] to every user ID in `user_ids` (optionally excluding `skip_user`).
    pub async fn broadcast_to_users(
        &self,
        user_ids: &[String],
        skip_user: Option<&str>,
        packet: &WsPacket,
    ) {
        let Ok(json) = serde_json::to_string(packet) else {
            return;
        };
        let map = self.connections.read().await;
        for uid in user_ids {
            if skip_user == Some(uid.as_str()) {
                continue;
            }
            if let Some(list) = map.get(uid) {
                for (_, tx) in list {
                    let _ = tx.try_send(json.clone());
                }
            }
        }
    }
}

struct WsConnRateGuard {
    frames_1s: VecDeque<Instant>,
    sensitive_10s: VecDeque<Instant>,
}

impl WsConnRateGuard {
    fn new() -> Self {
        Self {
            frames_1s: VecDeque::with_capacity(MAX_WS_FRAMES_PER_SEC + 1),
            sensitive_10s: VecDeque::with_capacity(MAX_WS_MOD_FRAMES_PER_10S + 1),
        }
    }

    fn allow_frame(&mut self) -> bool {
        let now = Instant::now();
        while let Some(&front) = self.frames_1s.front() {
            if now.saturating_duration_since(front) >= Duration::from_secs(1) {
                self.frames_1s.pop_front();
            } else {
                break;
            }
        }
        if self.frames_1s.len() >= MAX_WS_FRAMES_PER_SEC {
            return false;
        }
        self.frames_1s.push_back(now);
        true
    }

    fn allow_sensitive(&mut self) -> bool {
        let now = Instant::now();
        while let Some(&front) = self.sensitive_10s.front() {
            if now.saturating_duration_since(front) >= Duration::from_secs(10) {
                self.sensitive_10s.pop_front();
            } else {
                break;
            }
        }
        if self.sensitive_10s.len() >= MAX_WS_MOD_FRAMES_PER_10S {
            return false;
        }
        self.sensitive_10s.push_back(now);
        true
    }
}

/// Handles an authenticated (or authenticating) WebSocket connection with strict authorization checks.
pub async fn handle_ws_socket(
    socket: WebSocket,
    db: Arc<ServerDb>,
    hub: Arc<WsHub>,
    pre_authenticated_user: Option<String>,
) {
    let (mut ws_sender, mut ws_receiver) = socket.split();

    // Authenticate via pre-validated Bearer header OR require an Auth packet within 5 seconds.
    let user_id = if let Some(uid) = pre_authenticated_user {
        uid
    } else {
        let auth_fut = async {
            while let Some(Ok(msg)) = ws_receiver.next().await {
                if let Message::Text(txt) = msg {
                    if txt.len() > MAX_WS_PAYLOAD_BYTES {
                        return None;
                    }
                    if let Ok(WsPacket::Auth { token }) = serde_json::from_str::<WsPacket>(&txt) {
                        if let Ok(user) = db.validate_session(&token).await {
                            return Some(user.id);
                        }
                    }
                    return None;
                }
            }
            None
        };
        match tokio::time::timeout(Duration::from_secs(5), auth_fut).await {
            Ok(Some(uid)) => uid,
            _ => {
                let _ = ws_sender.close().await;
                return;
            }
        }
    };

    let (tx, mut rx) = mpsc::channel::<String>(WS_OUTBOUND_CHANNEL_CAP);
    let conn_id = hub.register(&user_id, tx).await;
    let _ = db.set_user_online_presence(&user_id, true).await;
    let related_on = db.list_related_user_ids(&user_id).await;
    hub.broadcast_to_users(
        &related_on,
        Some(&user_id),
        &WsPacket::SyncRequired {
            reason: "presence_online".to_owned(),
        },
    )
    .await;

    // Send confirmation frame
    if let Ok(ack) = serde_json::to_string(&WsPacket::Authenticated {
        user_id: user_id.clone(),
    }) {
        let _ = ws_sender.send(Message::Text(ack)).await;
    }

    // Forward outgoing hub frames to the WebSocket sink
    let write_task = tokio::spawn(async move {
        while let Some(payload) = rx.recv().await {
            if ws_sender.send(Message::Text(payload)).await.is_err() {
                break;
            }
        }
    });

    // Receive incoming frames with 65s heartbeat watchdog & per-connection anti-flood rate guard
    let mut rate_guard = WsConnRateGuard::new();
    loop {
        let next_msg = tokio::time::timeout(Duration::from_secs(65), ws_receiver.next()).await;
        match next_msg {
            Ok(Some(Ok(Message::Text(txt)))) => {
                if txt.len() > MAX_WS_PAYLOAD_BYTES {
                    warn!(user = %user_id, "Dropping oversized WebSocket payload");
                    break;
                }
                if !rate_guard.allow_frame() {
                    warn!(user = %user_id, "WebSocket per-connection rate limit exceeded");
                    continue;
                }
                let Ok(packet) = serde_json::from_str::<WsPacket>(&txt) else {
                    continue;
                };
                process_client_ws_packet(&user_id, packet, &db, &hub, &mut rate_guard).await;
            }
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) | Err(_) => break,
            Ok(Some(Ok(Message::Binary(_)))) => {}
        }
    }

    write_task.abort();
    let fully_offline = hub.unregister(&user_id, conn_id).await;
    if fully_offline {
        let ended_calls = hub.record_user_disconnected(&user_id).await;
        for (conv_id, author_id, duration_secs, peak_users) in ended_calls {
            finalize_and_broadcast_call_log(&db, &hub, &conv_id, &author_id, duration_secs, peak_users)
                .await;
        }
        let _ = db.set_user_online_presence(&user_id, false).await;
        let related_off = db.list_related_user_ids(&user_id).await;
        hub.broadcast_to_users(
            &related_off,
            Some(&user_id),
            &WsPacket::SyncRequired {
                reason: "presence_offline".to_owned(),
            },
        )
        .await;
    }
    debug!(user = %user_id, "WebSocket disconnected");
}

async fn finalize_and_broadcast_call_log(
    db: &ServerDb,
    hub: &WsHub,
    conversacion_id: &str,
    author_id: &str,
    duration_secs: u64,
    peak_participants: usize,
) {
    if let Ok(mensaje) = db
        .insert_call_log_message(author_id, conversacion_id, duration_secs, peak_participants)
        .await
    {
        let members = db.list_participant_ids(conversacion_id).await;
        hub.broadcast_to_users(&members, None, &WsPacket::NewMessage { mensaje })
            .await;
    }
}

async fn process_client_ws_packet(
    actor_id: &str,
    packet: WsPacket,
    db: &ServerDb,
    hub: &WsHub,
    rate_guard: &mut WsConnRateGuard,
) {
    match packet {
        WsPacket::Ping => {
            hub.send_to_user(actor_id, &WsPacket::Pong).await;
        }
        WsPacket::CallInvite {
            call_id,
            conversacion_id,
            with_video,
            audio_mode,
            ..
        } => {
            if !rate_guard.allow_sensitive() || call_id.is_empty() || call_id.len() > 80 {
                return;
            }
            let safe_mode = if audio_mode == "3D" { "3D" } else { "2D" };
            // Zero-Trust: verify actor is actually a participant of `conversacion_id` and not timed out
            if !db.is_participant(&conversacion_id, actor_id).await {
                return;
            }
            if db
                .active_timeout_remaining_secs(&conversacion_id, actor_id)
                .await
                .is_some()
            {
                return;
            }
            let Ok(caller) = db.get_usuario(actor_id).await else {
                return;
            };
            hub.record_call_join(&conversacion_id, actor_id).await;
            let members = db.list_participant_ids(&conversacion_id).await;
            let verified_invite = WsPacket::CallInvite {
                call_id,
                conversacion_id,
                caller_id: caller.id,
                caller_name: caller.nombre,
                caller_avatar: caller.url_foto_perfil,
                with_video,
                audio_mode: safe_mode.to_owned(),
            };
            hub.broadcast_to_users(&members, Some(actor_id), &verified_invite)
                .await;
        }
        WsPacket::CallAccept {
            call_id,
            conversacion_id,
            ..
        } => {
            if call_id.is_empty() || call_id.len() > 80 {
                return;
            }
            if !db.is_participant(&conversacion_id, actor_id).await {
                return;
            }
            if db
                .active_timeout_remaining_secs(&conversacion_id, actor_id)
                .await
                .is_some()
            {
                return;
            }
            let Ok(user) = db.get_usuario(actor_id).await else {
                return;
            };
            hub.record_call_join(&conversacion_id, actor_id).await;
            let members = db.list_participant_ids(&conversacion_id).await;
            let verified = WsPacket::CallAccept {
                call_id,
                conversacion_id,
                user_id: user.id,
                user_name: user.nombre,
                user_handle: user.id_publico,
                user_avatar: user.url_foto_perfil,
            };
            hub.broadcast_to_users(&members, Some(actor_id), &verified)
                .await;
        }
        WsPacket::CallReject {
            call_id,
            conversacion_id,
            ..
        } => {
            if call_id.len() > 80 || !db.is_participant(&conversacion_id, actor_id).await {
                return;
            }
            let members = db.list_participant_ids(&conversacion_id).await;
            let verified = WsPacket::CallReject {
                call_id,
                conversacion_id,
                user_id: actor_id.to_owned(),
            };
            hub.broadcast_to_users(&members, Some(actor_id), &verified)
                .await;
        }
        WsPacket::CallHangup {
            call_id,
            conversacion_id,
            ..
        } => {
            if call_id.len() > 80 || !db.is_participant(&conversacion_id, actor_id).await {
                return;
            }
            let members = db.list_participant_ids(&conversacion_id).await;
            let verified = WsPacket::CallHangup {
                call_id,
                conversacion_id: conversacion_id.clone(),
                user_id: actor_id.to_owned(),
            };
            hub.broadcast_to_users(&members, Some(actor_id), &verified)
                .await;
            if let Some((author_id, duration_secs, peak_users)) =
                hub.record_call_leave(&conversacion_id, actor_id).await
            {
                finalize_and_broadcast_call_log(
                    db,
                    hub,
                    &conversacion_id,
                    &author_id,
                    duration_secs,
                    peak_users,
                )
                .await;
            }
        }
        WsPacket::P2pOffer {
            call_id,
            conversacion_id,
            to_user_id,
            public_addr,
            local_addr,
            x25519_pubkey_hex,
            ..
        } => {
            // Verify BOTH sender and target are members, sender is NOT timed out, and payload fields are well-formed
            if call_id.len() > 80
                || public_addr.as_deref().is_some_and(|s| s.len() > 64)
                || local_addr.as_deref().is_some_and(|s| s.len() > 64)
                || !is_valid_hex_64(&x25519_pubkey_hex)
                || !db.is_participant(&conversacion_id, actor_id).await
                || !db.is_participant(&conversacion_id, &to_user_id).await
                || db
                    .active_timeout_remaining_secs(&conversacion_id, actor_id)
                    .await
                    .is_some()
            {
                return;
            }
            let verified = WsPacket::P2pOffer {
                call_id,
                conversacion_id,
                from_user_id: actor_id.to_owned(),
                to_user_id: to_user_id.clone(),
                public_addr,
                local_addr,
                x25519_pubkey_hex,
            };
            hub.send_to_user(&to_user_id, &verified).await;
        }
        WsPacket::CallStateUpdate {
            call_id,
            conversacion_id,
            x,
            z,
            is_muted,
            is_deafened,
            has_camera,
            is_sharing_screen,
            ..
        } => {
            if call_id.len() > 80
                || !x.is_finite()
                || !z.is_finite()
                || !db.is_participant(&conversacion_id, actor_id).await
                || db
                    .active_timeout_remaining_secs(&conversacion_id, actor_id)
                    .await
                    .is_some()
            {
                return;
            }
            hub.record_call_join(&conversacion_id, actor_id).await;
            let members = db.list_participant_ids(&conversacion_id).await;
            let verified = WsPacket::CallStateUpdate {
                call_id,
                conversacion_id,
                user_id: actor_id.to_owned(),
                x: x.clamp(-10.0, 10.0),
                z: z.clamp(-10.0, 10.0),
                is_muted,
                is_deafened,
                has_camera,
                is_sharing_screen,
            };
            hub.broadcast_to_users(&members, Some(actor_id), &verified)
                .await;
        }
        WsPacket::CallModeration {
            call_id,
            conversacion_id,
            target_user_id,
            action,
            ..
        } => {
            if !rate_guard.allow_sensitive()
                || call_id.len() > 80
                || actor_id == target_user_id
                || !db.is_participant(&conversacion_id, actor_id).await
                || !db.is_participant(&conversacion_id, &target_user_id).await
                || db
                    .active_timeout_remaining_secs(&conversacion_id, actor_id)
                    .await
                    .is_some()
            {
                return;
            }
            let allowed = match action.as_str() {
                // Any non-timed-out group participant may kick someone from the call (they can rejoin immediately).
                "kick" => true,
                // Admins and owners may mutually mute/unmute/deafen/undeafen participants in call.
                "mute" | "unmute" | "deafen" | "undeafen" => {
                    matches!(
                        db.get_group_role(&conversacion_id, actor_id).await.as_deref(),
                        Some("rol_owner" | "rol_admin")
                    )
                }
                // Persistent timeouts must go through the authenticated REST endpoints.
                _ => false,
            };
            if !allowed {
                return;
            }
            let is_kick = action == "kick";
            let members = db.list_participant_ids(&conversacion_id).await;
            let verified = WsPacket::CallModeration {
                call_id,
                conversacion_id: conversacion_id.clone(),
                actor_id: actor_id.to_owned(),
                target_user_id: target_user_id.clone(),
                action,
                duration_secs: None,
                expira_en: None,
            };
            hub.broadcast_to_users(&members, None, &verified).await;
            if is_kick {
                if let Some((author_id, duration_secs, peak_users)) =
                    hub.record_call_leave(&conversacion_id, &target_user_id).await
                {
                    finalize_and_broadcast_call_log(
                        db,
                        hub,
                        &conversacion_id,
                        &author_id,
                        duration_secs,
                        peak_users,
                    )
                    .await;
                }
            }
        }
        _ => {}
    }
}
