//! Strongly typed JSON DTOs shared by REST API endpoints and WebSocket real-time events.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EstadoDto {
    pub id: String,
    pub nombre: String,
    pub descripcion: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsuarioDto {
    pub id: String,
    pub nombre: String,
    pub correo: String,
    pub fecha_creacion: String,
    pub descripcion: Option<String>,
    pub estado_id: String,
    pub estado_nombre: String,
    pub url_foto_perfil: Option<String>,
    pub id_publico: String,
    pub ultima_conexion: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversacionDto {
    pub id: String,
    pub fecha_creacion: String,
    pub titulo: String,
    pub url_foto: Option<String>,
    pub id_propietario: Option<String>,
    pub descripcion: Option<String>,
    pub total_participantes: usize,
    pub ultimo_mensaje_preview: Option<String>,
    pub ultima_actividad: Option<String>,
    pub estado_id: String,
    pub mensajes_no_leidos: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParticipanteDto {
    pub usuario: UsuarioDto,
    pub fecha_union: String,
    pub rol_id: String,
    pub rol_nombre: String,
    pub id_ultimo_mensaje_leido: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MensajeDto {
    pub id: String,
    pub id_autor: String,
    pub autor_nombre: String,
    pub autor_id_publico: String,
    pub id_conversacion: String,
    pub contenido: String,
    pub fecha_envio: String,
    pub id_mensaje_respondido: Option<String>,
    pub respuesta_autor_nombre: Option<String>,
    pub respuesta_contenido_preview: Option<String>,
    pub id_tipo_mensaje: String,
    pub tipo_mensaje_nombre: String,
    pub etiquetas_cluster: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AmigoDto {
    pub amigo: UsuarioDto,
    pub fecha_inicio: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SolicitudDto {
    pub id_solicitante: String,
    pub nombre_solicitante: String,
    pub id_publico_solicitante: String,
    pub descripcion_solicitante: Option<String>,
    #[serde(default)]
    pub url_foto_solicitante: Option<String>,
    pub id_solicitado: String,
    pub nombre_solicitado: String,
    pub id_publico_solicitado: String,
    #[serde(default)]
    pub url_foto_solicitado: Option<String>,
    pub fecha_envio: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FechaOcupadaDto {
    pub id: String,
    pub id_usuario: String,
    pub usuario_nombre: String,
    pub fecha_inicio: String,
    pub fecha_fin: String,
    pub motivo: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HorarioSemanalDto {
    pub id: String,
    pub id_usuario: String,
    pub usuario_nombre: String,
    pub nombre_horario: String,
    pub dias_semana: String,
    pub hora_inicio: String,
    pub hora_fin: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProveedorCalendarioDto {
    pub id_proveedor: String,
    pub nombre: String,
    pub descripcion: Option<String>,
    pub integracion_id: Option<String>,
    pub fecha_expiracion: Option<String>,
}

/// Active temporary timeout preventing a user from sending messages or joining calls in a group.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpulsionTemporalDto {
    pub id_conversacion: String,
    pub id_usuario: String,
    pub expira_en: String,
    pub segundos_restantes: u64,
}

/// Summary of a user currently connected inside an active voice/video call room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallParticipantSummaryDto {
    pub user_id: String,
    pub nombre: String,
    pub id_publico: String,
    pub url_foto_perfil: Option<String>,
}

/// Authoritative server snapshot of the single active call room for a conversation (1-on-1 or group).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveCallRoomDto {
    pub call_id: String,
    pub conversacion_id: String,
    pub initiator_id: String,
    pub with_video: bool,
    pub audio_mode: String,
    pub participants: Vec<CallParticipantSummaryDto>,
}

/// Delivery failure notification emitted to the original sender when a message expired after 30 days undelivered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryFailureDto {
    pub id: String,
    pub message_id: String,
    pub conversacion_id: String,
    pub recipient_id: String,
    pub recipient_name: String,
    pub expired_at: String,
}

/// Complete workspace snapshot returned by `GET /api/v1/sync` (minimizes roundtrips on slow networks).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceSnapshotDto {
    pub local_user: UsuarioDto,
    pub estados: Vec<EstadoDto>,
    pub conversaciones: Vec<ConversacionDto>,
    pub amigos: Vec<AmigoDto>,
    pub solicitudes_pendientes: Vec<SolicitudDto>,
    pub solicitudes_enviadas: Vec<SolicitudDto>,
    pub horarios_semanales: Vec<HorarioSemanalDto>,
    pub fechas_ocupadas: Vec<FechaOcupadaDto>,
    pub proveedores_calendario: Vec<ProveedorCalendarioDto>,
    #[serde(default)]
    pub expulsiones_activas: Vec<ExpulsionTemporalDto>,
    #[serde(default)]
    pub llamadas_activas: Vec<ActiveCallRoomDto>,
    #[serde(default)]
    pub server_date: String,
    #[serde(default)]
    pub errores_entrega: Vec<DeliveryFailureDto>,
}

#[derive(Debug, Deserialize)]
pub struct RegisterRequest {
    pub nombre: String,
    pub id_publico: String,
    pub correo: String,
    pub contrasena: String,
    pub descripcion: Option<String>,
    pub url_foto_perfil: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub correo: String,
    pub contrasena: String,
}

#[derive(Debug, Serialize)]
pub struct AuthResponse {
    pub token: String,
    pub user: UsuarioDto,
}

#[derive(Debug, Serialize)]
pub struct AuthChallengeResponse {
    pub requires_verification: bool,
    pub challenge_id: String,
    pub email_masked: String,
    pub expires_in_secs: u64,
    pub purpose: String,
}

#[derive(Debug, Deserialize)]
pub struct VerifyCodeRequest {
    pub challenge_id: String,
    pub code: String,
}

#[derive(Debug, Deserialize)]
pub struct ResendCodeRequest {
    pub challenge_id: String,
}

#[derive(Debug, Deserialize)]
pub struct TimeoutMemberRequest {
    pub user_id: String,
    pub duration_secs: u64,
}

#[derive(Debug, Deserialize)]
pub struct CheckAttachmentHashRequest {
    pub sha256: String,
    pub file_name: String,
    pub size_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct CheckAttachmentHashResponse {
    pub exists: bool,
    pub attachment: Option<UploadAttachmentResponse>,
}

#[derive(Debug, Serialize)]
pub struct DeleteMessageResponse {
    pub msg_id: String,
    pub conversacion_id: String,
    pub tombstone_text: String,
}

#[derive(Debug, Deserialize)]
pub struct UpdateProfileRequest {
    pub nombre: String,
    pub id_publico: String,
    pub correo: String,
    pub descripcion: String,
    pub estado_id: String,
    pub url_foto_perfil: String,
}

#[derive(Debug, Deserialize)]
pub struct UpdateStatusRequest {
    pub estado_id: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateConversationRequest {
    pub nombre: String,
    pub descripcion: String,
    pub es_grupo: bool,
    pub participant_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateConversationRequest {
    pub nombre: String,
    pub descripcion: String,
    pub url_foto: String,
}

#[derive(Debug, Deserialize)]
pub struct SendMessageRequest {
    pub contenido: String,
    pub id_mensaje_respondido: Option<String>,
    pub id_tipo_mensaje: Option<String>,
    #[serde(default)]
    pub reply_author_hint: Option<String>,
    #[serde(default)]
    pub reply_preview_hint: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AckMessagesRequest {
    pub message_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct AckMessagesResponse {
    pub acknowledged: usize,
    pub purged_messages: usize,
    pub purged_files: usize,
}

#[derive(Debug, Deserialize)]
pub struct AckDeliveryFailuresRequest {
    pub failure_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct AccountBackupKeyResponse {
    pub user_id: String,
    pub backup_key_hex: String,
}

#[derive(Debug, Deserialize)]
pub struct FriendHandleRequest {
    pub handle: String,
}

#[derive(Debug, Deserialize)]
pub struct MemberActionRequest {
    pub user_id: String,
    pub rol_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ScheduleRequest {
    pub nombre_horario: String,
    pub dias_semana: String,
    pub hora_inicio: String,
    pub hora_fin: String,
}

#[derive(Debug, Deserialize)]
pub struct BusyDateRequest {
    pub fecha_inicio: String,
    pub fecha_fin: String,
    pub motivo: String,
}

#[derive(Debug, Serialize)]
pub struct UploadAttachmentResponse {
    pub archivo_id: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub is_image: bool,
    pub url: String,
}

#[derive(Debug, Serialize)]
pub struct UploadAvatarResponse {
    pub url_foto_perfil: String,
}

/// Real-time events exchanged over `/ws` (zero media bytes ever touch the server!).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsPacket {
    /// Client -> Server initial authentication frame (alternative to Authorization header).
    Auth { token: String },
    /// Server -> Client confirmation after valid authentication.
    Authenticated { user_id: String },
    /// Server -> Client notification to refresh chats/messages/friends/presence.
    SyncRequired { reason: String },
    /// Server -> Client live incoming chat message push.
    NewMessage { mensaje: MensajeDto },
    /// Client <-> Server: initiate an audio or video call in a conversation.
    CallInvite {
        call_id: String,
        conversacion_id: String,
        caller_id: String,
        caller_name: String,
        caller_avatar: Option<String>,
        with_video: bool,
        audio_mode: String,
    },
    /// Client <-> Server: accept an incoming call and join the direct P2P mesh.
    CallAccept {
        call_id: String,
        conversacion_id: String,
        user_id: String,
        user_name: String,
        user_handle: String,
        user_avatar: Option<String>,
    },
    /// Client -> Server: explicitly join the single active call room in `conversacion_id`
    /// without starting a new call or re-ringing existing participants.
    CallJoin {
        call_id: String,
        conversacion_id: String,
        #[serde(default)]
        with_video: bool,
    },
    /// Server -> Client: authoritative single-call room snapshot for `conversacion_id`
    /// (`room: None` when the call has ended and zero participants remain).
    CallRoomState {
        conversacion_id: String,
        room: Option<ActiveCallRoomDto>,
    },
    /// Client <-> Server: decline an incoming call.
    CallReject {
        call_id: String,
        conversacion_id: String,
        user_id: String,
    },
    /// Client <-> Server: leave or hang up an active call.
    CallHangup {
        call_id: String,
        conversacion_id: String,
        user_id: String,
    },
    /// Client <-> Server: tiny direct P2P NAT traversal & E2EE key exchange signaling
    /// (STUN public endpoint + LAN endpoint + X25519 ephemeral public key).
    P2pOffer {
        call_id: String,
        conversacion_id: String,
        from_user_id: String,
        to_user_id: String,
        public_addr: Option<String>,
        local_addr: Option<String>,
        #[serde(default)]
        ipv6_addr: Option<String>,
        x25519_pubkey_hex: String,
    },
    /// Client <-> Server: live 3D room coordinate & mute/deafen/camera/screen state sync.
    CallStateUpdate {
        call_id: String,
        conversacion_id: String,
        user_id: String,
        x: f32,
        z: f32,
        is_muted: bool,
        #[serde(default)]
        self_muted: bool,
        #[serde(default)]
        server_muted: bool,
        #[serde(default)]
        is_deafened: bool,
        #[serde(default)]
        self_deafened: bool,
        #[serde(default)]
        server_deafened: bool,
        has_camera: bool,
        is_sharing_screen: bool,
    },
    /// Server -> Client: live tombstone replacement when an author deletes an unseen message within 5 minutes.
    MessageDeleted {
        msg_id: String,
        conversacion_id: String,
        tombstone_text: String,
    },
    /// Server -> Client (original author): all recipients confirmed local receipt and the server purged the transient copy.
    MessageDelivered {
        msg_id: String,
        conversacion_id: String,
    },
    /// Server -> Client (original author): a pending message expired after 30 days offline and was purged undelivered.
    MessageDeliveryExpired {
        failure: DeliveryFailureDto,
    },
    /// Client -> Server: request optional redundant conversation history from any willing online member.
    HistorySyncRequest {
        request_id: String,
        conversacion_id: String,
        requester_pubkey_hex: String,
    },
    /// Server -> Client (online conversation members): prompt asking whether they want to donate local history.
    HistorySyncOfferPrompt {
        request_id: String,
        conversacion_id: String,
        requester_id: String,
        requester_name: String,
        requester_pubkey_hex: String,
    },
    /// Client -> Server: volunteer to donate local history for `request_id` (first becomes active; extras become failover standby).
    HistorySyncAccept {
        request_id: String,
        conversacion_id: String,
        donor_pubkey_hex: String,
    },
    /// Server -> Client (donor): informs donor whether they are `"active"`, `"standby"`, or `"failover_active"`.
    HistorySyncRoleAssigned {
        request_id: String,
        conversacion_id: String,
        role: String,
        requester_id: String,
        requester_name: String,
        requester_pubkey_hex: String,
        standby_position: usize,
    },
    /// Server -> Client (requester): announces the currently active donor (and automatic failover promotions).
    HistorySyncDonorSelected {
        request_id: String,
        conversacion_id: String,
        donor_id: String,
        donor_name: String,
        donor_pubkey_hex: String,
        standby_count: usize,
        is_failover: bool,
    },
    /// Client <-> Client (relayed in RAM only, 0 bytes on server disk): end-to-end ChaCha20-Poly1305 encrypted history chunk.
    HistorySyncPayload {
        request_id: String,
        conversacion_id: String,
        from_user_id: String,
        to_user_id: String,
        seq: u64,
        nonce_hex: String,
        ciphertext_hex: String,
    },
    /// Client <-> Server: cancel or finish a history sync session (if active donor cancels, server promotes next standby donor!).
    HistorySyncCancel {
        request_id: String,
        conversacion_id: String,
        reason: String,
    },
    /// Client <-> Server: call moderation event (`kick`, `mute`, `unmute`, `deafen`, `undeafen`, `timeout`, `lift_timeout`).
    CallModeration {
        call_id: String,
        conversacion_id: String,
        actor_id: String,
        target_user_id: String,
        action: String,
        duration_secs: Option<u64>,
        expira_en: Option<String>,
    },
    /// Keepalive ping/pong.
    Ping,
    Pong,
}
