//! Hardened HTTPS/HTTP REST client communicating with `echo-server` over pure-Rust `rustls`.

use std::path::Path;
use std::time::Duration;

use reqwest::multipart::{Form, Part};
use serde::Deserialize;
use serde_json::json;

use crate::protocol::{
    AuthResponse, MensajeDto, ParticipanteDto, UploadAttachmentResponse, UploadAvatarResponse,
    UsuarioDto, WorkspaceSnapshotDto,
};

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
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(8))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            base_url: clean_url,
            token,
            http,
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
        let ws_base = self
            .base_url
            .strip_prefix("https://")
            .map(|rest| format!("wss://{rest}"))
            .or_else(|| {
                self.base_url
                    .strip_prefix("http://")
                    .map(|rest| format!("ws://{rest}"))
            })
            .unwrap_or_else(|| format!("ws://{}", self.base_url));
        format!("{ws_base}/ws")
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

    /// Registers a brand-new user account and returns `(token, UsuarioDto)`.
    ///
    /// # Errors
    ///
    /// Returns a human-readable Spanish error message if validation, network, or conflict fails.
    pub async fn register(
        &self,
        nombre: &str,
        id_publico: &str,
        correo: &str,
        contrasena: &str,
        descripcion: Option<&str>,
        color_hex: Option<&str>,
    ) -> Result<AuthResponse, String> {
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

    /// Authenticates an existing user with email/handle + password.
    ///
    /// # Errors
    ///
    /// Returns a Spanish error string on invalid credentials or network failure.
    pub async fn login(&self, correo: &str, contrasena: &str) -> Result<AuthResponse, String> {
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
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/conversations/{conv_id}/messages", self.base_url);
        let mut req = self.http.get(url).header("Authorization", auth);
        let mut params: Vec<(&str, &str)> = Vec::new();
        if let Some(t) = tag {
            params.push(("tag", t));
        }
        if let Some(query) = q.filter(|s| !s.trim().is_empty()) {
            params.push(("q", query));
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
            }))
            .send()
            .await
            .map_err(|e| format!("Error enviando mensaje: {e}"))?;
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

    /// Deletes a message if authorized.
    ///
    /// # Errors
    ///
    /// Returns an error on unauthorized or network failure.
    pub async fn delete_message(&self, msg_id: &str) -> Result<(), String> {
        let auth = self.auth_header()?;
        let url = format!("{}/api/v1/messages/{msg_id}", self.base_url);
        let resp = self
            .http
            .delete(url)
            .header("Authorization", auth)
            .send()
            .await
            .map_err(|e| format!("Error eliminando mensaje: {e}"))?;
        Self::expect_ok(resp).await
    }

    /// Uploads a profile avatar image from disk and returns its server URL.
    ///
    /// # Errors
    ///
    /// Returns an error if file reading or upload fails.
    pub async fn upload_avatar(&self, path: &Path) -> Result<UploadAvatarResponse, String> {
        let auth = self.auth_header()?;
        let bytes = tokio::fs::read(path)
            .await
            .map_err(|e| format!("No se pudo leer la imagen: {e}"))?;
        let fname = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("avatar.png")
            .to_owned();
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

    /// Downloads an avatar or attachment image/file from the server into bytes.
    ///
    /// # Errors
    ///
    /// Returns an error on network or permission failure.
    pub async fn download_bytes(&self, relative_or_full_path: &str) -> Result<Vec<u8>, String> {
        let auth = self.auth_header()?;
        let url = if relative_or_full_path.starts_with("http://")
            || relative_or_full_path.starts_with("https://")
        {
            relative_or_full_path.to_owned()
        } else {
            format!("{}{}", self.base_url, relative_or_full_path)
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

    /// Uploads a chat attachment file to `conv_id`.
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
