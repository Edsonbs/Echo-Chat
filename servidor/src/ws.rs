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
/// Maximum sensitive call-invite / moderation frames permitted per 10 seconds per connection
/// (accommodates 3 s call-ringing heartbeats + rapid retries while still blocking floods).
const MAX_WS_MOD_FRAMES_PER_10S: usize = 40;
/// Periodic native WebSocket Ping sent by server to detect dead TCP sockets rapidly behind proxies.
const WS_SERVER_PING_INTERVAL: Duration = Duration::from_secs(15);
/// Disconnect a silent/crashed WebSocket after 35 s of zero incoming traffic (clients ping every 12 s).
const WS_RX_WATCHDOG_TIMEOUT: Duration = Duration::from_secs(35);
/// Maximum lifetime of an unanswered solo ringing room without invite heartbeat refreshes.
const SOLO_RING_STALE_TIMEOUT: Duration = Duration::from_secs(60);
/// Window during which a newly connecting user receives pending ringing invites automatically.
const PENDING_INVITE_DELIVERY_WINDOW: Duration = Duration::from_secs(50);

type ClientTx = mpsc::Sender<String>;

struct ActiveCallRoom {
    call_id: String,
    conversacion_id: String,
    participants: HashSet<String>,
    rejected_by: HashSet<String>,
    started_multi_at: Option<Instant>,
    peak_participants: usize,
    initiator_id: String,
    initiator_name: String,
    initiator_avatar: Option<String>,
    with_video: bool,
    audio_mode: String,
    last_activity: Instant,
}

impl ActiveCallRoom {
    fn build_invite_packet(&self) -> WsPacket {
        WsPacket::CallInvite {
            call_id: self.call_id.clone(),
            conversacion_id: self.conversacion_id.clone(),
            caller_id: self.initiator_id.clone(),
            caller_name: self.initiator_name.clone(),
            caller_avatar: self.initiator_avatar.clone(),
            with_video: self.with_video,
            audio_mode: self.audio_mode.clone(),
        }
    }
}

/// Outcome of processing a `CallInvite` against the authoritative server call-room table.
#[derive(Debug, Clone)]
pub enum CallInviteOutcome {
    /// Caller created a fresh call room or refreshed their own active ringing room.
    CreatedOrRefreshed {
        invite: WsPacket,
        skip_rejected: HashSet<String>,
    },
    /// Another connected peer already owns a live ringing/active room in this conversation
    /// (simultaneous calling glare or joining an active group call). Reply directly to the
    /// caller with `existing_invite` so both clients converge on the exact same `call_id`.
    JoinedExistingRoom { existing_invite: WsPacket },
}

/// Summary of one call room cleaned up when a user crashes, disconnects, or boots idle.
#[derive(Debug, Clone)]
pub struct EvictedCallRoom {
    pub conversacion_id: String,
    pub call_id: String,
    pub ended_call_log: Option<(String, u64, usize)>,
}

/// Concurrent registry of connected authenticated user WebSocket sessions and live call rooms.
///
/// Lock ordering invariant (deadlock-free): whenever both locks are acquired together,
/// `call_rooms` is ALWAYS acquired before `connections`.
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

    /// Creates or refreshes a ringing call room, or detects simultaneous-call glare / an active
    /// group call owned by another currently-connected participant so both peers converge on one `call_id`.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_call_invite(
        &self,
        conv_id: &str,
        call_id: &str,
        caller_id: &str,
        caller_name: &str,
        caller_avatar: Option<String>,
        with_video: bool,
        audio_mode: &str,
    ) -> CallInviteOutcome {
        let now = Instant::now();
        let mut rooms = self.call_rooms.write().await;
        let conns = self.connections.read().await;

        if let Some(existing) = rooms.get(conv_id) {
            let other_connected = existing
                .participants
                .iter()
                .any(|pid| pid != caller_id && conns.contains_key(pid));
            let room_alive = other_connected
                && !existing.call_id.is_empty()
                && (existing.started_multi_at.is_some()
                    || existing.last_activity.elapsed() < SOLO_RING_STALE_TIMEOUT);

            if room_alive {
                return CallInviteOutcome::JoinedExistingRoom {
                    existing_invite: existing.build_invite_packet(),
                };
            }
        }

        // Refresh in-place if the same initiator is sending their 3 s ringing heartbeat for the same call_id
        if let Some(existing) = rooms.get_mut(conv_id) {
            if existing.call_id == call_id && existing.initiator_id == caller_id {
                existing.participants.insert(caller_id.to_owned());
                existing.initiator_name = caller_name.to_owned();
                existing.initiator_avatar = caller_avatar;
                existing.with_video = with_video;
                existing.audio_mode = audio_mode.to_owned();
                existing.last_activity = now;
                return CallInviteOutcome::CreatedOrRefreshed {
                    invite: existing.build_invite_packet(),
                    skip_rejected: existing.rejected_by.clone(),
                };
            }
        }

        // Start a brand-new authoritative call room (evicting any stale/orphaned solo room)
        let mut participants = HashSet::new();
        participants.insert(caller_id.to_owned());
        let room = ActiveCallRoom {
            call_id: call_id.to_owned(),
            conversacion_id: conv_id.to_owned(),
            participants,
            rejected_by: HashSet::new(),
            started_multi_at: None,
            peak_participants: 1,
            initiator_id: caller_id.to_owned(),
            initiator_name: caller_name.to_owned(),
            initiator_avatar: caller_avatar,
            with_video,
            audio_mode: audio_mode.to_owned(),
            last_activity: now,
        };
        let invite = room.build_invite_packet();
        rooms.insert(conv_id.to_owned(), room);
        CallInviteOutcome::CreatedOrRefreshed {
            invite,
            skip_rejected: HashSet::new(),
        }
    }

    /// Returns all currently active ringing `CallInvite` packets for `user_id` across `conv_ids`,
    /// so a user who just opened Echo or reconnected WebSocket immediately receives any live incoming call.
    pub async fn pending_ringing_invites_for_user(
        &self,
        user_id: &str,
        conv_ids: &[String],
    ) -> Vec<WsPacket> {
        let rooms = self.call_rooms.read().await;
        let conns = self.connections.read().await;
        let mut pending = Vec::new();
        for cid in conv_ids {
            let Some(room) = rooms.get(cid) else {
                continue;
            };
            if room.call_id.is_empty()
                || room.participants.contains(user_id)
                || room.rejected_by.contains(user_id)
                || room.last_activity.elapsed() >= PENDING_INVITE_DELIVERY_WINDOW
            {
                continue;
            }
            let has_connected_caller = room
                .participants
                .iter()
                .any(|pid| pid != user_id && conns.contains_key(pid));
            if has_connected_caller {
                pending.push(room.build_invite_packet());
            }
        }
        pending
    }

    /// Records that `user_id` joined (or is active in) a call inside `conv_id`.
    /// Starts the authoritative call timer once at least 2 participants are present.
    pub async fn record_call_join(&self, conv_id: &str, user_id: &str) {
        self.record_call_accept(conv_id, "", user_id).await;
    }

    /// Records that `user_id` accepted or is active in `call_id` inside `conv_id`.
    pub async fn record_call_accept(&self, conv_id: &str, call_id: &str, user_id: &str) {
        let now = Instant::now();
        let mut rooms = self.call_rooms.write().await;
        let room = rooms
            .entry(conv_id.to_owned())
            .or_insert_with(|| ActiveCallRoom {
                call_id: call_id.to_owned(),
                conversacion_id: conv_id.to_owned(),
                participants: HashSet::new(),
                rejected_by: HashSet::new(),
                started_multi_at: None,
                peak_participants: 0,
                initiator_id: user_id.to_owned(),
                initiator_name: String::new(),
                initiator_avatar: None,
                with_video: false,
                audio_mode: "2D".to_owned(),
                last_activity: now,
            });
        if room.call_id.is_empty() && !call_id.is_empty() {
            room.call_id = call_id.to_owned();
        }
        room.rejected_by.remove(user_id);
        room.participants.insert(user_id.to_owned());
        room.last_activity = now;
        room.peak_participants = room.peak_participants.max(room.participants.len());
        if room.participants.len() >= 2 && room.started_multi_at.is_none() {
            room.started_multi_at = Some(now);
        }
    }

    /// Marks `user_id` as having explicitly rejected `call_id` so subsequent 3 s ringing heartbeats
    /// for the same `call_id` do not re-ring them (especially useful in multi-member group calls).
    pub async fn record_call_reject(&self, conv_id: &str, call_id: &str, user_id: &str) {
        let mut rooms = self.call_rooms.write().await;
        if let Some(room) = rooms.get_mut(conv_id) {
            if room.call_id == call_id || call_id.is_empty() {
                room.rejected_by.insert(user_id.to_owned());
            }
        }
    }

    fn remove_user_from_room_locked(
        rooms: &mut HashMap<String, ActiveCallRoom>,
        conv_id: &str,
        user_id: &str,
    ) -> Option<(String, Option<(String, u64, usize)>)> {
        let room = rooms.get_mut(conv_id)?;
        if !room.participants.remove(user_id) {
            return None;
        }
        let call_id = room.call_id.clone();

        let ended_log = if room.participants.len() <= 1 {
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

        // Remove the room once empty OR once an established multi-user call drops to <= 1 survivor
        // (clients automatically end the call when alone, preventing ghost rooms from blocking re-calls).
        if room.participants.is_empty() || ended_log.is_some() {
            rooms.remove(conv_id);
        }
        Some((call_id, ended_log))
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
        Self::remove_user_from_room_locked(&mut rooms, conv_id, user_id)
            .and_then(|(_, log)| log)
    }

    /// Atomically evicts `user_id` from EVERY active call room they belong to (used on crash/disconnect
    /// AND when a freshly-booted idle client sweeps any orphaned rooms left by a previous crash).
    pub async fn evict_user_from_all_calls(&self, user_id: &str) -> Vec<EvictedCallRoom> {
        let mut rooms = self.call_rooms.write().await;
        let affected_convs: Vec<String> = rooms
            .iter()
            .filter(|(_, r)| r.participants.contains(user_id))
            .map(|(cid, _)| cid.clone())
            .collect();
        let mut evicted = Vec::with_capacity(affected_convs.len());
        for cid in affected_convs {
            if let Some((call_id, ended_call_log)) =
                Self::remove_user_from_room_locked(&mut rooms, &cid, user_id)
            {
                evicted.push(EvictedCallRoom {
                    conversacion_id: cid,
                    call_id,
                    ended_call_log,
                });
            }
        }
        evicted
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

    // Immediately push any live ringing CallInvite for this user's conversations so
    // opening Echo or reconnecting mid-ring never misses an incoming call!
    let user_conv_ids = db.list_user_conversation_ids(&user_id).await;
    let pending_invites = hub
        .pending_ringing_invites_for_user(&user_id, &user_conv_ids)
        .await;
    for invite in pending_invites {
        hub.send_to_user(&user_id, &invite).await;
    }

    // Forward outgoing hub frames to the WebSocket sink + 15 s native Ping to detect dead TCP sockets rapidly
    let write_task = tokio::spawn(async move {
        let mut ping_ticker = tokio::time::interval(WS_SERVER_PING_INTERVAL);
        ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let _ = ping_ticker.tick().await;
        loop {
            tokio::select! {
                maybe_payload = rx.recv() => {
                    let Some(payload) = maybe_payload else { break; };
                    if ws_sender.send(Message::Text(payload)).await.is_err() {
                        break;
                    }
                }
                _ = ping_ticker.tick() => {
                    if ws_sender.send(Message::Ping(Vec::new())).await.is_err() {
                        break;
                    }
                }
            }
        }
    });

    // Receive incoming frames with 35 s heartbeat watchdog & per-connection anti-flood rate guard
    let mut rate_guard = WsConnRateGuard::new();
    loop {
        let next_msg = tokio::time::timeout(WS_RX_WATCHDOG_TIMEOUT, ws_receiver.next()).await;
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
        let evicted = hub.evict_user_from_all_calls(&user_id).await;
        broadcast_evicted_call_rooms(&db, &hub, &user_id, evicted).await;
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

async fn broadcast_evicted_call_rooms(
    db: &ServerDb,
    hub: &WsHub,
    user_id: &str,
    evicted: Vec<EvictedCallRoom>,
) {
    for item in evicted {
        let members = db.list_participant_ids(&item.conversacion_id).await;
        hub.broadcast_to_users(
            &members,
            Some(user_id),
            &WsPacket::CallHangup {
                call_id: item.call_id,
                conversacion_id: item.conversacion_id.clone(),
                user_id: user_id.to_owned(),
            },
        )
        .await;
        if let Some((author_id, duration_secs, peak_users)) = item.ended_call_log {
            finalize_and_broadcast_call_log(
                db,
                hub,
                &item.conversacion_id,
                &author_id,
                duration_secs,
                peak_users,
            )
            .await;
        }
    }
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
            match hub
                .upsert_call_invite(
                    &conversacion_id,
                    &call_id,
                    &caller.id,
                    &caller.nombre,
                    caller.url_foto_perfil,
                    with_video,
                    safe_mode,
                )
                .await
            {
                CallInviteOutcome::JoinedExistingRoom { existing_invite } => {
                    // Simultaneous calling glare OR joining an ongoing group call:
                    // redirect this caller directly into the authoritative live `call_id`!
                    hub.send_to_user(actor_id, &existing_invite).await;
                }
                CallInviteOutcome::CreatedOrRefreshed {
                    invite,
                    skip_rejected,
                } => {
                    let members = db.list_participant_ids(&conversacion_id).await;
                    let recipients: Vec<String> = members
                        .into_iter()
                        .filter(|uid| !skip_rejected.contains(uid))
                        .collect();
                    hub.broadcast_to_users(&recipients, Some(actor_id), &invite)
                        .await;
                }
            }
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
            hub.record_call_accept(&conversacion_id, &call_id, actor_id)
                .await;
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
            hub.record_call_reject(&conversacion_id, &call_id, actor_id)
                .await;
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
            if call_id.len() > 80 {
                return;
            }
            // Fresh-boot / Idle orphan room sweep (`conversacion_id == "*"` or empty):
            // immediately evicts this user from any orphaned room left behind by a previous app crash
            // even BEFORE the dead TCP socket finishes timing out!
            if conversacion_id == "*" || conversacion_id.is_empty() {
                let evicted = hub.evict_user_from_all_calls(actor_id).await;
                broadcast_evicted_call_rooms(db, hub, actor_id, evicted).await;
                return;
            }
            if !db.is_participant(&conversacion_id, actor_id).await {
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
            if !call_id.is_empty() {
                hub.record_call_accept(&conversacion_id, &call_id, actor_id)
                    .await;
            } else {
                hub.record_call_join(&conversacion_id, actor_id).await;
            }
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
