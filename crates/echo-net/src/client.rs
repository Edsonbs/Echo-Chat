//! Hardened HTTPS/HTTP REST client communicating with `echo-server` over pure-Rust `rustls`.

use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use reqwest::multipart::{Form, Part};
use serde::Deserialize;
use serde_json::json;

use crate::protocol::{
    AccountBackupKeyResponse, AckMessagesResponse, AuthChallengeResponse, AuthResponse,
    AuthStepResponse, CheckAttachmentHashResponse, DeleteMessageResponse, MensajeDto,
    ParticipanteDto, UploadAttachmentResponse, UploadAvatarResponse, UsuarioDto,
    WorkspaceSnapshotDto,
};

static SHARED_HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn shared_http_client() -> reqwest::Client {
    SHARED_HTTP_CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(20))
                .connect_timeout(Duration::from_secs(8))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        })
        .clone()
}

/// Pre-warms the shared `rustls` / Windows Root CA HTTP client pool on a background thread
/// during early startup so `EchoApiClient::new` returns in `<1 µs`.
pub fn prewarm_http_client() {
    let _ = shared_http_client();
}

/// Pure string helper computing the WebSocket endpoint (`wss://.../ws` or `ws://.../ws`)
/// without constructing an HTTP client or loading TLS root certificates.
#[must_use]
pub fn http_to_ws_url(base_url: &str) -> String {
    let clean = normalize_server_url(base_url);
    let ws_base = clean
        .strip_prefix("https://")
        .map(|rest| format!("wss://{rest}"))
        .or_else(|| {
            clean
                .strip_prefix("http://")
                .map(|rest| format!("ws://{rest}"))
        })
        .unwrap_or_else(|| format!("ws://{clean}"));
    format!("{ws_base}/ws")
}

#[derive(Deserialize)]
struct ServerErrorBody {
    error: String,
}

/// Async REST client bound to an `echo-server` base URL and optional bearer token.
#[derive(Debug, Clone)]
pub struct EchoApiClient {
    base_url: String,
    token: Option<String>,
    http: reqwest::Client,
}

impl EchoApiClient {
    /// Creates a new API client targeting `base_url` (e.g. `https://echo.tudominio.com` or `http://127.0.0.1:8080`).
    #[must_use]
    pub fn new(base_url: &str, token: Option<String>) -> Self {
        let clean_url = normalize_server_url(base_url);
        Self {
            base_url: clean_url,
            token,
            http: shared_http_client(),
        }
    }

    /// Returns the normalized HTTP(S) base URL.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Returns the current bearer session token, if authenticated.
    #[must_use]
    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// Computes the WebSocket endpoint (`wss://.../ws` or `ws://.../ws`).
    #[must_use]
    pub fn ws_url(&self) -> String {
        http_to_ws_url(&self.base_url)
    }

    fn auth_header(&self) -> Result<String, String> {
        self.token
            .as_deref()
            .map(|t| format!("Bearer {t}"))
            .ok_or_else(|| "Sesión no iniciada.".to_owned())
    }

    async fn parse_json_response<T: serde::de::DeserializeOwned>(
        resp: reqwest::Response,
    ) -> Result<T, String> {
        let status = resp.status();
        if status.is_success() {
            resp.json::<T>()
                .await
                .map_err(|e| format!("Respuesta inválida del servidor: {e}"))
        } else {
            let text = resp.text().await.unwrap_or_default();
            if let Ok(parsed) = serde_json::from_str::<ServerErrorBody>(&text) {
                Err(parsed.error)
            } else {
                Err(format!("Error HTTP {}: {}", status.as_u16(), text))
            }
        }
    }

    async fn expect_ok(resp: reqwest::Response) -> Result<(), String> {
        let status = resp.status();
        if status.is_success() {
            Ok(())
        } else {
            let text = resp.text().await.unwrap_or_default();
            if let Ok(parsed) = serde_json::from_str::<ServerErrorBody>(&text) {
                Err(parsed.error)
            } else {
                Err(format!("Error HTTP {}: {}", status.as_u16(), text))
            }
        }
    }

    /// Registers a brand-new user account (returns 10-minute email verification challenge or session).
    ///
    /// # Errors
    ///
    /// Returns a human-readable Spanish error message if validation, domain allowlist, network, or conflict fails.
    pub async fn register(
        &self,
        nombre: &str,
        id_publico: &str,
        correo: &str,
        contrasena: &str,
        descripcion: Option<&str>,
        color_hex: Option<&str>,
    ) -> Result<AuthStepResponse, String> {
        let url = format!("{}/api/v1/auth/register", self.base_url);
        let resp = self
            .http
            .post(url)
            .json(&json!({
                "nombre": nombre,
                "id_publico": id_publico,
                "correo": correo,
                "contrasena": contrasena,
                "descripcion": descripcion,
                "url_foto_perfil": color_hex,
            }))
            .send()
            .await
            .map_err(|e| format!("No se pudo conectar con el servidor: {e}"))?;
        Self::parse_json_response(resp).await
    }

    /// Authenticates an existing user with email/handle + password (returns 10-minute email 2FA challenge or session).
    ///
    /// # Errors
    ///
    /// Returns a Spanish error string on invalid credentials or network failure.
    pub async fn login(&self, correo: &str, contrasena: &str) -> Result<AuthStepResponse, String> {
        let url = format!("{}/api/v1/auth/login", self.base_url);
        let resp = self
            .http
            .post(url)
            .json(&json!({
                "correo": correo,
                "contrasena": contrasena,
            }))
            .send()
            .await
            .map_err(|e| format!("No se pudo conectar con el servidor: {e}"))?;
        Self::parse_json_response(resp).await
    }

    /// Submits the 6-digit verification code sent by email to complete registration or login.
    ///
    /// # Errors
    ///
    /// Returns a Spanish error string if the code is wrong, expired (> 10 min), or rate-limited.
    pub async fn verify_auth_code(
        &self,
        challenge_id: &str,
        code: &str,
    ) -> Result<AuthResponse, String> {
        let url = format!("{}/api/v1/auth/verify-code", self.base_url);
        let resp = self
            .http
            .post(url)
            .json(&json!({
                "challenge_id": challenge_id,
                "code": code,
            }))
            .send()
            .await
            .map_err(|e| format!("No se pudo verificar el código: {e}"))?;
        Self::parse_json_response(resp).await
    }

    /// Requests a fresh 6-digit verification code email for an existing pending challenge.
    ///
    /// # Errors
    ///
    /// Returns an error if the challenge expired or rate limits are exceeded.
    pub async fn resend_auth_code(
        &self,
        challenge_id: &str,
    ) -> Result<AuthChallengeResponse, String> {
        let url = format!("{}/api/v1/auth/resend-code", self.base_url);
        let resp = self
            .http
            .post(url)
            .json(&json!({
                "challenge_id": challenge_id,
            }))
            .send()
            .await
            .map_err(|e| format!("No se pudo reenviar el código: {e}"))?;
        Self::parse_json_response(resp).await
    }

    /// Validates the stored session token and returns the authenticated user profile.
    ///
    /// # Errors
    ///
    /// Returns an error if the session expired, was revoked, or the server is unreachable.
    pub async fn me(&self) -> Result<UsuarioDto, String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/auth/me", self.base_url);
        let resp = self
            .http
            .get(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("No se pudo verificar la sesión: {e}"))?;
        Self::parse_json_response(resp).await
    }

    /// Revokes the active session token on the server.
    ///
    /// # Errors
    ///
    /// Returns an error if the network call fails.
    pub async fn logout(&self) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/auth/logout", self.base_url);
        let resp = self
            .http
            .post(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error cerrando sesión: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Fetches the complete workspace snapshot (profile, conversations, friends, requests, schedules).
    ///
    /// # Errors
    ///
    /// Returns an error if unauthorized or unreachable.
    pub async fn sync_workspace(&self) -> Result<WorkspaceSnapshotDto, String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/sync", self.base_url);
        let resp = self
            .http
            .get(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error sincronizando con el servidor: {e}"))?;
        Self::parse_json_response(resp).await
    }

    /// Lists messages in a conversation (with optional `#tag` and search filter).
    ///
    /// # Errors
    ///
    /// Returns an error on network or permission failure.
    pub async fn list_messages(
        &self,
        conv_id: &str,
        tag: Option<&str>,
        q: Option<&str>,
    ) -> Result<Vec<MensajeDto>, String> {
        self.list_messages_paged(conv_id, tag, q, None, Some(50), Some(3))
            .await
    }

    /// Lists paginated messages in a conversation:
    /// - Initial load (`before_id = None`): recent `since_days` (default 3 days) or latest `limit` messages.
    /// - Older history load (`before_id = Some(oldest_id)`): next `limit` older messages before that cursor.
    ///
    /// # Errors
    ///
    /// Returns an error on network or permission failure.
    pub async fn list_messages_paged(
        &self,
        conv_id: &str,
        tag: Option<&str>,
        q: Option<&str>,
        before_id: Option<&str>,
        limit: Option<u32>,
        since_days: Option<u32>,
    ) -> Result<Vec<MensajeDto>, String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/conversations/{conv_id}/messages", self.base_url);
        let mut req = self.http.get(url).header("Authorization", auth);
        let mut params: Vec<(&str, String)> = Vec::new();
        if let Some(t) = tag {
            params.push(("tag", t.to_owned()));
        }
        if let Some(query) = q.filter(|s| !s.trim().is_empty()) {
            params.push(("q", query.to_owned()));
        }
        if let Some(bid) = before_id.filter(|s| !s.trim().is_empty()) {
            params.push(("before_id", bid.to_owned()));
        }
        if let Some(lim) = limit {
            params.push(("limit", lim.to_string()));
        }
        if let Some(days) = since_days {
            params.push(("since_days", days.to_string()));
        }
        if !params.is_empty() {
            req = req.query(&params);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("Error cargando mensajes: {e}"))?;
        Self::parse_json_response(resp).await
    }

    /// Lists participants and roles of a conversation.
    ///
    /// # Errors
    ///
    /// Returns an error on network or permission failure.
    pub async fn list_participants(&self, conv_id: &str) -> Result<Vec<ParticipanteDto>, String> {
        let auth = self.auth_header()?;
        let url = format!(
            "{}/api/v1/conversations/{conv_id}/participants",
            self.base_url
        );
        let resp = self
            .http
            .get(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error cargando participantes: {e}"))?;
        Self::parse_json_response(resp).await
    }

    /// Sends a persistent message in real time to `conv_id`.
    ///
    /// # Errors
    ///
    /// Returns an error if sending fails.
    pub async fn send_message(
        &self,
        conv_id: &str,
        contenido: &str,
        reply_to: Option<&str>,
        tipo: &str,
    ) -> Result<MensajeDto, String> {
        self.send_message_with_reply_hint(conv_id, contenido, reply_to, tipo, None, None)
            .await
    }

    /// Sends a message with optional local reply author/preview snapshots so replying to locally
    /// archived messages whose parent was already purged from the server still displays cleanly.
    ///
    /// # Errors
    ///
    /// Returns an error string on network or validation failure.
    pub async fn send_message_with_reply_hint(
        &self,
        conv_id: &str,
        contenido: &str,
        reply_to: Option<&str>,
        tipo: &str,
        reply_author_hint: Option<&str>,
        reply_preview_hint: Option<&str>,
    ) -> Result<MensajeDto, String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/conversations/{conv_id}/messages", self.base_url);
        let resp = self
            .http
            .post(url)
            .header("Authorization", auth)
            .json(&json!({
                "contenido": contenido,
                "id_mensaje_respondido": reply_to,
                "id_tipo_mensaje": tipo,
                "reply_author_hint": reply_author_hint,
                "reply_preview_hint": reply_preview_hint,
            }))
            .send()
            .await
            .map_err(|e| format!("Error enviando mensaje: {e}"))?;
        Self::parse_json_response(resp).await
    }

    /// Confirms to `echo-server` that `message_ids` (and any inline media) are durably stored in
    /// the local vault so the server immediately purges delivered transient copies.
    ///
    /// # Errors
    ///
    /// Returns an error string if the request fails.
    pub async fn ack_messages(&self, message_ids: &[String]) -> Result<AckMessagesResponse, String> {
        if message_ids.is_empty() {
            return Ok(AckMessagesResponse {
                acknowledged: 0,
                purged_messages: 0,
                purged_files: 0,
            });
        }
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/messages/ack", self.base_url);
        let resp = self
            .http
            .post(url)
            .header("Authorization", auth)
            .json(&json!({ "message_ids": message_ids }))
            .send()
            .await
            .map_err(|e| format!("Error confirmando entrega: {e}"))?;
        Self::parse_json_response(resp).await
    }

    /// Acknowledges and clears 30-day delivery expiration notices once recorded in the local vault.
    ///
    /// # Errors
    ///
    /// Returns an error string on failure.
    pub async fn ack_delivery_failures(&self, failure_ids: &[String]) -> Result<(), String> {
        if failure_ids.is_empty() {
            return Ok(());
        }
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/messages/delivery-failures/ack", self.base_url);
        let resp = self
            .http
            .post(url)
            .header("Authorization", auth)
            .json(&json!({ "failure_ids": failure_ids }))
            .send()
            .await
            .map_err(|e| format!("Error confirmando avisos de expiración: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Retrieves the authenticated account's 256-bit backup secret for account-bound `.echobackup` encryption.
    ///
    /// # Errors
    ///
    /// Returns an error string on network or auth failure.
    pub async fn fetch_account_backup_key(&self) -> Result<AccountBackupKeyResponse, String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/account/backup-key", self.base_url);
        let resp = self
            .http
            .get(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error obteniendo clave de copia de seguridad: {e}"))?;
        Self::parse_json_response(resp).await
    }

    /// Marks a conversation as read or unread on the server.
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    pub async fn mark_conversation(&self, conv_id: &str, read: bool) -> Result<(), String> {
        let auth = self.auth_header()?;
        let suffix = if read { "read" } else { "unread" };
        let url = format!("{}/api/v1/conversations/{conv_id}/{suffix}", self.base_url);
        let resp = self
            .http
            .post(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error actualizando lectura: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Deletes an unseen own message within 5 minutes and returns the tombstone metadata.
    ///
    /// # Errors
    ///
    /// Returns an error if already seen, older than 5 minutes, unauthorized, or network fails.
    pub async fn delete_message(&self, msg_id: &str) -> Result<DeleteMessageResponse, String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/messages/{msg_id}", self.base_url);
        let resp = self
            .http
            .delete(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error eliminando mensaje: {e}"))?;
        Self::parse_json_response(resp).await
    }

    /// Uploads pre-normalized avatar image bytes and returns its server URL.
    ///
    /// # Errors
    ///
    /// Returns an error if authentication or upload fails.
    pub async fn upload_avatar_bytes(
        &self,
        bytes: Vec<u8>,
        file_name: &str,
    ) -> Result<UploadAvatarResponse, String> {
        let auth = self.auth_header()?;
        let fname = if file_name.trim().is_empty() {
            "avatar.png".to_owned()
        } else {
            file_name.to_owned()
        };
        let part = Part::bytes(bytes).file_name(fname);
        let form = Form::new().part("file", part);
        let url = format!("{}/api/v1/avatars", self.base_url);
        let resp = self
            .http
            .post(url)
            .header("Authorization", auth)
            .multipart(form)
            .send()
            .await
            .map_err(|e| format!("Error subiendo foto de perfil: {e}"))?;
        Self::parse_json_response(resp).await
    }

    /// Uploads a profile avatar image from disk and returns its server URL.
    ///
    /// # Errors
    ///
    /// Returns an error if file reading or upload fails.
    pub async fn upload_avatar(&self, path: &Path) -> Result<UploadAvatarResponse, String> {
        let bytes = tokio::fs::read(path)
            .await
            .map_err(|e| format!("No se pudo leer la imagen: {e}"))?;
        let fname = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("avatar.png");
        self.upload_avatar_bytes(bytes, fname).await
    }

    /// Downloads an avatar or attachment image/file from the server into bytes.
    ///
    /// # Errors
    ///
    /// Returns an error on network or permission failure.
    pub async fn download_bytes(&self, relative_or_full_path: &str) -> Result<Vec<u8>, String> {
        let auth = self.auth_header()?;
        let trimmed = relative_or_full_path.trim();
        // Zero-Trust: NEVER send our Bearer token to any host other than the configured `self.base_url`!
        let url = if trimmed.starts_with("/api/v1/") {
            format!("{}{}", self.base_url, trimmed)
        } else if trimmed.starts_with(&self.base_url)
            && trimmed[self.base_url.len()..].starts_with("/api/v1/")
        {
            trimmed.to_owned()
        } else {
            return Err(
                "Bloqueada descarga no autorizada fuera del servidor de Echo configurado."
                    .to_owned(),
            );
        };
        let resp = self
            .http
            .get(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error descargando archivo: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Error descargando archivo ({})", resp.status()));
        }
        resp.bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| format!("Error leyendo bytes: {e}"))
    }

    /// Uploads a chat attachment file to `conv_id` with zero-bandwidth SHA-256 deduplication:
    /// if the exact file already exists on the server, skips uploading bytes and reuses the stored blob!
    ///
    /// # Errors
    ///
    /// Returns an error if file reading or upload fails.
    pub async fn upload_attachment(
        &self,
        conv_id: &str,
        path: &Path,
    ) -> Result<UploadAttachmentResponse, String> {
        let auth = self.auth_header()?;
        let bytes = tokio::fs::read(path)
            .await
            .map_err(|e| format!("No se pudo leer el adjunto: {e}"))?;
        let fname = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("archivo")
            .to_owned();

        // 1. Content-addressed dedup preflight check: avoids re-uploading identical files!
        let sha256_hex = compute_sha256_hex(&bytes);
        let check_url = format!(
            "{}/api/v1/conversations/{conv_id}/attachments/check",
            self.base_url
        );
        if let Ok(check_resp) = self
            .http
            .post(check_url)
            .header("Authorization", &auth)
            .json(&json!({
                "sha256": sha256_hex,
                "file_name": fname,
                "size_bytes": u64::try_from(bytes.len()).unwrap_or(0),
            }))
            .send()
            .await
        {
            if let Ok(parsed) = Self::parse_json_response::<CheckAttachmentHashResponse>(check_resp).await {
                if parsed.exists {
                    if let Some(att) = parsed.attachment {
                        return Ok(att);
                    }
                }
            }
        }

        // 2. First-time upload: stream bytes once to server
        let part = Part::bytes(bytes).file_name(fname);
        let form = Form::new().part("file", part);
        let url = format!("{}/api/v1/conversations/{conv_id}/attachments", self.base_url);
        let resp = self
            .http
            .post(url)
            .header("Authorization", auth)
            .multipart(form)
            .send()
            .await
            .map_err(|e| format!("Error subiendo archivo: {e}"))?;
        Self::parse_json_response(resp).await
    }

    /// Updates local user profile attributes.
    ///
    /// # Errors
    ///
    /// Returns an error if rejected by the server.
    pub async fn update_profile(
        &self,
        nombre: &str,
        id_publico: &str,
        correo: &str,
        descripcion: &str,
        estado_id: &str,
        url_foto_perfil: &str,
    ) -> Result<UsuarioDto, String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/users/me", self.base_url);
        let resp = self
            .http
            .put(url)
            .header("Authorization", auth)
            .json(&json!({
                "nombre": nombre,
                "id_publico": id_publico,
                "correo": correo,
                "descripcion": descripcion,
                "estado_id": estado_id,
                "url_foto_perfil": url_foto_perfil,
            }))
            .send()
            .await
            .map_err(|e| format!("Error guardando perfil: {e}"))?;
        Self::parse_json_response(resp).await
    }

    /// Updates local presence status.
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    pub async fn update_status(&self, estado_id: &str) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/users/me/status", self.base_url);
        let resp = self
            .http
            .put(url)
            .header("Authorization", auth)
            .json(&json!({ "estado_id": estado_id }))
            .send()
            .await
            .map_err(|e| format!("Error actualizando estado: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Fetches any user's public profile by `@handle` or ID.
    ///
    /// # Errors
    ///
    /// Returns an error if not found.
    pub async fn inspect_user(&self, handle_or_id: &str) -> Result<UsuarioDto, String> {
        let auth = self.auth_header()?;
        let clean = handle_or_id.trim().trim_start_matches('@');
        let url = format!("{}/api/v1/users/{clean}", self.base_url);
        let resp = self
            .http
            .get(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error buscando usuario: {e}"))?;
        Self::parse_json_response(resp).await
    }

    /// Sends a friend request to a real registered `@handle`.
    ///
    /// # Errors
    ///
    /// Returns an error if the user does not exist or is already a friend.
    pub async fn send_friend_request(&self, handle: &str) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/friends/requests", self.base_url);
        let resp = self
            .http
            .post(url)
            .header("Authorization", auth)
            .json(&json!({ "handle": handle }))
            .send()
            .await
            .map_err(|e| format!("Error enviando solicitud: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Accepts a pending friend request.
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    pub async fn accept_friend_request(&self, requester_id: &str) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!(
            "{}/api/v1/friends/requests/{requester_id}/accept",
            self.base_url
        );
        let resp = self
            .http
            .post(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error aceptando solicitud: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Rejects or cancels a friend request.
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    pub async fn reject_or_cancel_request(&self, other_id: &str) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/friends/requests/{other_id}", self.base_url);
        let resp = self
            .http
            .delete(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error cancelando solicitud: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Removes an existing friend.
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    pub async fn remove_friend(&self, friend_id: &str) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/friends/{friend_id}", self.base_url);
        let resp = self
            .http
            .delete(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error eliminando amigo: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Creates a new group or opens/creates a 1-on-1 DM.
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    pub async fn create_conversation(
        &self,
        nombre: &str,
        descripcion: &str,
        es_grupo: bool,
        participant_ids: &[String],
    ) -> Result<String, String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/conversations", self.base_url);
        let resp = self
            .http
            .post(url)
            .header("Authorization", auth)
            .json(&json!({
                "nombre": nombre,
                "descripcion": descripcion,
                "es_grupo": es_grupo,
                "participant_ids": participant_ids,
            }))
            .send()
            .await
            .map_err(|e| format!("Error creando conversación: {e}"))?;
        let val: serde_json::Value = Self::parse_json_response(resp).await?;
        val.get("id")
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .ok_or_else(|| "Respuesta sin ID de conversación.".to_owned())
    }

    /// Updates group metadata (Owner/Admin only).
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    pub async fn update_conversation(
        &self,
        conv_id: &str,
        nombre: &str,
        descripcion: &str,
        url_foto: &str,
    ) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/conversations/{conv_id}", self.base_url);
        let resp = self
            .http
            .put(url)
            .header("Authorization", auth)
            .json(&json!({
                "nombre": nombre,
                "descripcion": descripcion,
                "url_foto": url_foto,
            }))
            .send()
            .await
            .map_err(|e| format!("Error editando grupo: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Leaves a conversation or group.
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    pub async fn leave_conversation(&self, conv_id: &str) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/conversations/{conv_id}/leave", self.base_url);
        let resp = self
            .http
            .post(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error saliendo del grupo: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Permanently deletes a group (Owner only).
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    pub async fn delete_group(&self, conv_id: &str) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/conversations/{conv_id}", self.base_url);
        let resp = self
            .http
            .delete(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error eliminando grupo: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Adds a member to a group (Owner/Admin only).
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    pub async fn add_member(&self, conv_id: &str, user_id: &str) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!(
            "{}/api/v1/conversations/{conv_id}/participants",
            self.base_url
        );
        let resp = self
            .http
            .post(url)
            .header("Authorization", auth)
            .json(&json!({ "user_id": user_id }))
            .send()
            .await
            .map_err(|e| format!("Error añadiendo miembro: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Changes a group participant's role (`rol_admin`, `rol_member`, `rol_owner`).
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    pub async fn change_member_role(
        &self,
        conv_id: &str,
        user_id: &str,
        rol_id: &str,
    ) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!(
            "{}/api/v1/conversations/{conv_id}/participants/role",
            self.base_url
        );
        let resp = self
            .http
            .put(url)
            .header("Authorization", auth)
            .json(&json!({ "user_id": user_id, "rol_id": rol_id }))
            .send()
            .await
            .map_err(|e| format!("Error cambiando rol: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Expels a member from a group.
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    pub async fn kick_member(&self, conv_id: &str, target_id: &str) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!(
            "{}/api/v1/conversations/{conv_id}/participants/{target_id}",
            self.base_url
        );
        let resp = self
            .http
            .delete(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error expulsando miembro: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Applies a temporary group timeout (kicks from call + blocks rejoining & chatting until expiry).
    ///
    /// # Errors
    ///
    /// Returns an error if caller lacks hierarchy rank or network fails.
    pub async fn apply_member_timeout(
        &self,
        conv_id: &str,
        target_id: &str,
        duration_secs: u64,
    ) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/conversations/{conv_id}/timeouts", self.base_url);
        let resp = self
            .http
            .post(url)
            .header("Authorization", auth)
            .json(&json!({
                "user_id": target_id,
                "duration_secs": duration_secs,
            }))
            .send()
            .await
            .map_err(|e| format!("Error aplicando expulsión temporal: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Removes an active temporary timeout so the member can immediately chat and rejoin calls.
    ///
    /// # Errors
    ///
    /// Returns an error if caller lacks permission or network fails.
    pub async fn lift_member_timeout(&self, conv_id: &str, target_id: &str) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!(
            "{}/api/v1/conversations/{conv_id}/timeouts/{target_id}",
            self.base_url
        );
        let resp = self
            .http
            .delete(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error quitando expulsión temporal: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Creates a weekly schedule profile.
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    pub async fn create_schedule(
        &self,
        nombre_horario: &str,
        dias_semana: &str,
        hora_inicio: &str,
        hora_fin: &str,
    ) -> Result<String, String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/schedules", self.base_url);
        let resp = self
            .http
            .post(url)
            .header("Authorization", auth)
            .json(&json!({
                "nombre_horario": nombre_horario,
                "dias_semana": dias_semana,
                "hora_inicio": hora_inicio,
                "hora_fin": hora_fin,
            }))
            .send()
            .await
            .map_err(|e| format!("Error creando horario: {e}"))?;
        let val: serde_json::Value = Self::parse_json_response(resp).await?;
        Ok(val
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_owned())
    }

    /// Updates an existing weekly schedule profile.
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    pub async fn update_schedule(
        &self,
        id: &str,
        nombre_horario: &str,
        dias_semana: &str,
        hora_inicio: &str,
        hora_fin: &str,
    ) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/schedules/{id}", self.base_url);
        let resp = self
            .http
            .put(url)
            .header("Authorization", auth)
            .json(&json!({
                "nombre_horario": nombre_horario,
                "dias_semana": dias_semana,
                "hora_inicio": hora_inicio,
                "hora_fin": hora_fin,
            }))
            .send()
            .await
            .map_err(|e| format!("Error guardando horario: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Deletes a weekly schedule profile.
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    pub async fn delete_schedule(&self, id: &str) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/schedules/{id}", self.base_url);
        let resp = self
            .http
            .delete(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error eliminando horario: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Adds a busy date block.
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    pub async fn create_busy_date(
        &self,
        fecha_inicio: &str,
        fecha_fin: &str,
        motivo: &str,
    ) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/busy-dates", self.base_url);
        let resp = self
            .http
            .post(url)
            .header("Authorization", auth)
            .json(&json!({
                "fecha_inicio": fecha_inicio,
                "fecha_fin": fecha_fin,
                "motivo": motivo,
            }))
            .send()
            .await
            .map_err(|e| format!("Error añadiendo fecha ocupada: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Deletes a busy date block.
    ///
    /// # Errors
    ///
    /// Returns an error on failure.
    pub async fn delete_busy_date(&self, id: &str) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/busy-dates/{id}", self.base_url);
        let resp = self
            .http
            .delete(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error eliminando fecha ocupada: {e}"))?;
        Self::expect_ok(resp).await
    }
}

/// Normalizes a user-provided server URL (strips trailing slash, defaults to `http://` if localhost).
#[must_use]
pub fn normalize_server_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return "http://127.0.0.1:8080".to_owned();
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_owned()
    } else if trimmed.starts_with("127.0.0.1") || trimmed.starts_with("localhost") {
        format!("http://{trimmed}")
    } else {
        format!("https://{trimmed}")
    }
}

/// Pure-Rust FIPS 180-4 SHA-256 hex digest (zero extra crate dependencies) used for
/// pre-upload attachment deduplication so identical files are never transmitted twice.
#[must_use]
pub fn compute_sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4,
        0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe,
        0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f,
        0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da, 0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
        0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc,
        0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b,
        0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070, 0x19a4_c116,
        0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
        0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7,
        0xc671_78f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0x00);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.chunks_exact(64) {
        let mut w = [0_u32; 64];
        for (i, word) in w.iter_mut().take(16).enumerate() {
            let base = i * 4;
            *word = u32::from_be_bytes([
                block[base],
                block[base + 1],
                block[base + 2],
                block[base + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut digest = [0_u8; 32];
    for (i, word) in h.iter().enumerate() {
        digest[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    hex::encode(digest)
}
