//! **Echo Server** — High-concurrency, security-hardened Rust + PostgreSQL backend for Echo Chat.
//!
//! Designed for rock-solid self-hosted Linux servers behind an existing shared Cloudflare Tunnel
//! with **ZERO open router ports** (binds `127.0.0.1:8080` or container network) and seamless
//! horizontal/vertical scaling to thousands/millions of concurrent users & messages.
//!
//! Responsibilities:
//! - Non-blocking off-thread Argon2id authentication (`spawn_blocking` + semaphore), email 2FA,
//!   and SHA-256 hashed 256-bit bearer sessions
//! - Async PostgreSQL (`sqlx::PgPool`, MVCC row-level locking, zero global DB mutex) for all MER tables,
//!   case-insensitive unique email/`@handle`/display name, content-addressed SHA-256 deduplication,
//!   and automatic physical garbage collection of deleted attachments & replaced avatars
//! - Zero-Trust real-time WebSocket signaling for messages, call ringing, and direct P2P NAT traversal
//! - **0 bytes/sec of voice/video/screen-share relay** (all media flows directly P2P between clients).

#![forbid(unsafe_code)]

mod db;
mod models;
mod schema;
mod security;
mod smtp;
mod ws;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{
    ConnectInfo, DefaultBodyLimit, Multipart, Path, Query, State, WebSocketUpgrade,
};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tower_http::set_header::SetResponseHeaderLayer;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

use crate::db::{ApiError, ServerDb};
use crate::models::{
    AckDeliveryFailuresRequest, AckMessagesRequest, AckMessagesResponse,
    AccountBackupKeyResponse, AuthChallengeResponse, AuthResponse, BusyDateRequest,
    CheckAttachmentHashRequest, CheckAttachmentHashResponse, CreateConversationRequest,
    DeleteMessageResponse, FriendHandleRequest, LoginRequest, MemberActionRequest, RegisterRequest,
    ResendCodeRequest, ScheduleRequest, SendMessageRequest, TimeoutMemberRequest,
    UpdateConversationRequest, UpdateProfileRequest, UpdateStatusRequest, UploadAttachmentResponse,
    UploadAvatarResponse, UsuarioDto, VerifyCodeRequest, WsPacket,
};
use crate::security::{
    is_safe_storage_filename, is_valid_hex_64, mask_email, sanitize_attachment_extension,
    sanitize_avatar_image, sha256_bytes_hex, DataCipher, RateLimiter, MAX_ATTACHMENT_BYTES,
    MAX_AVATAR_BYTES, VERIFICATION_CODE_TTL_SECS,
};
use crate::smtp::EmailSender;
use crate::ws::{handle_ws_socket, WsHub};

#[derive(Clone)]
struct AppState {
    db: Arc<ServerDb>,
    hub: Arc<WsHub>,
    email: Arc<EmailSender>,
    cipher: DataCipher,
    data_dir: PathBuf,
    auth_limiter: Arc<RateLimiter>,
    api_limiter: Arc<RateLimiter>,
}

#[derive(Serialize)]
struct ErrorBody {
    error: String,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ErrorBody {
                error: self.message,
            }),
        )
            .into_response()
    }
}

#[tokio::main]
async fn main() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .init();

    let bind_addr: SocketAddr = std::env::var("ECHO_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8080".to_owned())
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], 8080)));

    let data_dir =
        PathBuf::from(std::env::var("ECHO_DATA_DIR").unwrap_or_else(|_| "./data".to_owned()));
    let avatars_dir = data_dir.join("avatars");
    let uploads_dir = data_dir.join("uploads");

    if let Err(err) = std::fs::create_dir_all(&avatars_dir)
        .and_then(|()| std::fs::create_dir_all(&uploads_dir))
    {
        tracing::error!(error = %err, "No se pudieron crear las carpetas de datos");
        std::process::exit(1);
    }

    let database_url = std::env::var("ECHO_DATABASE_URL")
        .or_else(|_| std::env::var("DATABASE_URL"))
        .unwrap_or_else(|_| "postgres://echo:echo@127.0.0.1:5432/echo_chat".to_owned());
    let max_conns: u32 = std::env::var("ECHO_DB_MAX_CONNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(32);
    let stmt_cache: usize = std::env::var("ECHO_DB_STATEMENT_CACHE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100);

    let cipher = match DataCipher::load_or_create(&data_dir) {
        Ok(c) => c,
        Err(err) => {
            tracing::error!(error = %err, "Error inicializando clave maestra ChaCha20-Poly1305");
            std::process::exit(1);
        }
    };

    // Graceful retry loop on startup so Docker Compose boots smoothly even if PostgreSQL needs a few seconds
    let mut db_opt = None;
    for attempt in 1..=20 {
        match ServerDb::connect(&database_url, max_conns, stmt_cache, cipher.clone()).await {
            Ok(db) => {
                db_opt = Some(Arc::new(db));
                break;
            }
            Err(err) => {
                if attempt == 20 {
                    tracing::error!(error = %err, "Error fatal conectando a PostgreSQL tras 20 intentos");
                    std::process::exit(1);
                }
                warn!(
                    attempt,
                    error = %err,
                    "Esperando a que PostgreSQL acepte conexiones..."
                );
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }
    let Some(db) = db_opt else {
        return;
    };

    // Resetear todos los usuarios a desconectado al iniciar el servidor (se pondrán en línea al conectar su WS)
    db.reset_all_users_offline().await;
    // Limpieza automática al arranque: borra avatares y adjuntos huérfanos en disco que nadie referencia
    cleanup_orphaned_avatars(&db, &avatars_dir).await;
    cleanup_orphaned_uploads(&db, &uploads_dir).await;

    let state = AppState {
        db,
        hub: Arc::new(WsHub::default()),
        email: Arc::new(EmailSender::from_env()),
        cipher,
        data_dir,
        auth_limiter: Arc::new(RateLimiter::new(10, Duration::from_secs(60))),
        api_limiter: Arc::new(RateLimiter::new(240, Duration::from_secs(60))),
    };

    // Ephemeral Store-and-Forward 30-day TTL background sweep (also runs immediately on boot)
    {
        let sweep_db = Arc::clone(&state.db);
        let sweep_hub = Arc::clone(&state.hub);
        let sweep_dir = state.data_dir.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(600));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                if let Ok((failures, orphan_files)) = sweep_db.sweep_expired_deliveries(None).await
                {
                    if !orphan_files.is_empty() {
                        delete_orphan_upload_files(&sweep_dir, &orphan_files).await;
                    }
                    for (author_id, failure) in failures {
                        sweep_hub
                            .send_to_user(&author_id, &WsPacket::MessageDeliveryExpired { failure })
                            .await;
                    }
                }
            }
        });
    }

    let app = build_router(state);

    info!(
        bind = %bind_addr,
        max_pg_conns = max_conns,
        "Echo Server (PostgreSQL async) operativo (0 puertos abiertos requeridos con Cloudflare Tunnel)"
    );

    let listener = match tokio::net::TcpListener::bind(bind_addr).await {
        Ok(l) => l,
        Err(err) => {
            tracing::error!(error = %err, addr = %bind_addr, "No se pudo abrir el socket local");
            std::process::exit(1);
        }
    };

    if let Err(err) = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    {
        tracing::error!(error = %err, "Error en el servidor HTTP");
    }
}

fn build_router(state: AppState) -> Router {
    let upload_routes = Router::new()
        .route("/api/v1/avatars", post(upload_avatar))
        .layer(DefaultBodyLimit::max(MAX_AVATAR_BYTES + 256 * 1024));

    let attachment_upload_routes = Router::new()
        .route(
            "/api/v1/conversations/:conv_id/attachments",
            post(upload_attachment),
        )
        .layer(DefaultBodyLimit::max(MAX_ATTACHMENT_BYTES + 256 * 1024));

    Router::new()
        .route("/health", get(health_check))
        // Authentication (strictly rate-limited + off-thread Argon2id + 6-digit email 2FA)
        .route("/api/v1/auth/register", post(register))
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/verify-code", post(verify_auth_code))
        .route("/api/v1/auth/resend-code", post(resend_auth_code))
        .route("/api/v1/auth/me", get(auth_me))
        .route("/api/v1/account/backup-key", get(account_backup_key))
        .route("/api/v1/auth/logout", post(logout))
        // Full workspace sync
        .route("/api/v1/sync", get(sync_workspace))
        // Users & Profiles
        .route("/api/v1/users/me", put(update_my_profile))
        .route("/api/v1/users/me/status", put(update_my_status))
        .route("/api/v1/users/:handle", get(inspect_user))
        .route("/api/v1/avatars/:file_name", get(download_avatar))
        // Friends & Requests
        .route("/api/v1/friends/requests", post(send_friend_request))
        .route(
            "/api/v1/friends/requests/:requester_id/accept",
            post(accept_friend_request),
        )
        .route(
            "/api/v1/friends/requests/:other_id",
            delete(reject_friend_request),
        )
        .route("/api/v1/friends/:friend_id", delete(remove_friend))
        // Conversations & Multi-Admin Group Permissions
        .route("/api/v1/conversations", post(create_conversation))
        .route("/api/v1/conversations/:conv_id", put(update_conversation))
        .route(
            "/api/v1/conversations/:conv_id",
            delete(delete_conversation_group),
        )
        .route(
            "/api/v1/conversations/:conv_id/leave",
            post(leave_conversation),
        )
        .route(
            "/api/v1/conversations/:conv_id/participants",
            get(list_participants).post(add_member),
        )
        .route(
            "/api/v1/conversations/:conv_id/participants/role",
            put(change_member_role),
        )
        .route(
            "/api/v1/conversations/:conv_id/participants/:target_id",
            delete(kick_member),
        )
        .route(
            "/api/v1/conversations/:conv_id/timeouts",
            post(apply_member_timeout),
        )
        .route(
            "/api/v1/conversations/:conv_id/timeouts/:target_id",
            delete(lift_member_timeout),
        )
        // Messages, Unread Tracking & Deduplicated Attachments
        .route(
            "/api/v1/conversations/:conv_id/messages",
            get(list_messages).post(send_message),
        )
        .route(
            "/api/v1/conversations/:conv_id/attachments/check",
            post(check_attachment_hash),
        )
        .route(
            "/api/v1/conversations/:conv_id/read",
            post(mark_conversation_read),
        )
        .route(
            "/api/v1/conversations/:conv_id/unread",
            post(mark_conversation_unread),
        )
        .route("/api/v1/messages/ack", post(ack_delivered_messages))
        .route(
            "/api/v1/messages/delivery-failures/ack",
            post(ack_delivery_failures),
        )
        .route("/api/v1/messages/:msg_id", delete(delete_message))
        .route("/api/v1/attachments/:archivo_id", get(download_attachment))
        // Weekly Schedules & Busy Dates
        .route("/api/v1/schedules", post(create_schedule))
        .route(
            "/api/v1/schedules/:id",
            put(update_schedule).delete(delete_schedule),
        )
        .route("/api/v1/busy-dates", post(create_busy_date))
        .route("/api/v1/busy-dates/:id", delete(delete_busy_date))
        // Real-time WebSocket (chat push + call ringing + P2P signaling)
        .route("/ws", get(ws_upgrade))
        // Apply 1 MB JSON body limit strictly to regular API routes BEFORE merging
        // the dedicated avatar (4 MB) and attachment (15 MB) multipart upload routers.
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .merge(upload_routes)
        .merge(attachment_upload_routes)
        .layer(SetResponseHeaderLayer::overriding(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::X_FRAME_OPTIONS,
            HeaderValue::from_static("DENY"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'none'"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ))
        .with_state(state)
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    info!("Apagando Echo Server de forma segura...");
}

fn is_trusted_proxy_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

fn client_ip(headers: &HeaderMap, addr: SocketAddr) -> String {
    // Only trust proxy-forwarded client IP headers when the TCP peer is a trusted local/private
    // reverse proxy (e.g. cloudflared / Docker gateway), preventing rate-limit IP spoofing!
    if is_trusted_proxy_ip(addr.ip()) {
        if let Some(cf) = headers
            .get("cf-connecting-ip")
            .and_then(|v| v.to_str().ok())
        {
            return cf.trim().to_owned();
        }
        if let Some(xff) = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(',').next())
        {
            return xff.trim().to_owned();
        }
    }
    addr.ip().to_string()
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = raw.strip_prefix("Bearer ")?.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_owned())
    }
}

async fn authenticate_request(
    state: &AppState,
    headers: &HeaderMap,
    addr: SocketAddr,
) -> Result<(String, UsuarioDto), ApiError> {
    let ip = client_ip(headers, addr);
    if !state.api_limiter.check_and_record(&ip) {
        return Err(ApiError {
            status: StatusCode::TOO_MANY_REQUESTS,
            message: "Demasiadas peticiones. Espera unos segundos.".to_owned(),
        });
    }
    let token = extract_bearer_token(headers)
        .ok_or_else(|| ApiError::unauthorized("Token de sesión requerido."))?;
    let user = state.db.validate_session(&token).await?;
    Ok((token, user))
}

// =============================================================================
// HANDLERS
// =============================================================================

async fn health_check(State(state): State<AppState>) -> Response {
    let db_ok = state.db.ping().await;
    let status = if db_ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        status,
        Json(serde_json::json!({
            "status": if db_ok { "ok" } else { "degraded" },
            "db": if db_ok { "postgresql" } else { "unreachable" },
            "service": "echo-server",
            "version": env!("CARGO_PKG_VERSION")
        })),
    )
        .into_response()
}

async fn register(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<RegisterRequest>,
) -> Result<Json<AuthChallengeResponse>, ApiError> {
    let ip = client_ip(&headers, addr);
    if !state.auth_limiter.check_and_record(&format!("reg:{ip}")) {
        warn!(ip = %ip, "Rate limit exceeded on /auth/register");
        return Err(ApiError {
            status: StatusCode::TOO_MANY_REQUESTS,
            message: "Demasiados intentos de registro. Espera 1 minuto.".to_owned(),
        });
    }

    let (challenge_id, clean_email, clean_name, code) = state
        .db
        .create_register_challenge(
            &req.nombre,
            &req.id_publico,
            &req.correo,
            &req.contrasena,
            req.descripcion.as_deref(),
            req.url_foto_perfil.as_deref(),
        )
        .await?;

    if let Err(err) = state
        .email
        .send_verification_code(&clean_email, &clean_name, &code, "register")
        .await
    {
        state.db.delete_auth_challenge(&challenge_id).await;
        return Err(ApiError::internal(err));
    }

    Ok(Json(AuthChallengeResponse {
        requires_verification: true,
        challenge_id,
        email_masked: mask_email(&clean_email),
        expires_in_secs: u64::try_from(VERIFICATION_CODE_TTL_SECS).unwrap_or(600),
        purpose: "register".to_owned(),
    }))
}

async fn login(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> Result<Json<AuthChallengeResponse>, ApiError> {
    let ip = client_ip(&headers, addr);
    if !state.auth_limiter.check_and_record(&format!("login:{ip}")) {
        warn!(ip = %ip, "Rate limit exceeded on /auth/login");
        return Err(ApiError {
            status: StatusCode::TOO_MANY_REQUESTS,
            message: "Demasiados intentos de inicio de sesión. Espera 1 minuto.".to_owned(),
        });
    }

    let (challenge_id, user_email, user_name, code) = state
        .db
        .create_login_challenge(&req.correo, &req.contrasena)
        .await?;

    if let Err(err) = state
        .email
        .send_verification_code(&user_email, &user_name, &code, "login")
        .await
    {
        state.db.delete_auth_challenge(&challenge_id).await;
        return Err(ApiError::internal(err));
    }

    Ok(Json(AuthChallengeResponse {
        requires_verification: true,
        challenge_id,
        email_masked: mask_email(&user_email),
        expires_in_secs: u64::try_from(VERIFICATION_CODE_TTL_SECS).unwrap_or(600),
        purpose: "login".to_owned(),
    }))
}

async fn verify_auth_code(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<VerifyCodeRequest>,
) -> Result<Json<AuthResponse>, ApiError> {
    let ip = client_ip(&headers, addr);
    if !state.auth_limiter.check_and_record(&format!("verify:{ip}")) {
        return Err(ApiError {
            status: StatusCode::TOO_MANY_REQUESTS,
            message: "Demasiados intentos de verificación. Espera 1 minuto.".to_owned(),
        });
    }
    let (token, user) = state
        .db
        .verify_auth_challenge(&req.challenge_id, &req.code)
        .await?;
    Ok(Json(AuthResponse { token, user }))
}

async fn resend_auth_code(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<ResendCodeRequest>,
) -> Result<Json<AuthChallengeResponse>, ApiError> {
    let ip = client_ip(&headers, addr);
    if !state.auth_limiter.check_and_record(&format!("resend:{ip}")) {
        return Err(ApiError {
            status: StatusCode::TOO_MANY_REQUESTS,
            message: "Demasiados reenvíos de código. Espera 1 minuto.".to_owned(),
        });
    }
    let (purpose, email, display_name, code) =
        state.db.resend_auth_challenge(&req.challenge_id).await?;
    state
        .email
        .send_verification_code(&email, &display_name, &code, &purpose)
        .await
        .map_err(ApiError::internal)?;

    Ok(Json(AuthChallengeResponse {
        requires_verification: true,
        challenge_id: req.challenge_id,
        email_masked: mask_email(&email),
        expires_in_secs: u64::try_from(VERIFICATION_CODE_TTL_SECS).unwrap_or(600),
        purpose,
    }))
}

async fn auth_me(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<UsuarioDto>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    Ok(Json(user))
}

async fn account_backup_key(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<AccountBackupKeyResponse>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let backup_key_hex = state.db.get_or_create_backup_key(&user.id).await?;
    Ok(Json(AccountBackupKeyResponse {
        user_id: user.id,
        backup_key_hex,
    }))
}

async fn logout(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let (token, user) = authenticate_request(&state, &headers, addr).await?;
    state.db.revoke_session(&token).await?;
    let _ = state.db.set_user_online_presence(&user.id, false).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn sync_workspace(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<crate::models::WorkspaceSnapshotDto>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let mut snapshot = state.db.build_workspace_snapshot(&user.id).await?;
    let conv_ids: Vec<String> = snapshot
        .conversaciones
        .iter()
        .map(|c| c.id.clone())
        .collect();
    snapshot.llamadas_activas = state.hub.active_calls_for_conversations(&conv_ids).await;
    Ok(Json(snapshot))
}

async fn update_my_profile(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<UpdateProfileRequest>,
) -> Result<Json<UsuarioDto>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let (updated, replaced_old) = state
        .db
        .update_usuario_perfil(
            &user.id,
            &req.nombre,
            &req.id_publico,
            &req.correo,
            &req.descripcion,
            &req.estado_id,
            &req.url_foto_perfil,
        )
        .await?;
    if let Some(old_url) = replaced_old {
        delete_old_avatar_file(&state.data_dir, &old_url).await;
    }
    notify_profile_updated(&state, &user.id).await;
    Ok(Json(updated))
}

async fn notify_profile_updated(state: &AppState, user_id: &str) {
    let mut recipients = state.db.list_related_user_ids(user_id).await;
    if !recipients.iter().any(|id| id == user_id) {
        recipients.push(user_id.to_owned());
    }
    state
        .hub
        .broadcast_to_users(
            &recipients,
            None,
            &WsPacket::SyncRequired {
                reason: "profile_updated".to_owned(),
            },
        )
        .await;
}

async fn update_my_status(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<UpdateStatusRequest>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    state
        .db
        .update_usuario_estado(&user.id, &req.estado_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn inspect_user(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(handle): Path<String>,
) -> Result<Json<UsuarioDto>, ApiError> {
    let (_token, actor) = authenticate_request(&state, &headers, addr).await?;
    let mut target = state.db.get_usuario_por_handle(&handle).await?;
    // Zero-Trust privacy: never expose another user's private email address
    if target.id != actor.id {
        target.correo.clear();
    }
    Ok(Json(target))
}

async fn upload_avatar(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<Json<UploadAvatarResponse>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let mut raw_bytes: Option<Vec<u8>> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| ApiError::bad_request("Error leyendo imagen subida."))?
    {
        if field.name() == Some("file") || raw_bytes.is_none() {
            let bytes = field
                .bytes()
                .await
                .map_err(|_| ApiError::bad_request("Imagen demasiado grande o inválida."))?;
            raw_bytes = Some(bytes.to_vec());
            break;
        }
    }

    let bytes = raw_bytes.ok_or_else(|| ApiError::bad_request("No se envió ninguna imagen."))?;
    // Offload image decoding/resizing CPU work off Tokio worker threads
    let clean_png = tokio::task::spawn_blocking(move || sanitize_avatar_image(&bytes))
        .await
        .map_err(|_| ApiError::internal("Error procesando imagen de perfil."))?
        .map_err(ApiError::bad_request)?;
    let file_name = format!("av_{}.png", Uuid::now_v7().simple());
    let dest = state.data_dir.join("avatars").join(&file_name);
    write_inert_file(&dest, &clean_png).await?;

    let avatar_url = format!("/api/v1/avatars/{file_name}");
    let previous_avatar = state
        .db
        .update_usuario_avatar(&user.id, &avatar_url)
        .await?;
    if let Some(old_url) = previous_avatar {
        delete_old_avatar_file(&state.data_dir, &old_url).await;
    }
    notify_profile_updated(&state, &user.id).await;
    Ok(Json(UploadAvatarResponse {
        url_foto_perfil: avatar_url,
    }))
}

async fn delete_old_avatar_file(data_dir: &std::path::Path, old_url: &str) {
    if let Some(old_name) = old_url.strip_prefix("/api/v1/avatars/") {
        if is_safe_storage_filename(old_name) && old_name.ends_with(".png") {
            let old_path = data_dir.join("avatars").join(old_name);
            if tokio::fs::remove_file(&old_path).await.is_ok() {
                info!(file = %old_name, "Eliminada foto de perfil anterior para ahorrar almacenamiento");
            }
        }
    }
}

async fn delete_orphan_upload_files(data_dir: &std::path::Path, files: &[String]) {
    for storage_name in files {
        if is_safe_storage_filename(storage_name) {
            let disk_path = data_dir.join("uploads").join(storage_name);
            if tokio::fs::remove_file(&disk_path).await.is_ok() {
                info!(file = %storage_name, "Eliminado adjunto huérfano del servidor para ahorrar almacenamiento");
            }
        }
    }
}

async fn cleanup_orphaned_avatars(db: &ServerDb, avatars_dir: &std::path::Path) {
    let active: std::collections::HashSet<String> =
        db.list_active_avatar_filenames().await.into_iter().collect();
    let Ok(mut entries) = tokio::fs::read_dir(avatars_dir).await else {
        return;
    };
    let mut removed = 0_usize;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if name.starts_with("av_")
                && name.ends_with(".png")
                && !active.contains(name)
                && tokio::fs::remove_file(&path).await.is_ok()
            {
                removed += 1;
            }
        }
    }
    if removed > 0 {
        info!(removed, "Limpieza de avatares antiguos huérfanos completada");
    }
}

async fn cleanup_orphaned_uploads(db: &ServerDb, uploads_dir: &std::path::Path) {
    let active: std::collections::HashSet<String> =
        db.list_active_upload_filenames().await.into_iter().collect();
    let Ok(mut entries) = tokio::fs::read_dir(uploads_dir).await else {
        return;
    };
    let mut removed = 0_usize;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if (name.starts_with("blob_") || name.starts_with("att_"))
                && !active.contains(name)
                && tokio::fs::remove_file(&path).await.is_ok()
            {
                removed += 1;
            }
        }
    }
    if removed > 0 {
        info!(removed, "Limpieza de adjuntos huérfanos en disco completada");
    }
}

async fn download_avatar(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(file_name): Path<String>,
) -> Result<Response, ApiError> {
    let (_token, _user) = authenticate_request(&state, &headers, addr).await?;
    if !is_safe_storage_filename(&file_name) || !file_name.ends_with(".png") {
        return Err(ApiError::bad_request("Nombre de archivo inválido."));
    }
    let path = state.data_dir.join("avatars").join(&file_name);
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::not_found("Avatar no encontrado."))?;

    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "image/png")],
        bytes,
    )
        .into_response())
}

async fn send_friend_request(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<FriendHandleRequest>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let target_id = state.db.send_friend_request(&user.id, &req.handle).await?;
    state
        .hub
        .send_to_user(
            &target_id,
            &WsPacket::SyncRequired {
                reason: "friend_request".to_owned(),
            },
        )
        .await;
    Ok(StatusCode::CREATED)
}

async fn accept_friend_request(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(requester_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    state
        .db
        .accept_friend_request(&user.id, &requester_id)
        .await?;
    state
        .hub
        .send_to_user(
            &requester_id,
            &WsPacket::SyncRequired {
                reason: "friend_accepted".to_owned(),
            },
        )
        .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn reject_friend_request(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(other_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    state
        .db
        .reject_or_cancel_request(&user.id, &other_id)
        .await?;
    state
        .hub
        .send_to_user(
            &other_id,
            &WsPacket::SyncRequired {
                reason: "friend_request_updated".to_owned(),
            },
        )
        .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_friend(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(friend_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    state.db.remove_friend(&user.id, &friend_id).await?;
    state
        .hub
        .send_to_user(
            &friend_id,
            &WsPacket::SyncRequired {
                reason: "friend_removed".to_owned(),
            },
        )
        .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn create_conversation(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<CreateConversationRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let conv_id = state
        .db
        .create_conversacion(
            &user.id,
            &req.nombre,
            &req.descripcion,
            req.es_grupo,
            &req.participant_ids,
        )
        .await?;
    let members = state.db.list_participant_ids(&conv_id).await;
    state
        .hub
        .broadcast_to_users(
            &members,
            Some(&user.id),
            &WsPacket::SyncRequired {
                reason: "conversation_created".to_owned(),
            },
        )
        .await;
    Ok(Json(serde_json::json!({ "id": conv_id })))
}

async fn update_conversation(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
    Json(req): Json<UpdateConversationRequest>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let replaced_old = state
        .db
        .update_conversacion_props(
            &user.id,
            &conv_id,
            &req.nombre,
            &req.descripcion,
            &req.url_foto,
        )
        .await?;
    if let Some(old_url) = replaced_old {
        delete_old_avatar_file(&state.data_dir, &old_url).await;
    }
    let members = state.db.list_participant_ids(&conv_id).await;
    state
        .hub
        .broadcast_to_users(
            &members,
            Some(&user.id),
            &WsPacket::SyncRequired {
                reason: "conversation_updated".to_owned(),
            },
        )
        .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_conversation_group(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let members = state.db.list_participant_ids(&conv_id).await;
    let (orphan_uploads, orphan_avatar) =
        state.db.delete_group_authorized(&user.id, &conv_id).await?;
    delete_orphan_upload_files(&state.data_dir, &orphan_uploads).await;
    if let Some(old_url) = orphan_avatar {
        delete_old_avatar_file(&state.data_dir, &old_url).await;
    }
    state
        .hub
        .broadcast_to_users(
            &members,
            Some(&user.id),
            &WsPacket::SyncRequired {
                reason: "group_deleted".to_owned(),
            },
        )
        .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn leave_conversation(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let members = state.db.list_participant_ids(&conv_id).await;
    let (orphan_uploads, orphan_avatar) = state.db.leave_conversation(&user.id, &conv_id).await?;
    delete_orphan_upload_files(&state.data_dir, &orphan_uploads).await;
    if let Some(old_url) = orphan_avatar {
        delete_old_avatar_file(&state.data_dir, &old_url).await;
    }
    state
        .hub
        .broadcast_to_users(
            &members,
            Some(&user.id),
            &WsPacket::SyncRequired {
                reason: "member_left".to_owned(),
            },
        )
        .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_participants(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
) -> Result<Json<Vec<crate::models::ParticipanteDto>>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let list = state.db.list_participantes(&user.id, &conv_id).await?;
    Ok(Json(list))
}

async fn add_member(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
    Json(req): Json<MemberActionRequest>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let alert_msg = state
        .db
        .add_member_authorized(&user.id, &conv_id, &req.user_id)
        .await?;
    let members = state.db.list_participant_ids(&conv_id).await;
    // Broadcast the group join alert message AND an immediate workspace sync to ALL members
    // (including the newly added user!) so the group appears instantaneously in their sidebar.
    state
        .hub
        .broadcast_to_users(
            &members,
            None,
            &WsPacket::NewMessage { mensaje: alert_msg },
        )
        .await;
    state
        .hub
        .broadcast_to_users(
            &members,
            None,
            &WsPacket::SyncRequired {
                reason: "member_added".to_owned(),
            },
        )
        .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn change_member_role(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
    Json(req): Json<MemberActionRequest>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let rol = req.rol_id.as_deref().unwrap_or("rol_member");
    state
        .db
        .change_member_role_authorized(&user.id, &conv_id, &req.user_id, rol)
        .await?;
    let members = state.db.list_participant_ids(&conv_id).await;
    state
        .hub
        .broadcast_to_users(
            &members,
            Some(&user.id),
            &WsPacket::SyncRequired {
                reason: "role_updated".to_owned(),
            },
        )
        .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn kick_member(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((conv_id, target_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let members = state.db.list_participant_ids(&conv_id).await;
    state
        .db
        .kick_member_authorized(&user.id, &conv_id, &target_id)
        .await?;
    state
        .hub
        .broadcast_to_users(
            &members,
            Some(&user.id),
            &WsPacket::SyncRequired {
                reason: "member_kicked".to_owned(),
            },
        )
        .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn apply_member_timeout(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
    Json(req): Json<TimeoutMemberRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let expira_en = state
        .db
        .apply_timeout_authorized(&user.id, &conv_id, &req.user_id, req.duration_secs)
        .await?;
    let members = state.db.list_participant_ids(&conv_id).await;
    state
        .hub
        .broadcast_to_users(
            &members,
            None,
            &WsPacket::CallModeration {
                call_id: String::new(),
                conversacion_id: conv_id.clone(),
                actor_id: user.id.clone(),
                target_user_id: req.user_id.clone(),
                action: "timeout".to_owned(),
                duration_secs: Some(req.duration_secs),
                expira_en: Some(expira_en.clone()),
            },
        )
        .await;
    if let Some(outcome) = state.hub.record_call_leave(&conv_id, &req.user_id).await {
        ws::broadcast_leave_outcome(&state.db, &state.hub, &req.user_id, outcome).await;
    }
    state
        .hub
        .broadcast_to_users(
            &members,
            Some(&user.id),
            &WsPacket::SyncRequired {
                reason: "member_timeout".to_owned(),
            },
        )
        .await;
    Ok(Json(serde_json::json!({ "expira_en": expira_en })))
}

async fn lift_member_timeout(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((conv_id, target_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    state
        .db
        .lift_timeout_authorized(&user.id, &conv_id, &target_id)
        .await?;
    let members = state.db.list_participant_ids(&conv_id).await;
    state
        .hub
        .broadcast_to_users(
            &members,
            None,
            &WsPacket::CallModeration {
                call_id: String::new(),
                conversacion_id: conv_id,
                actor_id: user.id.clone(),
                target_user_id: target_id,
                action: "lift_timeout".to_owned(),
                duration_secs: None,
                expira_en: None,
            },
        )
        .await;
    state
        .hub
        .broadcast_to_users(
            &members,
            Some(&user.id),
            &WsPacket::SyncRequired {
                reason: "timeout_lifted".to_owned(),
            },
        )
        .await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct MessageQuery {
    tag: Option<String>,
    q: Option<String>,
    before_id: Option<String>,
    limit: Option<i64>,
    since_days: Option<i64>,
}

async fn list_messages(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
    Query(query): Query<MessageQuery>,
) -> Result<Json<Vec<crate::models::MensajeDto>>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let list = state
        .db
        .list_mensajes(
            &user.id,
            &conv_id,
            query.tag.as_deref(),
            query.q.as_deref(),
            query.before_id.as_deref(),
            query.limit,
            query.since_days,
        )
        .await?;
    Ok(Json(list))
}

async fn send_message(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
    Json(req): Json<SendMessageRequest>,
) -> Result<Json<crate::models::MensajeDto>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let tipo = req.id_tipo_mensaje.as_deref().unwrap_or("tipo_texto");
    let msg = state
        .db
        .insert_mensaje_with_reply_snap(
            &user.id,
            &conv_id,
            &req.contenido,
            req.id_mensaje_respondido.as_deref(),
            tipo,
            req.reply_author_hint.as_deref(),
            req.reply_preview_hint.as_deref(),
        )
        .await?;

    let members = state.db.list_participant_ids(&conv_id).await;
    state
        .hub
        .broadcast_to_users(
            &members,
            Some(&user.id),
            &WsPacket::NewMessage {
                mensaje: msg.clone(),
            },
        )
        .await;
    Ok(Json(msg))
}

async fn ack_delivered_messages(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<AckMessagesRequest>,
) -> Result<Json<AckMessagesResponse>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let (acknowledged, fully_delivered, orphan_files) = state
        .db
        .acknowledge_delivered_messages(&user.id, &req.message_ids)
        .await?;

    let purged_files = orphan_files.len();
    if !orphan_files.is_empty() {
        delete_orphan_upload_files(&state.data_dir, &orphan_files).await;
    }

    let purged_messages = fully_delivered.len();
    for (msg_id, conversacion_id, author_id) in fully_delivered {
        if !author_id.is_empty() && author_id != user.id {
            state
                .hub
                .send_to_user(
                    &author_id,
                    &WsPacket::MessageDelivered {
                        msg_id,
                        conversacion_id,
                    },
                )
                .await;
        }
    }

    Ok(Json(AckMessagesResponse {
        acknowledged,
        purged_messages,
        purged_files,
    }))
}

async fn ack_delivery_failures(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<AckDeliveryFailuresRequest>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let _ = state
        .db
        .ack_delivery_failures(&user.id, &req.failure_ids)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn mark_conversation_read(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    state
        .db
        .mark_conversation_read(&user.id, &conv_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn mark_conversation_unread(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    state
        .db
        .mark_conversation_unread(&user.id, &conv_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_message(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(msg_id): Path<String>,
) -> Result<Json<DeleteMessageResponse>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let (conv_id, tombstone_text, orphan_file) = state
        .db
        .delete_mensaje_authorized(&user.id, &msg_id)
        .await?;

    if let Some(storage_name) = orphan_file {
        delete_orphan_upload_files(&state.data_dir, &[storage_name]).await;
    }

    let members = state.db.list_participant_ids(&conv_id).await;
    state
        .hub
        .broadcast_to_users(
            &members,
            None,
            &WsPacket::MessageDeleted {
                msg_id: msg_id.clone(),
                conversacion_id: conv_id.clone(),
                tombstone_text: tombstone_text.clone(),
            },
        )
        .await;

    Ok(Json(DeleteMessageResponse {
        msg_id,
        conversacion_id: conv_id,
        tombstone_text,
    }))
}

async fn check_attachment_hash(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
    Json(req): Json<CheckAttachmentHashRequest>,
) -> Result<Json<CheckAttachmentHashResponse>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    if !state.db.is_participant(&conv_id, &user.id).await {
        return Err(ApiError::forbidden("No perteneces a esta conversación."));
    }
    if state
        .db
        .active_timeout_remaining_secs(&conv_id, &user.id)
        .await
        .is_some()
    {
        return Err(ApiError::forbidden(
            "Estás expulsado temporalmente de este grupo.",
        ));
    }
    if !is_valid_hex_64(&req.sha256) {
        return Err(ApiError::bad_request("Hash SHA-256 inválido."));
    }
    if req.size_bytes == 0
        || usize::try_from(req.size_bytes).unwrap_or(usize::MAX) > MAX_ATTACHMENT_BYTES
    {
        return Err(ApiError::bad_request("El archivo supera el límite de 15 MB."));
    }
    // Verify blob exists both in PostgreSQL and physically on disk before skipping upload
    if let Some((storage_name, _, _)) = state.db.find_blob_by_sha256(&req.sha256).await {
        if !is_safe_storage_filename(&storage_name) {
            return Err(ApiError::internal("Ruta de almacenamiento inválida."));
        }
        let disk_path = state.data_dir.join("uploads").join(&storage_name);
        if tokio::fs::metadata(&disk_path).await.is_ok() {
            if let Some((att, _)) = state
                .db
                .try_reuse_attachment_by_sha256(&user.id, &conv_id, &req.sha256, &req.file_name)
                .await?
            {
                return Ok(Json(CheckAttachmentHashResponse {
                    exists: true,
                    attachment: Some(att),
                }));
            }
        }
    }
    Ok(Json(CheckAttachmentHashResponse {
        exists: false,
        attachment: None,
    }))
}

async fn upload_attachment(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
    mut multipart: Multipart,
) -> Result<Json<UploadAttachmentResponse>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    if !state.db.is_participant(&conv_id, &user.id).await {
        return Err(ApiError::forbidden("No perteneces a esta conversación."));
    }
    if state
        .db
        .active_timeout_remaining_secs(&conv_id, &user.id)
        .await
        .is_some()
    {
        return Err(ApiError::forbidden(
            "Estás expulsado temporalmente de este grupo.",
        ));
    }

    let mut original_name = "archivo".to_owned();
    let mut raw_bytes: Option<Vec<u8>> = None;

    if let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| ApiError::bad_request("Error leyendo archivo adjunto."))?
    {
        if let Some(fname) = field.file_name() {
            original_name = fname
                .replace(['|', '/', '\\', '\0'], "_")
                .chars()
                .take(120)
                .collect();
        }
        let bytes = field
            .bytes()
            .await
            .map_err(|_| ApiError::bad_request("Archivo demasiado grande (máx 15 MB)."))?;
        raw_bytes = Some(bytes.to_vec());
    }

    let bytes = raw_bytes.ok_or_else(|| ApiError::bad_request("No se adjuntó ningún archivo."))?;
    if bytes.is_empty() || bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(ApiError::bad_request("El archivo supera el límite de 15 MB."));
    }

    let (safe_ext, is_image) =
        sanitize_attachment_extension(&original_name, &bytes).map_err(ApiError::bad_request)?;
    let sha256 = sha256_bytes_hex(&bytes);
    let size_bytes = u64::try_from(bytes.len()).unwrap_or(0);
    let archivo_id = format!("att_{}.{safe_ext}", Uuid::now_v7().simple());

    // Content-addressed deduplication + ChaCha20-Poly1305 AEAD encryption at rest: identical files
    // are physically stored ONCE on disk as encrypted inert `.bin` blobs bound to `blob_name`.
    let storage_name = if let Some((existing_storage, _, _)) =
        state.db.find_blob_by_sha256(&sha256).await
    {
        let existing_path = state.data_dir.join("uploads").join(&existing_storage);
        if tokio::fs::metadata(&existing_path).await.is_ok() {
            existing_storage
        } else {
            let blob_name = format!("blob_{sha256}.bin");
            let dest = state.data_dir.join("uploads").join(&blob_name);
            let enc_blob = state
                .cipher
                .encrypt_blob(&bytes, &blob_name)
                .map_err(ApiError::internal)?;
            write_inert_file(&dest, &enc_blob).await?;
            blob_name
        }
    } else {
        let blob_name = format!("blob_{sha256}.bin");
        let dest = state.data_dir.join("uploads").join(&blob_name);
        if tokio::fs::metadata(&dest).await.is_err() {
            let enc_blob = state
                .cipher
                .encrypt_blob(&bytes, &blob_name)
                .map_err(ApiError::internal)?;
            write_inert_file(&dest, &enc_blob).await?;
        }
        blob_name
    };

    state
        .db
        .record_attachment_dedup(
            &archivo_id,
            &conv_id,
            &user.id,
            &original_name,
            size_bytes,
            is_image,
            &sha256,
            &storage_name,
        )
        .await?;

    Ok(Json(UploadAttachmentResponse {
        url: format!("/api/v1/attachments/{archivo_id}"),
        archivo_id,
        file_name: original_name,
        size_bytes,
        is_image,
    }))
}

/// Writes a file to disk strictly as non-executable inert data (`0o640` on Unix).
async fn write_inert_file(dest: &std::path::Path, bytes: &[u8]) -> Result<(), ApiError> {
    tokio::fs::write(dest, bytes)
        .await
        .map_err(|_| ApiError::internal("No se pudo almacenar el archivo en el servidor."))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o640)).await;
    }
    Ok(())
}

async fn download_attachment(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(archivo_id): Path<String>,
) -> Result<Response, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    if !is_safe_storage_filename(&archivo_id) {
        return Err(ApiError::bad_request("Identificador de archivo inválido."));
    }
    let (orig_name, _is_image, storage_name) = state
        .db
        .verify_attachment_access(&user.id, &archivo_id)
        .await?;
    if !is_safe_storage_filename(&storage_name) {
        return Err(ApiError::internal("Ruta de almacenamiento inválida."));
    }
    let path = state.data_dir.join("uploads").join(&storage_name);
    let raw_disk = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::not_found("Archivo no encontrado en el servidor."))?;
    let bytes = state
        .cipher
        .decrypt_blob(&raw_disk, &storage_name)
        .map_err(ApiError::internal)?;

    if let Ok(Some(orphan_storage)) = state.db.mark_document_downloaded(&user.id, &archivo_id).await
    {
        delete_orphan_upload_files(&state.data_dir, &[orphan_storage]).await;
    }

    let safe_name = security::sanitize_download_filename(&orig_name);
    let safe_disp = format!("attachment; filename=\"{safe_name}\"");

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
            (header::CONTENT_DISPOSITION, safe_disp),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; sandbox".to_owned(),
            ),
        ],
        bytes,
    )
        .into_response())
}

async fn create_schedule(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<ScheduleRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let id = state
        .db
        .insert_horario(
            &user.id,
            &req.nombre_horario,
            &req.dias_semana,
            &req.hora_inicio,
            &req.hora_fin,
        )
        .await?;
    Ok(Json(serde_json::json!({ "id": id })))
}

async fn update_schedule(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<ScheduleRequest>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    state
        .db
        .update_horario(
            &user.id,
            &id,
            &req.nombre_horario,
            &req.dias_semana,
            &req.hora_inicio,
            &req.hora_fin,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_schedule(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    state.db.delete_horario(&user.id, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn create_busy_date(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<BusyDateRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    let id = state
        .db
        .insert_fecha_ocupada(&user.id, &req.fecha_inicio, &req.fecha_fin, &req.motivo)
        .await?;
    Ok(Json(serde_json::json!({ "id": id })))
}

async fn delete_busy_date(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr).await?;
    state.db.delete_fecha_ocupada(&user.id, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn ws_upgrade(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let ip = client_ip(&headers, addr);
    if !state.api_limiter.check_and_record(&format!("ws:{ip}")) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(ErrorBody {
                error: "Demasiadas conexiones WebSocket. Espera unos segundos.".to_owned(),
            }),
        )
            .into_response();
    }
    let pre_auth = match extract_bearer_token(&headers) {
        Some(tok) => state.db.validate_session(&tok).await.ok().map(|u| u.id),
        None => None,
    };
    let db = state.db.clone();
    let hub = state.hub.clone();
    ws.max_message_size(security::MAX_WS_PAYLOAD_BYTES)
        .on_upgrade(move |socket| handle_ws_socket(socket, db, hub, pre_auth))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pg_schema_enforces_case_insensitive_uniqueness_and_high_scale_indexes() {
        let joined = schema::PG_SCHEMA_STATEMENTS.join("\n");
        // Strict case-insensitive uniqueness on email, @handle, and display name
        assert!(joined.contains("uq_usuarios_correo_lower ON usuarios (LOWER(correo))"));
        assert!(joined.contains("uq_usuarios_handle_lower ON usuarios (LOWER(id_publico))"));
        assert!(joined.contains("uq_usuarios_nombre_lower ON usuarios (LOWER(nombre))"));
        // High-scale message sequence index + native PostgreSQL GIN full-text index
        assert!(joined.contains("idx_mensajes_conv_seq ON mensajes (id_conversacion, seq)"));
        assert!(joined.contains("idx_mensajes_tsv ON mensajes USING GIN (contenido_tsv)"));
        // Deduplicated content-addressed blob storage table
        assert!(joined.contains("CREATE TABLE IF NOT EXISTS adjuntos_blob"));
    }

    #[test]
    fn attachment_security_blocks_videos_and_neutralizes_executables() {
        assert_eq!(MAX_ATTACHMENT_BYTES, 15 * 1024 * 1024);

        // Video extensions rejected
        assert!(sanitize_attachment_extension("clip.mp4", b"dummy").is_err());
        assert!(sanitize_attachment_extension("movie.mkv", b"dummy").is_err());
        assert!(sanitize_attachment_extension("screen.webm", b"dummy").is_err());
        assert!(sanitize_attachment_extension("iphone.mov", b"dummy").is_err());

        // Disguised video magic bytes renamed to innocent document extensions rejected
        let fake_mp4 = b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00";
        assert!(sanitize_attachment_extension("apuntes.pdf", fake_mp4).is_err());
        let fake_webm = &[0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42, 0x86, 0x81];
        assert!(sanitize_attachment_extension("notas.txt", fake_webm).is_err());
        let fake_avi = b"RIFF\x24\x00\x00\x00AVI LIST";
        assert!(sanitize_attachment_extension("archivo.zip", fake_avi).is_err());
        let fake_mpg = &[0x00, 0x00, 0x01, 0xBA, 0x44, 0x00];
        assert!(sanitize_attachment_extension("datos.bin", fake_mpg).is_err());

        // Extended image formats accepted safely
        let jxl_bytes = [0xFF_u8, 0x0A, 0x00, 0x00];
        assert_eq!(
            sanitize_attachment_extension("foto.jxl", &jxl_bytes).expect("jxl"),
            ("jxl", true)
        );
        let heic_bytes = b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00";
        assert_eq!(
            sanitize_attachment_extension("iphone.heic", heic_bytes).expect("heic"),
            ("heic", true)
        );
        let clean_svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><circle r="5"/></svg>"#;
        assert_eq!(
            sanitize_attachment_extension("icon.svg", clean_svg).expect("svg"),
            ("svg", true)
        );
        let xss_svg = br#"<svg><script>alert(1)</script></svg>"#;
        assert!(sanitize_attachment_extension("evil.svg", xss_svg).is_err());

        // Dangerous script/executable extensions NEVER survive as executable extensions
        for evil in [
            "payload.exe",
            "script.sh",
            "run.bat",
            "hack.ps1",
            "shell.php",
            "page.html",
            "x.js",
        ] {
            let (ext, is_img) =
                sanitize_attachment_extension(evil, b"inert-payload-bytes").expect("inert bin");
            assert_eq!(ext, "bin", "failed for {evil}");
            assert!(!is_img);
        }

        // Content-Disposition filename sanitization strips CRLF / quotes / slashes
        let safe = security::sanitize_download_filename("../evil\"\r\nX-Injected: 1.exe");
        assert!(!safe.contains('\r'));
        assert!(!safe.contains('\n'));
        assert!(!safe.contains('"'));
        assert!(!safe.contains('/'));
        assert!(!safe.contains('\\'));
    }

    #[test]
    fn ws_hub_authoritative_call_duration_log_lifecycle() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("tokio rt");
        rt.block_on(async {
            let hub = WsHub::default();
            // Solo invite + hangup -> NO call log
            hub.record_call_join("conv_1", "u_owner").await;
            let solo_out = hub
                .record_call_leave("conv_1", "u_owner")
                .await
                .expect("leave outcome");
            assert!(solo_out.remaining_room.is_none());
            assert!(solo_out.ended_call_log.is_none());

            // Multi-user call (3 peers): room stays alive at 2 and at 1 (so peers can rejoin!),
            // and emits CALL_LOG exactly once when the LAST participant leaves (1 -> 0).
            hub.record_call_join("conv_1", "u_owner").await;
            hub.record_call_join("conv_1", "u_admin").await;
            hub.record_call_join("conv_1", "u_member").await;

            let out_3_to_2 = hub
                .record_call_leave("conv_1", "u_member")
                .await
                .expect("3->2");
            assert!(out_3_to_2.ended_call_log.is_none());
            assert_eq!(
                out_3_to_2.remaining_room.as_ref().map(|r| r.participants.len()),
                Some(2)
            );

            let out_2_to_1 = hub
                .record_call_leave("conv_1", "u_admin")
                .await
                .expect("2->1");
            assert!(out_2_to_1.ended_call_log.is_none());
            assert_eq!(
                out_2_to_1.remaining_room.as_ref().map(|r| r.participants.len()),
                Some(1)
            );

            let out_1_to_0 = hub
                .record_call_leave("conv_1", "u_owner")
                .await
                .expect("1->0");
            assert!(out_1_to_0.remaining_room.is_none());
            let (author, dur, peak) = out_1_to_0
                .ended_call_log
                .expect("should emit call log when last participant leaves established call");
            assert_eq!(author, "u_owner");
            assert!(dur >= 1);
            assert_eq!(peak, 3);
        });
    }

    #[test]
    fn ws_hub_single_call_invariant_rejoin_and_p2p_signaling_auth() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("tokio rt");
        rt.block_on(async {
            let hub = WsHub::default();
            let (tx_a, _rx_a) = tokio::sync::mpsc::channel::<ws::WsOutFrame>(16);
            let (tx_b, _rx_b) = tokio::sync::mpsc::channel::<ws::WsOutFrame>(16);
            let (tx_c, _rx_c) = tokio::sync::mpsc::channel::<ws::WsOutFrame>(16);
            let (tx_d, _rx_d) = tokio::sync::mpsc::channel::<ws::WsOutFrame>(16);
            let _conn_a = hub.register("u_a", tx_a).await;

            // 1. User A calls conversation while B is offline -> B connects and receives active room + pending ring
            let out_a = hub
                .upsert_call_invite("conv_grp", "call_1", "u_a", "Eddy", "eddy", None, false, "2D")
                .await;
            assert!(matches!(
                out_a,
                ws::CallInviteOutcome::CreatedOrRefreshed { .. }
            ));

            let _conn_b = hub.register("u_b", tx_b).await;
            let _conn_c = hub.register("u_c", tx_c).await;
            let _conn_d = hub.register("u_d", tx_d).await;

            let pending = hub
                .pending_ringing_invites_for_user("u_b", &["conv_grp".to_owned()])
                .await;
            assert_eq!(pending.len(), 1);

            // 2. Simultaneous calling glare: B tries to start `call_2` in the SAME group ->
            //    server atomically merges B into `call_1` (ZERO split-brain!)
            let glare = hub
                .upsert_call_invite("conv_grp", "call_2", "u_b", "Primo", "primo", None, false, "2D")
                .await;
            match glare {
                ws::CallInviteOutcome::JoinedExistingRoom { room, newly_added } => {
                    assert_eq!(room.call_id, "call_1");
                    assert!(newly_added);
                    assert_eq!(room.participants.len(), 2);
                }
                other => panic!("expected JoinedExistingRoom(call_1), got {other:?}"),
            }

            // 3. C joins via `join_existing_call`, then original initiator A leaves (`{B, C}` stay in `call_1`)
            let joined_c = hub
                .join_existing_call(
                    "conv_grp",
                    models::CallParticipantSummaryDto {
                        user_id: "u_c".to_owned(),
                        nombre: "Carlos".to_owned(),
                        id_publico: "carlos".to_owned(),
                        url_foto_perfil: None,
                    },
                )
                .await
                .expect("C joins call_1");
            assert_eq!(joined_c.call_id, "call_1");
            assert_eq!(joined_c.participants.len(), 3);

            let leave_a = hub
                .record_call_leave("conv_grp", "u_a")
                .await
                .expect("A leaves");
            let after_a = leave_a.remaining_room.expect("room stays alive with B and C");
            assert_eq!(after_a.call_id, "call_1");
            assert_ne!(after_a.initiator_id, "u_a", "initiator must rotate off departed user");

            // 4. Even if A and D (who left / rejected) both try to start a brand-new `call_99`,
            //    they are STILL merged straight into `call_1` — TWO calls in one group are IMPOSSIBLE!
            let retry_a = hub
                .upsert_call_invite("conv_grp", "call_99", "u_a", "Eddy", "eddy", None, false, "2D")
                .await;
            match retry_a {
                ws::CallInviteOutcome::JoinedExistingRoom { room, .. } => {
                    assert_eq!(room.call_id, "call_1");
                    assert_eq!(room.participants.len(), 3);
                }
                other => panic!("A must converge into call_1, got {other:?}"),
            }

            // 5. Strict P2P signaling zero-trust check: A & B (both in `call_1`) authorized; D (not in call) denied!
            assert!(
                hub.are_peers_in_same_call(Some("conv_grp"), "call_1", "u_a", "u_b")
                    .await
            );
            assert!(
                !hub.are_peers_in_same_call(Some("conv_grp"), "call_1", "u_a", "u_d")
                    .await
            );

            // 6. 1-to-1 survivor test: B and C leave, leaving only A -> room STILL alive so B can click "Unirse"!
            let _ = hub.record_call_leave("conv_grp", "u_b").await;
            let leave_c = hub.record_call_leave("conv_grp", "u_c").await.expect("C leaves");
            assert_eq!(
                leave_c.remaining_room.as_ref().map(|r| r.participants.len()),
                Some(1)
            );
            assert!(leave_c.ended_call_log.is_none());

            // 7. Reject marks rejected_by yet still returns live room snapshot so rejecting user can rejoin
            let reject_d = hub
                .record_call_reject("conv_grp", "call_1", "u_d")
                .await
                .expect("room still active");
            assert_eq!(reject_d.call_id, "call_1");

            // 8. Last survivor A crashes/leaves -> room removed cleanly and CALL_LOG emitted!
            let evicted_a = hub.evict_user_from_all_calls("u_a").await;
            assert_eq!(evicted_a.len(), 1);
            assert!(evicted_a[0].remaining_room.is_none());
            assert!(evicted_a[0].ended_call_log.is_some());
            assert!(hub.room_snapshot("conv_grp").await.is_none());
        });
    }

    #[test]
    fn email_allowlist_argon2_and_avatar_guards_work() {
        assert!(security::validate_popular_email("user@gmail.com").is_ok());
        assert!(security::validate_popular_email("user@proton.me").is_ok());
        assert!(security::validate_popular_email("fake@randomfake.xyz").is_err());

        let hash = security::hash_password("SuperSegura2026!").expect("hash");
        assert!(security::verify_password("SuperSegura2026!", &hash));
        assert!(!security::verify_password("WrongPass!", &hash));

        assert!(security::validate_safe_avatar_or_color("#6366F1").is_ok());
        assert!(security::validate_safe_avatar_or_color("/api/v1/avatars/av_123.png").is_ok());
        assert!(security::validate_safe_avatar_or_color("https://evil.tld/track.png").is_err());
    }

    #[test]
    fn data_cipher_encrypts_messages_and_blobs_with_aad_and_legacy_compat() {
        let cipher = DataCipher::from_raw_key([0x42_u8; 32]);
        let secret_msg = "Hola equipo 🚀 Nos vemos a las 22:00 en sala 3D";
        let ct = cipher
            .encrypt_text(secret_msg, "conv_alpha")
            .expect("encrypt text");
        assert!(ct.starts_with("enc:v1:"));
        assert!(!ct.contains("Hola equipo"));
        assert_eq!(cipher.decrypt_text(&ct, "conv_alpha"), secret_msg);
        // Relocating ciphertext to another conversation (different AAD) MUST fail authentication!
        assert_ne!(cipher.decrypt_text(&ct, "conv_beta"), secret_msg);
        // Legacy plaintext rows remain 100% readable for backwards compatibility
        assert_eq!(cipher.decrypt_text("Mensaje antiguo", "conv_alpha"), "Mensaje antiguo");

        let raw_wav = b"RIFF\x24\x00\x00\x00WAVEfmt test-audio-bytes";
        let enc_blob = cipher
            .encrypt_blob(raw_wav, "blob_abc.bin")
            .expect("encrypt blob");
        assert!(enc_blob.starts_with(b"ECHOENC1"));
        assert_eq!(
            cipher.decrypt_blob(&enc_blob, "blob_abc.bin").expect("decrypt blob"),
            raw_wav
        );
        // Tampering or wrong AAD fails authentication cleanly
        assert!(cipher.decrypt_blob(&enc_blob, "blob_other.bin").is_err());
        // Legacy unencrypted blob passes through cleanly
        assert_eq!(
            cipher.decrypt_blob(raw_wav, "blob_legacy.bin").expect("legacy"),
            raw_wav
        );
    }

    /// Full PostgreSQL end-to-end integration test (automatically executed whenever
    /// `ECHO_TEST_DATABASE_URL` is configured, and always type-checked during `cargo test`).
    #[tokio::test]
    async fn pg_full_e2e_uniqueness_dedup_cleanup_and_permissions() {
        let Ok(url) = std::env::var("ECHO_TEST_DATABASE_URL") else {
            return;
        };
        let db = ServerDb::connect(&url, 8, 50, DataCipher::from_raw_key([0x11_u8; 32]))
            .await
            .expect("connect test pg");

        // Zero demo users
        assert!(db.get_usuario_por_handle("eddyson").await.is_err());

        let suffix = Uuid::now_v7().simple().to_string();
        let name_a = format!("Alice_{}", &suffix[..8]);
        let handle_a = format!("alice_{}", &suffix[..8]);
        let email_a = format!("alice_{}@gmail.com", &suffix[..8]);

        let (_tok_a, user_a) = db
            .register_user(&name_a, &handle_a, &email_a, "SuperSegura2026!", None, None)
            .await
            .expect("register A");

        // Case-insensitive uniqueness enforced on display name, handle, and email
        assert!(db
            .create_register_challenge(
                &name_a.to_uppercase(),
                &format!("other_{}", &suffix[..8]),
                &format!("other_{}@gmail.com", &suffix[..8]),
                "SuperSegura2026!",
                None,
                None
            )
            .await
            .is_err());
        assert!(db
            .create_register_challenge(
                &format!("Other_{}", &suffix[..8]),
                &handle_a.to_uppercase(),
                &format!("other2_{}@gmail.com", &suffix[..8]),
                "SuperSegura2026!",
                None,
                None
            )
            .await
            .is_err());
        assert!(db
            .create_register_challenge(
                &format!("Other2_{}", &suffix[..8]),
                &format!("other2_{}", &suffix[..8]),
                &email_a.to_uppercase(),
                "SuperSegura2026!",
                None,
                None
            )
            .await
            .is_err());

        // Avatar replacement returns previous avatar URL for physical deletion
        let prev1 = db
            .update_usuario_avatar(&user_a.id, "/api/v1/avatars/av_pg_1.png")
            .await
            .expect("av1");
        assert_eq!(prev1.as_deref(), Some("#6366F1"));
        let prev2 = db
            .update_usuario_avatar(&user_a.id, "/api/v1/avatars/av_pg_2.png")
            .await
            .expect("av2");
        assert_eq!(prev2.as_deref(), Some("/api/v1/avatars/av_pg_1.png"));
    }

    #[test]
    fn ws_hub_enforces_ten_second_per_target_kick_cooldown() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("tokio rt");
        rt.block_on(async {
            let hub = WsHub::default();
            hub.record_call_join("conv_kick", "u_owner").await;
            hub.record_call_join("conv_kick", "u_target").await;
            hub.record_call_join("conv_kick", "u_other").await;

            // First kick against u_target succeeds and arms 10 s cooldown.
            assert!(hub.try_acquire_kick_cooldown("conv_kick", "u_target").await.is_ok());
            // Immediate second kick against same u_target is rejected with remaining seconds (1..=10).
            let rem = hub
                .try_acquire_kick_cooldown("conv_kick", "u_target")
                .await
                .expect_err("second kick inside 10s window must fail");
            assert!((1..=10).contains(&rem));
            // Kicking a DIFFERENT target user in the same call succeeds immediately!
            assert!(hub.try_acquire_kick_cooldown("conv_kick", "u_other").await.is_ok());
        });
    }

    #[test]
    fn ws_hub_history_sync_multi_donor_failover_chain_works_automatically() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("tokio rt");
        rt.block_on(async {
            let hub = WsHub::default();
            let req_pk = "aa".repeat(32);
            hub.start_history_sync(
                "sync_1".to_owned(),
                "conv_grp".to_owned(),
                "u_req".to_owned(),
                "Carlos".to_owned(),
                req_pk.clone(),
            )
            .await;

            // Donor 1 accepts -> immediately assigned Active
            let r1 = hub
                .accept_history_sync(
                    "sync_1",
                    "conv_grp",
                    ws::HistoryDonorEntry {
                        user_id: "u_d1".to_owned(),
                        nombre: "Ana".to_owned(),
                        pubkey_hex: "11".repeat(32),
                    },
                )
                .await;
            assert!(matches!(
                r1,
                ws::HistorySyncAcceptOutcome::AssignedActive {
                    standby_count: 0,
                    ..
                }
            ));

            // Donor 2 accepts -> queued as Standby #1
            let r2 = hub
                .accept_history_sync(
                    "sync_1",
                    "conv_grp",
                    ws::HistoryDonorEntry {
                        user_id: "u_d2".to_owned(),
                        nombre: "Luis".to_owned(),
                        pubkey_hex: "22".repeat(32),
                    },
                )
                .await;
            assert!(matches!(
                r2,
                ws::HistorySyncAcceptOutcome::QueuedStandby {
                    position: 1,
                    standby_count: 1,
                    ..
                }
            ));

            // Donor 3 accepts -> queued as Standby #2
            let r3 = hub
                .accept_history_sync(
                    "sync_1",
                    "conv_grp",
                    ws::HistoryDonorEntry {
                        user_id: "u_d3".to_owned(),
                        nombre: "Sofía".to_owned(),
                        pubkey_hex: "33".repeat(32),
                    },
                )
                .await;
            assert!(matches!(
                r3,
                ws::HistorySyncAcceptOutcome::QueuedStandby {
                    position: 2,
                    standby_count: 2,
                    ..
                }
            ));

            // Zero-Trust routing: only u_d1 <-> u_req is permitted while u_d1 is active
            assert!(
                hub.validate_history_sync_route("sync_1", "conv_grp", "u_d1", "u_req")
                    .await
            );
            assert!(
                !hub.validate_history_sync_route("sync_1", "conv_grp", "u_d2", "u_req")
                    .await
            );

            // Donor 1 disconnects mid-transfer -> Donor 2 AUTOMATICALLY promoted to Active!
            let tr1 = hub
                .transition_history_sync_for_user("u_d1", None, "donor_disconnected")
                .await;
            assert_eq!(tr1.len(), 1);
            match &tr1[0] {
                ws::HistorySyncTransition::FailoverPromoted {
                    new_donor,
                    remaining_standby,
                    ..
                } => {
                    assert_eq!(new_donor.user_id, "u_d2");
                    assert_eq!(*remaining_standby, 1);
                }
                other => panic!("Expected FailoverPromoted to u_d2, got {other:?}"),
            }
            assert!(
                hub.validate_history_sync_route("sync_1", "conv_grp", "u_d2", "u_req")
                    .await
            );

            // Donor 2 ALSO disconnects mid-transfer -> Donor 3 AUTOMATICALLY promoted to Active!
            let tr2 = hub
                .transition_history_sync_for_user("u_d2", None, "donor_disconnected")
                .await;
            assert_eq!(tr2.len(), 1);
            match &tr2[0] {
                ws::HistorySyncTransition::FailoverPromoted {
                    new_donor,
                    remaining_standby,
                    ..
                } => {
                    assert_eq!(new_donor.user_id, "u_d3");
                    assert_eq!(*remaining_standby, 0);
                }
                other => panic!("Expected FailoverPromoted to u_d3, got {other:?}"),
            }

            // Donor 3 finishes cleanly -> session ends cleanly!
            let tr3 = hub
                .transition_history_sync_for_user("u_d3", Some("sync_1"), "completed")
                .await;
            assert_eq!(tr3.len(), 1);
            assert!(matches!(
                &tr3[0],
                ws::HistorySyncTransition::SessionEnded { reason, .. } if reason == "completed"
            ));
        });
    }
}
