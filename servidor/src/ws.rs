//! Ultra-lightweight WebSocket hub for real-time chat push, presence, authoritative
//! single-call-per-conversation rooms, direct P2P UDP/X25519 signaling, and automatic
//! zero-knowledge E2EE binary audio relay fallback for Symmetric NAT / CGNAT peers.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, RwLock};
use tracing::{debug, warn};

use crate::db::ServerDb;
use crate::models::{ActiveCallRoomDto, CallParticipantSummaryDto, WsPacket};
use crate::security::{is_valid_hex_64, MAX_WS_PAYLOAD_BYTES};

/// Magic byte identifying Echo zero-knowledge E2EE binary call-relay frames.
pub const E2EE_RELAY_MAGIC: u8 = 0xEC;
/// Kind byte identifying an E2EE peer media datagram forwarded between verified room peers.
pub const E2EE_RELAY_KIND_MEDIA: u8 = 0x01;

/// Bounded per-connection outgoing queue size (prevents slow-loris / OOM DoS by hostile clients).
const WS_OUTBOUND_CHANNEL_CAP: usize = 512;
/// Queue slots strictly reserved for critical JSON signaling/chat frames (binary relay yields first).
const WS_BINARY_RESERVED_HEADROOM: usize = 64;
/// Maximum simultaneous WebSocket connections allowed per authenticated user.
const MAX_WS_CONNS_PER_USER: usize = 8;
/// Maximum incoming JSON WebSocket frames permitted per second per connection.
const MAX_WS_FRAMES_PER_SEC: usize = 60;
/// Maximum incoming binary E2EE relay frames permitted per second per connection.
const MAX_WS_RELAY_FRAMES_PER_SEC: usize = 420;
/// Maximum binary E2EE relay frame size in bytes (audio ADPCM + header + AEAD fits in ~350 B).
const MAX_WS_RELAY_PAYLOAD_BYTES: usize = 2_048;
/// Maximum sensitive call-invite / moderation frames permitted per 10 seconds per connection.
const MAX_WS_MOD_FRAMES_PER_10S: usize = 40;
/// Periodic native WebSocket Ping sent by server to detect dead TCP sockets rapidly behind proxies.
const WS_SERVER_PING_INTERVAL: Duration = Duration::from_secs(15);
/// Disconnect a silent/crashed WebSocket after 35 s of zero incoming traffic (clients ping every 12 s).
const WS_RX_WATCHDOG_TIMEOUT: Duration = Duration::from_secs(35);
/// Maximum lifetime of an unanswered solo ringing room without invite heartbeat refreshes.
const SOLO_RING_STALE_TIMEOUT: Duration = Duration::from_secs(65);
/// Maximum idle lifetime of a 1-participant waiting room before stale reclamation (client auto-leaves at 180 s).
const SOLO_WAITING_STALE_TIMEOUT: Duration = Duration::from_secs(240);
/// Window during which a newly connecting user receives pending ringing invites automatically.
const PENDING_INVITE_DELIVERY_WINDOW: Duration = Duration::from_secs(50);

/// Outbound WebSocket frame sent through a user's bounded channel.
#[derive(Debug, Clone)]
pub enum WsOutFrame {
    Text(String),
    Binary(Vec<u8>),
}

type ClientTx = mpsc::Sender<WsOutFrame>;

struct ActiveCallRoom {
    call_id: String,
    conversacion_id: String,
    participants: HashMap<String, CallParticipantSummaryDto>,
    rejected_by: HashSet<String>,
    /// Authoritative 10-second per-target kick cooldown (`target_user_id -> expiry`) so a kicked
    /// participant who rejoins cannot be immediately re-kicked until 10 s have elapsed.
    kick_cooldowns: HashMap<String, Instant>,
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

    fn to_dto(&self) -> ActiveCallRoomDto {
        let mut participants: Vec<CallParticipantSummaryDto> =
            self.participants.values().cloned().collect();
        participants.sort_by(|a, b| a.user_id.cmp(&b.user_id));
        ActiveCallRoomDto {
            call_id: self.call_id.clone(),
            conversacion_id: self.conversacion_id.clone(),
            initiator_id: self.initiator_id.clone(),
            with_video: self.with_video,
            audio_mode: self.audio_mode.clone(),
            participants,
        }
    }

    fn is_stale(&self) -> bool {
        if self.participants.is_empty() || self.call_id.is_empty() {
            return true;
        }
        if self.participants.len() >= 2 {
            return false;
        }
        if self.started_multi_at.is_some() {
            self.last_activity.elapsed() >= SOLO_WAITING_STALE_TIMEOUT
        } else {
            self.last_activity.elapsed() >= SOLO_RING_STALE_TIMEOUT
        }
    }
}

/// Outcome of processing a `CallInvite` against the authoritative server call-room table.
#[derive(Debug, Clone)]
pub enum CallInviteOutcome {
    /// Caller created a fresh call room or refreshed their own active solo ringing room.
    CreatedOrRefreshed {
        invite: WsPacket,
        room: ActiveCallRoomDto,
        skip_rejected: HashSet<String>,
    },
    /// Another connected peer already owns a live call room in this conversation
    /// (simultaneous calling glare, late rejoin, or clicking Call while a call is ongoing).
    /// Server atomically converged the caller into the existing authoritative `call_id`!
    JoinedExistingRoom {
        room: ActiveCallRoomDto,
        newly_added: bool,
    },
}

/// Result of removing one participant from a room (hangup, kick, timeout, disconnect, or switch).
#[derive(Debug, Clone)]
pub struct LeaveRoomOutcome {
    pub conversacion_id: String,
    pub call_id: String,
    /// `Some(room)` while `>= 1` participant remains in the call; `None` once the last peer leaves.
    pub remaining_room: Option<ActiveCallRoomDto>,
    /// Populated exactly once when an established (`peak >= 2`) call finishes (`participants == 0`).
    pub ended_call_log: Option<(String, u64, usize)>,
}

/// Backward-compatible alias used for multi-room eviction sweeps.
pub type EvictedCallRoom = LeaveRoomOutcome;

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

    /// Returns snapshots of all live active call rooms across `conv_ids` (at most 1 per conversation).
    pub async fn active_calls_for_conversations(&self, conv_ids: &[String]) -> Vec<ActiveCallRoomDto> {
        let rooms = self.call_rooms.read().await;
        let conns = self.connections.read().await;
        let mut active = Vec::new();
        for cid in conv_ids {
            let Some(room) = rooms.get(cid) else {
                continue;
            };
            if room.is_stale() {
                continue;
            }
            let has_connected_member = room.participants.keys().any(|pid| conns.contains_key(pid));
            if has_connected_member {
                active.push(room.to_dto());
            }
        }
        active
    }

    /// Returns the authoritative room snapshot for a single conversation, if live.
    pub async fn room_snapshot(&self, conv_id: &str) -> Option<ActiveCallRoomDto> {
        let rooms = self.call_rooms.read().await;
        let room = rooms.get(conv_id)?;
        if room.is_stale() {
            return None;
        }
        Some(room.to_dto())
    }

    /// Authoritatively enforces a 10-second cooldown per kicked `target_user_id` inside `conv_id`'s
    /// active call room. Returns `Ok(())` and arms the 10 s timer if allowed, or `Err(rem_secs)` if
    /// the target was kicked less than 10 seconds ago.
    pub async fn try_acquire_kick_cooldown(
        &self,
        conv_id: &str,
        target_user_id: &str,
    ) -> Result<(), u64> {
        const KICK_COOLDOWN: Duration = Duration::from_secs(10);
        let mut rooms = self.call_rooms.write().await;
        let Some(room) = rooms.get_mut(conv_id) else {
            return Ok(());
        };
        let now = Instant::now();
        room.kick_cooldowns.retain(|_, exp| *exp > now);
        if let Some(&expiry) = room.kick_cooldowns.get(target_user_id) {
            let rem_ms = expiry.saturating_duration_since(now).as_millis();
            #[allow(clippy::cast_possible_truncation)]
            let rem_secs = ((rem_ms + 999) / 1000).max(1) as u64;
            return Err(rem_secs);
        }
        room.kick_cooldowns
            .insert(target_user_id.to_owned(), now + KICK_COOLDOWN);
        Ok(())
    }

    /// Creates or refreshes a ringing call room, OR atomically merges the caller into the single
    /// authoritative live room for `conv_id` so **two separate calls can NEVER exist in one conversation**.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_call_invite(
        &self,
        conv_id: &str,
        call_id: &str,
        caller_id: &str,
        caller_name: &str,
        caller_handle: &str,
        caller_avatar: Option<String>,
        with_video: bool,
        audio_mode: &str,
    ) -> CallInviteOutcome {
        let now = Instant::now();
        let caller_summary = CallParticipantSummaryDto {
            user_id: caller_id.to_owned(),
            nombre: caller_name.to_owned(),
            id_publico: caller_handle.to_owned(),
            url_foto_perfil: caller_avatar.clone(),
        };

        let mut rooms = self.call_rooms.write().await;
        let conns = self.connections.read().await;

        if let Some(existing) = rooms.get_mut(conv_id) {
            let other_connected = existing
                .participants
                .keys()
                .any(|pid| pid != caller_id && conns.contains_key(pid));

            if other_connected && !existing.is_stale() {
                // Single-call invariant: NEVER split into a second call! Merge caller right into `existing`.
                existing.rejected_by.remove(caller_id);
                let newly_added = existing
                    .participants
                    .insert(caller_id.to_owned(), caller_summary)
                    .is_none();
                existing.last_activity = now;
                existing.peak_participants = existing
                    .peak_participants
                    .max(existing.participants.len());
                if existing.participants.len() >= 2 && existing.started_multi_at.is_none() {
                    existing.started_multi_at = Some(now);
                }
                return CallInviteOutcome::JoinedExistingRoom {
                    room: existing.to_dto(),
                    newly_added,
                };
            }

            // Refresh in-place if the same solo caller is sending their 3 s ringing heartbeat
            if existing.call_id == call_id
                && existing.participants.contains_key(caller_id)
                && existing.participants.len() == 1
            {
                existing
                    .participants
                    .insert(caller_id.to_owned(), caller_summary);
                existing.initiator_id = caller_id.to_owned();
                existing.initiator_name = caller_name.to_owned();
                existing.initiator_avatar = caller_avatar;
                existing.with_video = with_video;
                existing.audio_mode = audio_mode.to_owned();
                existing.last_activity = now;
                return CallInviteOutcome::CreatedOrRefreshed {
                    invite: existing.build_invite_packet(),
                    room: existing.to_dto(),
                    skip_rejected: existing.rejected_by.clone(),
                };
            }
        }

        // Start a brand-new authoritative call room (evicting any stale/orphaned solo room)
        let mut participants = HashMap::new();
        participants.insert(caller_id.to_owned(), caller_summary);
        let room = ActiveCallRoom {
            call_id: call_id.to_owned(),
            conversacion_id: conv_id.to_owned(),
            participants,
            rejected_by: HashSet::new(),
            kick_cooldowns: HashMap::new(),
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
        let dto = room.to_dto();
        rooms.insert(conv_id.to_owned(), room);
        CallInviteOutcome::CreatedOrRefreshed {
            invite,
            room: dto,
            skip_rejected: HashSet::new(),
        }
    }

    /// Atomically joins `joiner` into the single existing live call room for `conv_id`
    /// (converging onto `existing.call_id` regardless of any stale/empty `requested_call_id`).
    ///
    /// Returns `None` if no live call room currently exists in `conv_id`.
    pub async fn join_existing_call(
        &self,
        conv_id: &str,
        joiner: CallParticipantSummaryDto,
    ) -> Option<ActiveCallRoomDto> {
        let now = Instant::now();
        let mut rooms = self.call_rooms.write().await;
        let room = rooms.get_mut(conv_id)?;
        if room.is_stale() {
            rooms.remove(conv_id);
            return None;
        }
        room.rejected_by.remove(&joiner.user_id);
        room.participants.insert(joiner.user_id.clone(), joiner);
        room.last_activity = now;
        room.peak_participants = room.peak_participants.max(room.participants.len());
        if room.participants.len() >= 2 && room.started_multi_at.is_none() {
            room.started_multi_at = Some(now);
        }
        Some(room.to_dto())
    }

    /// Returns all currently active **ringing** `CallInvite` packets for `user_id` across `conv_ids`
    /// (rooms still awaiting first answer), so opening Echo or reconnecting mid-ring never misses a ring.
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
                || room.started_multi_at.is_some()
                || room.participants.contains_key(user_id)
                || room.rejected_by.contains(user_id)
                || room.last_activity.elapsed() >= PENDING_INVITE_DELIVERY_WINDOW
            {
                continue;
            }
            let has_connected_caller = room
                .participants
                .keys()
                .any(|pid| pid != user_id && conns.contains_key(pid));
            if has_connected_caller {
                pending.push(room.build_invite_packet());
            }
        }
        pending
    }

    /// Records that `user_id` joined a call inside `conv_id` (used primarily by unit tests & fallback helpers).
    pub async fn record_call_join(&self, conv_id: &str, user_id: &str) {
        self.record_call_accept(
            conv_id,
            "",
            CallParticipantSummaryDto {
                user_id: user_id.to_owned(),
                nombre: user_id.to_owned(),
                id_publico: user_id.to_owned(),
                url_foto_perfil: None,
            },
        )
        .await;
    }

    /// Records that `participant` accepted or joined a call inside `conv_id`, creating the room
    /// only if none exists yet and ALWAYS converging onto the existing `call_id` when a live room exists.
    pub async fn record_call_accept(
        &self,
        conv_id: &str,
        call_id: &str,
        participant: CallParticipantSummaryDto,
    ) -> ActiveCallRoomDto {
        let now = Instant::now();
        let uid = participant.user_id.clone();
        let mut rooms = self.call_rooms.write().await;
        let room = rooms
            .entry(conv_id.to_owned())
            .or_insert_with(|| ActiveCallRoom {
                call_id: if call_id.is_empty() {
                    format!("call_{conv_id}")
                } else {
                    call_id.to_owned()
                },
                conversacion_id: conv_id.to_owned(),
                participants: HashMap::new(),
                rejected_by: HashSet::new(),
                kick_cooldowns: HashMap::new(),
                started_multi_at: None,
                peak_participants: 0,
                initiator_id: uid.clone(),
                initiator_name: participant.nombre.clone(),
                initiator_avatar: participant.url_foto_perfil.clone(),
                with_video: false,
                audio_mode: "2D".to_owned(),
                last_activity: now,
            });
        if room.call_id.is_empty() && !call_id.is_empty() {
            room.call_id = call_id.to_owned();
        }
        room.rejected_by.remove(&uid);
        room.participants.insert(uid, participant);
        room.last_activity = now;
        room.peak_participants = room.peak_participants.max(room.participants.len());
        if room.participants.len() >= 2 && room.started_multi_at.is_none() {
            room.started_multi_at = Some(now);
        }
        room.to_dto()
    }

    /// Marks `user_id` as having explicitly rejected `call_id` so subsequent 3 s ringing heartbeats
    /// for the same `call_id` do not re-ring them, while returning the live room snapshot so their
    /// UI still shows the green `"Unirse"` button as long as the call remains active.
    pub async fn record_call_reject(
        &self,
        conv_id: &str,
        call_id: &str,
        user_id: &str,
    ) -> Option<ActiveCallRoomDto> {
        let mut rooms = self.call_rooms.write().await;
        let room = rooms.get_mut(conv_id)?;
        if room.is_stale() {
            rooms.remove(conv_id);
            return None;
        }
        if room.call_id == call_id || call_id.is_empty() {
            room.rejected_by.insert(user_id.to_owned());
        }
        Some(room.to_dto())
    }

    /// Validates that `actor_id` belongs to the authoritative active room `(conv_id, call_id)`
    /// and refreshes room activity WITHOUT resurrecting dead rooms.
    pub async fn touch_active_participant(
        &self,
        conv_id: &str,
        call_id: &str,
        actor_id: &str,
    ) -> bool {
        let mut rooms = self.call_rooms.write().await;
        let Some(room) = rooms.get_mut(conv_id) else {
            return false;
        };
        if !call_id.is_empty() && room.call_id != call_id {
            return false;
        }
        if !room.participants.contains_key(actor_id) {
            return false;
        }
        room.last_activity = Instant::now();
        true
    }

    /// Zero-Trust verification for both `P2pOffer` and binary E2EE relay frames:
    /// both `from_user_id` and `to_user_id` must currently be active participants in the SAME `call_id`.
    pub async fn are_peers_in_same_call(
        &self,
        conv_id: Option<&str>,
        call_id: &str,
        from_user_id: &str,
        to_user_id: &str,
    ) -> bool {
        if call_id.is_empty() || from_user_id == to_user_id {
            return false;
        }
        let rooms = self.call_rooms.read().await;
        if let Some(cid) = conv_id {
            return rooms.get(cid).is_some_and(|r| {
                r.call_id == call_id
                    && r.participants.contains_key(from_user_id)
                    && r.participants.contains_key(to_user_id)
            });
        }
        rooms.values().any(|r| {
            r.call_id == call_id
                && r.participants.contains_key(from_user_id)
                && r.participants.contains_key(to_user_id)
        })
    }

    fn remove_user_from_room_locked(
        rooms: &mut HashMap<String, ActiveCallRoom>,
        conv_id: &str,
        user_id: &str,
    ) -> Option<LeaveRoomOutcome> {
        let room = rooms.get_mut(conv_id)?;
        room.participants.remove(user_id)?;
        let call_id = room.call_id.clone();

        if room.participants.is_empty() {
            // Last participant left: terminate the room cleanly and emit CALL_LOG if peak >= 2!
            let finished = rooms.remove(conv_id)?;
            let ended_call_log = finished.started_multi_at.map(|started| {
                let dur_secs = started.elapsed().as_secs().max(1);
                let peak = finished.peak_participants.max(2);
                let author = if finished.initiator_id.is_empty() {
                    user_id.to_owned()
                } else {
                    finished.initiator_id
                };
                (author, dur_secs, peak)
            });
            return Some(LeaveRoomOutcome {
                conversacion_id: conv_id.to_owned(),
                call_id,
                remaining_room: None,
                ended_call_log,
            });
        }

        // At least 1 participant remains (works identically for groups AND 1-to-1 DMs!):
        // KEEP THE CALL ROOM ALIVE so the remaining peer is NOT cut off and anyone who left/rejected/
        // got kicked can immediately click the unified green "Unirse" button!
        if room.initiator_id == user_id {
            if let Some(next_host) = room.participants.values().min_by(|a, b| a.user_id.cmp(&b.user_id)) {
                room.initiator_id = next_host.user_id.clone();
                room.initiator_name = next_host.nombre.clone();
                room.initiator_avatar = next_host.url_foto_perfil.clone();
            }
        }
        room.last_activity = Instant::now();
        let remaining_room = Some(room.to_dto());

        Some(LeaveRoomOutcome {
            conversacion_id: conv_id.to_owned(),
            call_id,
            remaining_room,
            ended_call_log: None,
        })
    }

    /// Records that `user_id` left a call in `conv_id`.
    /// Keeps the room alive while `>= 1` participant remains; only destroys the room and emits
    /// `ended_call_log` once the LAST participant leaves (`participants == 0`).
    pub async fn record_call_leave(
        &self,
        conv_id: &str,
        user_id: &str,
    ) -> Option<LeaveRoomOutcome> {
        let mut rooms = self.call_rooms.write().await;
        Self::remove_user_from_room_locked(&mut rooms, conv_id, user_id)
    }

    /// Atomically evicts `user_id` from EVERY active call room they belong to (used on crash/disconnect
    /// AND when a freshly-booted idle client sweeps any orphaned rooms left by a previous crash).
    pub async fn evict_user_from_all_calls(&self, user_id: &str) -> Vec<EvictedCallRoom> {
        self.evict_user_from_calls_filtered(user_id, None).await
    }

    /// Atomically evicts `user_id` from any active call room OTHER than `keep_conv_id`
    /// so a single user can NEVER occupy two calls simultaneously.
    pub async fn evict_user_from_other_calls(
        &self,
        user_id: &str,
        keep_conv_id: &str,
    ) -> Vec<EvictedCallRoom> {
        self.evict_user_from_calls_filtered(user_id, Some(keep_conv_id))
            .await
    }

    async fn evict_user_from_calls_filtered(
        &self,
        user_id: &str,
        except_conv_id: Option<&str>,
    ) -> Vec<EvictedCallRoom> {
        let mut rooms = self.call_rooms.write().await;
        let affected_convs: Vec<String> = rooms
            .iter()
            .filter(|(cid, r)| {
                except_conv_id != Some(cid.as_str()) && r.participants.contains_key(user_id)
            })
            .map(|(cid, _)| cid.clone())
            .collect();
        let mut evicted = Vec::with_capacity(affected_convs.len());
        for cid in affected_convs {
            if let Some(outcome) = Self::remove_user_from_room_locked(&mut rooms, &cid, user_id) {
                evicted.push(outcome);
            }
        }
        evicted
    }

    /// Sends a serialized JSON [`WsPacket`] to all active devices of a single `user_id`.
    pub async fn send_to_user(&self, user_id: &str, packet: &WsPacket) {
        let Ok(json) = serde_json::to_string(packet) else {
            return;
        };
        let map = self.connections.read().await;
        if let Some(list) = map.get(user_id) {
            for (_, tx) in list {
                let _ = tx.try_send(WsOutFrame::Text(json.clone()));
            }
        }
    }

    /// Forwards an opaque zero-knowledge E2EE binary media relay frame to `user_id`,
    /// yielding automatically if the recipient's outbound queue is near capacity so critical
    /// JSON signaling and chat frames are NEVER dropped.
    pub async fn send_binary_to_user(&self, user_id: &str, payload: Vec<u8>) {
        let map = self.connections.read().await;
        if let Some(list) = map.get(user_id) {
            for (_, tx) in list {
                if tx.capacity() > WS_BINARY_RESERVED_HEADROOM {
                    let _ = tx.try_send(WsOutFrame::Binary(payload.clone()));
                }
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
                    let _ = tx.try_send(WsOutFrame::Text(json.clone()));
                }
            }
        }
    }
}

/// Parses an incoming zero-knowledge E2EE binary relay frame:
/// `[0xEC, 0x01, to_uid_len: u8, to_uid..., call_id_len: u8, call_id..., e2ee_payload...]`
pub fn parse_e2ee_relay_frame(data: &[u8]) -> Option<(&str, &str, &[u8])> {
    if data.len() > MAX_WS_RELAY_PAYLOAD_BYTES || data.len() < 4 + 29 {
        return None;
    }
    if data[0] != E2EE_RELAY_MAGIC || data[1] != E2EE_RELAY_KIND_MEDIA {
        return None;
    }
    let to_len = usize::from(data[2]);
    if to_len == 0 || to_len > 64 || 3 + to_len + 1 >= data.len() {
        return None;
    }
    let to_uid = std::str::from_utf8(&data[3..3 + to_len]).ok()?;
    let call_len_idx = 3 + to_len;
    let call_len = usize::from(data[call_len_idx]);
    let payload_off = call_len_idx + 1 + call_len;
    if call_len == 0 || call_len > 80 || payload_off + 29 > data.len() {
        return None;
    }
    let call_id = std::str::from_utf8(&data[call_len_idx + 1..payload_off]).ok()?;
    let e2ee_payload = &data[payload_off..];
    Some((to_uid, call_id, e2ee_payload))
}

/// Encodes an outbound zero-knowledge E2EE binary relay frame stamped with the server-verified `from_user_id`.
pub fn build_e2ee_relay_frame(
    peer_user_id: &str,
    call_id: &str,
    e2ee_payload: &[u8],
) -> Option<Vec<u8>> {
    let peer_bytes = peer_user_id.as_bytes();
    let call_bytes = call_id.as_bytes();
    let peer_len = u8::try_from(peer_bytes.len()).ok()?;
    let call_len = u8::try_from(call_bytes.len()).ok()?;
    if peer_len == 0 || peer_len > 64 || call_len == 0 || call_len > 80 || e2ee_payload.len() < 29 {
        return None;
    }
    let total = 4 + peer_bytes.len() + call_bytes.len() + e2ee_payload.len();
    if total > MAX_WS_RELAY_PAYLOAD_BYTES {
        return None;
    }
    let mut out = Vec::with_capacity(total);
    out.push(E2EE_RELAY_MAGIC);
    out.push(E2EE_RELAY_KIND_MEDIA);
    out.push(peer_len);
    out.extend_from_slice(peer_bytes);
    out.push(call_len);
    out.extend_from_slice(call_bytes);
    out.extend_from_slice(e2ee_payload);
    Some(out)
}

struct WsConnRateGuard {
    frames_1s: VecDeque<Instant>,
    relay_frames_1s: VecDeque<Instant>,
    sensitive_10s: VecDeque<Instant>,
}

impl WsConnRateGuard {
    fn new() -> Self {
        Self {
            frames_1s: VecDeque::with_capacity(MAX_WS_FRAMES_PER_SEC + 1),
            relay_frames_1s: VecDeque::with_capacity(MAX_WS_RELAY_FRAMES_PER_SEC + 1),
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

    fn allow_relay_frame(&mut self) -> bool {
        let now = Instant::now();
        while let Some(&front) = self.relay_frames_1s.front() {
            if now.saturating_duration_since(front) >= Duration::from_secs(1) {
                self.relay_frames_1s.pop_front();
            } else {
                break;
            }
        }
        if self.relay_frames_1s.len() >= MAX_WS_RELAY_FRAMES_PER_SEC {
            return false;
        }
        self.relay_frames_1s.push_back(now);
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

    let (tx, mut rx) = mpsc::channel::<WsOutFrame>(WS_OUTBOUND_CHANNEL_CAP);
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

    // Immediately push authoritative active call rooms AND any live ringing CallInvite for this user's
    // conversations so joining, rejoining, or reconnecting mid-call is 100% consistent!
    let user_conv_ids = db.list_user_conversation_ids(&user_id).await;
    let active_rooms = hub.active_calls_for_conversations(&user_conv_ids).await;
    for room in active_rooms {
        let conv_id = room.conversacion_id.clone();
        hub.send_to_user(
            &user_id,
            &WsPacket::CallRoomState {
                conversacion_id: conv_id,
                room: Some(room),
            },
        )
        .await;
    }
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
                maybe_frame = rx.recv() => {
                    let Some(frame) = maybe_frame else { break; };
                    let msg = match frame {
                        WsOutFrame::Text(payload) => Message::Text(payload),
                        WsOutFrame::Binary(bytes) => Message::Binary(bytes),
                    };
                    if ws_sender.send(msg).await.is_err() {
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
            Ok(Some(Ok(Message::Binary(bin)))) => {
                if bin.len() > MAX_WS_RELAY_PAYLOAD_BYTES || !rate_guard.allow_relay_frame() {
                    continue;
                }
                if let Some((to_uid, call_id, e2ee_payload)) = parse_e2ee_relay_frame(&bin) {
                    if hub
                        .are_peers_in_same_call(None, call_id, &user_id, to_uid)
                        .await
                    {
                        if let Some(forwarded) =
                            build_e2ee_relay_frame(&user_id, call_id, e2ee_payload)
                        {
                            hub.send_binary_to_user(to_uid, forwarded).await;
                        }
                    }
                }
            }
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) | Err(_) => break,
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

/// Broadcasts `CallHangup`, authoritative `CallRoomState`, and optional `CALL_LOG` for a list of
/// room evictions (used on WS disconnect, orphan sweep, call switching, or admin timeout).
pub async fn broadcast_evicted_call_rooms(
    db: &ServerDb,
    hub: &WsHub,
    user_id: &str,
    evicted: Vec<EvictedCallRoom>,
) {
    for item in evicted {
        broadcast_leave_outcome(db, hub, user_id, item).await;
    }
}

/// Broadcasts `CallHangup`, authoritative `CallRoomState`, and optional `CALL_LOG` for a single leave.
pub async fn broadcast_leave_outcome(
    db: &ServerDb,
    hub: &WsHub,
    user_id: &str,
    item: LeaveRoomOutcome,
) {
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
    hub.broadcast_to_users(
        &members,
        None,
        &WsPacket::CallRoomState {
            conversacion_id: item.conversacion_id.clone(),
            room: item.remaining_room,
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
            // Guarantee user is NEVER in two active calls simultaneously!
            let left_others = hub
                .evict_user_from_other_calls(actor_id, &conversacion_id)
                .await;
            if !left_others.is_empty() {
                broadcast_evicted_call_rooms(db, hub, actor_id, left_others).await;
            }
            let members = db.list_participant_ids(&conversacion_id).await;
            match hub
                .upsert_call_invite(
                    &conversacion_id,
                    &call_id,
                    &caller.id,
                    &caller.nombre,
                    &caller.id_publico,
                    caller.url_foto_perfil.clone(),
                    with_video,
                    safe_mode,
                )
                .await
            {
                CallInviteOutcome::JoinedExistingRoom { room, newly_added } => {
                    // Single-call invariant: a live room ALREADY exists in `conversacion_id`.
                    // Converge `actor_id` cleanly into `room.call_id` with the full participant roster!
                    if newly_added {
                        let verified = WsPacket::CallAccept {
                            call_id: room.call_id.clone(),
                            conversacion_id: conversacion_id.clone(),
                            user_id: caller.id,
                            user_name: caller.nombre,
                            user_handle: caller.id_publico,
                            user_avatar: caller.url_foto_perfil,
                        };
                        hub.broadcast_to_users(&members, Some(actor_id), &verified)
                            .await;
                    }
                    hub.broadcast_to_users(
                        &members,
                        None,
                        &WsPacket::CallRoomState {
                            conversacion_id,
                            room: Some(room),
                        },
                    )
                    .await;
                }
                CallInviteOutcome::CreatedOrRefreshed {
                    invite,
                    room,
                    skip_rejected,
                } => {
                    let recipients: Vec<String> = members
                        .iter()
                        .filter(|uid| !skip_rejected.contains(*uid))
                        .cloned()
                        .collect();
                    hub.broadcast_to_users(&recipients, Some(actor_id), &invite)
                        .await;
                    hub.broadcast_to_users(
                        &members,
                        None,
                        &WsPacket::CallRoomState {
                            conversacion_id,
                            room: Some(room),
                        },
                    )
                    .await;
                }
            }
        }
        WsPacket::CallJoin {
            conversacion_id, ..
        } => {
            if !rate_guard.allow_sensitive() || !db.is_participant(&conversacion_id, actor_id).await
            {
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
            let left_others = hub
                .evict_user_from_other_calls(actor_id, &conversacion_id)
                .await;
            if !left_others.is_empty() {
                broadcast_evicted_call_rooms(db, hub, actor_id, left_others).await;
            }
            let summary = CallParticipantSummaryDto {
                user_id: user.id.clone(),
                nombre: user.nombre.clone(),
                id_publico: user.id_publico.clone(),
                url_foto_perfil: user.url_foto_perfil.clone(),
            };
            let members = db.list_participant_ids(&conversacion_id).await;
            if let Some(room) = hub.join_existing_call(&conversacion_id, summary).await {
                let verified = WsPacket::CallAccept {
                    call_id: room.call_id.clone(),
                    conversacion_id: conversacion_id.clone(),
                    user_id: user.id,
                    user_name: user.nombre,
                    user_handle: user.id_publico,
                    user_avatar: user.url_foto_perfil,
                };
                hub.broadcast_to_users(&members, Some(actor_id), &verified)
                    .await;
                hub.broadcast_to_users(
                    &members,
                    None,
                    &WsPacket::CallRoomState {
                        conversacion_id,
                        room: Some(room),
                    },
                )
                .await;
            } else {
                // Call already ended just before user clicked "Unirse" -> inform joiner immediately!
                hub.send_to_user(
                    actor_id,
                    &WsPacket::CallRoomState {
                        conversacion_id,
                        room: None,
                    },
                )
                .await;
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
            let left_others = hub
                .evict_user_from_other_calls(actor_id, &conversacion_id)
                .await;
            if !left_others.is_empty() {
                broadcast_evicted_call_rooms(db, hub, actor_id, left_others).await;
            }
            let summary = CallParticipantSummaryDto {
                user_id: user.id.clone(),
                nombre: user.nombre.clone(),
                id_publico: user.id_publico.clone(),
                url_foto_perfil: user.url_foto_perfil.clone(),
            };
            let members = db.list_participant_ids(&conversacion_id).await;
            // Only join an existing active room (never resurrect an already-ended call on late Accept!)
            if let Some(room) = hub.join_existing_call(&conversacion_id, summary).await {
                let verified = WsPacket::CallAccept {
                    call_id: room.call_id.clone(),
                    conversacion_id: conversacion_id.clone(),
                    user_id: user.id,
                    user_name: user.nombre,
                    user_handle: user.id_publico,
                    user_avatar: user.url_foto_perfil,
                };
                hub.broadcast_to_users(&members, Some(actor_id), &verified)
                    .await;
                hub.broadcast_to_users(
                    &members,
                    None,
                    &WsPacket::CallRoomState {
                        conversacion_id,
                        room: Some(room),
                    },
                )
                .await;
            } else {
                hub.send_to_user(
                    actor_id,
                    &WsPacket::CallRoomState {
                        conversacion_id,
                        room: None,
                    },
                )
                .await;
            }
        }
        WsPacket::CallReject {
            call_id,
            conversacion_id,
            ..
        } => {
            if call_id.len() > 80 || !db.is_participant(&conversacion_id, actor_id).await {
                return;
            }
            let room_opt = hub
                .record_call_reject(&conversacion_id, &call_id, actor_id)
                .await;
            let members = db.list_participant_ids(&conversacion_id).await;
            let verified = WsPacket::CallReject {
                call_id,
                conversacion_id: conversacion_id.clone(),
                user_id: actor_id.to_owned(),
            };
            hub.broadcast_to_users(&members, Some(actor_id), &verified)
                .await;
            // Ensure rejecting user still sees the live room state ("Unirse") while the call stays active
            hub.send_to_user(
                actor_id,
                &WsPacket::CallRoomState {
                    conversacion_id,
                    room: room_opt,
                },
            )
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
            if let Some(outcome) = hub.record_call_leave(&conversacion_id, actor_id).await {
                broadcast_leave_outcome(db, hub, actor_id, outcome).await;
            } else {
                // User was not in the room; sync authoritative room state back to actor
                let room_opt = hub.room_snapshot(&conversacion_id).await;
                hub.send_to_user(
                    actor_id,
                    &WsPacket::CallRoomState {
                        conversacion_id,
                        room: room_opt,
                    },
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
            // Verify BOTH sender and target are members of the conversation & same active call room
            if call_id.len() > 80
                || public_addr.as_deref().is_some_and(|s| s.len() > 64)
                || local_addr.as_deref().is_some_and(|s| s.len() > 64)
                || !is_valid_hex_64(&x25519_pubkey_hex)
                || !db.is_participant(&conversacion_id, actor_id).await
                || !db.is_participant(&conversacion_id, &to_user_id).await
                || !hub
                    .are_peers_in_same_call(Some(&conversacion_id), &call_id, actor_id, &to_user_id)
                    .await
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
            if !hub
                .touch_active_participant(&conversacion_id, &call_id, actor_id)
                .await
            {
                return;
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
            if is_kick
                && hub
                    .try_acquire_kick_cooldown(&conversacion_id, &target_user_id)
                    .await
                    .is_err()
            {
                return;
            }
            let members = db.list_participant_ids(&conversacion_id).await;
            let verified = WsPacket::CallModeration {
                call_id,
                conversacion_id: conversacion_id.clone(),
                actor_id: actor_id.to_owned(),
                target_user_id: target_user_id.clone(),
                action,
                duration_secs: if is_kick { Some(10) } else { None },
                expira_en: None,
            };
            hub.broadcast_to_users(&members, None, &verified).await;
            if is_kick {
                if let Some(outcome) = hub.record_call_leave(&conversacion_id, &target_user_id).await
                {
                    broadcast_leave_outcome(db, hub, &target_user_id, outcome).await;
                }
            }
        }
        _ => {}
    }
}
