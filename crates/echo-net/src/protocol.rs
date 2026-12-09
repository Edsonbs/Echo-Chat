//! Shared JSON REST and WebSocket wire protocol matching `echo-server`.

use serde::{Deserialize, Serialize};

/// Status catalog entry (`ESTADOS`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EstadoDto {
    /// Primary key (`est_online`, `est_spatial`, etc.).
    pub id: String,
    /// Display name.
    pub nombre: String,
    /// Optional description.
    pub descripcion: Option<String>,
}

/// Authenticated or remote user profile (`USUARIOS`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsuarioDto {
    /// User primary key.
    pub id: String,
    /// Display name.
    pub nombre: String,
    /// Email address.
    pub correo: String,
    /// Account creation timestamp.
    pub fecha_creacion: String,
    /// Optional bio.
    pub descripcion: Option<String>,
    /// Presence state ID.
    pub estado_id: String,
    /// Presence state name.
    pub estado_nombre: String,
    /// Profile photo server path (`/api/v1/avatars/...`) or fallback hex color (`#6366F1`).
    pub url_foto_perfil: Option<String>,
    /// Public `@handle`.
    pub id_publico: String,
    /// Last seen timestamp.
    pub ultima_conexion: Option<String>,
}

/// Conversation summary (`CONVERSACION`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversacionDto {
    /// Conversation ID.
    pub id: String,
    /// Creation timestamp.
    pub fecha_creacion: String,
    /// Resolved title (group name or DM peer display name).
    pub titulo: String,
    /// Group photo/color or DM peer avatar.
    pub url_foto: Option<String>,
    /// Group owner ID (`None` for 1-on-1 DMs).
    pub id_propietario: Option<String>,
    /// Optional topic/description.
    pub descripcion: Option<String>,
    /// Participant count.
    pub total_participantes: usize,
    /// Latest message preview text.
    pub ultimo_mensaje_preview: Option<String>,
    /// Latest message ISO timestamp.
    pub ultima_actividad: Option<String>,
    /// Counterparty online status ID.
    pub estado_id: String,
    /// Dynamic unread incoming message count.
    pub mensajes_no_leidos: usize,
}

/// Participant entry with role (`PARTICIPANTES` + `PERMISOS_GRUPO`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParticipanteDto {
    /// User profile.
    pub usuario: UsuarioDto,
    /// Join date.
    pub fecha_union: String,
    /// Role ID (`rol_owner`, `rol_admin`, `rol_member`).
    pub rol_id: String,
    /// Role display name.
    pub rol_nombre: String,
    /// Last read message ID.
    pub id_ultimo_mensaje_leido: Option<String>,
}

/// Chat message (`MENSAJES`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MensajeDto {
    /// Message ID.
    pub id: String,
    /// Author user ID.
    pub id_autor: String,
    /// Author display name.
    pub autor_nombre: String,
    /// Author `@handle`.
    pub autor_id_publico: String,
    /// Conversation ID.
    pub id_conversacion: String,
    /// Message body or `ATTACHMENT|...` descriptor.
    pub contenido: String,
    /// Send ISO timestamp (`YYYY-MM-DD HH:MM:SS`).
    pub fecha_envio: String,
    /// Optional replied message ID.
    pub id_mensaje_respondido: Option<String>,
    /// Optional replied message author name.
    pub respuesta_autor_nombre: Option<String>,
    /// Optional replied message preview.
    pub respuesta_contenido_preview: Option<String>,
    /// Message type ID.
    pub id_tipo_mensaje: String,
    /// Message type label.
    pub tipo_mensaje_nombre: String,
    /// Extracted `#hashtags`.
    pub etiquetas_cluster: Vec<String>,
}

/// Accepted friend (`AMIGOS`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmigoDto {
    /// Friend profile.
    pub amigo: UsuarioDto,
    /// Friendship start date.
    pub fecha_inicio: String,
}

/// Pending incoming/outgoing friend request (`SOLICITUDES`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolicitudDto {
    /// Requester user ID.
    pub id_solicitante: String,
    /// Requester display name.
    pub nombre_solicitante: String,
    /// Requester `@handle`.
    pub id_publico_solicitante: String,
    /// Requester bio.
    pub descripcion_solicitante: Option<String>,
    /// Requester profile photo URL or color token.
    #[serde(default)]
    pub url_foto_solicitante: Option<String>,
    /// Target user ID.
    pub id_solicitado: String,
    /// Target display name.
    pub nombre_solicitado: String,
    /// Target `@handle`.
    pub id_publico_solicitado: String,
    /// Target profile photo URL or color token.
    #[serde(default)]
    pub url_foto_solicitado: Option<String>,
    /// Timestamp sent.
    pub fecha_envio: String,
}

/// Busy date block (`FECHAS_OCUPADAS`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FechaOcupadaDto {
    /// Block ID.
    pub id: String,
    /// Owner user ID.
    pub id_usuario: String,
    /// Owner display name.
    pub usuario_nombre: String,
    /// Start date/time.
    pub fecha_inicio: String,
    /// End date/time.
    pub fecha_fin: String,
    /// Optional reason.
    pub motivo: Option<String>,
}

/// Weekly recurring schedule (`HORARIOS_SEMANALES`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HorarioSemanalDto {
    /// Schedule ID.
    pub id: String,
    /// Owner user ID.
    pub id_usuario: String,
    /// Owner display name.
    pub usuario_nombre: String,
    /// Profile name.
    pub nombre_horario: String,
    /// Comma-separated day codes (`L,M,X,J,V`).
    pub dias_semana: String,
    /// Start `HH:MM`.
    pub hora_inicio: String,
    /// End `HH:MM`.
    pub hora_fin: String,
}

/// Calendar integration status (`PROVEEDORES_CALENDARIO`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProveedorCalendarioDto {
    /// Provider ID.
    pub id_proveedor: String,
    /// Provider name.
    pub nombre: String,
    /// Optional description.
    pub descripcion: Option<String>,
    /// Linked integration ID if active.
    pub integracion_id: Option<String>,
    /// Expiration timestamp if linked.
    pub fecha_expiracion: Option<String>,
}

/// Active temporary group timeout (`EXPULSIONES_TEMPORALES`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpulsionTemporalDto {
    /// Target conversation ID.
    pub id_conversacion: String,
    /// Timed-out user ID.
    pub id_usuario: String,
    /// Expiration timestamp (`YYYY-MM-DD HH:MM:SS`).
    pub expira_en: String,
    /// Server-computed remaining seconds at snapshot time.
    pub segundos_restantes: u64,
}

/// Summary of a user currently participating in an active voice/video call room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallParticipantSummaryDto {
    /// Participant user ID.
    pub user_id: String,
    /// Display name.
    pub nombre: String,
    /// Public `@handle`.
    pub id_publico: String,
    /// Avatar URL or color hex.
    pub url_foto_perfil: Option<String>,
}

/// Authoritative server snapshot of the single active call room for a conversation (1-on-1 or group).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveCallRoomDto {
    /// Authoritative call ID.
    pub call_id: String,
    /// Conversation ID.
    pub conversacion_id: String,
    /// Current room initiator/host user ID.
    pub initiator_id: String,
    /// Whether the room was initiated with video enabled.
    pub with_video: bool,
    /// `"2D"` or `"3D"`.
    pub audio_mode: String,
    /// Complete roster of currently connected participants in the call.
    pub participants: Vec<CallParticipantSummaryDto>,
}

/// Full synced workspace snapshot from `GET /api/v1/sync`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSnapshotDto {
    /// Authenticated local user.
    pub local_user: UsuarioDto,
    /// Presence statuses catalog.
    pub estados: Vec<EstadoDto>,
    /// User's conversations with dynamic unread counts.
    pub conversaciones: Vec<ConversacionDto>,
    /// Accepted friends.
    pub amigos: Vec<AmigoDto>,
    /// Incoming pending friend requests.
    pub solicitudes_pendientes: Vec<SolicitudDto>,
    /// Outgoing pending friend requests.
    pub solicitudes_enviadas: Vec<SolicitudDto>,
    /// Visible weekly schedules.
    pub horarios_semanales: Vec<HorarioSemanalDto>,
    /// Visible busy date blocks.
    pub fechas_ocupadas: Vec<FechaOcupadaDto>,
    /// Calendar providers.
    pub proveedores_calendario: Vec<ProveedorCalendarioDto>,
    /// Active temporary timeouts visible to the user across joined groups.
    #[serde(default)]
    pub expulsiones_activas: Vec<ExpulsionTemporalDto>,
    /// Active call rooms across the user's conversations (at most one per conversation).
    #[serde(default)]
    pub llamadas_activas: Vec<ActiveCallRoomDto>,
    /// Current server local date (`YYYY-MM-DD`) used for past-date calendar validation.
    #[serde(default)]
    pub server_date: String,
}

/// Auth token + user profile response from `/auth/verify-code` (or direct legacy auth).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthResponse {
    /// 256-bit opaque bearer token.
    pub token: String,
    /// Authenticated user profile.
    pub user: UsuarioDto,
}

/// Pending 10-minute email verification challenge returned by `/auth/register` and `/auth/login`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthChallengeResponse {
    /// Always `true` when email 2FA code input is required.
    pub requires_verification: bool,
    /// Challenge primary key to submit along with the 6-digit code.
    pub challenge_id: String,
    /// Masked recipient email for UI confirmation.
    pub email_masked: String,
    /// Code lifetime in seconds (`600` = 10 minutes).
    pub expires_in_secs: u64,
    /// `"register"` or `"login"`.
    pub purpose: String,
}

/// Result of `/auth/register` or `/auth/login`: either an email 2FA challenge or direct session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AuthStepResponse {
    /// Email 6-digit verification code required before session activation.
    Challenge(AuthChallengeResponse),
    /// Direct authenticated session (backward-compatible fallback).
    Authenticated(AuthResponse),
}

/// Server response for pre-upload SHA-256 attachment deduplication check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckAttachmentHashResponse {
    /// `true` if the exact blob already exists on server disk and was reused without uploading bytes.
    pub exists: bool,
    /// Ready-to-send attachment descriptor when `exists == true`.
    pub attachment: Option<UploadAttachmentResponse>,
}

/// Server response when an unseen message is deleted within 5 minutes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteMessageResponse {
    /// Deleted message ID.
    pub msg_id: String,
    /// Conversation ID.
    pub conversacion_id: String,
    /// Tombstone text (`"Mensaje eliminado"`, `"Audio eliminado"`, `"Foto eliminada"`).
    pub tombstone_text: String,
}

/// Uploaded attachment metadata returned by `/api/v1/conversations/:id/attachments`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadAttachmentResponse {
    /// Server-generated safe attachment ID.
    pub archivo_id: String,
    /// Sanitized original filename.
    pub file_name: String,
    /// File size in bytes.
    pub size_bytes: u64,
    /// `true` if verified image.
    pub is_image: bool,
    /// Authenticated download URL path.
    pub url: String,
}

/// Uploaded profile avatar response returned by `/api/v1/avatars`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadAvatarResponse {
    /// Server path (`/api/v1/avatars/av_....png`).
    pub url_foto_perfil: String,
}

/// Real-time signaling packets exchanged over `/ws`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsPacket {
    /// Initial authentication frame.
    Auth {
        /// Bearer session token.
        token: String,
    },
    /// Server confirmation of authenticated socket.
    Authenticated {
        /// Authenticated user ID.
        user_id: String,
    },
    /// Triggers an immediate workspace refresh.
    SyncRequired {
        /// Reason tag.
        reason: String,
    },
    /// Instant incoming message push.
    NewMessage {
        /// Persisted message payload.
        mensaje: MensajeDto,
    },
    /// Outgoing/incoming call ring invite.
    CallInvite {
        /// Unique call identifier.
        call_id: String,
        /// Target conversation ID.
        conversacion_id: String,
        /// Caller user ID.
        caller_id: String,
        /// Caller display name.
        caller_name: String,
        /// Caller avatar path/color.
        caller_avatar: Option<String>,
        /// `true` for video call, `false` for voice call.
        with_video: bool,
        /// `"2D"` or `"3D"`.
        audio_mode: String,
    },
    /// Call accepted by a participant.
    CallAccept {
        /// Call ID.
        call_id: String,
        /// Conversation ID.
        conversacion_id: String,
        /// Accepting user ID.
        user_id: String,
        /// Accepting user name.
        user_name: String,
        /// Accepting user `@handle`.
        user_handle: String,
        /// Accepting user avatar.
        user_avatar: Option<String>,
    },
    /// Explicitly join the single existing active call room in `conversacion_id` without ringing peers.
    CallJoin {
        /// Optional known call ID (server always converges onto the authoritative room `call_id`).
        call_id: String,
        /// Target conversation ID.
        conversacion_id: String,
        /// Whether the joiner wants to enable camera on entry.
        #[serde(default)]
        with_video: bool,
    },
    /// Authoritative server room state update for a conversation (`room: None` = no active call).
    CallRoomState {
        /// Conversation ID.
        conversacion_id: String,
        /// Current active call room snapshot, or `None` when the call has ended.
        room: Option<ActiveCallRoomDto>,
    },
    /// Incoming call rejected.
    CallReject {
        /// Call ID.
        call_id: String,
        /// Conversation ID.
        conversacion_id: String,
        /// Rejecting user ID.
        user_id: String,
    },
    /// Participant hung up / left call.
    CallHangup {
        /// Call ID.
        call_id: String,
        /// Conversation ID.
        conversacion_id: String,
        /// Leaving user ID.
        user_id: String,
    },
    /// Direct P2P UDP NAT-traversal + X25519 key exchange offer (zero media on server).
    P2pOffer {
        /// Call ID.
        call_id: String,
        /// Conversation ID.
        conversacion_id: String,
        /// Sender user ID.
        from_user_id: String,
        /// Target user ID.
        to_user_id: String,
        /// STUN-discovered public IPv4 `ip:port`.
        public_addr: Option<String>,
        /// Local LAN IPv4 `ip:port`.
        local_addr: Option<String>,
        /// Global routable IPv6 `[ipv6]:port` (bypasses IPv4 CGNAT with 0 open ports).
        #[serde(default)]
        ipv6_addr: Option<String>,
        /// Ephemeral X25519 public key (64 hex chars).
        x25519_pubkey_hex: String,
    },
    /// Live 3D coordinate and mute/deafen/camera/screen state sync.
    CallStateUpdate {
        /// Call ID.
        call_id: String,
        /// Conversation ID.
        conversacion_id: String,
        /// Participant user ID.
        user_id: String,
        /// 3D X coordinate in meters.
        x: f32,
        /// 3D Z coordinate in meters.
        z: f32,
        /// Microphone muted flag (`self_muted || server_muted`).
        is_muted: bool,
        /// `true` when the user muted their own microphone (private — cannot be remotely unmuted!).
        #[serde(default)]
        self_muted: bool,
        /// `true` when an admin/owner muted this participant for everyone in the call.
        #[serde(default)]
        server_muted: bool,
        /// Audio deafened flag (`self_deafened || server_deafened`).
        #[serde(default)]
        is_deafened: bool,
        /// `true` when the user deafened themselves.
        #[serde(default)]
        self_deafened: bool,
        /// `true` when an admin/owner deafened this participant.
        #[serde(default)]
        server_deafened: bool,
        /// Camera active flag.
        has_camera: bool,
        /// Screen share active flag.
        is_sharing_screen: bool,
    },
    /// Live tombstone replacement when an author deletes an unseen message within 5 minutes.
    MessageDeleted {
        /// Deleted message ID.
        msg_id: String,
        /// Conversation ID.
        conversacion_id: String,
        /// Tombstone replacement label.
        tombstone_text: String,
    },
    /// Real-time call moderation event (`kick`, `mute`, `unmute`, `deafen`, `undeafen`, `timeout`, `lift_timeout`).
    CallModeration {
        /// Call ID (optional for group-level timeouts).
        call_id: String,
        /// Conversation ID.
        conversacion_id: String,
        /// Acting user ID.
        actor_id: String,
        /// Affected user ID.
        target_user_id: String,
        /// Action verb (`"kick"`, `"mute"`, `"unmute"`, `"deafen"`, `"undeafen"`, `"timeout"`, `"lift_timeout"`).
        action: String,
        /// Duration in seconds when `action == "timeout"`.
        duration_secs: Option<u64>,
        /// Expiration timestamp when `action == "timeout"`.
        expira_en: Option<String>,
    },
    /// Keepalive ping.
    Ping,
    /// Keepalive pong.
    Pong,
}
