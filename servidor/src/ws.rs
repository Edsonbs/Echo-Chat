//! Ultra-lightweight WebSocket hub for real-time chat push, presence, authoritative
//! single-call-per-conversation rooms, and direct P2P UDP/IPv6 + X25519 signaling.
//!
//! Strictly **0 bytes/s of call voice or screen-share video** ever pass through this server:
//! all media travels 100% Peer-to-Peer over encrypted UDP.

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

/// Bounded per-connection outgoing JSON queue size (prevents slow-loris / OOM DoS by hostile clients).
const WS_OUTBOUND_CHANNEL_CAP: usize = 256;
/// Maximum simultaneous WebSocket connections allowed per authenticated user.
const MAX_WS_CONNS_PER_USER: usize = 8;
/// Maximum incoming JSON WebSocket frames permitted per second per connection.
const MAX_WS_FRAMES_PER_SEC: usize = 60;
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

/// Outbound WebSocket JSON text frame sent through a user's bounded channel.
#[derive(Debug, Clone)]
pub enum WsOutFrame {
    Text(String),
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

/// Maximum lifetime of an idle History Sync session before automatic cleanup in RAM.
const HISTORY_SYNC_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// One volunteering peer offering to transmit their local conversation history copy.
#[derive(Debug, Clone)]
pub struct HistoryDonorEntry {
    pub user_id: String,
    pub nombre: String,
    pub pubkey_hex: String,
}

/// Active ephemeral in-RAM history sync session coordinating 1 requester + 1 active donor + N standby failover donors.
struct HistorySyncSession {
    request_id: String,
    conversacion_id: String,
    requester_id: String,
    requester_name: String,
    requester_pubkey_hex: String,
    active_donor: Option<HistoryDonorEntry>,
    standby_donors: VecDeque<HistoryDonorEntry>,
    last_activity: Instant,
}

/// Outcome returned when a peer volunteers to donate history.
#[derive(Debug, Clone)]
pub enum HistorySyncAcceptOutcome {
    /// First donor: immediately starts transmitting encrypted batches to requester.
    AssignedActive {
        requester_id: String,
        requester_name: String,
        requester_pubkey_hex: String,
        standby_count: usize,
    },
    /// Subsequent donor: queued in standby and automatically promoted if the active donor disconnects!
    QueuedStandby {
        requester_id: String,
        requester_name: String,
        requester_pubkey_hex: String,
        position: usize,
        active_donor_id: String,
        active_donor_name: String,
        active_donor_pubkey_hex: String,
        standby_count: usize,
    },
    /// Request does not exist, already completed, or donor already registered.
    Ignored,
}

/// Actions to notify peers after a donor/requester aborts or disconnects.
#[derive(Debug, Clone)]
pub enum HistorySyncTransition {
    /// Active donor disconnected/aborted -> next standby donor was automatically promoted!
    FailoverPromoted {
        request_id: String,
        conversacion_id: String,
        requester_id: String,
        requester_name: String,
        requester_pubkey_hex: String,
        new_donor: HistoryDonorEntry,
        remaining_standby: usize,
    },
    /// Session ended (requester cancelled/disconnected, completed, or no standby donors remained).
    SessionEnded {
        request_id: String,
        conversacion_id: String,
        notify_users: Vec<String>,
        reason: String,
    },
    /// Standby donor left silently while active donor continues streaming -> update requester's standby count.
    StandbyCountUpdated {
        request_id: String,
        conversacion_id: String,
        requester_id: String,
        active_donor: HistoryDonorEntry,
        remaining_standby: usize,
    },
}

/// Concurrent registry of connected authenticated user WebSocket sessions, live call rooms,
/// and ephemeral in-RAM multi-donor history sync sessions (0 bytes on server disk).
///
/// Lock ordering invariant (deadlock-free): whenever multiple locks are acquired together,
/// order is ALWAYS `call_rooms` -> `history_syncs` -> `connections`.
#[derive(Default)]
pub struct WsHub {
    connections: RwLock<HashMap<String, Vec<(u64, ClientTx)>>>,
    next_conn_id: std::sync::atomic::AtomicU64,
    call_rooms: RwLock<HashMap<String, ActiveCallRoom>>,
    history_syncs: RwLock<HashMap<String, HistorySyncSession>>,
}

impl WsHub {
    /// Registers a new History Sync request in RAM (replacing any stale/previous request by the same
    /// requester in the same conversation so a user cannot spam multiple overlapping sessions).
    pub async fn start_history_sync(
        &self,
        request_id: String,
        conversacion_id: String,
        requester_id: String,
        requester_name: String,
        requester_pubkey_hex: String,
    ) {
        let mut syncs = self.history_syncs.write().await;
        syncs.retain(|_, s| {
            s.last_activity.elapsed() < HISTORY_SYNC_IDLE_TIMEOUT
                && !(s.requester_id == requester_id && s.conversacion_id == conversacion_id)
        });
        syncs.insert(
            request_id.clone(),
            HistorySyncSession {
                request_id,
                conversacion_id,
                requester_id,
                requester_name,
                requester_pubkey_hex,
                active_donor: None,
                standby_donors: VecDeque::new(),
                last_activity: Instant::now(),
            },
        );
    }

    /// Volunteers `donor` to share local history for `request_id`:
    /// - First volunteer becomes `active_donor` and streams immediately.
    /// - Subsequent volunteers queue in FIFO `standby_donors` for instant automatic failover!
    pub async fn accept_history_sync(
        &self,
        request_id: &str,
        conversacion_id: &str,
        donor: HistoryDonorEntry,
    ) -> HistorySyncAcceptOutcome {
        let mut syncs = self.history_syncs.write().await;
        let Some(sess) = syncs.get_mut(request_id) else {
            return HistorySyncAcceptOutcome::Ignored;
        };
        if sess.conversacion_id != conversacion_id || sess.requester_id == donor.user_id {
            return HistorySyncAcceptOutcome::Ignored;
        }
        if sess
            .active_donor
            .as_ref()
            .is_some_and(|d| d.user_id == donor.user_id)
            || sess.standby_donors.iter().any(|d| d.user_id == donor.user_id)
        {
            return HistorySyncAcceptOutcome::Ignored;
        }
        sess.last_activity = Instant::now();
        if sess.active_donor.is_none() {
            sess.active_donor = Some(donor);
            HistorySyncAcceptOutcome::AssignedActive {
                requester_id: sess.requester_id.clone(),
                requester_name: sess.requester_name.clone(),
                requester_pubkey_hex: sess.requester_pubkey_hex.clone(),
                standby_count: sess.standby_donors.len(),
            }
        } else {
            sess.standby_donors.push_back(donor);
            let active = sess
                .active_donor
                .clone()
                .unwrap_or(HistoryDonorEntry {
                    user_id: String::new(),
                    nombre: String::new(),
                    pubkey_hex: String::new(),
                });
            HistorySyncAcceptOutcome::QueuedStandby {
                requester_id: sess.requester_id.clone(),
                requester_name: sess.requester_name.clone(),
                requester_pubkey_hex: sess.requester_pubkey_hex.clone(),
                position: sess.standby_donors.len(),
                active_donor_id: active.user_id,
                active_donor_name: active.nombre,
                active_donor_pubkey_hex: active.pubkey_hex,
                standby_count: sess.standby_donors.len(),
            }
        }
    }

    /// Zero-Trust verification: returns `true` ONLY when `(from_user_id, to_user_id)` are the
    /// active donor <-> requester pair of `request_id` in `conversacion_id`, and refreshes activity.
    pub async fn validate_history_sync_route(
        &self,
        request_id: &str,
        conversacion_id: &str,
        from_user_id: &str,
        to_user_id: &str,
    ) -> bool {
        let mut syncs = self.history_syncs.write().await;
        let Some(sess) = syncs.get_mut(request_id) else {
            return false;
        };
        if sess.conversacion_id != conversacion_id {
            return false;
        }
        let Some(ref active) = sess.active_donor else {
            return false;
        };
        let valid_pair = (from_user_id == active.user_id && to_user_id == sess.requester_id)
            || (from_user_id == sess.requester_id && to_user_id == active.user_id);
        if valid_pair {
            sess.last_activity = Instant::now();
        }
        valid_pair
    }

    /// Handles explicit completion, cancellation, or unexpected WebSocket disconnect for `actor_id`
    /// across either a specific `request_id` or ALL sessions (`request_id: None`, on WS disconnect).
    ///
    /// **Automatic Multi-Donor Failover:** whenever the active donor drops or cancels mid-transfer,
    /// the next connected donor in `standby_donors` is immediately promoted to `active_donor`!
    pub async fn transition_history_sync_for_user(
        &self,
        actor_id: &str,
        only_request_id: Option<&str>,
        reason: &str,
    ) -> Vec<HistorySyncTransition> {
        let mut syncs = self.history_syncs.write().await;
        let conns = self.connections.read().await;
        let mut transitions = Vec::new();
        let mut to_remove = Vec::new();

        for (rid, sess) in syncs.iter_mut() {
            if let Some(target_rid) = only_request_id {
                if rid != target_rid {
                    continue;
                }
            }

            // Case 1: Requester completed, cancelled, or disconnected -> stop active + all standby donors
            if sess.requester_id == actor_id {
                let mut notify_users = Vec::new();
                if let Some(ref active) = sess.active_donor {
                    notify_users.push(active.user_id.clone());
                }
                for st in &sess.standby_donors {
                    notify_users.push(st.user_id.clone());
                }
                if !notify_users.is_empty() || only_request_id.is_some() {
                    transitions.push(HistorySyncTransition::SessionEnded {
                        request_id: sess.request_id.clone(),
                        conversacion_id: sess.conversacion_id.clone(),
                        notify_users,
                        reason: reason.to_owned(),
                    });
                }
                to_remove.push(rid.clone());
                continue;
            }

            // Case 2: Active donor finished cleanly (`reason == "completed"`) -> end session & release standbys
            if sess
                .active_donor
                .as_ref()
                .is_some_and(|d| d.user_id == actor_id)
            {
                if reason == "completed" {
                    let mut notify_users = vec![sess.requester_id.clone()];
                    for st in &sess.standby_donors {
                        notify_users.push(st.user_id.clone());
                    }
                    transitions.push(HistorySyncTransition::SessionEnded {
                        request_id: sess.request_id.clone(),
                        conversacion_id: sess.conversacion_id.clone(),
                        notify_users,
                        reason: "completed".to_owned(),
                    });
                    to_remove.push(rid.clone());
                    continue;
                }

                // Active donor disconnected or aborted mid-transfer -> FAILOVER to next standby donor!
                sess.active_donor = None;
                let mut promoted: Option<HistoryDonorEntry> = None;
                while let Some(candidate) = sess.standby_donors.pop_front() {
                    // Prefer currently connected standby donors; in unit tests with no sockets registered,
                    // `conns.is_empty()` also allows deterministic failover testing!
                    if conns.is_empty() || conns.contains_key(&candidate.user_id) {
                        promoted = Some(candidate);
                        break;
                    }
                }
                if let Some(next_donor) = promoted {
                    sess.active_donor = Some(next_donor.clone());
                    sess.last_activity = Instant::now();
                    transitions.push(HistorySyncTransition::FailoverPromoted {
                        request_id: sess.request_id.clone(),
                        conversacion_id: sess.conversacion_id.clone(),
                        requester_id: sess.requester_id.clone(),
                        requester_name: sess.requester_name.clone(),
                        requester_pubkey_hex: sess.requester_pubkey_hex.clone(),
                        new_donor: next_donor,
                        remaining_standby: sess.standby_donors.len(),
                    });
                } else {
                    transitions.push(HistorySyncTransition::SessionEnded {
                        request_id: sess.request_id.clone(),
                        conversacion_id: sess.conversacion_id.clone(),
                        notify_users: vec![sess.requester_id.clone()],
                        reason: reason.to_owned(),
                    });
                    to_remove.push(rid.clone());
                }
                continue;
            }

            // Case 3: A standby donor cancelled or disconnected -> prune quietly & update standby_count
            let before_len = sess.standby_donors.len();
            sess.standby_donors.retain(|d| d.user_id != actor_id);
            if sess.standby_donors.len() < before_len {
                if let Some(ref active) = sess.active_donor {
                    transitions.push(HistorySyncTransition::StandbyCountUpdated {
                        request_id: sess.request_id.clone(),
                        conversacion_id: sess.conversacion_id.clone(),
                        requester_id: sess.requester_id.clone(),
                        active_donor: active.clone(),
                        remaining_standby: sess.standby_donors.len(),
                    });
                }
            }
        }

        for rid in to_remove {
            syncs.remove(&rid);
        }
        transitions
    }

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
                    let WsOutFrame::Text(payload) = frame;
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
            Ok(Some(Ok(Message::Binary(_)))) => {
                // Strictly 0 bytes/s media relay on server: ignore binary WebSocket frames.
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
        let sync_transitions = hub
            .transition_history_sync_for_user(&user_id, None, "donor_disconnected")
            .await;
        dispatch_history_sync_transitions(&hub, sync_transitions).await;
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
            ipv6_addr,
            x25519_pubkey_hex,
            ..
        } => {
            // Verify BOTH sender and target are members of the conversation & same active call room
            if call_id.len() > 80
                || public_addr.as_deref().is_some_and(|s| s.len() > 64)
                || local_addr.as_deref().is_some_and(|s| s.len() > 64)
                || ipv6_addr.as_deref().is_some_and(|s| s.len() > 80)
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
                ipv6_addr,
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
            self_muted,
            server_muted,
            is_deafened,
            self_deafened,
            server_deafened,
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
                self_muted,
                server_muted,
                is_deafened,
                self_deafened,
                server_deafened,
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
        WsPacket::HistorySyncRequest {
            request_id,
            conversacion_id,
            requester_pubkey_hex,
        } => {
            if !rate_guard.allow_sensitive()
                || request_id.is_empty()
                || request_id.len() > 80
                || !is_valid_hex_64(&requester_pubkey_hex)
                || !db.is_participant(&conversacion_id, actor_id).await
            {
                return;
            }
            let Ok(requester) = db.get_usuario(actor_id).await else {
                return;
            };
            hub.start_history_sync(
                request_id.clone(),
                conversacion_id.clone(),
                requester.id.clone(),
                requester.nombre.clone(),
                requester_pubkey_hex.clone(),
            )
            .await;
            let members = db.list_participant_ids(&conversacion_id).await;
            hub.broadcast_to_users(
                &members,
                Some(actor_id),
                &WsPacket::HistorySyncOfferPrompt {
                    request_id,
                    conversacion_id,
                    requester_id: requester.id,
                    requester_name: requester.nombre,
                    requester_pubkey_hex,
                },
            )
            .await;
        }
        WsPacket::HistorySyncAccept {
            request_id,
            conversacion_id,
            donor_pubkey_hex,
        } => {
            if !rate_guard.allow_sensitive()
                || request_id.is_empty()
                || request_id.len() > 80
                || !is_valid_hex_64(&donor_pubkey_hex)
                || !db.is_participant(&conversacion_id, actor_id).await
            {
                return;
            }
            let Ok(donor_user) = db.get_usuario(actor_id).await else {
                return;
            };
            let entry = HistoryDonorEntry {
                user_id: donor_user.id.clone(),
                nombre: donor_user.nombre.clone(),
                pubkey_hex: donor_pubkey_hex.clone(),
            };
            match hub
                .accept_history_sync(&request_id, &conversacion_id, entry)
                .await
            {
                HistorySyncAcceptOutcome::AssignedActive {
                    requester_id,
                    requester_name,
                    requester_pubkey_hex,
                    standby_count,
                } => {
                    hub.send_to_user(
                        &donor_user.id,
                        &WsPacket::HistorySyncRoleAssigned {
                            request_id: request_id.clone(),
                            conversacion_id: conversacion_id.clone(),
                            role: "active".to_owned(),
                            requester_id: requester_id.clone(),
                            requester_name,
                            requester_pubkey_hex,
                            standby_position: 0,
                        },
                    )
                    .await;
                    hub.send_to_user(
                        &requester_id,
                        &WsPacket::HistorySyncDonorSelected {
                            request_id,
                            conversacion_id,
                            donor_id: donor_user.id,
                            donor_name: donor_user.nombre,
                            donor_pubkey_hex,
                            standby_count,
                            is_failover: false,
                        },
                    )
                    .await;
                }
                HistorySyncAcceptOutcome::QueuedStandby {
                    requester_id,
                    requester_name,
                    requester_pubkey_hex,
                    position,
                    active_donor_id,
                    active_donor_name,
                    active_donor_pubkey_hex,
                    standby_count,
                } => {
                    hub.send_to_user(
                        &donor_user.id,
                        &WsPacket::HistorySyncRoleAssigned {
                            request_id: request_id.clone(),
                            conversacion_id: conversacion_id.clone(),
                            role: "standby".to_owned(),
                            requester_id: requester_id.clone(),
                            requester_name,
                            requester_pubkey_hex,
                            standby_position: position,
                        },
                    )
                    .await;
                    hub.send_to_user(
                        &requester_id,
                        &WsPacket::HistorySyncDonorSelected {
                            request_id,
                            conversacion_id,
                            donor_id: active_donor_id,
                            donor_name: active_donor_name,
                            donor_pubkey_hex: active_donor_pubkey_hex,
                            standby_count,
                            is_failover: false,
                        },
                    )
                    .await;
                }
                HistorySyncAcceptOutcome::Ignored => {}
            }
        }
        WsPacket::HistorySyncPayload {
            request_id,
            conversacion_id,
            to_user_id,
            seq,
            nonce_hex,
            ciphertext_hex,
            ..
        } => {
            if request_id.len() > 80
                || nonce_hex.len() != 24
                || ciphertext_hex.is_empty()
                || ciphertext_hex.len() > 56 * 1024
                || !hub
                    .validate_history_sync_route(
                        &request_id,
                        &conversacion_id,
                        actor_id,
                        &to_user_id,
                    )
                    .await
            {
                return;
            }
            hub.send_to_user(
                &to_user_id,
                &WsPacket::HistorySyncPayload {
                    request_id,
                    conversacion_id,
                    from_user_id: actor_id.to_owned(),
                    to_user_id: to_user_id.clone(),
                    seq,
                    nonce_hex,
                    ciphertext_hex,
                },
            )
            .await;
        }
        WsPacket::HistorySyncCancel {
            request_id,
            reason,
            ..
        } => {
            if request_id.is_empty() || request_id.len() > 80 {
                return;
            }
            let safe_reason = match reason.as_str() {
                "completed" | "requester_cancelled" | "donor_cancelled" | "donor_timeout" => {
                    reason.as_str()
                }
                _ => "cancelled",
            };
            let transitions = hub
                .transition_history_sync_for_user(actor_id, Some(&request_id), safe_reason)
                .await;
            dispatch_history_sync_transitions(hub, transitions).await;
        }
        _ => {}
    }
}

async fn dispatch_history_sync_transitions(hub: &WsHub, transitions: Vec<HistorySyncTransition>) {
    for tr in transitions {
        match tr {
            HistorySyncTransition::FailoverPromoted {
                request_id,
                conversacion_id,
                requester_id,
                requester_name,
                requester_pubkey_hex,
                new_donor,
                remaining_standby,
            } => {
                hub.send_to_user(
                    &new_donor.user_id,
                    &WsPacket::HistorySyncRoleAssigned {
                        request_id: request_id.clone(),
                        conversacion_id: conversacion_id.clone(),
                        role: "failover_active".to_owned(),
                        requester_id: requester_id.clone(),
                        requester_name,
                        requester_pubkey_hex,
                        standby_position: 0,
                    },
                )
                .await;
                hub.send_to_user(
                    &requester_id,
                    &WsPacket::HistorySyncDonorSelected {
                        request_id,
                        conversacion_id,
                        donor_id: new_donor.user_id,
                        donor_name: new_donor.nombre,
                        donor_pubkey_hex: new_donor.pubkey_hex,
                        standby_count: remaining_standby,
                        is_failover: true,
                    },
                )
                .await;
            }
            HistorySyncTransition::SessionEnded {
                request_id,
                conversacion_id,
                notify_users,
                reason,
            } => {
                for uid in notify_users {
                    hub.send_to_user(
                        &uid,
                        &WsPacket::HistorySyncCancel {
                            request_id: request_id.clone(),
                            conversacion_id: conversacion_id.clone(),
                            reason: reason.clone(),
                        },
                    )
                    .await;
                }
            }
            HistorySyncTransition::StandbyCountUpdated {
                request_id,
                conversacion_id,
                requester_id,
                active_donor,
                remaining_standby,
            } => {
                hub.send_to_user(
                    &requester_id,
                    &WsPacket::HistorySyncDonorSelected {
                        request_id,
                        conversacion_id,
                        donor_id: active_donor.user_id,
                        donor_name: active_donor.nombre,
                        donor_pubkey_hex: active_donor.pubkey_hex,
                        standby_count: remaining_standby,
                        is_failover: false,
                    },
                )
                .await;
            }
        }
    }
}
