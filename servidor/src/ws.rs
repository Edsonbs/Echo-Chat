//! Ultra-lightweight WebSocket hub for real-time chat push, presence, call ringing,
//! and verified P2P UDP/X25519 signaling (zero media bytes ever touch the server).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, RwLock};
use tracing::{debug, warn};

use crate::db::ServerDb;
use crate::models::WsPacket;
use crate::security::MAX_WS_PAYLOAD_BYTES;

type ClientTx = mpsc::UnboundedSender<String>;

/// Concurrent registry of connected authenticated user WebSocket sessions.
#[derive(Default)]
pub struct WsHub {
    connections: RwLock<HashMap<String, Vec<(u64, ClientTx)>>>,
    next_conn_id: std::sync::atomic::AtomicU64,
}

impl WsHub {
    /// Registers a new WebSocket sender for `user_id` and returns its unique connection ID.
    pub async fn register(&self, user_id: &str, tx: ClientTx) -> u64 {
        let id = self
            .next_conn_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut map = self.connections.write().await;
        map.entry(user_id.to_owned()).or_default().push((id, tx));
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

    /// Sends a serialized [`WsPacket`] to all active devices of a single `user_id`.
    pub async fn send_to_user(&self, user_id: &str, packet: &WsPacket) {
        let Ok(json) = serde_json::to_string(packet) else {
            return;
        };
        let map = self.connections.read().await;
        if let Some(list) = map.get(user_id) {
            for (_, tx) in list {
                let _ = tx.send(json.clone());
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
                    let _ = tx.send(json.clone());
                }
            }
        }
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
                        if let Ok(user) = db.validate_session(&token) {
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

    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let conn_id = hub.register(&user_id, tx).await;
    let _ = db.set_user_online_presence(&user_id, true);
    let related_on = db.list_related_user_ids(&user_id);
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

    // Receive incoming frames with 65s heartbeat watchdog so abruptly closed apps go offline promptly
    loop {
        let next_msg = tokio::time::timeout(Duration::from_secs(65), ws_receiver.next()).await;
        match next_msg {
            Ok(Some(Ok(Message::Text(txt)))) => {
                if txt.len() > MAX_WS_PAYLOAD_BYTES {
                    warn!(user = %user_id, "Dropping oversized WebSocket payload");
                    break;
                }
                let Ok(packet) = serde_json::from_str::<WsPacket>(&txt) else {
                    continue;
                };
                process_client_ws_packet(&user_id, packet, &db, &hub).await;
            }
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) | Err(_) => break,
            Ok(Some(Ok(Message::Binary(_)))) => {}
        }
    }

    write_task.abort();
    let fully_offline = hub.unregister(&user_id, conn_id).await;
    if fully_offline {
        let _ = db.set_user_online_presence(&user_id, false);
        let related_off = db.list_related_user_ids(&user_id);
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

async fn process_client_ws_packet(
    actor_id: &str,
    packet: WsPacket,
    db: &ServerDb,
    hub: &WsHub,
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
            // Zero-Trust: verify actor is actually a participant of `conversacion_id` and not timed out
            if !db.is_participant(&conversacion_id, actor_id) {
                return;
            }
            if db
                .active_timeout_remaining_secs(&conversacion_id, actor_id)
                .is_some()
            {
                return;
            }
            let Ok(caller) = db.get_usuario(actor_id) else {
                return;
            };
            let members = db.list_participant_ids(&conversacion_id);
            let verified_invite = WsPacket::CallInvite {
                call_id,
                conversacion_id,
                caller_id: caller.id,
                caller_name: caller.nombre,
                caller_avatar: caller.url_foto_perfil,
                with_video,
                audio_mode,
            };
            hub.broadcast_to_users(&members, Some(actor_id), &verified_invite)
                .await;
        }
        WsPacket::CallAccept {
            call_id,
            conversacion_id,
            ..
        } => {
            if !db.is_participant(&conversacion_id, actor_id) {
                return;
            }
            if db
                .active_timeout_remaining_secs(&conversacion_id, actor_id)
                .is_some()
            {
                return;
            }
            let Ok(user) = db.get_usuario(actor_id) else {
                return;
            };
            let members = db.list_participant_ids(&conversacion_id);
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
            if !db.is_participant(&conversacion_id, actor_id) {
                return;
            }
            let members = db.list_participant_ids(&conversacion_id);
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
            if !db.is_participant(&conversacion_id, actor_id) {
                return;
            }
            let members = db.list_participant_ids(&conversacion_id);
            let verified = WsPacket::CallHangup {
                call_id,
                conversacion_id,
                user_id: actor_id.to_owned(),
            };
            hub.broadcast_to_users(&members, Some(actor_id), &verified)
                .await;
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
            // Verify BOTH sender and target are members of the conversation (or accepted friends)
            if !db.is_participant(&conversacion_id, actor_id)
                || !db.is_participant(&conversacion_id, &to_user_id)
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
            if !db.is_participant(&conversacion_id, actor_id) {
                return;
            }
            let members = db.list_participant_ids(&conversacion_id);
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
            if actor_id == target_user_id
                || !db.is_participant(&conversacion_id, actor_id)
                || !db.is_participant(&conversacion_id, &target_user_id)
            {
                return;
            }
            let allowed = match action.as_str() {
                // Any group participant may kick someone from the call (they can rejoin immediately).
                "kick" => true,
                // Admins and owners may mutually mute/unmute/deafen/undeafen participants in call.
                "mute" | "unmute" | "deafen" | "undeafen" => {
                    matches!(
                        db.get_group_role(&conversacion_id, actor_id).as_deref(),
                        Some("rol_owner" | "rol_admin")
                    )
                }
                // Persistent timeouts must go through the authenticated REST endpoints.
                _ => false,
            };
            if !allowed {
                return;
            }
            let members = db.list_participant_ids(&conversacion_id);
            let verified = WsPacket::CallModeration {
                call_id,
                conversacion_id,
                actor_id: actor_id.to_owned(),
                target_user_id,
                action,
                duration_secs: None,
                expira_en: None,
            };
            hub.broadcast_to_users(&members, None, &verified).await;
        }
        _ => {}
    }
}
