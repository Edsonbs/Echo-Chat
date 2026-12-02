//! Hardened SQLite persistence layer for `echo-server`.
//!
//! Enforces parameterized queries, Argon2id password authentication, SHA-256 hashed session
//! tokens, strict group role hierarchy (`Propietario > Admin > Miembro`), and zero-trust
//! conversation membership verification on every read/write/signaling operation.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{Duration, Local, NaiveDate, NaiveDateTime};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::models::{
    AmigoDto, ConversacionDto, EstadoDto, ExpulsionTemporalDto, FechaOcupadaDto,
    HorarioSemanalDto, MensajeDto, ParticipanteDto, ProveedorCalendarioDto, SolicitudDto,
    UploadAttachmentResponse, UsuarioDto, WorkspaceSnapshotDto,
};
use crate::schema::{run_schema_migrations, seed_static_catalogs, SERVER_SCHEMA_DDL};
use crate::security::{
    constant_time_eq_bytes, dummy_password_check, generate_session_token,
    generate_verification_code, hash_password, hash_token, is_valid_timeout_duration,
    validate_display_name, validate_handle, validate_password, validate_popular_email,
    validate_safe_avatar_or_color, validate_status_id, MAX_DELETE_MESSAGE_SECS, MAX_MESSAGE_LEN,
    SESSION_LIFETIME_DAYS, VERIFICATION_CODE_TTL_SECS,
};

#[derive(Debug, Serialize, Deserialize)]
struct PendingRegisterPayload {
    nombre: String,
    id_publico: String,
    correo: String,
    pw_hash: String,
    descripcion: Option<String>,
    url_foto_perfil: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct PendingLoginPayload {
    user_id: String,
    nombre: String,
}

/// Server error carrying HTTP status code semantics + safe user-facing Spanish message.
#[derive(Debug)]
pub struct ApiError {
    pub status: axum::http::StatusCode,
    pub message: String,
}

impl ApiError {
    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self {
            status: axum::http::StatusCode::BAD_REQUEST,
            message: msg.into(),
        }
    }
    pub fn unauthorized(msg: impl Into<String>) -> Self {
        Self {
            status: axum::http::StatusCode::UNAUTHORIZED,
            message: msg.into(),
        }
    }
    pub fn forbidden(msg: impl Into<String>) -> Self {
        Self {
            status: axum::http::StatusCode::FORBIDDEN,
            message: msg.into(),
        }
    }
    pub fn not_found(msg: impl Into<String>) -> Self {
        Self {
            status: axum::http::StatusCode::NOT_FOUND,
            message: msg.into(),
        }
    }
    pub fn conflict(msg: impl Into<String>) -> Self {
        Self {
            status: axum::http::StatusCode::CONFLICT,
            message: msg.into(),
        }
    }
    pub fn internal(msg: impl Into<String>) -> Self {
        Self {
            status: axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            message: msg.into(),
        }
    }
}

pub type DbResult<T> = Result<T, ApiError>;

/// Thread-safe SQLite database handle tuned for low-RAM 2-core Ubuntu Server deployments.
pub struct ServerDb {
    conn: Mutex<Connection>,
    #[allow(dead_code)]
    pub db_path: PathBuf,
}

impl ServerDb {
    /// Opens or creates the SQLite database in `WAL` mode, runs MER schema DDL,
    /// and seeds ONLY static reference catalogs (ZERO demo users/groups).
    pub fn open(path: impl AsRef<Path>) -> Result<Self, String> {
        let db_path = path.as_ref().to_path_buf();
        if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create DB directory: {e}"))?;
            }
        }
        let conn = Connection::open(&db_path).map_err(|e| format!("failed to open SQLite: {e}"))?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             PRAGMA cache_size = -16000;
             PRAGMA temp_store = MEMORY;
             PRAGMA mmap_size = 67108864;",
        )
        .map_err(|e| format!("failed to configure SQLite PRAGMAs: {e}"))?;
        conn.execute_batch(SERVER_SCHEMA_DDL)
            .map_err(|e| format!("failed to apply schema DDL: {e}"))?;
        run_schema_migrations(&conn);
        seed_static_catalogs(&conn)
            .map_err(|e| format!("failed to seed static lookup catalogs: {e}"))?;
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let _ = conn.execute(
            "DELETE FROM CODIGOS_VERIFICACION WHERE expira_en <= ?1",
            params![now_str],
        );
        let _ = conn.execute(
            "DELETE FROM SESIONES WHERE revocado = 1 OR expira_en <= ?1",
            params![now_str],
        );

        Ok(Self {
            conn: Mutex::new(conn),
            db_path,
        })
    }

    fn lock_conn(&self) -> DbResult<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| ApiError::internal("Error interno de sincronización de base de datos."))
    }

    // -------------------------------------------------------------------------
    // AUTHENTICATION, EMAIL 2FA CHALLENGES & SESSIONS
    // -------------------------------------------------------------------------

    /// Validates registration inputs (including server-side popular email domain allowlist),
    /// hashes the password with Argon2id, stores a 10-minute verification challenge in SQLite,
    /// and returns `(challenge_id, clean_email, clean_name, raw_6_digit_code)`.
    pub fn create_register_challenge(
        &self,
        nombre: &str,
        id_publico: &str,
        correo: &str,
        contrasena: &str,
        descripcion: Option<&str>,
        url_foto_perfil: Option<&str>,
    ) -> DbResult<(String, String, String, String)> {
        let clean_name = validate_display_name(nombre).map_err(ApiError::bad_request)?;
        let clean_handle = validate_handle(id_publico).map_err(ApiError::bad_request)?;
        let clean_email = validate_popular_email(correo).map_err(ApiError::bad_request)?;
        validate_password(contrasena).map_err(ApiError::bad_request)?;

        let clean_bio = descripcion
            .map(|b| b.trim().chars().take(240).collect::<String>())
            .filter(|b| !b.is_empty());
        let avatar = match url_foto_perfil.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => validate_safe_avatar_or_color(raw).map_err(ApiError::bad_request)?,
            None => "#6366F1".to_owned(),
        };

        let pw_hash = hash_password(contrasena).map_err(ApiError::internal)?;
        let payload = PendingRegisterPayload {
            nombre: clean_name.clone(),
            id_publico: clean_handle.clone(),
            correo: clean_email.clone(),
            pw_hash,
            descripcion: clean_bio,
            url_foto_perfil: avatar,
        };
        let payload_json = serde_json::to_string(&payload)
            .map_err(|_| ApiError::internal("Error preparando verificación."))?;

        let conn = self.lock_conn()?;
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let _ = conn.execute(
            "DELETE FROM CODIGOS_VERIFICACION WHERE expira_en <= ?1",
            params![now_str],
        );

        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM USUARIOS WHERE LOWER(correo) = ?1 OR LOWER(id_publico) = ?2 OR LOWER(nombre) = LOWER(?3)",
                params![clean_email, clean_handle, clean_name],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if exists > 0 {
            return Err(ApiError::conflict(
                "Ya existe una cuenta registrada con ese correo, @usuario o nombre.",
            ));
        }

        let challenge_id = format!("ver_{}", Uuid::now_v7().simple());
        let code = generate_verification_code();
        let code_hash = hash_token(&format!("{challenge_id}:{code}"));
        let expires = (Local::now() + Duration::seconds(VERIFICATION_CODE_TTL_SECS))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        conn.execute(
            "INSERT INTO CODIGOS_VERIFICACION (id, correo, proposito, codigo_hash, payload_json, expira_en, intentos, creado_en)
             VALUES (?1, ?2, 'register', ?3, ?4, ?5, 0, ?6)",
            params![challenge_id, clean_email, code_hash, payload_json, expires, now_str],
        )
        .map_err(|_| ApiError::internal("No se pudo iniciar la verificación de registro."))?;

        Ok((challenge_id, clean_email, clean_name, code))
    }

    /// Verifies email/handle + Argon2id password and creates a 10-minute login 2FA email challenge.
    /// Returns `(challenge_id, user_email, user_name, raw_6_digit_code)`.
    pub fn create_login_challenge(
        &self,
        correo: &str,
        contrasena: &str,
    ) -> DbResult<(String, String, String, String)> {
        let clean_input = correo.trim().to_lowercase();
        if clean_input.is_empty() || contrasena.is_empty() || contrasena.len() > 128 {
            dummy_password_check("invalid");
            return Err(ApiError::unauthorized("Credenciales inválidas."));
        }

        let conn = self.lock_conn()?;
        let row_opt: Option<(String, String, String, String)> = conn
            .query_row(
                "SELECT id, nombre, correo, contrasena FROM USUARIOS WHERE LOWER(correo) = ?1 OR LOWER(id_publico) = ?1 LIMIT 1",
                params![clean_input],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .ok();

        let Some((user_id, user_name, user_email, stored_hash)) = row_opt else {
            dummy_password_check(contrasena);
            return Err(ApiError::unauthorized("Credenciales inválidas."));
        };

        if !crate::security::verify_password(contrasena, &stored_hash) {
            return Err(ApiError::unauthorized("Credenciales inválidas."));
        }

        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let _ = conn.execute(
            "DELETE FROM CODIGOS_VERIFICACION WHERE expira_en <= ?1",
            params![now_str],
        );

        let challenge_id = format!("ver_{}", Uuid::now_v7().simple());
        let code = generate_verification_code();
        let code_hash = hash_token(&format!("{challenge_id}:{code}"));
        let expires = (Local::now() + Duration::seconds(VERIFICATION_CODE_TTL_SECS))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let payload_json = serde_json::to_string(&PendingLoginPayload {
            user_id,
            nombre: user_name.clone(),
        })
        .map_err(|_| ApiError::internal("Error preparando verificación."))?;

        conn.execute(
            "INSERT INTO CODIGOS_VERIFICACION (id, correo, proposito, codigo_hash, payload_json, expira_en, intentos, creado_en)
             VALUES (?1, ?2, 'login', ?3, ?4, ?5, 0, ?6)",
            params![challenge_id, user_email, code_hash, payload_json, expires, now_str],
        )
        .map_err(|_| ApiError::internal("No se pudo iniciar la verificación de inicio de sesión."))?;

        Ok((challenge_id, user_email, user_name, code))
    }

    /// Regenerates a fresh 6-digit 10-minute verification code for an existing pending challenge.
    /// Returns `(purpose, email, display_name, new_raw_code)`.
    pub fn resend_auth_challenge(
        &self,
        challenge_id: &str,
    ) -> DbResult<(String, String, String, String)> {
        let conn = self.lock_conn()?;
        let (correo, proposito, payload_json): (String, String, String) = conn
            .query_row(
                "SELECT correo, proposito, payload_json FROM CODIGOS_VERIFICACION WHERE id = ?1",
                params![challenge_id.trim()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(|_| {
                ApiError::not_found("La sesión de verificación ha caducado. Vuelve a intentarlo.")
            })?;

        let display_name = if proposito == "register" {
            serde_json::from_str::<PendingRegisterPayload>(&payload_json)
                .map(|p| p.nombre)
                .unwrap_or_else(|_| "Usuario".to_owned())
        } else {
            serde_json::from_str::<PendingLoginPayload>(&payload_json)
                .map(|p| p.nombre)
                .unwrap_or_else(|_| "Usuario".to_owned())
        };

        let code = generate_verification_code();
        let code_hash = hash_token(&format!("{}:{code}", challenge_id.trim()));
        let expires = (Local::now() + Duration::seconds(VERIFICATION_CODE_TTL_SECS))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        conn.execute(
            "UPDATE CODIGOS_VERIFICACION SET codigo_hash = ?1, expira_en = ?2, intentos = 0 WHERE id = ?3",
            params![code_hash, expires, challenge_id.trim()],
        )
        .map_err(|_| ApiError::internal("Error actualizando el código de verificación."))?;

        Ok((proposito, correo, display_name, code))
    }

    /// Deletes a pending verification challenge (e.g. if SMTP delivery fails so no stale row lingers).
    pub fn delete_auth_challenge(&self, challenge_id: &str) {
        if let Ok(conn) = self.lock_conn() {
            let _ = conn.execute(
                "DELETE FROM CODIGOS_VERIFICACION WHERE id = ?1",
                params![challenge_id],
            );
        }
    }

    /// Verifies the 6-digit email code (max 5 attempts, 10-minute expiry), completes pending
    /// registration or login, and returns the fresh bearer session `(raw_token, UsuarioDto)`.
    pub fn verify_auth_challenge(
        &self,
        challenge_id: &str,
        raw_code: &str,
    ) -> DbResult<(String, UsuarioDto)> {
        let clean_id = challenge_id.trim();
        let clean_code: String = raw_code.chars().filter(char::is_ascii_digit).collect();
        if clean_id.is_empty() || clean_code.len() != 6 {
            return Err(ApiError::bad_request(
                "Introduce el código numérico de 6 dígitos enviado a tu correo.",
            ));
        }

        let conn = self.lock_conn()?;
        let (proposito, expected_hash, payload_json, expira_en, intentos): (
            String,
            String,
            String,
            String,
            i64,
        ) = conn
            .query_row(
                "SELECT proposito, codigo_hash, payload_json, expira_en, intentos
                   FROM CODIGOS_VERIFICACION WHERE id = ?1",
                params![clean_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .map_err(|_| {
                ApiError::unauthorized("Código inválido o expirado. Solicita uno nuevo.")
            })?;

        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        if expira_en <= now_str {
            let _ = conn.execute(
                "DELETE FROM CODIGOS_VERIFICACION WHERE id = ?1",
                params![clean_id],
            );
            return Err(ApiError::unauthorized(
                "El código de verificación ha caducado (10 min). Solicita un código nuevo.",
            ));
        }
        if intentos >= 5 {
            let _ = conn.execute(
                "DELETE FROM CODIGOS_VERIFICACION WHERE id = ?1",
                params![clean_id],
            );
            return Err(ApiError::unauthorized(
                "Demasiados intentos fallidos. Solicita un nuevo código.",
            ));
        }

        let provided_hash = hash_token(&format!("{clean_id}:{clean_code}"));
        if !constant_time_eq_bytes(provided_hash.as_bytes(), expected_hash.as_bytes()) {
            let _ = conn.execute(
                "UPDATE CODIGOS_VERIFICACION SET intentos = intentos + 1 WHERE id = ?1",
                params![clean_id],
            );
            return Err(ApiError::unauthorized("Código de verificación incorrecto."));
        }

        let _ = conn.execute(
            "DELETE FROM CODIGOS_VERIFICACION WHERE id = ?1",
            params![clean_id],
        );

        let user_id = if proposito == "register" {
            let pending: PendingRegisterPayload = serde_json::from_str(&payload_json)
                .map_err(|_| ApiError::internal("Datos de registro pendientes inválidos."))?;
            let uid = format!("usr_{}", Uuid::now_v7().simple());
            conn.execute(
                "INSERT INTO USUARIOS (
                    id, nombre, correo, contrasena, fecha_creacion,
                    descripcion, estado, url_foto_perfil, id_publico, ultima_conexion
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'est_online', ?7, ?8, ?5)",
                params![
                    uid,
                    pending.nombre,
                    pending.correo,
                    pending.pw_hash,
                    now_str,
                    pending.descripcion,
                    pending.url_foto_perfil,
                    pending.id_publico,
                ],
            )
            .map_err(|_| {
                ApiError::conflict("No se pudo completar el registro (correo o @usuario ya en uso).")
            })?;
            uid
        } else {
            let pending: PendingLoginPayload = serde_json::from_str(&payload_json)
                .map_err(|_| ApiError::internal("Datos de inicio de sesión pendientes inválidos."))?;
            let _ = conn.execute(
                "UPDATE USUARIOS SET estado = 'est_online', ultima_conexion = ?1 WHERE id = ?2",
                params![now_str, pending.user_id],
            );
            pending.user_id
        };

        let raw_token = generate_session_token();
        let token_hash = hash_token(&raw_token);
        let expires = (Local::now() + Duration::days(SESSION_LIFETIME_DAYS))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        conn.execute(
            "INSERT INTO SESIONES (token_hash, id_usuario, creado_en, expira_en, revocado)
             VALUES (?1, ?2, ?3, ?4, 0)",
            params![token_hash, user_id, now_str, expires],
        )
        .map_err(|_| ApiError::internal("No se pudo abrir la sesión."))?;

        let user = query_usuario_by_id(&conn, &user_id)?;
        Ok((raw_token, user))
    }

    #[cfg(test)]
    pub fn register_user(
        &self,
        nombre: &str,
        id_publico: &str,
        correo: &str,
        contrasena: &str,
        descripcion: Option<&str>,
        url_foto_perfil: Option<&str>,
    ) -> DbResult<(String, UsuarioDto)> {
        let (challenge_id, _, _, code) = self.create_register_challenge(
            nombre,
            id_publico,
            correo,
            contrasena,
            descripcion,
            url_foto_perfil,
        )?;
        self.verify_auth_challenge(&challenge_id, &code)
    }

    #[cfg(test)]
    pub fn login_user(&self, correo: &str, contrasena: &str) -> DbResult<(String, UsuarioDto)> {
        let (challenge_id, _, _, code) = self.create_login_challenge(correo, contrasena)?;
        self.verify_auth_challenge(&challenge_id, &code)
    }

    pub fn validate_session(&self, raw_token: &str) -> DbResult<UsuarioDto> {
        let token = raw_token.trim();
        if token.len() != 64 {
            return Err(ApiError::unauthorized("Sesión inválida o expirada."));
        }
        let token_hash = hash_token(token);
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let conn = self.lock_conn()?;
        let user_id: String = conn
            .query_row(
                "SELECT id_usuario FROM SESIONES
                  WHERE token_hash = ?1 AND revocado = 0 AND expira_en > ?2",
                params![token_hash, now_str],
                |r| r.get(0),
            )
            .map_err(|_| ApiError::unauthorized("Sesión inválida o expirada."))?;
        query_usuario_by_id(&conn, &user_id)
    }

    pub fn revoke_session(&self, raw_token: &str) -> DbResult<()> {
        let token_hash = hash_token(raw_token.trim());
        let conn = self.lock_conn()?;
        let _ = conn.execute(
            "UPDATE SESIONES SET revocado = 1 WHERE token_hash = ?1",
            params![token_hash],
        );
        Ok(())
    }

    pub fn set_user_online_presence(&self, user_id: &str, online: bool) -> DbResult<()> {
        let conn = self.lock_conn()?;
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let new_state = if online { "est_online" } else { "est_offline" };
        let _ = conn.execute(
            "UPDATE USUARIOS SET estado = ?1, ultima_conexion = ?2 WHERE id = ?3",
            params![new_state, now_str, user_id],
        );
        Ok(())
    }

    /// Resets every user to `est_offline` on server startup so no stale online states persist across restarts.
    pub fn reset_all_users_offline(&self) {
        if let Ok(conn) = self.lock_conn() {
            let _ = conn.execute(
                "UPDATE USUARIOS SET estado = 'est_offline' WHERE estado != 'est_offline'",
                [],
            );
        }
    }

    /// Lists all distinct user IDs who are friends with `user_id` or share a conversation with them,
    /// used to push instant online/offline presence updates.
    #[must_use]
    pub fn list_related_user_ids(&self, user_id: &str) -> Vec<String> {
        let Ok(conn) = self.lock_conn() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT DISTINCT peer_id FROM (
                SELECT CASE WHEN id_usuario_1 = ?1 THEN id_usuario_2 ELSE id_usuario_1 END AS peer_id
                  FROM AMIGOS
                 WHERE id_usuario_1 = ?1 OR id_usuario_2 = ?1
                UNION
                SELECT p2.id_usuario AS peer_id
                  FROM PARTICIPANTES p1
                  JOIN PARTICIPANTES p2 ON p2.id_conversacion = p1.id_conversacion
                 WHERE p1.id_usuario = ?1 AND p2.id_usuario != ?1
             )",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![user_id], |r| r.get::<_, String>(0)) else {
            return Vec::new();
        };
        rows.flatten().collect()
    }

    // -------------------------------------------------------------------------
    // USERS & PROFILES
    // -------------------------------------------------------------------------

    pub fn get_usuario(&self, user_id: &str) -> DbResult<UsuarioDto> {
        let conn = self.lock_conn()?;
        query_usuario_by_id(&conn, user_id)
    }

    pub fn get_usuario_por_handle(&self, handle_or_id: &str) -> DbResult<UsuarioDto> {
        let clean = handle_or_id.trim().trim_start_matches('@').to_lowercase();
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT u.id, u.nombre, u.correo, u.fecha_creacion, u.descripcion,
                    u.estado, e.nombre, u.url_foto_perfil, u.id_publico, u.ultima_conexion
               FROM USUARIOS u
               JOIN ESTADOS e ON e.id = u.estado
              WHERE LOWER(u.id_publico) = ?1 OR LOWER(u.id) = ?1 OR LOWER(u.nombre) = ?1
              LIMIT 1",
            params![clean],
            map_usuario_row,
        )
        .map_err(|_| ApiError::not_found("Usuario no encontrado."))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_usuario_perfil(
        &self,
        actor_id: &str,
        nombre: &str,
        id_publico: &str,
        correo: &str,
        descripcion: &str,
        estado_id: &str,
        url_foto_perfil: &str,
    ) -> DbResult<(UsuarioDto, Option<String>)> {
        let clean_name = validate_display_name(nombre).map_err(ApiError::bad_request)?;
        let clean_handle = validate_handle(id_publico).map_err(ApiError::bad_request)?;
        let clean_email = validate_popular_email(correo).map_err(ApiError::bad_request)?;
        let clean_status = validate_status_id(estado_id).map_err(ApiError::bad_request)?;
        let clean_bio: String = descripcion.trim().chars().take(240).collect();
        let clean_photo =
            validate_safe_avatar_or_color(url_foto_perfil).map_err(ApiError::bad_request)?;
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

        let conn = self.lock_conn()?;
        let previous_photo: Option<String> = conn
            .query_row(
                "SELECT url_foto_perfil FROM USUARIOS WHERE id = ?1",
                params![actor_id],
                |r| r.get(0),
            )
            .ok()
            .flatten();

        conn.execute(
            "UPDATE USUARIOS
                SET nombre = ?1,
                    id_publico = ?2,
                    correo = ?3,
                    descripcion = ?4,
                    estado = ?5,
                    url_foto_perfil = ?6,
                    ultima_conexion = ?7
              WHERE id = ?8",
            params![
                clean_name,
                clean_handle,
                clean_email,
                clean_bio,
                clean_status,
                clean_photo,
                now_str,
                actor_id
            ],
        )
        .map_err(|_| {
            ApiError::conflict("Ese nombre, @usuario o correo ya está en uso por otra cuenta.")
        })?;
        let replaced_old = previous_photo.filter(|old| old != &clean_photo);
        let updated = query_usuario_by_id(&conn, actor_id)?;
        Ok((updated, replaced_old))
    }

    /// Updates a user's avatar URL and returns the previous `url_foto_perfil` so the server can delete it from disk.
    pub fn update_usuario_avatar(
        &self,
        actor_id: &str,
        avatar_url: &str,
    ) -> DbResult<Option<String>> {
        let conn = self.lock_conn()?;
        let previous: Option<String> = conn
            .query_row(
                "SELECT url_foto_perfil FROM USUARIOS WHERE id = ?1",
                params![actor_id],
                |r| r.get(0),
            )
            .ok()
            .flatten();

        conn.execute(
            "UPDATE USUARIOS SET url_foto_perfil = ?1 WHERE id = ?2",
            params![avatar_url, actor_id],
        )
        .map_err(|_| ApiError::internal("No se pudo actualizar la foto de perfil."))?;
        Ok(previous.filter(|old| old != avatar_url))
    }

    /// Lists all active `/api/v1/avatars/...` filenames currently referenced by users (for orphan GC on startup).
    #[must_use]
    pub fn list_active_avatar_filenames(&self) -> Vec<String> {
        let Ok(conn) = self.lock_conn() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT url_foto_perfil FROM USUARIOS WHERE url_foto_perfil LIKE '/api/v1/avatars/%'",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) else {
            return Vec::new();
        };
        rows.flatten()
            .filter_map(|url| url.strip_prefix("/api/v1/avatars/").map(str::to_owned))
            .collect()
    }

    pub fn update_usuario_estado(&self, actor_id: &str, estado_id: &str) -> DbResult<()> {
        let clean_status = validate_status_id(estado_id).map_err(ApiError::bad_request)?;
        let conn = self.lock_conn()?;
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        conn.execute(
            "UPDATE USUARIOS SET estado = ?1, ultima_conexion = ?2 WHERE id = ?3",
            params![clean_status, now_str, actor_id],
        )
        .map_err(|_| ApiError::bad_request("Estado inválido."))?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // FULL WORKSPACE SYNC
    // -------------------------------------------------------------------------

    pub fn build_workspace_snapshot(&self, actor_id: &str) -> DbResult<WorkspaceSnapshotDto> {
        let conn = self.lock_conn()?;
        let local_user = query_usuario_by_id(&conn, actor_id)?;
        let estados = query_estados(&conn)?;
        let conversaciones = query_conversaciones(&conn, actor_id)?;
        let amigos = query_amigos(&conn, actor_id)?;
        let solicitudes_pendientes = query_solicitudes_pendientes(&conn, actor_id)?;
        let solicitudes_enviadas = query_solicitudes_enviadas(&conn, actor_id)?;
        let horarios_semanales = query_horarios_visible(&conn, actor_id)?;
        let fechas_ocupadas = query_fechas_ocupadas_visible(&conn, actor_id)?;
        let proveedores_calendario = query_proveedores(&conn, actor_id)?;
        let expulsiones_activas = query_active_timeouts_visible(&conn, actor_id)?;
        let server_date = Local::now().format("%Y-%m-%d").to_string();

        Ok(WorkspaceSnapshotDto {
            local_user,
            estados,
            conversaciones,
            amigos,
            solicitudes_pendientes,
            solicitudes_enviadas,
            horarios_semanales,
            fechas_ocupadas,
            proveedores_calendario,
            expulsiones_activas,
            server_date,
        })
    }

    // -------------------------------------------------------------------------
    // AUTHORIZATION HELPERS & TEMPORARY TIMEOUTS (Zero Trust!)
    // -------------------------------------------------------------------------

    pub fn is_participant(&self, conversacion_id: &str, user_id: &str) -> bool {
        let Ok(conn) = self.conn.lock() else {
            return false;
        };
        conn.query_row(
            "SELECT 1 FROM PARTICIPANTES WHERE id_conversacion = ?1 AND id_usuario = ?2",
            params![conversacion_id, user_id],
            |_| Ok(true),
        )
        .unwrap_or(false)
    }

    pub fn get_group_role(&self, conversacion_id: &str, user_id: &str) -> Option<String> {
        let conn = self.conn.lock().ok()?;
        resolve_group_role(&conn, conversacion_id, user_id).ok()
    }

    /// Returns `Some((remaining_secs, expira_en))` if `user_id` currently has an active timeout in `conversacion_id`.
    pub fn active_timeout_remaining_secs(
        &self,
        conversacion_id: &str,
        user_id: &str,
    ) -> Option<(u64, String)> {
        let conn = self.conn.lock().ok()?;
        query_user_timeout(&conn, conversacion_id, user_id)
    }

    /// Applies a temporary timeout enforcing strict hierarchy:
    /// - Owner (`rol_owner`) can timeout anyone except another Owner.
    /// - Admin (`rol_admin`) can timeout ONLY normal members (`rol_member`) — NEVER another Admin or Owner!
    pub fn apply_timeout_authorized(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        target_user_id: &str,
        duration_secs: u64,
    ) -> DbResult<String> {
        if actor_id == target_user_id {
            return Err(ApiError::bad_request("No puedes expulsarte temporalmente a ti mismo."));
        }
        if !is_valid_timeout_duration(duration_secs) {
            return Err(ApiError::bad_request("Duración de expulsión temporal inválida."));
        }
        let conn = self.lock_conn()?;
        let actor_role = resolve_group_role(&conn, conversacion_id, actor_id)?;
        let target_role = resolve_group_role(&conn, conversacion_id, target_user_id)?;

        let allowed = match actor_role.as_str() {
            "rol_owner" => target_role != "rol_owner",
            "rol_admin" => target_role == "rol_member",
            _ => false,
        };
        if !allowed {
            return Err(ApiError::forbidden(
                "No tienes rango suficiente para expulsar temporalmente a este usuario.",
            ));
        }

        let expira_en = (Local::now() + Duration::seconds(i64::try_from(duration_secs).unwrap_or(30)))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        conn.execute(
            "INSERT OR REPLACE INTO EXPULSIONES_TEMPORALES (id_conversacion, id_usuario, expulsado_por, expira_en)
             VALUES (?1, ?2, ?3, ?4)",
            params![conversacion_id, target_user_id, actor_id, expira_en],
        )
        .map_err(|_| ApiError::internal("Error guardando expulsión temporal."))?;

        Ok(expira_en)
    }

    /// Removes an active temporary timeout so the member can immediately write and rejoin calls.
    pub fn lift_timeout_authorized(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        target_user_id: &str,
    ) -> DbResult<()> {
        let conn = self.lock_conn()?;
        let actor_role = resolve_group_role(&conn, conversacion_id, actor_id)?;
        let target_role = resolve_group_role(&conn, conversacion_id, target_user_id)?;
        let allowed = match actor_role.as_str() {
            "rol_owner" => target_role != "rol_owner",
            "rol_admin" => target_role == "rol_member",
            _ => false,
        };
        if !allowed {
            return Err(ApiError::forbidden(
                "No tienes permiso para quitar la expulsión temporal a este usuario.",
            ));
        }
        conn.execute(
            "DELETE FROM EXPULSIONES_TEMPORALES WHERE id_conversacion = ?1 AND id_usuario = ?2",
            params![conversacion_id, target_user_id],
        )
        .map_err(|_| ApiError::internal("Error quitando expulsión temporal."))?;
        Ok(())
    }

    pub fn list_participant_ids(&self, conversacion_id: &str) -> Vec<String> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut stmt) =
            conn.prepare("SELECT id_usuario FROM PARTICIPANTES WHERE id_conversacion = ?1")
        else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![conversacion_id], |r| r.get::<_, String>(0)) else {
            return Vec::new();
        };
        rows.filter_map(Result::ok).collect()
    }

    // -------------------------------------------------------------------------
    // CONVERSATIONS, MEMBERS & MULTI-ADMIN PERMISSIONS
    // -------------------------------------------------------------------------

    pub fn create_conversacion(
        &self,
        actor_id: &str,
        nombre: &str,
        descripcion: &str,
        es_grupo: bool,
        participant_ids: &[String],
    ) -> DbResult<String> {
        let mut conn = self.lock_conn()?;
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

        // For 1-on-1 DM: reuse existing DM if one already exists between these 2 users
        if !es_grupo {
            let other_id = participant_ids
                .iter()
                .find(|uid| uid.as_str() != actor_id)
                .ok_or_else(|| ApiError::bad_request("Debes elegir un contacto para el chat 1 a 1."))?;

            // Verify target user exists AND is an accepted friend (prevents unsolicited DM spam via modified client)
            let _ = query_usuario_by_id(&conn, other_id)?;
            if !are_friends(&conn, actor_id, other_id) {
                return Err(ApiError::forbidden(
                    "Solo puedes iniciar un chat directo con usuarios que sean tus amigos.",
                ));
            }

            let existing: Option<String> = conn
                .query_row(
                    "SELECT c.id FROM CONVERSACION c
                       JOIN PARTICIPANTES p1 ON p1.id_conversacion = c.id AND p1.id_usuario = ?1
                       JOIN PARTICIPANTES p2 ON p2.id_conversacion = c.id AND p2.id_usuario = ?2
                      WHERE c.id_propietario IS NULL
                        AND (SELECT COUNT(*) FROM PARTICIPANTES p3 WHERE p3.id_conversacion = c.id) = 2
                      LIMIT 1",
                    params![actor_id, other_id],
                    |r| r.get(0),
                )
                .ok();
            if let Some(id) = existing {
                return Ok(id);
            }

            let conv_id = format!("conv_dm_{}", Uuid::now_v7().simple());
            let tx = conn
                .transaction()
                .map_err(|_| ApiError::internal("Error iniciando transacción DM."))?;
            tx.execute(
                "INSERT INTO CONVERSACION (id, fecha_creacion, nombre, url_foto, id_propietario, descripcion)
                 VALUES (?1, ?2, NULL, NULL, NULL, 'Conversación directa')",
                params![conv_id, now_str],
            )
            .map_err(|_| ApiError::internal("Error creando conversación directa."))?;
            tx.execute(
                "INSERT INTO PARTICIPANTES (id_conversacion, id_usuario, fecha_union, id_ultimo_mensaje_leido)
                 VALUES (?1, ?2, ?3, NULL), (?1, ?4, ?3, NULL)",
                params![conv_id, actor_id, now_str, other_id],
            )
            .map_err(|_| ApiError::internal("Error insertando participantes DM."))?;
            tx.commit()
                .map_err(|_| ApiError::internal("Error guardando DM."))?;
            return Ok(conv_id);
        }

        // Group conversation
        let clean_name: String = nombre.trim().chars().take(60).collect();
        if clean_name.is_empty() {
            return Err(ApiError::bad_request(
                "El nombre del grupo no puede estar vacío.",
            ));
        }
        let clean_desc: String = descripcion.trim().chars().take(240).collect();
        let conv_id = format!("conv_{}", Uuid::now_v7().simple());

        let mut unique_members = vec![actor_id.to_owned()];
        for uid in participant_ids {
            if unique_members.len() >= 100 {
                break;
            }
            if !unique_members.contains(uid)
                && are_friends(&conn, actor_id, uid)
                && query_usuario_by_id(&conn, uid).is_ok()
            {
                unique_members.push(uid.clone());
            }
        }

        let tx = conn
            .transaction()
            .map_err(|_| ApiError::internal("Error iniciando transacción de grupo."))?;
        tx.execute(
            "INSERT INTO CONVERSACION (id, fecha_creacion, nombre, url_foto, id_propietario, descripcion)
             VALUES (?1, ?2, ?3, '#6366F1', ?4, ?5)",
            params![conv_id, now_str, clean_name, actor_id, clean_desc],
        )
        .map_err(|_| ApiError::internal("Error creando grupo."))?;

        for uid in &unique_members {
            tx.execute(
                "INSERT OR IGNORE INTO PARTICIPANTES (id_conversacion, id_usuario, fecha_union, id_ultimo_mensaje_leido)
                 VALUES (?1, ?2, ?3, NULL)",
                params![conv_id, uid, now_str],
            )
            .map_err(|_| ApiError::internal("Error añadiendo participante."))?;

            let rol = if uid == actor_id {
                "rol_owner"
            } else {
                "rol_member"
            };
            tx.execute(
                "INSERT OR IGNORE INTO PERMISOS_GRUPO (id_rol, id_usuario, id_conversacion)
                 VALUES (?1, ?2, ?3)",
                params![rol, uid, conv_id],
            )
            .map_err(|_| ApiError::internal("Error asignando rol."))?;
        }

        tx.commit()
            .map_err(|_| ApiError::internal("Error confirmando grupo."))?;
        Ok(conv_id)
    }

    pub fn list_participantes(
        &self,
        actor_id: &str,
        conversacion_id: &str,
    ) -> DbResult<Vec<ParticipanteDto>> {
        let conn = self.lock_conn()?;
        ensure_participant(&conn, conversacion_id, actor_id)?;

        let mut stmt = conn
            .prepare(
                "SELECT u.id, u.nombre, u.correo, u.fecha_creacion, u.descripcion,
                        u.estado, e.nombre, u.url_foto_perfil, u.id_publico, u.ultima_conexion,
                        p.fecha_union, p.id_ultimo_mensaje_leido,
                        CASE
                            WHEN c.id_propietario = u.id THEN 'rol_owner'
                            ELSE COALESCE(
                                (SELECT pg.id_rol FROM PERMISOS_GRUPO pg
                                  WHERE pg.id_conversacion = p.id_conversacion AND pg.id_usuario = u.id
                                  LIMIT 1),
                                'rol_member'
                            )
                        END AS resolved_rol_id,
                        CASE
                            WHEN c.id_propietario = u.id THEN 'Propietario'
                            ELSE COALESCE(
                                (SELECT r.nombre FROM PERMISOS_GRUPO pg
                                   JOIN ROLES r ON r.id = pg.id_rol
                                  WHERE pg.id_conversacion = p.id_conversacion AND pg.id_usuario = u.id
                                  LIMIT 1),
                                'Miembro'
                            )
                        END AS resolved_rol_nombre
                   FROM PARTICIPANTES p
                   JOIN CONVERSACION c ON c.id = p.id_conversacion
                   JOIN USUARIOS u ON u.id = p.id_usuario
                   JOIN ESTADOS e ON e.id = u.estado
                  WHERE p.id_conversacion = ?1
                  ORDER BY CASE WHEN c.id_propietario = u.id THEN 0 ELSE 1 END ASC, u.nombre ASC",
            )
            .map_err(|_| ApiError::internal("Error consultando participantes."))?;

        let rows = stmt
            .query_map(params![conversacion_id], |row| {
                let mut usuario = map_usuario_row(row)?;
                // Never leak other users' private email addresses
                if usuario.id != actor_id {
                    usuario.correo.clear();
                }
                Ok(ParticipanteDto {
                    usuario,
                    fecha_union: row.get(10)?,
                    id_ultimo_mensaje_leido: row.get(11)?,
                    rol_id: row.get(12)?,
                    rol_nombre: row.get(13)?,
                })
            })
            .map_err(|_| ApiError::internal("Error mapeando participantes."))?;

        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|_| ApiError::internal("Error leyendo participantes."))
    }

    pub fn update_conversacion_props(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        nombre: &str,
        descripcion: &str,
        url_foto: &str,
    ) -> DbResult<()> {
        let conn = self.lock_conn()?;
        let is_group: bool = conn
            .query_row(
                "SELECT id_propietario IS NOT NULL FROM CONVERSACION WHERE id = ?1",
                params![conversacion_id],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if !is_group {
            return Err(ApiError::forbidden(
                "Solo se pueden editar propiedades de conversaciones de grupo.",
            ));
        }
        let role = resolve_group_role(&conn, conversacion_id, actor_id)?;
        if role != "rol_owner" && role != "rol_admin" {
            return Err(ApiError::forbidden(
                "Solo el propietario o un administrador pueden editar el grupo.",
            ));
        }
        let clean_name: String = nombre.trim().chars().take(60).collect();
        if clean_name.is_empty() {
            return Err(ApiError::bad_request(
                "El nombre del grupo no puede estar vacío.",
            ));
        }
        let clean_photo =
            validate_safe_avatar_or_color(url_foto).map_err(ApiError::bad_request)?;
        conn.execute(
            "UPDATE CONVERSACION SET nombre = ?1, descripcion = ?2, url_foto = ?3 WHERE id = ?4",
            params![
                clean_name,
                descripcion.trim().chars().take(240).collect::<String>(),
                clean_photo,
                conversacion_id
            ],
        )
        .map_err(|_| ApiError::internal("Error actualizando grupo."))?;
        Ok(())
    }

    pub fn add_member_authorized(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        target_user_id: &str,
    ) -> DbResult<()> {
        let mut conn = self.lock_conn()?;
        let role = resolve_group_role(&conn, conversacion_id, actor_id)?;
        if role != "rol_owner" && role != "rol_admin" {
            return Err(ApiError::forbidden(
                "Solo el propietario o un administrador pueden añadir miembros.",
            ));
        }
        let _ = query_usuario_by_id(&conn, target_user_id)?;
        if !are_friends(&conn, actor_id, target_user_id) {
            return Err(ApiError::forbidden(
                "Solo puedes añadir a un grupo a usuarios que sean tus amigos.",
            ));
        }
        let member_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM PARTICIPANTES WHERE id_conversacion = ?1",
                params![conversacion_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if member_count >= 100 {
            return Err(ApiError::bad_request(
                "El grupo ha alcanzado el límite máximo de 100 miembros.",
            ));
        }
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let tx = conn
            .transaction()
            .map_err(|_| ApiError::internal("Error iniciando transacción."))?;
        tx.execute(
            "INSERT OR IGNORE INTO PARTICIPANTES (id_conversacion, id_usuario, fecha_union, id_ultimo_mensaje_leido)
             VALUES (?1, ?2, ?3, NULL)",
            params![conversacion_id, target_user_id, now_str],
        )
        .map_err(|_| ApiError::internal("Error añadiendo miembro."))?;
        tx.execute(
            "INSERT OR IGNORE INTO PERMISOS_GRUPO (id_rol, id_usuario, id_conversacion)
             VALUES ('rol_member', ?1, ?2)",
            params![target_user_id, conversacion_id],
        )
        .map_err(|_| ApiError::internal("Error asignando rol."))?;
        tx.commit()
            .map_err(|_| ApiError::internal("Error confirmando miembro."))?;
        Ok(())
    }

    pub fn change_member_role_authorized(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        target_user_id: &str,
        new_role: &str,
    ) -> DbResult<()> {
        let mut conn = self.lock_conn()?;
        let actor_role = resolve_group_role(&conn, conversacion_id, actor_id)?;
        let target_role = resolve_group_role(&conn, conversacion_id, target_user_id)?;

        let allowed = match new_role {
            "rol_admin" => {
                (actor_role == "rol_owner" || actor_role == "rol_admin")
                    && target_role == "rol_member"
            }
            "rol_member" => actor_role == "rol_owner" && target_role == "rol_admin",
            "rol_owner" => actor_role == "rol_owner" && actor_id != target_user_id,
            _ => false,
        };
        if !allowed {
            return Err(ApiError::forbidden(
                "No tienes rango suficiente para realizar este cambio de rol.",
            ));
        }

        let tx = conn
            .transaction()
            .map_err(|_| ApiError::internal("Error iniciando transacción."))?;
        if new_role == "rol_owner" {
            tx.execute(
                "UPDATE CONVERSACION SET id_propietario = ?1 WHERE id = ?2",
                params![target_user_id, conversacion_id],
            )
            .map_err(|_| ApiError::internal("Error transfiriendo propiedad."))?;
            tx.execute(
                "DELETE FROM PERMISOS_GRUPO WHERE id_conversacion = ?1 AND id_usuario IN (?2, ?3)",
                params![conversacion_id, actor_id, target_user_id],
            )
            .map_err(|_| ApiError::internal("Error limpiando roles."))?;
            tx.execute(
                "INSERT INTO PERMISOS_GRUPO (id_rol, id_usuario, id_conversacion) VALUES
                 ('rol_admin', ?1, ?3), ('rol_owner', ?2, ?3)",
                params![actor_id, target_user_id, conversacion_id],
            )
            .map_err(|_| ApiError::internal("Error guardando nuevos roles."))?;
        } else {
            tx.execute(
                "DELETE FROM PERMISOS_GRUPO WHERE id_conversacion = ?1 AND id_usuario = ?2",
                params![conversacion_id, target_user_id],
            )
            .map_err(|_| ApiError::internal("Error limpiando rol."))?;
            tx.execute(
                "INSERT INTO PERMISOS_GRUPO (id_rol, id_usuario, id_conversacion)
                 VALUES (?1, ?2, ?3)",
                params![new_role, target_user_id, conversacion_id],
            )
            .map_err(|_| ApiError::internal("Error guardando rol."))?;
        }
        tx.commit()
            .map_err(|_| ApiError::internal("Error confirmando cambio de rol."))?;
        Ok(())
    }

    pub fn kick_member_authorized(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        target_user_id: &str,
    ) -> DbResult<()> {
        if actor_id == target_user_id {
            return Err(ApiError::bad_request("Usa 'Salir del grupo' para salir."));
        }
        let mut conn = self.lock_conn()?;
        let actor_role = resolve_group_role(&conn, conversacion_id, actor_id)?;
        let target_role = resolve_group_role(&conn, conversacion_id, target_user_id)?;
        let allowed = match actor_role.as_str() {
            "rol_owner" => target_role != "rol_owner",
            "rol_admin" => target_role == "rol_member",
            _ => false,
        };
        if !allowed {
            return Err(ApiError::forbidden(
                "No tienes permiso para expulsar a este participante.",
            ));
        }

        let tx = conn
            .transaction()
            .map_err(|_| ApiError::internal("Error iniciando transacción."))?;
        tx.execute(
            "DELETE FROM PERMISOS_GRUPO WHERE id_conversacion = ?1 AND id_usuario = ?2",
            params![conversacion_id, target_user_id],
        )
        .map_err(|_| ApiError::internal("Error eliminando permisos."))?;
        tx.execute(
            "DELETE FROM PARTICIPANTES WHERE id_conversacion = ?1 AND id_usuario = ?2",
            params![conversacion_id, target_user_id],
        )
        .map_err(|_| ApiError::internal("Error expulsando participante."))?;
        tx.commit()
            .map_err(|_| ApiError::internal("Error confirmando expulsión."))?;
        Ok(())
    }

    pub fn leave_conversation(&self, actor_id: &str, conversacion_id: &str) -> DbResult<()> {
        let mut conn = self.lock_conn()?;
        ensure_participant(&conn, conversacion_id, actor_id)?;

        let tx = conn
            .transaction()
            .map_err(|_| ApiError::internal("Error iniciando salida."))?;
        tx.execute(
            "DELETE FROM PERMISOS_GRUPO WHERE id_conversacion = ?1 AND id_usuario = ?2",
            params![conversacion_id, actor_id],
        )
        .map_err(|_| ApiError::internal("Error eliminando permisos."))?;
        tx.execute(
            "DELETE FROM PARTICIPANTES WHERE id_conversacion = ?1 AND id_usuario = ?2",
            params![conversacion_id, actor_id],
        )
        .map_err(|_| ApiError::internal("Error saliendo de conversación."))?;

        let current_owner: Option<String> = tx
            .query_row(
                "SELECT id_propietario FROM CONVERSACION WHERE id = ?1",
                params![conversacion_id],
                |r| r.get(0),
            )
            .ok()
            .flatten();

        let next_member: Option<String> = tx
            .query_row(
                "SELECT p.id_usuario FROM PARTICIPANTES p
                   LEFT JOIN PERMISOS_GRUPO pg
                     ON pg.id_conversacion = p.id_conversacion AND pg.id_usuario = p.id_usuario
                  WHERE p.id_conversacion = ?1
                  ORDER BY CASE WHEN pg.id_rol = 'rol_admin' THEN 0 ELSE 1 END ASC, p.fecha_union ASC
                  LIMIT 1",
                params![conversacion_id],
                |r| r.get(0),
            )
            .ok();

        if let Some(successor_id) = next_member {
            if current_owner.as_deref() == Some(actor_id) {
                let _ = tx.execute(
                    "UPDATE CONVERSACION SET id_propietario = ?1 WHERE id = ?2",
                    params![successor_id, conversacion_id],
                );
                let _ = tx.execute(
                    "DELETE FROM PERMISOS_GRUPO WHERE id_conversacion = ?1 AND id_usuario = ?2",
                    params![conversacion_id, successor_id],
                );
                let _ = tx.execute(
                    "INSERT INTO PERMISOS_GRUPO (id_rol, id_usuario, id_conversacion)
                     VALUES ('rol_owner', ?1, ?2)",
                    params![successor_id, conversacion_id],
                );
            }
        } else {
            let _ = tx.execute(
                "DELETE FROM CONVERSACION WHERE id = ?1",
                params![conversacion_id],
            );
        }

        tx.commit()
            .map_err(|_| ApiError::internal("Error confirmando salida."))?;
        Ok(())
    }

    pub fn delete_group_authorized(&self, actor_id: &str, conversacion_id: &str) -> DbResult<()> {
        let conn = self.lock_conn()?;
        let role = resolve_group_role(&conn, conversacion_id, actor_id)?;
        if role != "rol_owner" {
            return Err(ApiError::forbidden(
                "Solo el propietario puede eliminar el grupo para todos.",
            ));
        }
        conn.execute(
            "DELETE FROM CONVERSACION WHERE id = ?1",
            params![conversacion_id],
        )
        .map_err(|_| ApiError::internal("Error eliminando grupo."))?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // MESSAGES, ATTACHMENTS & UNREAD TRACKING
    // -------------------------------------------------------------------------

    pub fn list_mensajes(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        cluster_filter: Option<&str>,
        search_query: Option<&str>,
    ) -> DbResult<Vec<MensajeDto>> {
        let conn = self.lock_conn()?;
        ensure_participant(&conn, conversacion_id, actor_id)?;

        let mut stmt = conn
            .prepare(
                "SELECT m.id, m.id_autor, u.nombre, u.id_publico, m.id_conversacion,
                        m.contenido, m.fecha_envio, m.id_mensaje_respondido,
                        ur.nombre AS resp_autor, mr.contenido AS resp_contenido,
                        m.id_tipo_mensaje, tm.nombre AS tipo_nombre
                   FROM MENSAJES m
                   JOIN USUARIOS u ON u.id = m.id_autor
                   JOIN TIPO_MENSAJE tm ON tm.id = m.id_tipo_mensaje
                   LEFT JOIN MENSAJES mr ON mr.id = m.id_mensaje_respondido
                   LEFT JOIN USUARIOS ur ON ur.id = mr.id_autor
                  WHERE m.id_conversacion = ?1
                  ORDER BY m.rowid ASC",
            )
            .map_err(|_| ApiError::internal("Error consultando mensajes."))?;

        let rows = stmt
            .query_map(params![conversacion_id], |row| {
                let contenido: String = row.get(5)?;
                let tags = extract_hashtags(&contenido);
                Ok(MensajeDto {
                    id: row.get(0)?,
                    id_autor: row.get(1)?,
                    autor_nombre: row.get(2)?,
                    autor_id_publico: row.get(3)?,
                    id_conversacion: row.get(4)?,
                    contenido,
                    fecha_envio: row.get(6)?,
                    id_mensaje_respondido: row.get(7)?,
                    respuesta_autor_nombre: row.get(8)?,
                    respuesta_contenido_preview: row.get(9)?,
                    id_tipo_mensaje: row.get(10)?,
                    tipo_mensaje_nombre: row.get(11)?,
                    etiquetas_cluster: tags,
                })
            })
            .map_err(|_| ApiError::internal("Error mapeando mensajes."))?;

        let all = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| ApiError::internal("Error leyendo mensajes."))?;

        Ok(all
            .into_iter()
            .filter(|m| {
                let matches_tag = cluster_filter.map_or(true, |tag| {
                    m.etiquetas_cluster
                        .iter()
                        .any(|t| t.eq_ignore_ascii_case(tag))
                });
                let matches_search = search_query
                    .map(str::trim)
                    .filter(|q| !q.is_empty())
                    .map_or(true, |q| {
                        let ql = q.to_lowercase();
                        m.contenido.to_lowercase().contains(&ql)
                            || m.autor_nombre.to_lowercase().contains(&ql)
                    });
                matches_tag && matches_search
            })
            .collect())
    }

    pub fn insert_mensaje(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        contenido: &str,
        id_mensaje_respondido: Option<&str>,
        id_tipo_mensaje: &str,
    ) -> DbResult<MensajeDto> {
        let trimmed = contenido.trim();
        if trimmed.is_empty() || trimmed.chars().count() > MAX_MESSAGE_LEN {
            return Err(ApiError::bad_request(
                "El mensaje está vacío o supera el límite permitido.",
            ));
        }
        let valid_type = match id_tipo_mensaje {
            "tipo_texto" | "tipo_hilo" | "tipo_media" | "medios" | "documento" | "tipo_enlace" => {
                id_tipo_mensaje
            }
            _ => "tipo_texto",
        };

        let mut conn = self.lock_conn()?;
        ensure_participant(&conn, conversacion_id, actor_id)?;

        // Enforce active temporary group timeout (cannot send messages until expiration)
        if let Some((rem_secs, _)) = query_user_timeout(&conn, conversacion_id, actor_id) {
            return Err(ApiError::forbidden(format!(
                "Estás expulsado temporalmente de este grupo. Podrás escribir en {}.",
                format_remaining_spanish(rem_secs)
            )));
        }

        // If replying to a message, verify that replied message belongs to the SAME conversation (prevent cross-chat leak!)
        if let Some(reply_id) = id_mensaje_respondido {
            let reply_conv: Option<String> = conn
                .query_row(
                    "SELECT id_conversacion FROM MENSAJES WHERE id = ?1",
                    params![reply_id],
                    |r| r.get(0),
                )
                .ok();
            if reply_conv.as_deref() != Some(conversacion_id) {
                return Err(ApiError::bad_request("Mensaje citado inválido."));
            }
        }

        // If the message embeds an attachment descriptor (`ATTACHMENT|...`), verify the referenced
        // attachment ID actually belongs to THIS conversation (prevents cross-conversation attachment spoofing).
        if trimmed.starts_with("ATTACHMENT|") {
            let Some(aid) = extract_attachment_id_from_content(trimmed) else {
                return Err(ApiError::bad_request("Referencia de adjunto inválida."));
            };
            let att_conv: Option<String> = conn
                .query_row(
                    "SELECT id_conversacion FROM ADJUNTOS WHERE archivo_id = ?1",
                    params![aid],
                    |r| r.get(0),
                )
                .ok();
            if att_conv.as_deref() != Some(conversacion_id) {
                return Err(ApiError::forbidden(
                    "El adjunto referenciado no pertenece a esta conversación.",
                ));
            }
        }

        let msg_id = format!("msg_{}", Uuid::now_v7().simple());
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

        let tx = conn
            .transaction()
            .map_err(|_| ApiError::internal("Error iniciando envío de mensaje."))?;
        tx.execute(
            "INSERT INTO MENSAJES (id, id_autor, id_conversacion, contenido, fecha_envio, id_mensaje_respondido, id_tipo_mensaje)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                msg_id,
                actor_id,
                conversacion_id,
                trimmed,
                now_str,
                id_mensaje_respondido,
                valid_type
            ],
        )
        .map_err(|_| ApiError::internal("Error guardando mensaje."))?;

        tx.execute(
            "UPDATE PARTICIPANTES SET id_ultimo_mensaje_leido = ?1
              WHERE id_conversacion = ?2 AND id_usuario = ?3",
            params![msg_id, conversacion_id, actor_id],
        )
        .map_err(|_| ApiError::internal("Error actualizando lectura."))?;
        tx.commit()
            .map_err(|_| ApiError::internal("Error confirmando mensaje."))?;

        let dto = conn
            .query_row(
                "SELECT m.id, m.id_autor, u.nombre, u.id_publico, m.id_conversacion,
                        m.contenido, m.fecha_envio, m.id_mensaje_respondido,
                        ur.nombre, mr.contenido, m.id_tipo_mensaje, tm.nombre
                   FROM MENSAJES m
                   JOIN USUARIOS u ON u.id = m.id_autor
                   JOIN TIPO_MENSAJE tm ON tm.id = m.id_tipo_mensaje
                   LEFT JOIN MENSAJES mr ON mr.id = m.id_mensaje_respondido
                   LEFT JOIN USUARIOS ur ON ur.id = mr.id_autor
                  WHERE m.id = ?1",
                params![msg_id],
                |row| {
                    let body: String = row.get(5)?;
                    let tags = extract_hashtags(&body);
                    Ok(MensajeDto {
                        id: row.get(0)?,
                        id_autor: row.get(1)?,
                        autor_nombre: row.get(2)?,
                        autor_id_publico: row.get(3)?,
                        id_conversacion: row.get(4)?,
                        contenido: body,
                        fecha_envio: row.get(6)?,
                        id_mensaje_respondido: row.get(7)?,
                        respuesta_autor_nombre: row.get(8)?,
                        respuesta_contenido_preview: row.get(9)?,
                        id_tipo_mensaje: row.get(10)?,
                        tipo_mensaje_nombre: row.get(11)?,
                        etiquetas_cluster: tags,
                    })
                },
            )
            .map_err(|_| ApiError::internal("Error recuperando mensaje guardado."))?;

        Ok(dto)
    }

    /// Persists an authoritative server-generated call duration log entry (`CALL_LOG|<secs>|<peak>`)
    /// into `MENSAJES` when a multi-participant call ends (drops from `>= 2` to `<= 1`).
    pub fn insert_call_log_message(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        duration_secs: u64,
        peak_participants: usize,
    ) -> DbResult<MensajeDto> {
        let conn = self.lock_conn()?;
        let _ = conn.execute(
            "INSERT OR IGNORE INTO TIPO_MENSAJE (id, nombre, descripcion)
             VALUES ('tipo_llamada', 'Llamada', 'Registro automático de duración de llamada')",
            [],
        );

        let author_id = if ensure_participant(&conn, conversacion_id, actor_id).is_ok() {
            actor_id.to_owned()
        } else {
            conn.query_row(
                "SELECT id_usuario FROM PARTICIPANTES WHERE id_conversacion = ?1 LIMIT 1",
                params![conversacion_id],
                |r| r.get::<_, String>(0),
            )
            .map_err(|_| ApiError::not_found("Conversación sin participantes."))?
        };

        let msg_id = format!("msg_{}", Uuid::now_v7().simple());
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let body = format!("CALL_LOG|{}|{}", duration_secs.max(1), peak_participants.max(2));

        conn.execute(
            "INSERT INTO MENSAJES (id, id_autor, id_conversacion, contenido, fecha_envio, id_mensaje_respondido, id_tipo_mensaje)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, 'tipo_llamada')",
            params![msg_id, author_id, conversacion_id, body, now_str],
        )
        .map_err(|_| ApiError::internal("Error guardando registro de llamada."))?;

        let dto = conn
            .query_row(
                "SELECT m.id, m.id_autor, u.nombre, u.id_publico, m.id_conversacion,
                        m.contenido, m.fecha_envio, m.id_mensaje_respondido,
                        ur.nombre, mr.contenido, m.id_tipo_mensaje, tm.nombre
                   FROM MENSAJES m
                   JOIN USUARIOS u ON u.id = m.id_autor
                   JOIN TIPO_MENSAJE tm ON tm.id = m.id_tipo_mensaje
                   LEFT JOIN MENSAJES mr ON mr.id = m.id_mensaje_respondido
                   LEFT JOIN USUARIOS ur ON ur.id = mr.id_autor
                  WHERE m.id = ?1",
                params![msg_id],
                |row| {
                    let body_val: String = row.get(5)?;
                    Ok(MensajeDto {
                        id: row.get(0)?,
                        id_autor: row.get(1)?,
                        autor_nombre: row.get(2)?,
                        autor_id_publico: row.get(3)?,
                        id_conversacion: row.get(4)?,
                        contenido: body_val,
                        fecha_envio: row.get(6)?,
                        id_mensaje_respondido: row.get(7)?,
                        respuesta_autor_nombre: row.get(8)?,
                        respuesta_contenido_preview: row.get(9)?,
                        id_tipo_mensaje: row.get(10)?,
                        tipo_mensaje_nombre: row.get(11)?,
                        etiquetas_cluster: Vec::new(),
                    })
                },
            )
            .map_err(|_| ApiError::internal("Error recuperando registro de llamada."))?;

        Ok(dto)
    }

    /// Deletes a message ONLY if:
    /// 1. `actor_id` is the original author (and it isn't already deleted),
    /// 2. No more than 5 minutes (300 s) have elapsed since `fecha_envio`, AND
    /// 3. No other participant in the conversation has read/seen it yet.
    ///
    /// Replaces the message in place with a clean tombstone (`"Mensaje eliminado"`, `"Audio eliminado"`,
    /// or `"Foto eliminada"`) and returns `(conversacion_id, tombstone_text, optional_orphan_upload_filename)`
    /// so any unreferenced attachment file is physically removed from server storage.
    pub fn delete_mensaje_authorized(
        &self,
        actor_id: &str,
        mensaje_id: &str,
    ) -> DbResult<(String, String, Option<String>)> {
        let mut conn = self.lock_conn()?;
        let (msg_rowid, id_autor, id_conv, contenido, fecha_envio, id_tipo): (
            i64,
            String,
            String,
            String,
            String,
            String,
        ) = conn
            .query_row(
                "SELECT rowid, id_autor, id_conversacion, contenido, fecha_envio, id_tipo_mensaje
                   FROM MENSAJES
                  WHERE id = ?1",
                params![mensaje_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .map_err(|_| ApiError::not_found("Mensaje no encontrado."))?;

        if id_tipo == "tipo_eliminado" {
            return Err(ApiError::bad_request("Este mensaje ya fue eliminado."));
        }
        if actor_id != id_autor {
            return Err(ApiError::forbidden(
                "Solo puedes eliminar tus propios mensajes.",
            ));
        }

        // Rule 1: Must be within 5 minutes (300 seconds) of sending
        let sent_dt = NaiveDateTime::parse_from_str(fecha_envio.trim(), "%Y-%m-%d %H:%M:%S")
            .map_err(|_| ApiError::internal("Fecha de mensaje inválida."))?;
        let elapsed_secs = (Local::now().naive_local() - sent_dt).num_seconds();
        if elapsed_secs > MAX_DELETE_MESSAGE_SECS {
            return Err(ApiError::forbidden(
                "Solo puedes eliminar un mensaje durante los primeros 5 minutos tras enviarlo.",
            ));
        }

        // Rule 2: Must NOT have been seen by any other participant in the conversation
        let seen_by_other: bool = conn
            .query_row(
                "SELECT 1
                   FROM PARTICIPANTES p
                   JOIN MENSAJES mr ON mr.id = p.id_ultimo_mensaje_leido
                  WHERE p.id_conversacion = ?1
                    AND p.id_usuario != ?2
                    AND mr.rowid >= ?3
                  LIMIT 1",
                params![id_conv, actor_id, msg_rowid],
                |_| Ok(true),
            )
            .unwrap_or(false);
        if seen_by_other {
            return Err(ApiError::forbidden(
                "No puedes eliminar este mensaje porque ya ha sido visto por otro usuario.",
            ));
        }

        // Inspect optional attachment reference so we can choose the exact tombstone label and GC disk blobs
        let att_archivo_id = extract_attachment_id_from_content(&contenido);
        let att_meta: Option<(i32, String, Option<String>, Option<String>)> = att_archivo_id
            .as_deref()
            .and_then(|aid| {
                conn.query_row(
                    "SELECT es_imagen, nombre_original, sha256, storage_name
                       FROM ADJUNTOS WHERE archivo_id = ?1",
                    params![aid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .ok()
            });

        let is_audio = id_tipo == "tipo_media"
            || att_meta.as_ref().is_some_and(|(_, name, _, _)| {
                let lower = name.to_ascii_lowercase();
                lower.ends_with(".wav") || lower.ends_with(".ogg") || lower.ends_with(".mp3")
            })
            || contenido.contains("Nota de voz");
        let is_photo = !is_audio
            && (id_tipo == "medios"
                || att_meta.as_ref().is_some_and(|(is_img, _, _, _)| *is_img != 0));

        let tombstone = if is_audio {
            "Audio eliminado".to_owned()
        } else if is_photo {
            "Foto eliminada".to_owned()
        } else {
            "Mensaje eliminado".to_owned()
        };

        let tx = conn
            .transaction()
            .map_err(|_| ApiError::internal("Error iniciando eliminación de mensaje."))?;

        tx.execute(
            "UPDATE MENSAJES SET contenido = ?1, id_tipo_mensaje = 'tipo_eliminado' WHERE id = ?2",
            params![tombstone, mensaje_id],
        )
        .map_err(|_| ApiError::internal("Error eliminando mensaje."))?;

        let mut orphan_disk_file: Option<String> = None;
        if let Some(aid) = att_archivo_id {
            let (sha_opt, storage_opt) = att_meta
                .map(|(_, _, sha, stor)| (sha, stor))
                .unwrap_or((None, None));
            let resolved_storage = storage_opt.unwrap_or_else(|| aid.clone());

            let _ = tx.execute("DELETE FROM ADJUNTOS WHERE archivo_id = ?1", params![aid]);

            let remaining_refs: i64 = if let Some(sha) = sha_opt.as_deref() {
                tx.query_row(
                    "SELECT COUNT(*) FROM ADJUNTOS WHERE sha256 = ?1 OR storage_name = ?2 OR archivo_id = ?2",
                    params![sha, resolved_storage],
                    |r| r.get(0),
                )
                .unwrap_or(0)
            } else {
                tx.query_row(
                    "SELECT COUNT(*) FROM ADJUNTOS WHERE storage_name = ?1 OR archivo_id = ?1",
                    params![resolved_storage],
                    |r| r.get(0),
                )
                .unwrap_or(0)
            };

            if remaining_refs == 0 {
                if let Some(sha) = sha_opt.as_deref() {
                    let _ = tx.execute("DELETE FROM ADJUNTOS_BLOB WHERE sha256 = ?1", params![sha]);
                }
                orphan_disk_file = Some(resolved_storage);
            }
        }

        tx.commit()
            .map_err(|_| ApiError::internal("Error confirmando eliminación de mensaje."))?;

        Ok((id_conv, tombstone, orphan_disk_file))
    }

    pub fn mark_conversation_read(&self, actor_id: &str, conversacion_id: &str) -> DbResult<()> {
        let conn = self.lock_conn()?;
        ensure_participant(&conn, conversacion_id, actor_id)?;
        let last_msg: Option<String> = conn
            .query_row(
                "SELECT id FROM MENSAJES WHERE id_conversacion = ?1 ORDER BY rowid DESC LIMIT 1",
                params![conversacion_id],
                |r| r.get(0),
            )
            .ok();
        conn.execute(
            "UPDATE PARTICIPANTES SET id_ultimo_mensaje_leido = ?1
              WHERE id_conversacion = ?2 AND id_usuario = ?3",
            params![last_msg, conversacion_id, actor_id],
        )
        .map_err(|_| ApiError::internal("Error marcando como leído."))?;
        Ok(())
    }

    pub fn mark_conversation_unread(&self, actor_id: &str, conversacion_id: &str) -> DbResult<()> {
        let conn = self.lock_conn()?;
        ensure_participant(&conn, conversacion_id, actor_id)?;
        let latest_peer_rowid: Option<i64> = conn
            .query_row(
                "SELECT rowid FROM MENSAJES WHERE id_conversacion = ?1 AND id_autor != ?2 ORDER BY rowid DESC LIMIT 1",
                params![conversacion_id, actor_id],
                |r| r.get(0),
            )
            .ok();
        let prev_id: Option<String> = match latest_peer_rowid {
            Some(rid) => conn
                .query_row(
                    "SELECT id FROM MENSAJES WHERE id_conversacion = ?1 AND rowid < ?2 ORDER BY rowid DESC LIMIT 1",
                    params![conversacion_id, rid],
                    |r| r.get(0),
                )
                .ok(),
            None => None,
        };
        conn.execute(
            "UPDATE PARTICIPANTES SET id_ultimo_mensaje_leido = ?1
              WHERE id_conversacion = ?2 AND id_usuario = ?3",
            params![prev_id, conversacion_id, actor_id],
        )
        .map_err(|_| ApiError::internal("Error marcando como no leído."))?;
        Ok(())
    }

    /// Looks up an already-stored content-addressed blob by SHA-256 hex digest.
    /// Returns `(storage_name, tamano_bytes, es_imagen)`.
    pub fn find_blob_by_sha256(&self, sha256_hex: &str) -> Option<(String, u64, bool)> {
        let clean = sha256_hex.trim().to_ascii_lowercase();
        if clean.len() != 64 || !clean.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT storage_name, tamano_bytes, es_imagen FROM ADJUNTOS_BLOB WHERE sha256 = ?1",
            params![clean],
            |r| {
                let name: String = r.get(0)?;
                let sz: i64 = r.get(1)?;
                let img: i32 = r.get(2)?;
                Ok((name, u64::try_from(sz).unwrap_or(0), img != 0))
            },
        )
        .ok()
    }

    /// Deduplicates an attachment upload without transferring file bytes: if a blob with `sha256_hex`
    /// already exists on disk, binds a fresh `archivo_id` in `ADJUNTOS` pointing to the existing blob.
    pub fn try_reuse_attachment_by_sha256(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        sha256_hex: &str,
        original_name: &str,
    ) -> DbResult<Option<(UploadAttachmentResponse, String)>> {
        let clean_sha = sha256_hex.trim().to_ascii_lowercase();
        if clean_sha.len() != 64 || !clean_sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(None);
        }
        let conn = self.lock_conn()?;
        ensure_participant(&conn, conversacion_id, actor_id)?;

        let blob: Option<(String, i64, i32)> = conn
            .query_row(
                "SELECT storage_name, tamano_bytes, es_imagen FROM ADJUNTOS_BLOB WHERE sha256 = ?1",
                params![clean_sha],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok();
        let Some((storage_name, size_i64, is_img_i32)) = blob else {
            return Ok(None);
        };

        let ext = std::path::Path::new(&storage_name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("bin");
        let archivo_id = format!("att_{}.{ext}", Uuid::now_v7().simple());
        let safe_orig: String = original_name
            .replace(['|', '/', '\\', '\0'], "_")
            .chars()
            .take(120)
            .collect();
        let clean_orig = if safe_orig.trim().is_empty() {
            "archivo".to_owned()
        } else {
            safe_orig
        };
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

        conn.execute(
            "INSERT INTO ADJUNTOS (archivo_id, id_conversacion, id_autor, nombre_original, tamano_bytes, es_imagen, creado_en, sha256, storage_name)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                archivo_id,
                conversacion_id,
                actor_id,
                clean_orig,
                size_i64,
                is_img_i32,
                now_str,
                clean_sha,
                storage_name
            ],
        )
        .map_err(|_| ApiError::internal("Error vinculando adjunto deduplicado."))?;

        let resp = UploadAttachmentResponse {
            url: format!("/api/v1/attachments/{archivo_id}"),
            archivo_id,
            file_name: clean_orig,
            size_bytes: u64::try_from(size_i64).unwrap_or(0),
            is_image: is_img_i32 != 0,
        };
        Ok(Some((resp, storage_name)))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_attachment_dedup(
        &self,
        archivo_id: &str,
        conversacion_id: &str,
        actor_id: &str,
        nombre_original: &str,
        tamano_bytes: u64,
        es_imagen: bool,
        sha256_hex: &str,
        storage_name: &str,
    ) -> DbResult<()> {
        let mut conn = self.lock_conn()?;
        ensure_participant(&conn, conversacion_id, actor_id)?;
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let sz = i64::try_from(tamano_bytes).unwrap_or(0);
        let img = i32::from(es_imagen);

        let tx = conn
            .transaction()
            .map_err(|_| ApiError::internal("Error iniciando registro de adjunto."))?;
        tx.execute(
            "INSERT OR IGNORE INTO ADJUNTOS_BLOB (sha256, storage_name, tamano_bytes, es_imagen, creado_en)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![sha256_hex, storage_name, sz, img, now_str],
        )
        .map_err(|_| ApiError::internal("Error registrando blob de adjunto."))?;
        tx.execute(
            "INSERT INTO ADJUNTOS (archivo_id, id_conversacion, id_autor, nombre_original, tamano_bytes, es_imagen, creado_en, sha256, storage_name)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                archivo_id,
                conversacion_id,
                actor_id,
                nombre_original,
                sz,
                img,
                now_str,
                sha256_hex,
                storage_name
            ],
        )
        .map_err(|_| ApiError::internal("Error registrando adjunto."))?;
        tx.commit()
            .map_err(|_| ApiError::internal("Error confirmando adjunto."))?;
        Ok(())
    }

    /// IDOR-proof attachment check: verifies `actor_id` participates in the conversation that owns `archivo_id`
    /// and returns `(original_name, is_image, disk_storage_filename)`.
    pub fn verify_attachment_access(
        &self,
        actor_id: &str,
        archivo_id: &str,
    ) -> DbResult<(String, bool, String)> {
        let conn = self.lock_conn()?;
        let (conv_id, orig_name, is_img, storage_opt): (String, String, i32, Option<String>) = conn
            .query_row(
                "SELECT id_conversacion, nombre_original, es_imagen, storage_name FROM ADJUNTOS WHERE archivo_id = ?1",
                params![archivo_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .map_err(|_| ApiError::not_found("Archivo no encontrado."))?;
        ensure_participant(&conn, &conv_id, actor_id)?;
        let disk_name = storage_opt.unwrap_or_else(|| archivo_id.to_owned());
        Ok((orig_name, is_img != 0, disk_name))
    }

    // -------------------------------------------------------------------------
    // FRIENDS & FRIEND REQUESTS (REAL REGISTERED USERS ONLY!)
    // -------------------------------------------------------------------------

    pub fn send_friend_request(&self, actor_id: &str, handle: &str) -> DbResult<String> {
        let clean = handle.trim().trim_start_matches('@').to_lowercase();
        if clean.is_empty() {
            return Err(ApiError::bad_request("Introduce un @usuario válido."));
        }
        let conn = self.lock_conn()?;
        let target_id: String = conn
            .query_row(
                "SELECT id FROM USUARIOS WHERE LOWER(id_publico) = ?1 OR LOWER(correo) = ?1 LIMIT 1",
                params![clean],
                |r| r.get(0),
            )
            .map_err(|_| {
                ApiError::not_found(format!(
                    "No existe ningún usuario registrado con @{clean}."
                ))
            })?;

        if target_id == actor_id {
            return Err(ApiError::bad_request(
                "No puedes enviarte una solicitud a ti mismo.",
            ));
        }

        let already_friends: bool = conn
            .query_row(
                "SELECT 1 FROM AMIGOS WHERE (id_usuario_1 = ?1 AND id_usuario_2 = ?2) OR (id_usuario_1 = ?2 AND id_usuario_2 = ?1)",
                params![actor_id, target_id],
                |_| Ok(true),
            )
            .unwrap_or(false);
        if already_friends {
            return Err(ApiError::conflict("Este usuario ya está en tu lista de amigos."));
        }

        let reverse_exists: bool = conn
            .query_row(
                "SELECT 1 FROM SOLICITUDES WHERE id_solicitante = ?1 AND id_solicitado = ?2",
                params![target_id, actor_id],
                |_| Ok(true),
            )
            .unwrap_or(false);
        drop(conn);

        if reverse_exists {
            self.accept_friend_request(actor_id, &target_id)?;
            return Ok(target_id);
        }

        let conn = self.lock_conn()?;
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        conn.execute(
            "INSERT OR IGNORE INTO SOLICITUDES (id_solicitante, id_solicitado, fecha_envio)
             VALUES (?1, ?2, ?3)",
            params![actor_id, target_id, now_str],
        )
        .map_err(|_| ApiError::internal("Error enviando solicitud."))?;
        Ok(target_id)
    }

    pub fn accept_friend_request(&self, actor_id: &str, requester_id: &str) -> DbResult<()> {
        let mut conn = self.lock_conn()?;
        let exists: bool = conn
            .query_row(
                "SELECT 1 FROM SOLICITUDES WHERE id_solicitante = ?1 AND id_solicitado = ?2",
                params![requester_id, actor_id],
                |_| Ok(true),
            )
            .unwrap_or(false);
        if !exists {
            return Err(ApiError::not_found("Solicitud de amistad no encontrada."));
        }

        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let tx = conn
            .transaction()
            .map_err(|_| ApiError::internal("Error aceptando solicitud."))?;
        tx.execute(
            "DELETE FROM SOLICITUDES WHERE id_solicitante = ?1 AND id_solicitado = ?2",
            params![requester_id, actor_id],
        )
        .map_err(|_| ApiError::internal("Error limpiando solicitud."))?;
        tx.execute(
            "INSERT OR IGNORE INTO AMIGOS (id_usuario_1, id_usuario_2, fecha_inicio)
             VALUES (?1, ?2, ?3)",
            params![actor_id, requester_id, now_str],
        )
        .map_err(|_| ApiError::internal("Error creando amistad."))?;

        // Ensure a 1-on-1 DM exists between both new friends
        let existing_dm: Option<String> = tx
            .query_row(
                "SELECT c.id FROM CONVERSACION c
                   JOIN PARTICIPANTES p1 ON p1.id_conversacion = c.id AND p1.id_usuario = ?1
                   JOIN PARTICIPANTES p2 ON p2.id_conversacion = c.id AND p2.id_usuario = ?2
                  WHERE c.id_propietario IS NULL
                    AND (SELECT COUNT(*) FROM PARTICIPANTES p3 WHERE p3.id_conversacion = c.id) = 2
                  LIMIT 1",
                params![actor_id, requester_id],
                |r| r.get(0),
            )
            .ok();
        if existing_dm.is_none() {
            let dm_id = format!("conv_dm_{}", Uuid::now_v7().simple());
            tx.execute(
                "INSERT INTO CONVERSACION (id, fecha_creacion, nombre, url_foto, id_propietario, descripcion)
                 VALUES (?1, ?2, NULL, NULL, NULL, 'Conversación directa')",
                params![dm_id, now_str],
            )
            .map_err(|_| ApiError::internal("Error creando chat directo."))?;
            tx.execute(
                "INSERT INTO PARTICIPANTES (id_conversacion, id_usuario, fecha_union, id_ultimo_mensaje_leido)
                 VALUES (?1, ?2, ?3, NULL), (?1, ?4, ?3, NULL)",
                params![dm_id, actor_id, now_str, requester_id],
            )
            .map_err(|_| ApiError::internal("Error añadiendo participantes DM."))?;
        }

        tx.commit()
            .map_err(|_| ApiError::internal("Error confirmando amistad."))?;
        Ok(())
    }

    pub fn reject_or_cancel_request(&self, actor_id: &str, other_id: &str) -> DbResult<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "DELETE FROM SOLICITUDES
              WHERE (id_solicitante = ?1 AND id_solicitado = ?2)
                 OR (id_solicitante = ?2 AND id_solicitado = ?1)",
            params![actor_id, other_id],
        )
        .map_err(|_| ApiError::internal("Error cancelando solicitud."))?;
        Ok(())
    }

    pub fn remove_friend(&self, actor_id: &str, friend_id: &str) -> DbResult<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "DELETE FROM AMIGOS
              WHERE (id_usuario_1 = ?1 AND id_usuario_2 = ?2)
                 OR (id_usuario_1 = ?2 AND id_usuario_2 = ?1)",
            params![actor_id, friend_id],
        )
        .map_err(|_| ApiError::internal("Error eliminando amigo."))?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // WEEKLY SCHEDULES & BUSY DATES
    // -------------------------------------------------------------------------

    pub fn insert_horario(
        &self,
        actor_id: &str,
        nombre: &str,
        dias: &str,
        inicio: &str,
        fin: &str,
    ) -> DbResult<String> {
        let clean = nombre.trim();
        if clean.is_empty() {
            return Err(ApiError::bad_request("El nombre del horario es obligatorio."));
        }
        let id = format!("hor_{}", Uuid::now_v7().simple());
        let conn = self.lock_conn()?;
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM HORARIOS_SEMANALES WHERE id_usuario = ?1",
                params![actor_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if count >= 40 {
            return Err(ApiError::bad_request(
                "Has alcanzado el límite máximo de 40 horarios recurrentes.",
            ));
        }
        conn.execute(
            "INSERT INTO HORARIOS_SEMANALES (id, id_usuario, nombre_horario, dias_semana, hora_inicio, hora_fin)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, actor_id, clean, dias.trim(), inicio.trim(), fin.trim()],
        )
        .map_err(|_| ApiError::internal("Error creando horario."))?;
        Ok(id)
    }

    pub fn update_horario(
        &self,
        actor_id: &str,
        id: &str,
        nombre: &str,
        dias: &str,
        inicio: &str,
        fin: &str,
    ) -> DbResult<()> {
        let conn = self.lock_conn()?;
        let affected = conn
            .execute(
                "UPDATE HORARIOS_SEMANALES
                    SET nombre_horario = ?1, dias_semana = ?2, hora_inicio = ?3, hora_fin = ?4
                  WHERE id = ?5 AND id_usuario = ?6",
                params![nombre.trim(), dias.trim(), inicio.trim(), fin.trim(), id, actor_id],
            )
            .map_err(|_| ApiError::internal("Error actualizando horario."))?;
        if affected == 0 {
            return Err(ApiError::forbidden("No puedes editar este horario."));
        }
        Ok(())
    }

    pub fn delete_horario(&self, actor_id: &str, id: &str) -> DbResult<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "DELETE FROM HORARIOS_SEMANALES WHERE id = ?1 AND id_usuario = ?2",
            params![id, actor_id],
        )
        .map_err(|_| ApiError::internal("Error eliminando horario."))?;
        Ok(())
    }

    pub fn insert_fecha_ocupada(
        &self,
        actor_id: &str,
        inicio: &str,
        fin: &str,
        motivo: &str,
    ) -> DbResult<String> {
        let clean_inicio = inicio.trim();
        let clean_fin = fin.trim();
        if clean_inicio.is_empty() || clean_fin.is_empty() {
            return Err(ApiError::bad_request("Fechas obligatorias."));
        }
        // Server-side guard: block adding events on dates strictly before today on the server clock
        let date_prefix = clean_inicio.get(0..10).unwrap_or("");
        let parsed_day = NaiveDate::parse_from_str(date_prefix, "%Y-%m-%d").map_err(|_| {
            ApiError::bad_request("Formato de fecha inválido (esperado YYYY-MM-DD HH:MM).")
        })?;
        let server_today = Local::now().date_naive();
        if parsed_day < server_today {
            return Err(ApiError::bad_request(
                "No puedes añadir eventos en fechas pasadas.",
            ));
        }

        let id = format!("ocup_{}", Uuid::now_v7().simple());
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO FECHAS_OCUPADAS (id, id_usuario, fecha_inicio, fecha_fin, motivo)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, actor_id, clean_inicio, clean_fin, motivo.trim()],
        )
        .map_err(|_| ApiError::internal("Error guardando fecha ocupada."))?;
        Ok(id)
    }

    pub fn delete_fecha_ocupada(&self, actor_id: &str, id: &str) -> DbResult<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "DELETE FROM FECHAS_OCUPADAS WHERE id = ?1 AND id_usuario = ?2",
            params![id, actor_id],
        )
        .map_err(|_| ApiError::internal("Error eliminando fecha ocupada."))?;
        Ok(())
    }
}

// =============================================================================
// INTERNAL SQL HELPERS
// =============================================================================

fn ensure_participant(conn: &Connection, conversacion_id: &str, user_id: &str) -> DbResult<()> {
    let ok: bool = conn
        .query_row(
            "SELECT 1 FROM PARTICIPANTES WHERE id_conversacion = ?1 AND id_usuario = ?2",
            params![conversacion_id, user_id],
            |_| Ok(true),
        )
        .unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "No tienes acceso a esta conversación.",
        ))
    }
}

fn resolve_group_role(
    conn: &Connection,
    conversacion_id: &str,
    user_id: &str,
) -> DbResult<String> {
    ensure_participant(conn, conversacion_id, user_id)?;
    let owner_opt: Option<String> = conn
        .query_row(
            "SELECT id_propietario FROM CONVERSACION WHERE id = ?1",
            params![conversacion_id],
            |r| r.get(0),
        )
        .map_err(|_| ApiError::not_found("Conversación no encontrada."))?;
    if owner_opt.as_deref() == Some(user_id) {
        return Ok("rol_owner".to_owned());
    }
    let role: String = conn
        .query_row(
            "SELECT id_rol FROM PERMISOS_GRUPO WHERE id_conversacion = ?1 AND id_usuario = ?2 LIMIT 1",
            params![conversacion_id, user_id],
            |r| r.get(0),
        )
        .unwrap_or_else(|_| "rol_member".to_owned());
    Ok(role)
}

fn map_usuario_row(row: &rusqlite::Row<'_>) -> Result<UsuarioDto, rusqlite::Error> {
    Ok(UsuarioDto {
        id: row.get(0)?,
        nombre: row.get(1)?,
        correo: row.get(2)?,
        fecha_creacion: row.get(3)?,
        descripcion: row.get(4)?,
        estado_id: row.get(5)?,
        estado_nombre: row.get(6)?,
        url_foto_perfil: row.get(7)?,
        id_publico: row.get(8)?,
        ultima_conexion: row.get(9)?,
    })
}

fn query_usuario_by_id(conn: &Connection, user_id: &str) -> DbResult<UsuarioDto> {
    conn.query_row(
        "SELECT u.id, u.nombre, u.correo, u.fecha_creacion, u.descripcion,
                u.estado, e.nombre, u.url_foto_perfil, u.id_publico, u.ultima_conexion
           FROM USUARIOS u
           JOIN ESTADOS e ON e.id = u.estado
          WHERE u.id = ?1",
        params![user_id],
        map_usuario_row,
    )
    .map_err(|_| ApiError::not_found("Usuario no encontrado."))
}

fn query_estados(conn: &Connection) -> DbResult<Vec<EstadoDto>> {
    let mut stmt = conn
        .prepare("SELECT id, nombre, descripcion FROM ESTADOS ORDER BY rowid ASC")
        .map_err(|_| ApiError::internal("Error leyendo estados."))?;
    let rows = stmt
        .query_map([], |r| {
            Ok(EstadoDto {
                id: r.get(0)?,
                nombre: r.get(1)?,
                descripcion: r.get(2)?,
            })
        })
        .map_err(|_| ApiError::internal("Error mapeando estados."))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|_| ApiError::internal("Error recolectando estados."))
}

fn query_conversaciones(conn: &Connection, user_id: &str) -> DbResult<Vec<ConversacionDto>> {
    let mut stmt = conn
        .prepare(
            "SELECT c.id,
                    c.fecha_creacion,
                    CASE
                        WHEN c.id_propietario IS NULL THEN COALESCE(
                            (SELECT u.nombre FROM PARTICIPANTES p3
                               JOIN USUARIOS u ON u.id = p3.id_usuario
                              WHERE p3.id_conversacion = c.id AND p3.id_usuario != ?1
                              LIMIT 1),
                            COALESCE(c.nombre, 'Chat Directo')
                        )
                        ELSE COALESCE(c.nombre, 'Grupo')
                    END AS resolved_title,
                    CASE
                        WHEN c.id_propietario IS NULL THEN (
                            SELECT u.url_foto_perfil FROM PARTICIPANTES p3
                              JOIN USUARIOS u ON u.id = p3.id_usuario
                             WHERE p3.id_conversacion = c.id AND p3.id_usuario != ?1
                             LIMIT 1
                        )
                        ELSE c.url_foto
                    END AS resolved_photo,
                    c.id_propietario,
                    c.descripcion,
                    (SELECT COUNT(*) FROM PARTICIPANTES p2 WHERE p2.id_conversacion = c.id) AS total_p,
                    (SELECT m.contenido FROM MENSAJES m WHERE m.id_conversacion = c.id ORDER BY m.rowid DESC LIMIT 1),
                    (SELECT m.fecha_envio FROM MENSAJES m WHERE m.id_conversacion = c.id ORDER BY m.rowid DESC LIMIT 1) AS last_ts,
                    CASE
                        WHEN c.id_propietario IS NULL THEN COALESCE(
                            (SELECT u.estado FROM PARTICIPANTES p3
                               JOIN USUARIOS u ON u.id = p3.id_usuario
                              WHERE p3.id_conversacion = c.id AND p3.id_usuario != ?1
                              LIMIT 1),
                            'est_offline'
                        )
                        ELSE CASE
                            WHEN EXISTS(
                                SELECT 1 FROM PARTICIPANTES p3
                                  JOIN USUARIOS u ON u.id = p3.id_usuario
                                 WHERE p3.id_conversacion = c.id
                                   AND p3.id_usuario != ?1
                                   AND u.estado != 'est_offline'
                            ) THEN 'est_online'
                            ELSE 'est_offline'
                        END
                    END AS peer_estado,
                    (SELECT COUNT(*)
                       FROM MENSAJES m
                      WHERE m.id_conversacion = c.id
                        AND m.id_autor != ?1
                        AND (
                            p.id_ultimo_mensaje_leido IS NULL
                            OR m.rowid > COALESCE(
                                (SELECT m_read.rowid FROM MENSAJES m_read WHERE m_read.id = p.id_ultimo_mensaje_leido),
                                0
                            )
                        )
                    ) AS unread_count
               FROM CONVERSACION c
               JOIN PARTICIPANTES p ON p.id_conversacion = c.id
              WHERE p.id_usuario = ?1
              ORDER BY COALESCE(last_ts, c.fecha_creacion) DESC, c.rowid DESC",
        )
        .map_err(|_| ApiError::internal("Error preparando conversaciones."))?;

    let rows = stmt
        .query_map(params![user_id], |row| {
            let total_p: i64 = row.get(6)?;
            let unread: i64 = row.get(10)?;
            let raw_preview: Option<String> = row.get(7)?;
            let clean_preview = raw_preview.map(|raw| {
                if let Some(rest) = raw.strip_prefix("ATTACHMENT|") {
                    let mut parts = rest.splitn(4, '|');
                    let _path = parts.next();
                    let fname = parts.next().unwrap_or("Archivo");
                    let _sz = parts.next();
                    let cap = parts.next().unwrap_or("");
                    if cap.trim().is_empty() {
                        format!("Adjunto: {fname}")
                    } else {
                        format!("{fname} • {cap}")
                    }
                } else {
                    raw
                }
            });
            Ok(ConversacionDto {
                id: row.get(0)?,
                fecha_creacion: row.get(1)?,
                titulo: row.get(2)?,
                url_foto: row.get(3)?,
                id_propietario: row.get(4)?,
                descripcion: row.get(5)?,
                total_participantes: usize::try_from(total_p).unwrap_or(1),
                ultimo_mensaje_preview: clean_preview,
                ultima_actividad: row.get(8)?,
                estado_id: row.get(9)?,
                mensajes_no_leidos: usize::try_from(unread).unwrap_or(0),
            })
        })
        .map_err(|_| ApiError::internal("Error mapeando conversaciones."))?;

    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|_| ApiError::internal("Error recolectando conversaciones."))
}

fn query_amigos(conn: &Connection, user_id: &str) -> DbResult<Vec<AmigoDto>> {
    let mut stmt = conn
        .prepare(
            "SELECT u.id, u.nombre, u.correo, u.fecha_creacion, u.descripcion,
                    u.estado, e.nombre, u.url_foto_perfil, u.id_publico, u.ultima_conexion,
                    a.fecha_inicio
               FROM AMIGOS a
               JOIN USUARIOS u ON u.id = CASE
                    WHEN a.id_usuario_1 = ?1 THEN a.id_usuario_2
                    ELSE a.id_usuario_1
               END
               JOIN ESTADOS e ON e.id = u.estado
              WHERE a.id_usuario_1 = ?1 OR a.id_usuario_2 = ?1
              ORDER BY u.nombre ASC",
        )
        .map_err(|_| ApiError::internal("Error leyendo amigos."))?;
    let rows = stmt
        .query_map(params![user_id], |row| {
            let mut amigo = map_usuario_row(row)?;
            // Protect friends' private email addresses from being exposed in client sync payloads
            amigo.correo.clear();
            Ok(AmigoDto {
                amigo,
                fecha_inicio: row.get(10)?,
            })
        })
        .map_err(|_| ApiError::internal("Error mapeando amigos."))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|_| ApiError::internal("Error recolectando amigos."))
}

fn are_friends(conn: &Connection, u1: &str, u2: &str) -> bool {
    if u1 == u2 {
        return true;
    }
    conn.query_row(
        "SELECT 1 FROM AMIGOS
          WHERE (id_usuario_1 = ?1 AND id_usuario_2 = ?2)
             OR (id_usuario_1 = ?2 AND id_usuario_2 = ?1)
          LIMIT 1",
        params![u1, u2],
        |_| Ok(true),
    )
    .unwrap_or(false)
}

fn query_solicitudes_pendientes(conn: &Connection, user_id: &str) -> DbResult<Vec<SolicitudDto>> {
    let mut stmt = conn
        .prepare(
            "SELECT s.id_solicitante, u1.nombre, u1.id_publico, u1.descripcion,
                    s.id_solicitado, u2.nombre, u2.id_publico, s.fecha_envio
               FROM SOLICITUDES s
               JOIN USUARIOS u1 ON u1.id = s.id_solicitante
               JOIN USUARIOS u2 ON u2.id = s.id_solicitado
              WHERE s.id_solicitado = ?1
              ORDER BY s.fecha_envio DESC",
        )
        .map_err(|_| ApiError::internal("Error leyendo solicitudes pendientes."))?;
    let rows = stmt
        .query_map(params![user_id], |r| {
            Ok(SolicitudDto {
                id_solicitante: r.get(0)?,
                nombre_solicitante: r.get(1)?,
                id_publico_solicitante: r.get(2)?,
                descripcion_solicitante: r.get(3)?,
                id_solicitado: r.get(4)?,
                nombre_solicitado: r.get(5)?,
                id_publico_solicitado: r.get(6)?,
                fecha_envio: r.get(7)?,
            })
        })
        .map_err(|_| ApiError::internal("Error mapeando solicitudes."))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|_| ApiError::internal("Error recolectando solicitudes."))
}

fn query_solicitudes_enviadas(conn: &Connection, user_id: &str) -> DbResult<Vec<SolicitudDto>> {
    let mut stmt = conn
        .prepare(
            "SELECT s.id_solicitante, u1.nombre, u1.id_publico, u2.descripcion,
                    s.id_solicitado, u2.nombre, u2.id_publico, s.fecha_envio
               FROM SOLICITUDES s
               JOIN USUARIOS u1 ON u1.id = s.id_solicitante
               JOIN USUARIOS u2 ON u2.id = s.id_solicitado
              WHERE s.id_solicitante = ?1
              ORDER BY s.fecha_envio DESC",
        )
        .map_err(|_| ApiError::internal("Error leyendo solicitudes enviadas."))?;
    let rows = stmt
        .query_map(params![user_id], |r| {
            Ok(SolicitudDto {
                id_solicitante: r.get(0)?,
                nombre_solicitante: r.get(1)?,
                id_publico_solicitante: r.get(2)?,
                descripcion_solicitante: r.get(3)?,
                id_solicitado: r.get(4)?,
                nombre_solicitado: r.get(5)?,
                id_publico_solicitado: r.get(6)?,
                fecha_envio: r.get(7)?,
            })
        })
        .map_err(|_| ApiError::internal("Error mapeando solicitudes enviadas."))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|_| ApiError::internal("Error recolectando solicitudes enviadas."))
}

/// Only returns weekly schedules of `actor_id` and users who share a conversation or friendship with `actor_id` (prevents data scraping!).
fn query_horarios_visible(conn: &Connection, user_id: &str) -> DbResult<Vec<HorarioSemanalDto>> {
    let mut stmt = conn
        .prepare(
            "SELECT h.id, h.id_usuario, u.nombre, h.nombre_horario, h.dias_semana, h.hora_inicio, h.hora_fin
               FROM HORARIOS_SEMANALES h
               JOIN USUARIOS u ON u.id = h.id_usuario
              WHERE h.id_usuario = ?1
                 OR h.id_usuario IN (
                     SELECT p2.id_usuario FROM PARTICIPANTES p1
                       JOIN PARTICIPANTES p2 ON p2.id_conversacion = p1.id_conversacion
                      WHERE p1.id_usuario = ?1
                 )
                 OR h.id_usuario IN (
                     SELECT CASE WHEN id_usuario_1 = ?1 THEN id_usuario_2 ELSE id_usuario_1 END
                       FROM AMIGOS
                      WHERE id_usuario_1 = ?1 OR id_usuario_2 = ?1
                 )
              ORDER BY h.rowid ASC",
        )
        .map_err(|_| ApiError::internal("Error leyendo horarios."))?;
    let rows = stmt
        .query_map(params![user_id], |r| {
            Ok(HorarioSemanalDto {
                id: r.get(0)?,
                id_usuario: r.get(1)?,
                usuario_nombre: r.get(2)?,
                nombre_horario: r.get(3)?,
                dias_semana: r.get(4)?,
                hora_inicio: r.get(5)?,
                hora_fin: r.get(6)?,
            })
        })
        .map_err(|_| ApiError::internal("Error mapeando horarios."))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|_| ApiError::internal("Error recolectando horarios."))
}

fn query_fechas_ocupadas_visible(
    conn: &Connection,
    user_id: &str,
) -> DbResult<Vec<FechaOcupadaDto>> {
    let mut stmt = conn
        .prepare(
            "SELECT f.id, f.id_usuario, u.nombre, f.fecha_inicio, f.fecha_fin, f.motivo
               FROM FECHAS_OCUPADAS f
               JOIN USUARIOS u ON u.id = f.id_usuario
              WHERE f.id_usuario = ?1
                 OR f.id_usuario IN (
                     SELECT p2.id_usuario FROM PARTICIPANTES p1
                       JOIN PARTICIPANTES p2 ON p2.id_conversacion = p1.id_conversacion
                      WHERE p1.id_usuario = ?1
                 )
                 OR f.id_usuario IN (
                     SELECT CASE WHEN id_usuario_1 = ?1 THEN id_usuario_2 ELSE id_usuario_1 END
                       FROM AMIGOS
                      WHERE id_usuario_1 = ?1 OR id_usuario_2 = ?1
                 )
              ORDER BY f.fecha_inicio ASC",
        )
        .map_err(|_| ApiError::internal("Error leyendo fechas ocupadas."))?;
    let rows = stmt
        .query_map(params![user_id], |r| {
            Ok(FechaOcupadaDto {
                id: r.get(0)?,
                id_usuario: r.get(1)?,
                usuario_nombre: r.get(2)?,
                fecha_inicio: r.get(3)?,
                fecha_fin: r.get(4)?,
                motivo: r.get(5)?,
            })
        })
        .map_err(|_| ApiError::internal("Error mapeando fechas ocupadas."))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|_| ApiError::internal("Error recolectando fechas ocupadas."))
}

fn query_proveedores(conn: &Connection, user_id: &str) -> DbResult<Vec<ProveedorCalendarioDto>> {
    let mut stmt = conn
        .prepare(
            "SELECT p.id, p.nombre, p.descripcion, i.id, i.fecha_expiracion
               FROM PROVEEDORES_CALENDARIO p
               LEFT JOIN INTEGRACION_CALENDARIOS i
                 ON i.id_proveedor = p.id AND i.id_usuario = ?1
              ORDER BY p.nombre ASC",
        )
        .map_err(|_| ApiError::internal("Error leyendo proveedores."))?;
    let rows = stmt
        .query_map(params![user_id], |r| {
            Ok(ProveedorCalendarioDto {
                id_proveedor: r.get(0)?,
                nombre: r.get(1)?,
                descripcion: r.get(2)?,
                integracion_id: r.get(3)?,
                fecha_expiracion: r.get(4)?,
            })
        })
        .map_err(|_| ApiError::internal("Error mapeando proveedores."))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|_| ApiError::internal("Error recolectando proveedores."))
}

fn extract_hashtags(body: &str) -> Vec<String> {
    let mut tags = Vec::new();
    for word in body.split_whitespace() {
        let trimmed = word.trim_end_matches(['.', ',', '!', '?', ';', ':']);
        if trimmed.starts_with('#') && trimmed.len() > 1 {
            let tag = trimmed.to_lowercase();
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
    }
    tags
}

fn extract_attachment_id_from_content(content: &str) -> Option<String> {
    let rest = content.strip_prefix("ATTACHMENT|")?;
    let path = rest.split('|').next()?;
    let aid = path.strip_prefix("/api/v1/attachments/")?;
    if aid.is_empty() {
        None
    } else {
        Some(aid.to_owned())
    }
}

fn query_user_timeout(
    conn: &Connection,
    conversacion_id: &str,
    user_id: &str,
) -> Option<(u64, String)> {
    let expira_en: String = conn
        .query_row(
            "SELECT expira_en FROM EXPULSIONES_TEMPORALES
              WHERE id_conversacion = ?1 AND id_usuario = ?2",
            params![conversacion_id, user_id],
            |r| r.get(0),
        )
        .ok()?;
    let exp_dt = NaiveDateTime::parse_from_str(expira_en.trim(), "%Y-%m-%d %H:%M:%S").ok()?;
    let rem = (exp_dt - Local::now().naive_local()).num_seconds();
    if rem > 0 {
        Some((u64::try_from(rem).unwrap_or(1), expira_en))
    } else {
        let _ = conn.execute(
            "DELETE FROM EXPULSIONES_TEMPORALES WHERE id_conversacion = ?1 AND id_usuario = ?2",
            params![conversacion_id, user_id],
        );
        None
    }
}

fn query_active_timeouts_visible(
    conn: &Connection,
    user_id: &str,
) -> DbResult<Vec<ExpulsionTemporalDto>> {
    let now_naive = Local::now().naive_local();
    let now_str = now_naive.format("%Y-%m-%d %H:%M:%S").to_string();
    let _ = conn.execute(
        "DELETE FROM EXPULSIONES_TEMPORALES WHERE expira_en <= ?1",
        params![now_str],
    );
    let mut stmt = conn
        .prepare(
            "SELECT e.id_conversacion, e.id_usuario, e.expira_en
               FROM EXPULSIONES_TEMPORALES e
               JOIN PARTICIPANTES p ON p.id_conversacion = e.id_conversacion AND p.id_usuario = ?1
              WHERE e.expira_en > ?2",
        )
        .map_err(|_| ApiError::internal("Error leyendo expulsiones temporales."))?;
    let rows = stmt
        .query_map(params![user_id, now_str], |r| {
            let conv_id: String = r.get(0)?;
            let uid: String = r.get(1)?;
            let expira_en: String = r.get(2)?;
            let rem = NaiveDateTime::parse_from_str(expira_en.trim(), "%Y-%m-%d %H:%M:%S")
                .map(|dt| (dt - now_naive).num_seconds().max(0))
                .unwrap_or(0);
            Ok(ExpulsionTemporalDto {
                id_conversacion: conv_id,
                id_usuario: uid,
                expira_en,
                segundos_restantes: u64::try_from(rem).unwrap_or(0),
            })
        })
        .map_err(|_| ApiError::internal("Error mapeando expulsiones temporales."))?;
    Ok(rows
        .flatten()
        .filter(|e| e.segundos_restantes > 0)
        .collect())
}

fn format_remaining_spanish(secs: u64) -> String {
    if secs >= 86_400 {
        let d = secs / 86_400;
        let h = (secs % 86_400) / 3_600;
        format!("{d}d {h}h")
    } else if secs >= 3_600 {
        let h = secs / 3_600;
        let m = (secs % 3_600) / 60;
        format!("{h}h {m:02}m")
    } else {
        let m = secs / 60;
        let s = secs % 60;
        format!("{m:02}:{s:02}")
    }
}
