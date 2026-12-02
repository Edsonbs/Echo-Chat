//! **Echo Server** — Ultra-lightweight, security-hardened Rust backend for Echo Chat.
//!
//! Designed for lightweight self-hosted Linux servers behind NAT
//! with **ZERO open router ports** (binds `127.0.0.1:8080` behind Cloudflare Tunnel / Tailscale).
//!
//! Responsibilities:
//! - Argon2id user registration, constant-time login & SHA-256 hashed 256-bit bearer sessions
//! - SQLite WAL persistence of the 13 MER tables, avatars & chat attachments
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

use axum::extract::{ConnectInfo, DefaultBodyLimit, Multipart, Path, Query, State, WebSocketUpgrade};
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
    AuthChallengeResponse, AuthResponse, BusyDateRequest, CheckAttachmentHashRequest,
    CheckAttachmentHashResponse, CreateConversationRequest, DeleteMessageResponse,
    FriendHandleRequest, LoginRequest, MemberActionRequest, RegisterRequest, ResendCodeRequest,
    ScheduleRequest, SendMessageRequest, TimeoutMemberRequest, UpdateConversationRequest,
    UpdateProfileRequest, UpdateStatusRequest, UploadAttachmentResponse, UploadAvatarResponse,
    UsuarioDto, VerifyCodeRequest, WsPacket,
};
use crate::security::{
    is_safe_storage_filename, is_valid_hex_64, mask_email, sanitize_attachment_extension,
    sanitize_avatar_image, sha256_bytes_hex, RateLimiter, MAX_ATTACHMENT_BYTES, MAX_AVATAR_BYTES,
    VERIFICATION_CODE_TTL_SECS,
};
use crate::smtp::EmailSender;
use crate::ws::{handle_ws_socket, WsHub};

#[derive(Clone)]
struct AppState {
    db: Arc<ServerDb>,
    hub: Arc<WsHub>,
    email: Arc<EmailSender>,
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

    let data_dir = PathBuf::from(std::env::var("ECHO_DATA_DIR").unwrap_or_else(|_| "./data".to_owned()));
    let db_path = data_dir.join("echo_server.db");
    let avatars_dir = data_dir.join("avatars");
    let uploads_dir = data_dir.join("uploads");

    if let Err(err) = std::fs::create_dir_all(&avatars_dir)
        .and_then(|()| std::fs::create_dir_all(&uploads_dir))
    {
        tracing::error!(error = %err, "No se pudieron crear las carpetas de datos");
        return;
    }

    let db = match ServerDb::open(&db_path) {
        Ok(db) => Arc::new(db),
        Err(err) => {
            tracing::error!(error = %err, "Error fatal abriendo SQLite");
            return;
        }
    };

    // Resetear todos los usuarios a desconectado al iniciar el servidor (se pondrán en línea al conectar su WS)
    db.reset_all_users_offline();
    // Limpieza automática al arranque: borra avatares huérfanos en disco que ya ningún usuario usa
    cleanup_orphaned_avatars(&db, &avatars_dir);

    let state = AppState {
        db,
        hub: Arc::new(WsHub::default()),
        email: Arc::new(EmailSender::from_env()),
        data_dir,
        auth_limiter: Arc::new(RateLimiter::new(10, Duration::from_secs(60))),
        api_limiter: Arc::new(RateLimiter::new(180, Duration::from_secs(60))),
    };

    let app = build_router(state);

    info!(
        bind = %bind_addr,
        db = %db_path.display(),
        "Echo Server operativo (0 puertos abiertos requeridos con Cloudflare Tunnel)"
    );

    let listener = match tokio::net::TcpListener::bind(bind_addr).await {
        Ok(l) => l,
        Err(err) => {
            tracing::error!(error = %err, addr = %bind_addr, "No se pudo abrir el socket local");
            return;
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
        // Authentication (strictly rate-limited + 6-digit email 2FA)
        .route("/api/v1/auth/register", post(register))
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/verify-code", post(verify_auth_code))
        .route("/api/v1/auth/resend-code", post(resend_auth_code))
        .route("/api/v1/auth/me", get(auth_me))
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
        .merge(upload_routes)
        .merge(attachment_upload_routes)
        .layer(DefaultBodyLimit::max(1024 * 1024))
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
        .with_state(state)
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    info!("Apagando Echo Server de forma segura...");
}

fn client_ip(headers: &HeaderMap, addr: SocketAddr) -> String {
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

fn authenticate_request(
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
    let user = state.db.validate_session(&token)?;
    Ok((token, user))
}

// =============================================================================
// HANDLERS
// =============================================================================

async fn health_check() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "status": "ok",
        "service": "echo-server",
        "version": env!("CARGO_PKG_VERSION")
    }))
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

    let (challenge_id, clean_email, clean_name, code) = state.db.create_register_challenge(
        &req.nombre,
        &req.id_publico,
        &req.correo,
        &req.contrasena,
        req.descripcion.as_deref(),
        req.url_foto_perfil.as_deref(),
    )?;

    if let Err(err) = state
        .email
        .send_verification_code(&clean_email, &clean_name, &code, "register")
        .await
    {
        state.db.delete_auth_challenge(&challenge_id);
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
        .create_login_challenge(&req.correo, &req.contrasena)?;

    if let Err(err) = state
        .email
        .send_verification_code(&user_email, &user_name, &code, "login")
        .await
    {
        state.db.delete_auth_challenge(&challenge_id);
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
        .verify_auth_challenge(&req.challenge_id, &req.code)?;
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
        state.db.resend_auth_challenge(&req.challenge_id)?;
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    Ok(Json(user))
}

async fn logout(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let (token, user) = authenticate_request(&state, &headers, addr)?;
    state.db.revoke_session(&token)?;
    let _ = state.db.set_user_online_presence(&user.id, false);
    Ok(StatusCode::NO_CONTENT)
}

async fn sync_workspace(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<crate::models::WorkspaceSnapshotDto>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    let snapshot = state.db.build_workspace_snapshot(&user.id)?;
    Ok(Json(snapshot))
}

async fn update_my_profile(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<UpdateProfileRequest>,
) -> Result<Json<UsuarioDto>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    let (updated, replaced_old) = state.db.update_usuario_perfil(
        &user.id,
        &req.nombre,
        &req.id_publico,
        &req.correo,
        &req.descripcion,
        &req.estado_id,
        &req.url_foto_perfil,
    )?;
    if let Some(old_url) = replaced_old {
        delete_old_avatar_file(&state.data_dir, &old_url).await;
    }
    Ok(Json(updated))
}

async fn update_my_status(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<UpdateStatusRequest>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    state.db.update_usuario_estado(&user.id, &req.estado_id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn inspect_user(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(handle): Path<String>,
) -> Result<Json<UsuarioDto>, ApiError> {
    let (_token, actor) = authenticate_request(&state, &headers, addr)?;
    let mut target = state.db.get_usuario_por_handle(&handle)?;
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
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
    let clean_png = sanitize_avatar_image(&bytes).map_err(ApiError::bad_request)?;
    let file_name = format!("av_{}.png", Uuid::now_v7().simple());
    let dest = state.data_dir.join("avatars").join(&file_name);
    tokio::fs::write(&dest, clean_png)
        .await
        .map_err(|_| ApiError::internal("No se pudo guardar la foto de perfil."))?;

    let avatar_url = format!("/api/v1/avatars/{file_name}");
    let previous_avatar = state.db.update_usuario_avatar(&user.id, &avatar_url)?;
    if let Some(old_url) = previous_avatar {
        delete_old_avatar_file(&state.data_dir, &old_url).await;
    }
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

fn cleanup_orphaned_avatars(db: &ServerDb, avatars_dir: &std::path::Path) {
    let active = db.list_active_avatar_filenames();
    let Ok(entries) = std::fs::read_dir(avatars_dir) else {
        return;
    };
    let mut removed = 0_usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if name.starts_with("av_")
                && name.ends_with(".png")
                && !active.iter().any(|a| a == name)
                && std::fs::remove_file(&path).is_ok()
            {
                removed += 1;
            }
        }
    }
    if removed > 0 {
        info!(removed, "Limpieza de avatares antiguos huérfanos completada");
    }
}

async fn download_avatar(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(file_name): Path<String>,
) -> Result<Response, ApiError> {
    let (_token, _user) = authenticate_request(&state, &headers, addr)?;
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    let target_id = state.db.send_friend_request(&user.id, &req.handle)?;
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    state.db.accept_friend_request(&user.id, &requester_id)?;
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    state.db.reject_or_cancel_request(&user.id, &other_id)?;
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    state.db.remove_friend(&user.id, &friend_id)?;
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    let conv_id = state.db.create_conversacion(
        &user.id,
        &req.nombre,
        &req.descripcion,
        req.es_grupo,
        &req.participant_ids,
    )?;
    let members = state.db.list_participant_ids(&conv_id);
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    state.db.update_conversacion_props(
        &user.id,
        &conv_id,
        &req.nombre,
        &req.descripcion,
        &req.url_foto,
    )?;
    let members = state.db.list_participant_ids(&conv_id);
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    let members = state.db.list_participant_ids(&conv_id);
    state.db.delete_group_authorized(&user.id, &conv_id)?;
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    let members = state.db.list_participant_ids(&conv_id);
    state.db.leave_conversation(&user.id, &conv_id)?;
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    let list = state.db.list_participantes(&user.id, &conv_id)?;
    Ok(Json(list))
}

async fn add_member(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
    Json(req): Json<MemberActionRequest>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    state
        .db
        .add_member_authorized(&user.id, &conv_id, &req.user_id)?;
    let members = state.db.list_participant_ids(&conv_id);
    state
        .hub
        .broadcast_to_users(
            &members,
            Some(&user.id),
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    let rol = req.rol_id.as_deref().unwrap_or("rol_member");
    state
        .db
        .change_member_role_authorized(&user.id, &conv_id, &req.user_id, rol)?;
    let members = state.db.list_participant_ids(&conv_id);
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    let members = state.db.list_participant_ids(&conv_id);
    state
        .db
        .kick_member_authorized(&user.id, &conv_id, &target_id)?;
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    let expira_en = state.db.apply_timeout_authorized(
        &user.id,
        &conv_id,
        &req.user_id,
        req.duration_secs,
    )?;
    let members = state.db.list_participant_ids(&conv_id);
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    state
        .db
        .lift_timeout_authorized(&user.id, &conv_id, &target_id)?;
    let members = state.db.list_participant_ids(&conv_id);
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
}

async fn list_messages(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
    Query(query): Query<MessageQuery>,
) -> Result<Json<Vec<crate::models::MensajeDto>>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    let list = state.db.list_mensajes(
        &user.id,
        &conv_id,
        query.tag.as_deref(),
        query.q.as_deref(),
    )?;
    Ok(Json(list))
}

async fn send_message(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
    Json(req): Json<SendMessageRequest>,
) -> Result<Json<crate::models::MensajeDto>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    let tipo = req.id_tipo_mensaje.as_deref().unwrap_or("tipo_texto");
    let msg = state.db.insert_mensaje(
        &user.id,
        &conv_id,
        &req.contenido,
        req.id_mensaje_respondido.as_deref(),
        tipo,
    )?;

    let members = state.db.list_participant_ids(&conv_id);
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

async fn mark_conversation_read(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    state.db.mark_conversation_read(&user.id, &conv_id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn mark_conversation_unread(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(conv_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    state.db.mark_conversation_unread(&user.id, &conv_id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_message(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(msg_id): Path<String>,
) -> Result<Json<DeleteMessageResponse>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    let (conv_id, tombstone_text, orphan_file) =
        state.db.delete_mensaje_authorized(&user.id, &msg_id)?;

    if let Some(storage_name) = orphan_file {
        if is_safe_storage_filename(&storage_name) {
            let disk_path = state.data_dir.join("uploads").join(&storage_name);
            if tokio::fs::remove_file(&disk_path).await.is_ok() {
                info!(file = %storage_name, "Eliminado adjunto huérfano del servidor tras borrar mensaje");
            }
        }
    }

    let members = state.db.list_participant_ids(&conv_id);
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    if !state.db.is_participant(&conv_id, &user.id) {
        return Err(ApiError::forbidden("No perteneces a esta conversación."));
    }
    if state
        .db
        .active_timeout_remaining_secs(&conv_id, &user.id)
        .is_some()
    {
        return Err(ApiError::forbidden(
            "Estás expulsado temporalmente de este grupo.",
        ));
    }
    if !is_valid_hex_64(&req.sha256) {
        return Err(ApiError::bad_request("Hash SHA-256 inválido."));
    }
    if req.size_bytes == 0 || usize::try_from(req.size_bytes).unwrap_or(usize::MAX) > MAX_ATTACHMENT_BYTES {
        return Err(ApiError::bad_request("El archivo supera el límite de 15 MB."));
    }
    // Verify blob exists both in DB and physically on disk before skipping upload
    if let Some((storage_name, _, _)) = state.db.find_blob_by_sha256(&req.sha256) {
        if !is_safe_storage_filename(&storage_name) {
            return Err(ApiError::internal("Ruta de almacenamiento inválida."));
        }
        let disk_path = state.data_dir.join("uploads").join(&storage_name);
        if tokio::fs::metadata(&disk_path).await.is_ok() {
            if let Some((att, _)) = state.db.try_reuse_attachment_by_sha256(
                &user.id,
                &conv_id,
                &req.sha256,
                &req.file_name,
            )? {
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    if !state.db.is_participant(&conv_id, &user.id) {
        return Err(ApiError::forbidden("No perteneces a esta conversación."));
    }
    if state
        .db
        .active_timeout_remaining_secs(&conv_id, &user.id)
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

    // Content-addressed deduplication: identical files are physically stored ONCE on disk!
    let storage_name = if let Some((existing_storage, _, _)) = state.db.find_blob_by_sha256(&sha256) {
        let existing_path = state.data_dir.join("uploads").join(&existing_storage);
        if tokio::fs::metadata(&existing_path).await.is_ok() {
            existing_storage
        } else {
            let blob_name = format!("blob_{sha256}.{safe_ext}");
            let dest = state.data_dir.join("uploads").join(&blob_name);
            tokio::fs::write(&dest, &bytes)
                .await
                .map_err(|_| ApiError::internal("No se pudo almacenar el adjunto."))?;
            blob_name
        }
    } else {
        let blob_name = format!("blob_{sha256}.{safe_ext}");
        let dest = state.data_dir.join("uploads").join(&blob_name);
        if tokio::fs::metadata(&dest).await.is_err() {
            tokio::fs::write(&dest, &bytes)
                .await
                .map_err(|_| ApiError::internal("No se pudo almacenar el adjunto."))?;
        }
        blob_name
    };

    state.db.record_attachment_dedup(
        &archivo_id,
        &conv_id,
        &user.id,
        &original_name,
        size_bytes,
        is_image,
        &sha256,
        &storage_name,
    )?;

    Ok(Json(UploadAttachmentResponse {
        url: format!("/api/v1/attachments/{archivo_id}"),
        archivo_id,
        file_name: original_name,
        size_bytes,
        is_image,
    }))
}

async fn download_attachment(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(archivo_id): Path<String>,
) -> Result<Response, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    if !is_safe_storage_filename(&archivo_id) {
        return Err(ApiError::bad_request("Identificador de archivo inválido."));
    }
    let (orig_name, _is_image, storage_name) =
        state.db.verify_attachment_access(&user.id, &archivo_id)?;
    if !is_safe_storage_filename(&storage_name) {
        return Err(ApiError::internal("Ruta de almacenamiento inválida."));
    }
    let path = state.data_dir.join("uploads").join(&storage_name);
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::not_found("Archivo no encontrado en el servidor."))?;

    let content_type = "application/octet-stream";
    let safe_disp = format!(
        "attachment; filename=\"{}\"",
        orig_name.replace('"', "_")
    );

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (header::CONTENT_DISPOSITION, safe_disp),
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
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    let id = state.db.insert_horario(
        &user.id,
        &req.nombre_horario,
        &req.dias_semana,
        &req.hora_inicio,
        &req.hora_fin,
    )?;
    Ok(Json(serde_json::json!({ "id": id })))
}

async fn update_schedule(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<ScheduleRequest>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    state.db.update_horario(
        &user.id,
        &id,
        &req.nombre_horario,
        &req.dias_semana,
        &req.hora_inicio,
        &req.hora_fin,
    )?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_schedule(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    state.db.delete_horario(&user.id, &id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn create_busy_date(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<BusyDateRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    let id = state
        .db
        .insert_fecha_ocupada(&user.id, &req.fecha_inicio, &req.fecha_fin, &req.motivo)?;
    Ok(Json(serde_json::json!({ "id": id })))
}

async fn delete_busy_date(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let (_token, user) = authenticate_request(&state, &headers, addr)?;
    state.db.delete_fecha_ocupada(&user.id, &id)?;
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
    let pre_auth = extract_bearer_token(&headers)
        .and_then(|tok| state.db.validate_session(&tok).ok())
        .map(|u| u.id);
    let db = state.db.clone();
    let hub = state.hub.clone();
    ws.max_message_size(security::MAX_WS_PAYLOAD_BYTES)
        .on_upgrade(move |socket| handle_ws_socket(socket, db, hub, pre_auth))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_demo_users_and_secure_argon2_2fa_auth_flow() {
        let tmp = std::env::temp_dir().join(format!(
            "echo_srv_test_{}.db",
            Uuid::now_v7().simple()
        ));
        let db = ServerDb::open(&tmp).expect("open db");

        // Verify ZERO pre-created demo users or conversations
        assert!(db.get_usuario_por_handle("eddyson").is_err());
        assert!(db.get_usuario_por_handle("elena_dsp").is_err());

        // Non-popular/random domain MUST be rejected server-side!
        assert!(db
            .create_register_challenge(
                "Fake",
                "fake_user",
                "fake@randomfake.xyz",
                "SuperSegura2026!",
                None,
                None,
            )
            .is_err());

        // Register real user with 6-digit verification challenge
        let (chal_id, _, _, reg_code) = db
            .create_register_challenge(
                "Alice",
                "alice_sec",
                "alice@gmail.com",
                "SuperSegura2026!",
                Some("Bio real"),
                None,
            )
            .expect("register challenge");
        // Wrong 6-digit code fails
        assert!(db.verify_auth_challenge(&chal_id, "000000").is_err());
        // Valid 6-digit code completes registration
        let (tok_a, user_a) = db
            .verify_auth_challenge(&chal_id, &reg_code)
            .expect("verify register");

        let (tok_b, user_b) = db
            .register_user(
                "Bob",
                "bob_dev",
                "bob@outlook.com",
                "OtraClaveSegura9!",
                None,
                None,
            )
            .expect("register bob");

        // Wrong password fails
        assert!(db.login_user("alice@gmail.com", "wrongpass").is_err());
        // Valid password + 2FA succeeds
        let (login_tok, _) = db
            .login_user("alice@gmail.com", "SuperSegura2026!")
            .expect("login alice");
        assert_eq!(db.validate_session(&login_tok).expect("valid").id, user_a.id);

        // Revoked session is immediately rejected
        db.revoke_session(&login_tok).expect("revoke");
        assert!(db.validate_session(&login_tok).is_err());

        // Friend request to non-existent user fails (no ghost users created!)
        assert!(db.send_friend_request(&user_a.id, "ghost_user").is_err());

        // Real friend request + accept creates 1-on-1 DM
        db.send_friend_request(&user_a.id, "bob_dev")
            .expect("send req");
        db.accept_friend_request(&user_b.id, &user_a.id)
            .expect("accept req");

        let snap_a = db.build_workspace_snapshot(&user_a.id).expect("snap a");
        assert_eq!(snap_a.amigos.len(), 1);
        assert_eq!(snap_a.conversaciones.len(), 1);

        let conv_id = &snap_a.conversaciones[0].id;
        // Message sent by Alice increments Bob's unread count to 1
        db.insert_mensaje(&user_a.id, conv_id, "Hola Bob!", None, "tipo_texto")
            .expect("msg");
        let snap_b = db.build_workspace_snapshot(&user_b.id).expect("snap b");
        assert_eq!(snap_b.conversaciones[0].mensajes_no_leidos, 1);

        // Unauthorized third user cannot read Alice & Bob's conversation (IDOR blocked!)
        let (_tok_c, user_c) = db
            .register_user(
                "Eve",
                "eve_hacker",
                "eve@proton.me",
                "HackerPass2026!",
                None,
                None,
            )
            .expect("register eve");
        assert!(db.list_mensajes(&user_c.id, conv_id, None, None).is_err());
        assert!(db
            .insert_mensaje(&user_c.id, conv_id, "Inyección!", None, "tipo_texto")
            .is_err());

        let _ = (tok_a, tok_b);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn blocks_videos_accepts_extended_image_formats_and_tracks_old_avatar_cleanup() {
        // Videos must be strictly rejected by extension or magic bytes
        assert!(sanitize_attachment_extension("clip.mp4", b"dummy").is_err());
        assert!(sanitize_attachment_extension("pelicula.mkv", b"dummy").is_err());
        assert!(sanitize_attachment_extension("video.webm", b"dummy").is_err());
        assert!(sanitize_attachment_extension("disfrazado.bin", b"\x00\x00\x00\x18ftypmp42").is_err());

        // Extended image formats (JPEG-XL, HEIC, clean SVG) must be accepted as images
        assert_eq!(
            sanitize_attachment_extension("foto.jxl", &[0xFF, 0x0A, 0x00, 0x00]),
            Ok(("jxl", true))
        );
        assert_eq!(
            sanitize_attachment_extension("iphone.heic", b"\x00\x00\x00\x18ftypheic"),
            Ok(("heic", true))
        );
        assert_eq!(
            sanitize_attachment_extension("logo.svg", b"<svg viewBox='0 0 10 10'><circle r='5'/></svg>"),
            Ok(("svg", true))
        );
        // Malicious SVG with script must be rejected
        assert!(sanitize_attachment_extension("xss.svg", b"<svg><script>alert(1)</script></svg>").is_err());

        // Avatar update returns previous avatar URL for automatic deletion
        let tmp = std::env::temp_dir().join(format!("echo_av_test_{}.db", Uuid::now_v7().simple()));
        let db = ServerDb::open(&tmp).expect("open db");
        let (_tok, user) = db
            .register_user("Tester", "tester_av", "tester_av@icloud.com", "ClaveSegura2026!", None, None)
            .expect("register");
        let prev1 = db.update_usuario_avatar(&user.id, "/api/v1/avatars/av_1.png").expect("av1");
        assert!(prev1.is_none() || prev1.as_deref() == Some("#6366F1"));
        let prev2 = db.update_usuario_avatar(&user.id, "/api/v1/avatars/av_2.png").expect("av2");
        assert_eq!(prev2.as_deref(), Some("/api/v1/avatars/av_1.png"));
        assert_eq!(db.list_active_avatar_filenames(), vec!["av_2.png".to_owned()]);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn dedup_unseen_deletion_tombstones_past_calendar_and_timeout_hierarchy() {
        let tmp = std::env::temp_dir().join(format!("echo_v12_test_{}.db", Uuid::now_v7().simple()));
        let db = ServerDb::open(&tmp).expect("open db");

        let (_, owner) = db
            .register_user("Owner", "owner_u", "owner@gmail.com", "SuperSegura2026!", None, None)
            .expect("owner");
        let (_, admin1) = db
            .register_user("Admin1", "admin_one", "admin1@hotmail.com", "SuperSegura2026!", None, None)
            .expect("admin1");
        let (_, admin2) = db
            .register_user("Admin2", "admin_two", "admin2@yahoo.com", "SuperSegura2026!", None, None)
            .expect("admin2");
        let (_, member) = db
            .register_user("Member", "member_u", "member@proton.me", "SuperSegura2026!", None, None)
            .expect("member");

        // Security check: non-friends CANNOT be forcibly added to a DM or group by a modified client
        assert!(db
            .create_conversacion(&owner.id, "", "", false, std::slice::from_ref(&member.id))
            .is_err());

        // Establish accepted friendships before creating group
        for (target_handle, target_id) in [
            ("admin_one", &admin1.id),
            ("admin_two", &admin2.id),
            ("member_u", &member.id),
        ] {
            db.send_friend_request(&owner.id, target_handle)
                .expect("send friend req");
            db.accept_friend_request(target_id, &owner.id)
                .expect("accept friend req");
        }

        // Security check: friends' private email addresses MUST be redacted in sync payloads
        let owner_snap = db.build_workspace_snapshot(&owner.id).expect("owner snap");
        assert!(!owner_snap.local_user.correo.is_empty());
        assert!(owner_snap.amigos.iter().all(|a| a.amigo.correo.is_empty()));

        // Security check: external avatar URL (SSRF / tracking pixel) MUST be rejected
        assert!(db
            .update_usuario_perfil(
                &owner.id,
                "Owner",
                "owner_u",
                "owner@gmail.com",
                "",
                "est_online",
                "https://evil.example/tracker.png",
            )
            .is_err());

        let group_id = db
            .create_conversacion(
                &owner.id,
                "Grupo Echo",
                "Test",
                true,
                &[admin1.id.clone(), admin2.id.clone(), member.id.clone()],
            )
            .expect("group");

        // Security check: participants list MUST redact other users' private emails
        let parts = db.list_participantes(&owner.id, &group_id).expect("parts");
        for p in &parts {
            if p.usuario.id != owner.id {
                assert!(p.usuario.correo.is_empty());
            }
        }
        // Security check: spoofed ATTACHMENT referencing non-existent/foreign file MUST be rejected
        assert!(db
            .insert_mensaje(
                &owner.id,
                &group_id,
                "ATTACHMENT|/api/v1/attachments/att_fake_foreign.png|x.png|10|",
                None,
                "medios",
            )
            .is_err());
        db.change_member_role_authorized(&owner.id, &group_id, &admin1.id, "rol_admin")
            .expect("promote admin1");
        db.change_member_role_authorized(&owner.id, &group_id, &admin2.id, "rol_admin")
            .expect("promote admin2");

        // Timeout hierarchy: Admin CANNOT timeout another Admin or Owner, CAN timeout Member
        assert!(db
            .apply_timeout_authorized(&admin1.id, &group_id, &admin2.id, 60)
            .is_err());
        assert!(db
            .apply_timeout_authorized(&admin1.id, &group_id, &owner.id, 60)
            .is_err());
        assert!(db
            .apply_timeout_authorized(&admin1.id, &group_id, &member.id, 60)
            .is_ok());
        // Timed-out member CANNOT send messages
        assert!(db
            .insert_mensaje(&member.id, &group_id, "Intento hablar", None, "tipo_texto")
            .is_err());
        // Admin lifts timeout -> member CAN write again!
        db.lift_timeout_authorized(&admin1.id, &group_id, &member.id)
            .expect("lift timeout");
        let m_ok = db
            .insert_mensaje(&member.id, &group_id, "Ya puedo hablar", None, "tipo_texto")
            .expect("member writes");

        // Owner CAN timeout an Admin
        assert!(db
            .apply_timeout_authorized(&owner.id, &group_id, &admin1.id, 30)
            .is_ok());

        // Attachment SHA-256 deduplication + reference-counted deletion
        let sample_hash = sha256_bytes_hex(b"identical-image-payload-10mb");
        let blob_name = format!("blob_{sample_hash}.png");
        db.record_attachment_dedup(
            "att_1.png",
            &group_id,
            &owner.id,
            "foto.png",
            1024,
            true,
            &sample_hash,
            &blob_name,
        )
        .expect("record att1");
        let (reused, reused_storage) = db
            .try_reuse_attachment_by_sha256(&owner.id, &group_id, &sample_hash, "foto_copia.png")
            .expect("reuse query")
            .expect("should deduplicate");
        assert_eq!(reused_storage, blob_name);

        let img_msg_1 = db
            .insert_mensaje(
                &owner.id,
                &group_id,
                "ATTACHMENT|/api/v1/attachments/att_1.png|foto.png|1024|",
                None,
                "medios",
            )
            .expect("img1");
        let img_msg_2 = db
            .insert_mensaje(
                &owner.id,
                &group_id,
                &format!("ATTACHMENT|{}|foto_copia.png|1024|", reused.url),
                None,
                "medios",
            )
            .expect("img2");

        // Deleting first unseen photo returns tombstone "Foto eliminada" and keeps blob (refcount == 1)
        let (_, tomb1, orphan1) = db
            .delete_mensaje_authorized(&owner.id, &img_msg_1.id)
            .expect("del img1");
        assert_eq!(tomb1, "Foto eliminada");
        assert!(orphan1.is_none());

        // Deleting second unseen photo drops refcount to 0 -> returns blob_name for physical deletion!
        let (_, tomb2, orphan2) = db
            .delete_mensaje_authorized(&owner.id, &img_msg_2.id)
            .expect("del img2");
        assert_eq!(tomb2, "Foto eliminada");
        assert_eq!(orphan2.as_deref(), Some(blob_name.as_str()));

        // Once another participant marks conversation read, author CANNOT delete that seen message
        db.mark_conversation_read(&owner.id, &group_id).expect("read");
        assert!(db.delete_mensaje_authorized(&member.id, &m_ok.id).is_err());

        // Calendar past-date guard: yesterday MUST be rejected, today MUST succeed
        let today = chrono::Local::now().date_naive();
        let yesterday = today - chrono::Duration::days(1);
        assert!(db
            .insert_fecha_ocupada(
                &owner.id,
                &format!("{} 10:00", yesterday.format("%Y-%m-%d")),
                &format!("{} 11:00", yesterday.format("%Y-%m-%d")),
                "Pasado",
            )
            .is_err());
        assert!(db
            .insert_fecha_ocupada(
                &owner.id,
                &format!("{} 10:00", today.format("%Y-%m-%d")),
                &format!("{} 11:00", today.format("%Y-%m-%d")),
                "Hoy",
            )
            .is_ok());

        // Authoritative call duration chat log: solo call = 0 logs; >=2 -> <=1 = exactly 1 CALL_LOG message
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("tokio rt");
        rt.block_on(async {
            let hub = WsHub::default();
            // Solo invite + hangup -> NO call log
            hub.record_call_join(&group_id, &owner.id).await;
            assert!(hub.record_call_leave(&group_id, &owner.id).await.is_none());

            // Multi-user call (3 peers): leaving 3->2 emits None, leaving 2->1 emits Some, leaving 1->0 emits None
            hub.record_call_join(&group_id, &owner.id).await;
            hub.record_call_join(&group_id, &admin1.id).await;
            hub.record_call_join(&group_id, &member.id).await;
            assert!(hub.record_call_leave(&group_id, &member.id).await.is_none());
            let (author, dur, peak) = hub
                .record_call_leave(&group_id, &admin1.id)
                .await
                .expect("should emit call log when dropping from 2 to 1");
            assert_eq!(author, owner.id);
            assert!(dur >= 1);
            assert_eq!(peak, 3);
            assert!(hub.record_call_leave(&group_id, &owner.id).await.is_none());

            let call_msg = db
                .insert_call_log_message(&author, &group_id, dur, peak)
                .expect("persist call log");
            assert_eq!(call_msg.id_tipo_mensaje, "tipo_llamada");
            assert_eq!(call_msg.contenido, format!("CALL_LOG|{dur}|3"));
        });

        let _ = std::fs::remove_file(&tmp);
    }
}
