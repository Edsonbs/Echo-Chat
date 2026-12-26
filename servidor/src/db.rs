//! High-concurrency, security-hardened async PostgreSQL persistence layer for `echo-server`.
//!
//! Architecture highlights:
//! - 100% non-blocking async [`sqlx::PgPool`] with MVCC row-level concurrency (zero global DB mutex).
//! - All CPU-intensive Argon2id hashing/verification offloaded to `tokio::task::spawn_blocking`
//!   behind a bounded semaphore so login spikes never stall WebSocket signaling or messaging.
//! - Atomic case-insensitive uniqueness on email (`1 account per email`), `@handle`, and display name
//!   enforced by PostgreSQL expression unique indexes (`LOWER(...)`).
//! - ACID transactions for multi-table operations, content-addressed SHA-256 attachment deduplication,
//!   and reference-counted physical disk garbage collection on message/group deletion & avatar updates.

use std::collections::HashSet;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, Utc, Weekday};
use serde::{Deserialize, Serialize};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgRow};
use sqlx::{PgPool, Postgres, Row, Transaction};
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::models::{
    AmigoDto, ConversacionDto, DeliveryFailureDto, EstadoDto, ExpulsionTemporalDto,
    FechaOcupadaDto, HorarioSemanalDto, MensajeDto, ParticipanteDto, ProveedorCalendarioDto,
    SolicitudDto, UploadAttachmentResponse, UsuarioDto, WorkspaceSnapshotDto,
};
use crate::schema::initialize_pg_schema;
use crate::security::{
    constant_time_eq_bytes, dummy_password_check, generate_session_token,
    generate_verification_code, hash_password, hash_token, is_valid_timeout_duration,
    validate_display_name, validate_handle, validate_password, validate_popular_email,
    validate_safe_avatar_or_color, validate_status_id, DataCipher, MAX_DELETE_MESSAGE_SECS,
    MAX_MESSAGE_LEN, SESSION_LIFETIME_DAYS, VERIFICATION_CODE_TTL_SECS,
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

/// Ephemeral Store-and-Forward retention limit (days) before an undelivered message expires.
pub const EPHEMERAL_MESSAGE_TTL_DAYS: i64 = 30;

/// High-concurrency async PostgreSQL handle with bounded CPU-offloaded Argon2id worker permits.
#[derive(Clone)]
pub struct ServerDb {
    pool: PgPool,
    argon2_sem: Arc<Semaphore>,
    cipher: DataCipher,
}

impl ServerDb {
    /// Connects to PostgreSQL via an async [`PgPool`], applies the idempotent MER schema,
    /// seeds ONLY static reference catalogs (ZERO demo users/groups), and purges expired rows.
    pub async fn connect(
        database_url: &str,
        max_connections: u32,
        statement_cache_capacity: usize,
        cipher: DataCipher,
    ) -> Result<Self, String> {
        let connect_opts = PgConnectOptions::from_str(database_url)
            .map_err(|e| format!("Invalid ECHO_DATABASE_URL: {e}"))?
            .statement_cache_capacity(statement_cache_capacity);

        let max_conns = max_connections.clamp(4, 250);
        let min_conns = max_conns.min(4);

        let pool = PgPoolOptions::new()
            .max_connections(max_conns)
            .min_connections(min_conns)
            .acquire_timeout(StdDuration::from_secs(10))
            .idle_timeout(StdDuration::from_secs(300))
            .max_lifetime(StdDuration::from_secs(1800))
            .test_before_acquire(true)
            .connect_with(connect_opts)
            .await
            .map_err(|e| format!("Failed to connect to PostgreSQL: {e}"))?;

        initialize_pg_schema(&pool).await?;

        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let _ = sqlx::query("DELETE FROM codigos_verificacion WHERE expira_en <= $1")
            .bind(&now_str)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM sesiones WHERE revocado = TRUE OR expira_en <= $1")
            .bind(&now_str)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM expulsiones_temporales WHERE expira_en <= $1")
            .bind(&now_str)
            .execute(&pool)
            .await;

        let permits = std::thread::available_parallelism()
            .map_or(4, |n| (n.get().saturating_mul(2)).clamp(4, 32));

        Ok(Self {
            pool,
            argon2_sem: Arc::new(Semaphore::new(permits)),
            cipher,
        })
    }

    /// Lightweight readiness probe for `/api/v1/health`.
    pub async fn ping(&self) -> bool {
        sqlx::query_scalar::<_, i32>("SELECT 1")
            .fetch_one(&self.pool)
            .await
            .is_ok()
    }

    async fn hash_password_async(&self, password: String) -> DbResult<String> {
        let _permit = self
            .argon2_sem
            .acquire()
            .await
            .map_err(|_| ApiError::internal("Servicio de autenticación ocupado."))?;
        tokio::task::spawn_blocking(move || hash_password(&password))
            .await
            .map_err(|_| ApiError::internal("Error interno procesando contraseña."))?
            .map_err(ApiError::internal)
    }

    async fn verify_password_async(
        &self,
        password: String,
        stored_hash: String,
    ) -> DbResult<bool> {
        let _permit = self
            .argon2_sem
            .acquire()
            .await
            .map_err(|_| ApiError::internal("Servicio de autenticación ocupado."))?;
        tokio::task::spawn_blocking(move || crate::security::verify_password(&password, &stored_hash))
            .await
            .map_err(|_| ApiError::internal("Error interno verificando contraseña."))
    }

    async fn dummy_password_check_async(&self, password: String) {
        if let Ok(_permit) = self.argon2_sem.acquire().await {
            let _ = tokio::task::spawn_blocking(move || dummy_password_check(&password)).await;
        }
    }

    // -------------------------------------------------------------------------
    // AUTHENTICATION, EMAIL 2FA CHALLENGES & SESSIONS
    // -------------------------------------------------------------------------

    /// Validates registration inputs (popular email domain allowlist, unique email, unique `@handle`,
    /// unique display name — all case-insensitive), hashes the password off-thread with Argon2id,
    /// stores a 10-minute verification challenge in PostgreSQL, and returns
    /// `(challenge_id, clean_email, clean_name, raw_6_digit_code)`.
    pub async fn create_register_challenge(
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

        // Fast indexed uniqueness check BEFORE spending Argon2id CPU cycles
        let email_taken: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM usuarios WHERE LOWER(correo) = $1)")
                .bind(&clean_email)
                .fetch_one(&self.pool)
                .await
                .unwrap_or(false);
        if email_taken {
            return Err(ApiError::conflict(
                "Ya existe una cuenta registrada con ese correo electrónico.",
            ));
        }

        let handle_taken: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM usuarios WHERE LOWER(id_publico) = $1)",
        )
        .bind(&clean_handle)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false);
        if handle_taken {
            return Err(ApiError::conflict(
                "Ese identificador @usuario ya está en uso. Elige otro distinto.",
            ));
        }

        let name_taken: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM usuarios WHERE LOWER(nombre) = LOWER($1))",
        )
        .bind(&clean_name)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false);
        if name_taken {
            return Err(ApiError::conflict(
                "Ese nombre de usuario ya existe. Elige otro nombre único.",
            ));
        }

        let pw_hash = self.hash_password_async(contrasena.to_owned()).await?;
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

        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let _ = sqlx::query("DELETE FROM codigos_verificacion WHERE expira_en <= $1")
            .bind(&now_str)
            .execute(&self.pool)
            .await;

        let challenge_id = format!("ver_{}", Uuid::now_v7().simple());
        let code = generate_verification_code();
        let code_hash = hash_token(&format!("{challenge_id}:{code}"));
        let expires = (Local::now() + Duration::seconds(VERIFICATION_CODE_TTL_SECS))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        sqlx::query(
            "INSERT INTO codigos_verificacion (id, correo, proposito, codigo_hash, payload_json, expira_en, intentos, creado_en)
             VALUES ($1, $2, 'register', $3, $4, $5, 0, $6)",
        )
        .bind(&challenge_id)
        .bind(&clean_email)
        .bind(&code_hash)
        .bind(&payload_json)
        .bind(&expires)
        .bind(&now_str)
        .execute(&self.pool)
        .await
        .map_err(|_| ApiError::internal("No se pudo iniciar la verificación de registro."))?;

        Ok((challenge_id, clean_email, clean_name, code))
    }

    /// Verifies email/handle + off-thread Argon2id password (zero DB lock held during hashing!)
    /// and creates a 10-minute login 2FA email challenge.
    pub async fn create_login_challenge(
        &self,
        correo: &str,
        contrasena: &str,
    ) -> DbResult<(String, String, String, String)> {
        let clean_input = correo.trim().trim_start_matches('@').to_lowercase();
        if clean_input.is_empty() || contrasena.is_empty() || contrasena.len() > 128 {
            self.dummy_password_check_async("invalid".to_owned()).await;
            return Err(ApiError::unauthorized("Credenciales inválidas."));
        }

        // Uses `uq_usuarios_correo_lower` or `uq_usuarios_handle_lower` in O(log N)
        let row_opt: Option<(String, String, String, String)> = sqlx::query_as(
            "SELECT id, nombre, correo, contrasena
               FROM usuarios
              WHERE LOWER(correo) = $1 OR LOWER(id_publico) = $1
              LIMIT 1",
        )
        .bind(&clean_input)
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error consultando credenciales."))?;

        let Some((user_id, user_name, user_email, stored_hash)) = row_opt else {
            self.dummy_password_check_async(contrasena.to_owned()).await;
            return Err(ApiError::unauthorized("Credenciales inválidas."));
        };

        // Non-blocking Argon2id offloaded to spawn_blocking (zero DB connection held!)
        let valid = self
            .verify_password_async(contrasena.to_owned(), stored_hash)
            .await?;
        if !valid {
            return Err(ApiError::unauthorized("Credenciales inválidas."));
        }

        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let _ = sqlx::query("DELETE FROM codigos_verificacion WHERE expira_en <= $1")
            .bind(&now_str)
            .execute(&self.pool)
            .await;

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

        sqlx::query(
            "INSERT INTO codigos_verificacion (id, correo, proposito, codigo_hash, payload_json, expira_en, intentos, creado_en)
             VALUES ($1, $2, 'login', $3, $4, $5, 0, $6)",
        )
        .bind(&challenge_id)
        .bind(&user_email)
        .bind(&code_hash)
        .bind(&payload_json)
        .bind(&expires)
        .bind(&now_str)
        .execute(&self.pool)
        .await
        .map_err(|_| {
            ApiError::internal("No se pudo iniciar la verificación de inicio de sesión.")
        })?;

        Ok((challenge_id, user_email, user_name, code))
    }

    /// Regenerates a fresh 6-digit 10-minute verification code for an existing pending challenge.
    pub async fn resend_auth_challenge(
        &self,
        challenge_id: &str,
    ) -> DbResult<(String, String, String, String)> {
        let clean_id = challenge_id.trim();
        let (correo, proposito, payload_json): (String, String, String) = sqlx::query_as(
            "SELECT correo, proposito, payload_json FROM codigos_verificacion WHERE id = $1",
        )
        .bind(clean_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error consultando verificación."))?
        .ok_or_else(|| {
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
        let code_hash = hash_token(&format!("{clean_id}:{code}"));
        let expires = (Local::now() + Duration::seconds(VERIFICATION_CODE_TTL_SECS))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        sqlx::query(
            "UPDATE codigos_verificacion
                SET codigo_hash = $1, expira_en = $2, intentos = 0
              WHERE id = $3",
        )
        .bind(&code_hash)
        .bind(&expires)
        .bind(clean_id)
        .execute(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error actualizando el código de verificación."))?;

        Ok((proposito, correo, display_name, code))
    }

    /// Deletes a pending verification challenge (e.g. if SMTP/email delivery fails).
    pub async fn delete_auth_challenge(&self, challenge_id: &str) {
        let _ = sqlx::query("DELETE FROM codigos_verificacion WHERE id = $1")
            .bind(challenge_id)
            .execute(&self.pool)
            .await;
    }

    /// Verifies the 6-digit email code (max 5 attempts, 10-minute expiry), completes pending
    /// registration or login atomically inside a PostgreSQL transaction, and returns `(raw_token, UsuarioDto)`.
    pub async fn verify_auth_challenge(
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

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| ApiError::internal("Error iniciando transacción de verificación."))?;

        // Row-level `FOR UPDATE` prevents parallel replay/brute-force races on the same challenge
        let (proposito, expected_hash, payload_json, expira_en, intentos): (
            String,
            String,
            String,
            String,
            i32,
        ) = sqlx::query_as(
            "SELECT proposito, codigo_hash, payload_json, expira_en, intentos
               FROM codigos_verificacion
              WHERE id = $1
                FOR UPDATE",
        )
        .bind(clean_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error consultando código de verificación."))?
        .ok_or_else(|| {
            ApiError::unauthorized("Código inválido o expirado. Solicita uno nuevo.")
        })?;

        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        if expira_en <= now_str {
            let _ = sqlx::query("DELETE FROM codigos_verificacion WHERE id = $1")
                .bind(clean_id)
                .execute(&mut *tx)
                .await;
            let _ = tx.commit().await;
            return Err(ApiError::unauthorized(
                "El código de verificación ha caducado (10 min). Solicita un código nuevo.",
            ));
        }
        if intentos >= 5 {
            let _ = sqlx::query("DELETE FROM codigos_verificacion WHERE id = $1")
                .bind(clean_id)
                .execute(&mut *tx)
                .await;
            let _ = tx.commit().await;
            return Err(ApiError::unauthorized(
                "Demasiados intentos fallidos. Solicita un nuevo código.",
            ));
        }

        let provided_hash = hash_token(&format!("{clean_id}:{clean_code}"));
        if !constant_time_eq_bytes(provided_hash.as_bytes(), expected_hash.as_bytes()) {
            let _ = sqlx::query(
                "UPDATE codigos_verificacion SET intentos = intentos + 1 WHERE id = $1",
            )
            .bind(clean_id)
            .execute(&mut *tx)
            .await;
            let _ = tx.commit().await;
            return Err(ApiError::unauthorized("Código de verificación incorrecto."));
        }

        sqlx::query("DELETE FROM codigos_verificacion WHERE id = $1")
            .bind(clean_id)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::internal("Error consumiendo código de verificación."))?;

        let user_id = if proposito == "register" {
            let pending: PendingRegisterPayload = serde_json::from_str(&payload_json)
                .map_err(|_| ApiError::internal("Datos de registro pendientes inválidos."))?;
            let uid = format!("usr_{}", Uuid::now_v7().simple());
            sqlx::query(
                "INSERT INTO usuarios (
                    id, nombre, correo, contrasena, fecha_creacion,
                    descripcion, estado, url_foto_perfil, id_publico, ultima_conexion
                 ) VALUES ($1, $2, $3, $4, $5, $6, 'est_online', $7, $8, $5)",
            )
            .bind(&uid)
            .bind(&pending.nombre)
            .bind(&pending.correo)
            .bind(&pending.pw_hash)
            .bind(&now_str)
            .bind(&pending.descripcion)
            .bind(&pending.url_foto_perfil)
            .bind(&pending.id_publico)
            .execute(&mut *tx)
            .await
            .map_err(|e| {
                ApiError::conflict(map_unique_user_error(&e))
            })?;
            uid
        } else {
            let pending: PendingLoginPayload = serde_json::from_str(&payload_json).map_err(
                |_| ApiError::internal("Datos de inicio de sesión pendientes inválidos."),
            )?;
            let _ = sqlx::query(
                "UPDATE usuarios SET estado = 'est_online', ultima_conexion = $1 WHERE id = $2",
            )
            .bind(&now_str)
            .bind(&pending.user_id)
            .execute(&mut *tx)
            .await;
            pending.user_id
        };

        let raw_token = generate_session_token();
        let token_hash = hash_token(&raw_token);
        let expires = (Local::now() + Duration::days(SESSION_LIFETIME_DAYS))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        sqlx::query(
            "INSERT INTO sesiones (token_hash, id_usuario, creado_en, expira_en, revocado)
             VALUES ($1, $2, $3, $4, FALSE)",
        )
        .bind(&token_hash)
        .bind(&user_id)
        .bind(&now_str)
        .bind(&expires)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("No se pudo abrir la sesión."))?;

        let user = query_usuario_by_id_tx(&mut tx, &user_id).await?;
        tx.commit()
            .await
            .map_err(|_| ApiError::internal("Error confirmando sesión."))?;

        Ok((raw_token, user))
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub async fn register_user(
        &self,
        nombre: &str,
        id_publico: &str,
        correo: &str,
        contrasena: &str,
        descripcion: Option<&str>,
        url_foto_perfil: Option<&str>,
    ) -> DbResult<(String, UsuarioDto)> {
        let (challenge_id, _, _, code) = self
            .create_register_challenge(
                nombre,
                id_publico,
                correo,
                contrasena,
                descripcion,
                url_foto_perfil,
            )
            .await?;
        self.verify_auth_challenge(&challenge_id, &code).await
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub async fn login_user(
        &self,
        correo: &str,
        contrasena: &str,
    ) -> DbResult<(String, UsuarioDto)> {
        let (challenge_id, _, _, code) = self.create_login_challenge(correo, contrasena).await?;
        self.verify_auth_challenge(&challenge_id, &code).await
    }

    pub async fn validate_session(&self, raw_token: &str) -> DbResult<UsuarioDto> {
        let token = raw_token.trim();
        if token.len() != 64 {
            return Err(ApiError::unauthorized("Sesión inválida o expirada."));
        }
        let token_hash = hash_token(token);
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

        // Single indexed JOIN on PK `sesiones(token_hash)` -> ~0.1 ms!
        let row = sqlx::query(
            "SELECT u.id, u.nombre, u.correo, u.fecha_creacion, u.descripcion,
                    u.estado, e.nombre AS estado_nombre, u.url_foto_perfil, u.id_publico, u.ultima_conexion
               FROM sesiones s
               JOIN usuarios u ON u.id = s.id_usuario
               JOIN estados e ON e.id = u.estado
              WHERE s.token_hash = $1 AND s.revocado = FALSE AND s.expira_en > $2",
        )
        .bind(&token_hash)
        .bind(&now_str)
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error validando sesión."))?
        .ok_or_else(|| ApiError::unauthorized("Sesión inválida o expirada."))?;

        Ok(map_usuario_row(&row))
    }

    pub async fn revoke_session(&self, raw_token: &str) -> DbResult<()> {
        let token_hash = hash_token(raw_token.trim());
        let _ = sqlx::query("UPDATE sesiones SET revocado = TRUE WHERE token_hash = $1")
            .bind(&token_hash)
            .execute(&self.pool)
            .await;
        Ok(())
    }

    pub async fn set_user_online_presence(&self, user_id: &str, online: bool) -> DbResult<()> {
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let new_state = if online { "est_online" } else { "est_offline" };
        let _ = sqlx::query(
            "UPDATE usuarios SET estado = $1, ultima_conexion = $2 WHERE id = $3",
        )
        .bind(new_state)
        .bind(&now_str)
        .bind(user_id)
        .execute(&self.pool)
        .await;
        Ok(())
    }

    /// Resets every user to `est_offline` on server startup so no stale online states persist across restarts.
    pub async fn reset_all_users_offline(&self) {
        let _ = sqlx::query(
            "UPDATE usuarios SET estado = 'est_offline' WHERE estado != 'est_offline'",
        )
        .execute(&self.pool)
        .await;
    }

    /// Lists all distinct user IDs who are friends with `user_id` or share a conversation with them,
    /// used to push instant online/offline presence updates.
    pub async fn list_related_user_ids(&self, user_id: &str) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT DISTINCT peer_id FROM (
                SELECT CASE WHEN id_usuario_1 = $1 THEN id_usuario_2 ELSE id_usuario_1 END AS peer_id
                  FROM amigos
                 WHERE id_usuario_1 = $1 OR id_usuario_2 = $1
                UNION
                SELECT p2.id_usuario AS peer_id
                  FROM participantes p1
                  JOIN participantes p2 ON p2.id_conversacion = p1.id_conversacion
                 WHERE p1.id_usuario = $1 AND p2.id_usuario != $1
             ) AS peers",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default()
    }

    // -------------------------------------------------------------------------
    // USERS & PROFILES
    // -------------------------------------------------------------------------

    pub async fn get_usuario(&self, user_id: &str) -> DbResult<UsuarioDto> {
        query_usuario_by_id(&self.pool, user_id).await
    }

    pub async fn get_usuario_por_handle(&self, handle_or_id: &str) -> DbResult<UsuarioDto> {
        let clean = handle_or_id.trim().trim_start_matches('@').to_lowercase();
        let row = sqlx::query(
            "SELECT u.id, u.nombre, u.correo, u.fecha_creacion, u.descripcion,
                    u.estado, e.nombre AS estado_nombre, u.url_foto_perfil, u.id_publico, u.ultima_conexion
               FROM usuarios u
               JOIN estados e ON e.id = u.estado
              WHERE LOWER(u.id_publico) = $1 OR LOWER(u.id) = $1 OR LOWER(u.nombre) = $1
              LIMIT 1",
        )
        .bind(&clean)
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error buscando usuario."))?
        .ok_or_else(|| ApiError::not_found("Usuario no encontrado."))?;

        Ok(map_usuario_row(&row))
    }

    /// Updates user profile enforcing strict case-insensitive uniqueness on display name (`nombre`),
    /// `@handle` (`id_publico`), and email (`correo` — 1 account per email), and returns any
    /// replaced previous avatar URL so the caller deletes the old image from disk.
    #[allow(clippy::too_many_arguments)]
    pub async fn update_usuario_perfil(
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

        let previous_photo: Option<String> =
            sqlx::query_scalar("SELECT url_foto_perfil FROM usuarios WHERE id = $1")
                .bind(actor_id)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten();

        // Explicit friendly checks BEFORE UPDATE (PostgreSQL unique indexes also guard races atomically!)
        let name_taken: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM usuarios WHERE LOWER(nombre) = LOWER($1) AND id != $2)",
        )
        .bind(&clean_name)
        .bind(actor_id)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false);
        if name_taken {
            return Err(ApiError::conflict(
                "Ese nombre de usuario ya existe. Elige un nombre que no esté ocupado.",
            ));
        }

        let handle_taken: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM usuarios WHERE LOWER(id_publico) = $1 AND id != $2)",
        )
        .bind(&clean_handle)
        .bind(actor_id)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false);
        if handle_taken {
            return Err(ApiError::conflict(
                "Ese identificador @usuario ya pertenece a otra cuenta.",
            ));
        }

        let email_taken: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM usuarios WHERE LOWER(correo) = $1 AND id != $2)",
        )
        .bind(&clean_email)
        .bind(actor_id)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false);
        if email_taken {
            return Err(ApiError::conflict(
                "Ese correo electrónico ya está asociado a otra cuenta.",
            ));
        }

        sqlx::query(
            "UPDATE usuarios
                SET nombre = $1,
                    id_publico = $2,
                    correo = $3,
                    descripcion = $4,
                    estado = $5,
                    url_foto_perfil = $6,
                    ultima_conexion = $7
              WHERE id = $8",
        )
        .bind(&clean_name)
        .bind(&clean_handle)
        .bind(&clean_email)
        .bind(&clean_bio)
        .bind(clean_status)
        .bind(&clean_photo)
        .bind(&now_str)
        .bind(actor_id)
        .execute(&self.pool)
        .await
        .map_err(|e| ApiError::conflict(map_unique_user_error(&e)))?;

        let replaced_old = previous_photo.filter(|old| old != &clean_photo);
        let updated = query_usuario_by_id(&self.pool, actor_id).await?;
        Ok((updated, replaced_old))
    }

    /// Updates a user's avatar URL and returns the previous `url_foto_perfil` so the server deletes it from disk.
    pub async fn update_usuario_avatar(
        &self,
        actor_id: &str,
        avatar_url: &str,
    ) -> DbResult<Option<String>> {
        let previous: Option<String> =
            sqlx::query_scalar("SELECT url_foto_perfil FROM usuarios WHERE id = $1")
                .bind(actor_id)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten();

        sqlx::query("UPDATE usuarios SET url_foto_perfil = $1 WHERE id = $2")
            .bind(avatar_url)
            .bind(actor_id)
            .execute(&self.pool)
            .await
            .map_err(|_| ApiError::internal("No se pudo actualizar la foto de perfil."))?;

        Ok(previous.filter(|old| old != avatar_url))
    }

    /// Lists all active `/api/v1/avatars/...` filenames referenced by users OR groups (for startup orphan GC).
    pub async fn list_active_avatar_filenames(&self) -> Vec<String> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT url_foto_perfil FROM usuarios WHERE url_foto_perfil LIKE '/api/v1/avatars/%'
             UNION
             SELECT url_foto FROM conversacion WHERE url_foto LIKE '/api/v1/avatars/%'",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        rows.into_iter()
            .filter_map(|url| url.strip_prefix("/api/v1/avatars/").map(str::to_owned))
            .collect()
    }

    /// Lists all active upload blob filenames referenced in `adjuntos_blob` or `adjuntos` (for startup orphan GC).
    pub async fn list_active_upload_filenames(&self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT storage_name FROM adjuntos_blob
             UNION
             SELECT storage_name FROM adjuntos WHERE storage_name IS NOT NULL
             UNION
             SELECT archivo_id FROM adjuntos",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default()
    }

    pub async fn update_usuario_estado(&self, actor_id: &str, estado_id: &str) -> DbResult<()> {
        let clean_status = validate_status_id(estado_id).map_err(ApiError::bad_request)?;
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        sqlx::query("UPDATE usuarios SET estado = $1, ultima_conexion = $2 WHERE id = $3")
            .bind(clean_status)
            .bind(&now_str)
            .bind(actor_id)
            .execute(&self.pool)
            .await
            .map_err(|_| ApiError::bad_request("Estado inválido."))?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // FULL WORKSPACE SYNC (PARALLELIZED CONCURRENT QUERIES OVER PGPOOL!)
    // -------------------------------------------------------------------------

    pub async fn build_workspace_snapshot(&self, actor_id: &str) -> DbResult<WorkspaceSnapshotDto> {
        let (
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
            errores_entrega,
        ) = tokio::try_join!(
            query_usuario_by_id(&self.pool, actor_id),
            query_estados(&self.pool),
            query_conversaciones(&self.pool, &self.cipher, actor_id),
            query_amigos(&self.pool, actor_id),
            query_solicitudes_pendientes(&self.pool, actor_id),
            query_solicitudes_enviadas(&self.pool, actor_id),
            query_horarios_visible(&self.pool, actor_id),
            query_fechas_ocupadas_visible(&self.pool, actor_id),
            query_proveedores(&self.pool, actor_id),
            query_active_timeouts_visible(&self.pool, actor_id),
            query_delivery_failures_for_author(&self.pool, actor_id),
        )?;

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
            llamadas_activas: Vec::new(),
            server_date,
            errores_entrega,
        })
    }

    // -------------------------------------------------------------------------
    // AUTHORIZATION HELPERS & TEMPORARY TIMEOUTS (Zero Trust!)
    // -------------------------------------------------------------------------

    pub async fn is_participant(&self, conversacion_id: &str, user_id: &str) -> bool {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(
                SELECT 1 FROM participantes
                 WHERE id_conversacion = $1 AND id_usuario = $2
             )",
        )
        .bind(conversacion_id)
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false)
    }

    pub async fn get_group_role(&self, conversacion_id: &str, user_id: &str) -> Option<String> {
        resolve_group_role(&self.pool, conversacion_id, user_id)
            .await
            .ok()
    }

    /// Returns `Some((remaining_secs, expira_en))` if `user_id` currently has an active timeout in `conversacion_id`.
    pub async fn active_timeout_remaining_secs(
        &self,
        conversacion_id: &str,
        user_id: &str,
    ) -> Option<(u64, String)> {
        query_user_timeout(&self.pool, conversacion_id, user_id).await
    }

    /// Applies a temporary timeout enforcing strict hierarchy:
    /// - Owner (`rol_owner`) can timeout anyone except another Owner.
    /// - Admin (`rol_admin`) can timeout ONLY normal members (`rol_member`) — NEVER another Admin or Owner!
    pub async fn apply_timeout_authorized(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        target_user_id: &str,
        duration_secs: u64,
    ) -> DbResult<String> {
        if actor_id == target_user_id {
            return Err(ApiError::bad_request(
                "No puedes expulsarte temporalmente a ti mismo.",
            ));
        }
        if !is_valid_timeout_duration(duration_secs) {
            return Err(ApiError::bad_request(
                "Duración de expulsión temporal inválida.",
            ));
        }
        let actor_role = resolve_group_role(&self.pool, conversacion_id, actor_id).await?;
        let target_role = resolve_group_role(&self.pool, conversacion_id, target_user_id).await?;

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

        let expira_en = (Local::now()
            + Duration::seconds(i64::try_from(duration_secs).unwrap_or(30)))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();

        sqlx::query(
            "INSERT INTO expulsiones_temporales (id_conversacion, id_usuario, expulsado_por, expira_en)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (id_conversacion, id_usuario)
             DO UPDATE SET expulsado_por = EXCLUDED.expulsado_por, expira_en = EXCLUDED.expira_en",
        )
        .bind(conversacion_id)
        .bind(target_user_id)
        .bind(actor_id)
        .bind(&expira_en)
        .execute(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error guardando expulsión temporal."))?;

        Ok(expira_en)
    }

    /// Removes an active temporary timeout so the member can immediately write and rejoin calls.
    pub async fn lift_timeout_authorized(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        target_user_id: &str,
    ) -> DbResult<()> {
        let actor_role = resolve_group_role(&self.pool, conversacion_id, actor_id).await?;
        let target_role = resolve_group_role(&self.pool, conversacion_id, target_user_id).await?;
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
        sqlx::query(
            "DELETE FROM expulsiones_temporales WHERE id_conversacion = $1 AND id_usuario = $2",
        )
        .bind(conversacion_id)
        .bind(target_user_id)
        .execute(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error quitando expulsión temporal."))?;
        Ok(())
    }

    pub async fn list_participant_ids(&self, conversacion_id: &str) -> Vec<String> {
        sqlx::query_scalar("SELECT id_usuario FROM participantes WHERE id_conversacion = $1")
            .bind(conversacion_id)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default()
    }

    pub async fn list_user_conversation_ids(&self, user_id: &str) -> Vec<String> {
        sqlx::query_scalar("SELECT id_conversacion FROM participantes WHERE id_usuario = $1")
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default()
    }

    // -------------------------------------------------------------------------
    // CONVERSATIONS, MEMBERS & MULTI-ADMIN PERMISSIONS
    // -------------------------------------------------------------------------

    pub async fn create_conversacion(
        &self,
        actor_id: &str,
        nombre: &str,
        descripcion: &str,
        es_grupo: bool,
        participant_ids: &[String],
    ) -> DbResult<String> {
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

        // For 1-on-1 DM: reuse existing DM if one already exists between these 2 users
        if !es_grupo {
            let other_id = participant_ids
                .iter()
                .find(|uid| uid.as_str() != actor_id)
                .ok_or_else(|| {
                    ApiError::bad_request("Debes elegir un contacto para el chat 1 a 1.")
                })?;

            let _ = query_usuario_by_id(&self.pool, other_id).await?;
            if !are_friends(&self.pool, actor_id, other_id).await {
                return Err(ApiError::forbidden(
                    "Solo puedes iniciar un chat directo con usuarios que sean tus amigos.",
                ));
            }

            let existing: Option<String> = sqlx::query_scalar(
                "SELECT c.id FROM conversacion c
                   JOIN participantes p1 ON p1.id_conversacion = c.id AND p1.id_usuario = $1
                   JOIN participantes p2 ON p2.id_conversacion = c.id AND p2.id_usuario = $2
                  WHERE c.id_propietario IS NULL
                    AND (SELECT COUNT(*) FROM participantes p3 WHERE p3.id_conversacion = c.id) = 2
                  LIMIT 1",
            )
            .bind(actor_id)
            .bind(other_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| ApiError::internal("Error comprobando chat directo."))?;
            if let Some(id) = existing {
                return Ok(id);
            }

            let conv_id = format!("conv_dm_{}", Uuid::now_v7().simple());
            let mut tx = self
                .pool
                .begin()
                .await
                .map_err(|_| ApiError::internal("Error iniciando transacción DM."))?;
            sqlx::query(
                "INSERT INTO conversacion (id, fecha_creacion, nombre, url_foto, id_propietario, descripcion)
                 VALUES ($1, $2, NULL, NULL, NULL, 'Conversación directa')",
            )
            .bind(&conv_id)
            .bind(&now_str)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::internal("Error creando conversación directa."))?;
            sqlx::query(
                "INSERT INTO participantes (id_conversacion, id_usuario, fecha_union, id_ultimo_mensaje_leido)
                 VALUES ($1, $2, $3, NULL), ($1, $4, $3, NULL)",
            )
            .bind(&conv_id)
            .bind(actor_id)
            .bind(&now_str)
            .bind(other_id)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::internal("Error insertando participantes DM."))?;
            tx.commit()
                .await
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
                && are_friends(&self.pool, actor_id, uid).await
                && query_usuario_by_id(&self.pool, uid).await.is_ok()
            {
                unique_members.push(uid.clone());
            }
        }

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| ApiError::internal("Error iniciando transacción de grupo."))?;
        sqlx::query(
            "INSERT INTO conversacion (id, fecha_creacion, nombre, url_foto, id_propietario, descripcion)
             VALUES ($1, $2, $3, '#6366F1', $4, $5)",
        )
        .bind(&conv_id)
        .bind(&now_str)
        .bind(&clean_name)
        .bind(actor_id)
        .bind(&clean_desc)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error creando grupo."))?;

        for uid in &unique_members {
            sqlx::query(
                "INSERT INTO participantes (id_conversacion, id_usuario, fecha_union, id_ultimo_mensaje_leido)
                 VALUES ($1, $2, $3, NULL)
                 ON CONFLICT (id_conversacion, id_usuario) DO NOTHING",
            )
            .bind(&conv_id)
            .bind(uid)
            .bind(&now_str)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::internal("Error añadiendo participante."))?;

            let rol = if uid == actor_id {
                "rol_owner"
            } else {
                "rol_member"
            };
            sqlx::query(
                "INSERT INTO permisos_grupo (id_rol, id_usuario, id_conversacion)
                 VALUES ($1, $2, $3)
                 ON CONFLICT (id_rol, id_usuario, id_conversacion) DO NOTHING",
            )
            .bind(rol)
            .bind(uid)
            .bind(&conv_id)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::internal("Error asignando rol."))?;
        }

        tx.commit()
            .await
            .map_err(|_| ApiError::internal("Error confirmando grupo."))?;
        Ok(conv_id)
    }

    pub async fn list_participantes(
        &self,
        actor_id: &str,
        conversacion_id: &str,
    ) -> DbResult<Vec<ParticipanteDto>> {
        ensure_participant(&self.pool, conversacion_id, actor_id).await?;

        let rows = sqlx::query(
            "SELECT u.id, u.nombre, u.correo, u.fecha_creacion, u.descripcion,
                    u.estado, e.nombre AS estado_nombre, u.url_foto_perfil, u.id_publico, u.ultima_conexion,
                    p.fecha_union, p.id_ultimo_mensaje_leido,
                    CASE
                        WHEN c.id_propietario = u.id THEN 'rol_owner'
                        ELSE COALESCE(
                            (SELECT pg.id_rol FROM permisos_grupo pg
                              WHERE pg.id_conversacion = p.id_conversacion AND pg.id_usuario = u.id
                              LIMIT 1),
                            'rol_member'
                        )
                    END AS resolved_rol_id,
                    CASE
                        WHEN c.id_propietario = u.id THEN 'Propietario'
                        ELSE COALESCE(
                            (SELECT r.nombre FROM permisos_grupo pg
                               JOIN roles r ON r.id = pg.id_rol
                              WHERE pg.id_conversacion = p.id_conversacion AND pg.id_usuario = u.id
                              LIMIT 1),
                            'Miembro'
                        )
                    END AS resolved_rol_nombre
               FROM participantes p
               JOIN conversacion c ON c.id = p.id_conversacion
               JOIN usuarios u ON u.id = p.id_usuario
               JOIN estados e ON e.id = u.estado
              WHERE p.id_conversacion = $1
              ORDER BY CASE WHEN c.id_propietario = u.id THEN 0 ELSE 1 END ASC, u.nombre ASC",
        )
        .bind(conversacion_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error consultando participantes."))?;

        Ok(rows
            .iter()
            .map(|row| {
                let mut usuario = map_usuario_row(row);
                // Never leak other users' private email addresses
                if usuario.id != actor_id {
                    usuario.correo.clear();
                }
                ParticipanteDto {
                    usuario,
                    fecha_union: row.get(10),
                    id_ultimo_mensaje_leido: row.get(11),
                    rol_id: row.get(12),
                    rol_nombre: row.get(13),
                }
            })
            .collect())
    }

    /// Updates group metadata and returns any replaced old `/api/v1/avatars/...` photo URL so it can be deleted.
    pub async fn update_conversacion_props(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        nombre: &str,
        descripcion: &str,
        url_foto: &str,
    ) -> DbResult<Option<String>> {
        let info: Option<(bool, Option<String>)> = sqlx::query_as(
            "SELECT id_propietario IS NOT NULL, url_foto FROM conversacion WHERE id = $1",
        )
        .bind(conversacion_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error consultando grupo."))?;

        let Some((is_group, previous_photo)) = info else {
            return Err(ApiError::not_found("Conversación no encontrada."));
        };
        if !is_group {
            return Err(ApiError::forbidden(
                "Solo se pueden editar propiedades de conversaciones de grupo.",
            ));
        }
        let role = resolve_group_role(&self.pool, conversacion_id, actor_id).await?;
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

        sqlx::query(
            "UPDATE conversacion SET nombre = $1, descripcion = $2, url_foto = $3 WHERE id = $4",
        )
        .bind(&clean_name)
        .bind(descripcion.trim().chars().take(240).collect::<String>())
        .bind(&clean_photo)
        .bind(conversacion_id)
        .execute(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error actualizando grupo."))?;

        Ok(previous_photo.filter(|old| old != &clean_photo))
    }

    pub async fn add_member_authorized(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        target_user_id: &str,
    ) -> DbResult<MensajeDto> {
        let role = resolve_group_role(&self.pool, conversacion_id, actor_id).await?;
        if role != "rol_owner" && role != "rol_admin" {
            return Err(ApiError::forbidden(
                "Solo el propietario o un administrador pueden añadir miembros.",
            ));
        }
        let actor_user = query_usuario_by_id(&self.pool, actor_id).await?;
        let target_user = query_usuario_by_id(&self.pool, target_user_id).await?;
        if !are_friends(&self.pool, actor_id, target_user_id).await {
            return Err(ApiError::forbidden(
                "Solo puedes añadir a un grupo a usuarios que sean tus amigos.",
            ));
        }
        let already_member = self.is_participant(conversacion_id, target_user_id).await;
        if already_member {
            return Err(ApiError::bad_request(
                "Este usuario ya pertenece al grupo.",
            ));
        }
        let member_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM participantes WHERE id_conversacion = $1")
                .bind(conversacion_id)
                .fetch_one(&self.pool)
                .await
                .unwrap_or(0);
        if member_count >= 100 {
            return Err(ApiError::bad_request(
                "El grupo ha alcanzado el límite máximo de 100 miembros.",
            ));
        }
        let now_str = Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let msg_id = format!("msg_{}", Uuid::now_v7().simple());
        let alert_body = format!(
            "GROUP_EVENT|{} ha añadido a {} al grupo",
            actor_user.nombre, target_user.nombre
        );
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| ApiError::internal("Error iniciando transacción."))?;
        sqlx::query(
            "INSERT INTO participantes (id_conversacion, id_usuario, fecha_union, id_ultimo_mensaje_leido)
             VALUES ($1, $2, $3, NULL)
             ON CONFLICT (id_conversacion, id_usuario) DO NOTHING",
        )
        .bind(conversacion_id)
        .bind(target_user_id)
        .bind(&now_str)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error añadiendo miembro."))?;
        sqlx::query(
            "INSERT INTO permisos_grupo (id_rol, id_usuario, id_conversacion)
             VALUES ('rol_member', $1, $2)
             ON CONFLICT (id_rol, id_usuario, id_conversacion) DO NOTHING",
        )
        .bind(target_user_id)
        .bind(conversacion_id)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error asignando rol."))?;
        let enc_alert = self
            .cipher
            .encrypt_text(&alert_body, conversacion_id)
            .map_err(ApiError::internal)?;
        sqlx::query(
            "INSERT INTO mensajes (id, id_autor, id_conversacion, contenido, fecha_envio, id_mensaje_respondido, id_tipo_mensaje)
             VALUES ($1, $2, $3, $4, $5, NULL, 'tipo_texto')",
        )
        .bind(&msg_id)
        .bind(actor_id)
        .bind(conversacion_id)
        .bind(&enc_alert)
        .bind(&now_str)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error guardando alerta de nuevo miembro."))?;
        let expires_str = (Utc::now() + Duration::days(EPHEMERAL_MESSAGE_TTL_DAYS))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        enqueue_pending_deliveries(
            &mut tx,
            &msg_id,
            conversacion_id,
            actor_id,
            &now_str,
            &expires_str,
            None,
        )
        .await?;
        tx.commit()
            .await
            .map_err(|_| ApiError::internal("Error confirmando miembro."))?;

        let row = sqlx::query(
            "SELECT m.id, m.id_autor, u.nombre, u.id_publico, m.id_conversacion,
                    m.contenido, m.fecha_envio, m.id_mensaje_respondido,
                    COALESCE(ur.nombre, m.respuesta_autor_snap) AS resp_autor,
                    COALESCE(mr.contenido, m.respuesta_preview_snap) AS resp_contenido,
                    m.id_tipo_mensaje, tm.nombre AS tipo_nombre
               FROM mensajes m
               JOIN usuarios u ON u.id = m.id_autor
               JOIN tipo_mensaje tm ON tm.id = m.id_tipo_mensaje
               LEFT JOIN mensajes mr ON mr.id = m.id_mensaje_respondido
               LEFT JOIN usuarios ur ON ur.id = mr.id_autor
              WHERE m.id = $1",
        )
        .bind(&msg_id)
        .fetch_one(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error recuperando alerta de miembro."))?;
        Ok(map_mensaje_row(&row, &self.cipher))
    }

    pub async fn change_member_role_authorized(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        target_user_id: &str,
        new_role: &str,
    ) -> DbResult<()> {
        let actor_role = resolve_group_role(&self.pool, conversacion_id, actor_id).await?;
        let target_role = resolve_group_role(&self.pool, conversacion_id, target_user_id).await?;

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

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| ApiError::internal("Error iniciando transacción."))?;
        if new_role == "rol_owner" {
            sqlx::query("UPDATE conversacion SET id_propietario = $1 WHERE id = $2")
                .bind(target_user_id)
                .bind(conversacion_id)
                .execute(&mut *tx)
                .await
                .map_err(|_| ApiError::internal("Error transfiriendo propiedad."))?;
            sqlx::query(
                "DELETE FROM permisos_grupo WHERE id_conversacion = $1 AND id_usuario IN ($2, $3)",
            )
            .bind(conversacion_id)
            .bind(actor_id)
            .bind(target_user_id)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::internal("Error limpiando roles."))?;
            sqlx::query(
                "INSERT INTO permisos_grupo (id_rol, id_usuario, id_conversacion)
                 VALUES ('rol_admin', $1, $3), ('rol_owner', $2, $3)",
            )
            .bind(actor_id)
            .bind(target_user_id)
            .bind(conversacion_id)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::internal("Error guardando nuevos roles."))?;
        } else {
            sqlx::query(
                "DELETE FROM permisos_grupo WHERE id_conversacion = $1 AND id_usuario = $2",
            )
            .bind(conversacion_id)
            .bind(target_user_id)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::internal("Error limpiando rol."))?;
            sqlx::query(
                "INSERT INTO permisos_grupo (id_rol, id_usuario, id_conversacion)
                 VALUES ($1, $2, $3)",
            )
            .bind(new_role)
            .bind(target_user_id)
            .bind(conversacion_id)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::internal("Error guardando rol."))?;
        }
        tx.commit()
            .await
            .map_err(|_| ApiError::internal("Error confirmando cambio de rol."))?;
        Ok(())
    }

    pub async fn kick_member_authorized(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        target_user_id: &str,
    ) -> DbResult<()> {
        if actor_id == target_user_id {
            return Err(ApiError::bad_request("Usa 'Salir del grupo' para salir."));
        }
        let actor_role = resolve_group_role(&self.pool, conversacion_id, actor_id).await?;
        let target_role = resolve_group_role(&self.pool, conversacion_id, target_user_id).await?;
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

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| ApiError::internal("Error iniciando transacción."))?;
        sqlx::query("DELETE FROM permisos_grupo WHERE id_conversacion = $1 AND id_usuario = $2")
            .bind(conversacion_id)
            .bind(target_user_id)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::internal("Error eliminando permisos."))?;
        sqlx::query("DELETE FROM participantes WHERE id_conversacion = $1 AND id_usuario = $2")
            .bind(conversacion_id)
            .bind(target_user_id)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::internal("Error expulsando participante."))?;
        tx.commit()
            .await
            .map_err(|_| ApiError::internal("Error confirmando expulsión."))?;
        Ok(())
    }

    /// Leaves a conversation; if the last member leaves and the conversation is deleted,
    /// returns `(orphan_upload_files, orphan_group_avatar_url)` so disk files are physically removed.
    pub async fn leave_conversation(
        &self,
        actor_id: &str,
        conversacion_id: &str,
    ) -> DbResult<(Vec<String>, Option<String>)> {
        ensure_participant(&self.pool, conversacion_id, actor_id).await?;

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| ApiError::internal("Error iniciando salida."))?;
        sqlx::query("DELETE FROM permisos_grupo WHERE id_conversacion = $1 AND id_usuario = $2")
            .bind(conversacion_id)
            .bind(actor_id)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::internal("Error eliminando permisos."))?;
        sqlx::query("DELETE FROM participantes WHERE id_conversacion = $1 AND id_usuario = $2")
            .bind(conversacion_id)
            .bind(actor_id)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::internal("Error saliendo de conversación."))?;

        let current_owner: Option<String> =
            sqlx::query_scalar("SELECT id_propietario FROM conversacion WHERE id = $1")
                .bind(conversacion_id)
                .fetch_optional(&mut *tx)
                .await
                .ok()
                .flatten();

        let next_member: Option<String> = sqlx::query_scalar(
            "SELECT p.id_usuario FROM participantes p
               LEFT JOIN permisos_grupo pg
                 ON pg.id_conversacion = p.id_conversacion AND pg.id_usuario = p.id_usuario
              WHERE p.id_conversacion = $1
              ORDER BY CASE WHEN pg.id_rol = 'rol_admin' THEN 0 ELSE 1 END ASC, p.fecha_union ASC
              LIMIT 1",
        )
        .bind(conversacion_id)
        .fetch_optional(&mut *tx)
        .await
        .ok()
        .flatten();

        let mut orphan_uploads = Vec::new();
        let mut orphan_avatar = None;

        if let Some(successor_id) = next_member {
            if current_owner.as_deref() == Some(actor_id) {
                let _ = sqlx::query("UPDATE conversacion SET id_propietario = $1 WHERE id = $2")
                    .bind(&successor_id)
                    .bind(conversacion_id)
                    .execute(&mut *tx)
                    .await;
                let _ = sqlx::query(
                    "DELETE FROM permisos_grupo WHERE id_conversacion = $1 AND id_usuario = $2",
                )
                .bind(conversacion_id)
                .bind(&successor_id)
                .execute(&mut *tx)
                .await;
                let _ = sqlx::query(
                    "INSERT INTO permisos_grupo (id_rol, id_usuario, id_conversacion)
                     VALUES ('rol_owner', $1, $2)",
                )
                .bind(&successor_id)
                .bind(conversacion_id)
                .execute(&mut *tx)
                .await;
            }
        } else {
            let (blobs, avatar) = delete_conversation_and_collect_orphans(&mut tx, conversacion_id).await?;
            orphan_uploads = blobs;
            orphan_avatar = avatar;
        }

        tx.commit()
            .await
            .map_err(|_| ApiError::internal("Error confirmando salida."))?;
        Ok((orphan_uploads, orphan_avatar))
    }

    /// Permanently deletes a group (Owner only) and returns `(orphan_upload_files, orphan_group_avatar_url)`
    /// so every unreferenced file and group photo is physically deleted from server storage.
    pub async fn delete_group_authorized(
        &self,
        actor_id: &str,
        conversacion_id: &str,
    ) -> DbResult<(Vec<String>, Option<String>)> {
        let role = resolve_group_role(&self.pool, conversacion_id, actor_id).await?;
        if role != "rol_owner" {
            return Err(ApiError::forbidden(
                "Solo el propietario puede eliminar el grupo para todos.",
            ));
        }
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| ApiError::internal("Error iniciando eliminación de grupo."))?;
        let orphans = delete_conversation_and_collect_orphans(&mut tx, conversacion_id).await?;
        tx.commit()
            .await
            .map_err(|_| ApiError::internal("Error confirmando eliminación de grupo."))?;
        Ok(orphans)
    }

    // -------------------------------------------------------------------------
    // MESSAGES, ATTACHMENTS & UNREAD TRACKING
    // -------------------------------------------------------------------------

    pub async fn list_mensajes(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        cluster_filter: Option<&str>,
        search_query: Option<&str>,
        before_id: Option<&str>,
        limit: Option<i64>,
        since_days: Option<i64>,
    ) -> DbResult<Vec<MensajeDto>> {
        ensure_participant(&self.pool, conversacion_id, actor_id).await?;

        let clean_search = search_query.map(str::trim).filter(|q| !q.is_empty());
        let clean_before = before_id.map(str::trim).filter(|s| !s.is_empty());

        let rows = if clean_search.is_some() {
            // Encrypted-at-rest search: load recent encrypted conversation window and filter
            // decrypted plaintext in server RAM so PostgreSQL never stores plaintext search indexes!
            let mut found = sqlx::query(
                "SELECT m.id, m.id_autor, u.nombre, u.id_publico, m.id_conversacion,
                        m.contenido, m.fecha_envio, m.id_mensaje_respondido,
                        COALESCE(ur.nombre, m.respuesta_autor_snap) AS resp_autor,
                    COALESCE(mr.contenido, m.respuesta_preview_snap) AS resp_contenido,
                        m.id_tipo_mensaje, tm.nombre AS tipo_nombre
                   FROM mensajes m
                   JOIN usuarios u ON u.id = m.id_autor
                   JOIN tipo_mensaje tm ON tm.id = m.id_tipo_mensaje
                   LEFT JOIN mensajes mr ON mr.id = m.id_mensaje_respondido
                   LEFT JOIN usuarios ur ON ur.id = mr.id_autor
                  WHERE m.id_conversacion = $1
                  ORDER BY m.seq DESC
                  LIMIT 2000",
            )
            .bind(conversacion_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|_| ApiError::internal("Error buscando mensajes."))?;
            found.reverse();
            found
        } else if let Some(bid) = clean_before {
            let page_limit = limit.unwrap_or(60).clamp(1, 200);
            let before_seq: Option<i64> = sqlx::query_scalar(
                "SELECT seq FROM mensajes WHERE id = $1 AND id_conversacion = $2",
            )
            .bind(bid)
            .bind(conversacion_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| ApiError::internal("Error consultando cursor de mensajes."))?;
            let Some(cursor_seq) = before_seq else {
                return Ok(Vec::new());
            };
            let mut older = sqlx::query(
                "SELECT m.id, m.id_autor, u.nombre, u.id_publico, m.id_conversacion,
                        m.contenido, m.fecha_envio, m.id_mensaje_respondido,
                        COALESCE(ur.nombre, m.respuesta_autor_snap) AS resp_autor,
                    COALESCE(mr.contenido, m.respuesta_preview_snap) AS resp_contenido,
                        m.id_tipo_mensaje, tm.nombre AS tipo_nombre
                   FROM mensajes m
                   JOIN usuarios u ON u.id = m.id_autor
                   JOIN tipo_mensaje tm ON tm.id = m.id_tipo_mensaje
                   LEFT JOIN mensajes mr ON mr.id = m.id_mensaje_respondido
                   LEFT JOIN usuarios ur ON ur.id = mr.id_autor
                  WHERE m.id_conversacion = $1
                    AND m.seq < $2
                  ORDER BY m.seq DESC
                  LIMIT $3",
            )
            .bind(conversacion_id)
            .bind(cursor_seq)
            .bind(page_limit)
            .fetch_all(&self.pool)
            .await
            .map_err(|_| ApiError::internal("Error consultando historial anterior."))?;
            older.reverse();
            older
        } else if cluster_filter.is_some() {
            let mut tagged = sqlx::query(
                "SELECT m.id, m.id_autor, u.nombre, u.id_publico, m.id_conversacion,
                        m.contenido, m.fecha_envio, m.id_mensaje_respondido,
                        COALESCE(ur.nombre, m.respuesta_autor_snap) AS resp_autor,
                    COALESCE(mr.contenido, m.respuesta_preview_snap) AS resp_contenido,
                        m.id_tipo_mensaje, tm.nombre AS tipo_nombre
                   FROM mensajes m
                   JOIN usuarios u ON u.id = m.id_autor
                   JOIN tipo_mensaje tm ON tm.id = m.id_tipo_mensaje
                   LEFT JOIN mensajes mr ON mr.id = m.id_mensaje_respondido
                   LEFT JOIN usuarios ur ON ur.id = mr.id_autor
                  WHERE m.id_conversacion = $1
                  ORDER BY m.seq DESC
                  LIMIT 400",
            )
            .bind(conversacion_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|_| ApiError::internal("Error consultando mensajes por etiqueta."))?;
            tagged.reverse();
            tagged
        } else {
            // Recent-first smart window: load the last `since_days` days (default 3 days, capped
            // at 250 messages so ultra-active groups stay snappy), falling back to at least
            // `min_batch` (default 50) recent messages so quiet groups still show immediate context!
            let min_batch = limit.unwrap_or(50).clamp(20, 200);
            let days = since_days.unwrap_or(3).clamp(1, 30);
            let cutoff = (Utc::now() - Duration::days(days))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();

            let mut recent = sqlx::query(
                "SELECT m.id, m.id_autor, u.nombre, u.id_publico, m.id_conversacion,
                        m.contenido, m.fecha_envio, m.id_mensaje_respondido,
                        COALESCE(ur.nombre, m.respuesta_autor_snap) AS resp_autor,
                    COALESCE(mr.contenido, m.respuesta_preview_snap) AS resp_contenido,
                        m.id_tipo_mensaje, tm.nombre AS tipo_nombre
                   FROM mensajes m
                   JOIN usuarios u ON u.id = m.id_autor
                   JOIN tipo_mensaje tm ON tm.id = m.id_tipo_mensaje
                   LEFT JOIN mensajes mr ON mr.id = m.id_mensaje_respondido
                   LEFT JOIN usuarios ur ON ur.id = mr.id_autor
                  WHERE m.id_conversacion = $1
                    AND m.fecha_envio >= $2
                  ORDER BY m.seq DESC
                  LIMIT 250",
            )
            .bind(conversacion_id)
            .bind(&cutoff)
            .fetch_all(&self.pool)
            .await
            .map_err(|_| ApiError::internal("Error consultando mensajes recientes."))?;

            if (recent.len() as i64) < min_batch {
                recent = sqlx::query(
                    "SELECT m.id, m.id_autor, u.nombre, u.id_publico, m.id_conversacion,
                            m.contenido, m.fecha_envio, m.id_mensaje_respondido,
                            COALESCE(ur.nombre, m.respuesta_autor_snap) AS resp_autor,
                    COALESCE(mr.contenido, m.respuesta_preview_snap) AS resp_contenido,
                            m.id_tipo_mensaje, tm.nombre AS tipo_nombre
                       FROM mensajes m
                       JOIN usuarios u ON u.id = m.id_autor
                       JOIN tipo_mensaje tm ON tm.id = m.id_tipo_mensaje
                       LEFT JOIN mensajes mr ON mr.id = m.id_mensaje_respondido
                       LEFT JOIN usuarios ur ON ur.id = mr.id_autor
                      WHERE m.id_conversacion = $1
                      ORDER BY m.seq DESC
                      LIMIT $2",
                )
                .bind(conversacion_id)
                .bind(min_batch)
                .fetch_all(&self.pool)
                .await
                .map_err(|_| ApiError::internal("Error consultando mensajes."))?;
            }
            recent.reverse();
            recent
        };

        let all = rows
            .iter()
            .map(|r| map_mensaje_row(r, &self.cipher))
            .collect::<Vec<_>>();
        let search_lower = clean_search.map(str::to_lowercase);
        let mut filtered: Vec<MensajeDto> = all
            .into_iter()
            .filter(|m| {
                let search_ok = search_lower.as_deref().map_or(true, |q| {
                    m.contenido.to_lowercase().contains(q)
                        || m.autor_nombre.to_lowercase().contains(q)
                });
                let tag_ok = cluster_filter.map_or(true, |tag| {
                    m.etiquetas_cluster
                        .iter()
                        .any(|t| t.eq_ignore_ascii_case(tag))
                });
                search_ok && tag_ok
            })
            .collect();
        if search_lower.is_some() && filtered.len() > 300 {
            let drain_n = filtered.len() - 300;
            filtered.drain(..drain_n);
        }
        Ok(filtered)
    }

    #[allow(dead_code)]
    pub async fn insert_mensaje(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        contenido: &str,
        id_mensaje_respondido: Option<&str>,
        id_tipo_mensaje: &str,
    ) -> DbResult<MensajeDto> {
        self.insert_mensaje_with_reply_snap(
            actor_id,
            conversacion_id,
            contenido,
            id_mensaje_respondido,
            id_tipo_mensaje,
            None,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn insert_mensaje_with_reply_snap(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        contenido: &str,
        id_mensaje_respondido: Option<&str>,
        id_tipo_mensaje: &str,
        reply_author_hint: Option<&str>,
        reply_preview_hint: Option<&str>,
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

        ensure_participant(&self.pool, conversacion_id, actor_id).await?;

        // Enforce active temporary group timeout (cannot send messages until expiration)
        if let Some((rem_secs, _)) = query_user_timeout(&self.pool, conversacion_id, actor_id).await
        {
            return Err(ApiError::forbidden(format!(
                "Estás expulsado temporalmente de este grupo. Podrás escribir en {}.",
                format_remaining_spanish(rem_secs)
            )));
        }

        // Verify replied message if it still exists in server transit queue (prevent cross-chat leak);
        // if already purged under Store-and-Forward, allow valid `msg_` IDs with client-supplied quote snap.
        let mut snap_author = reply_author_hint
            .map(|s| s.trim().chars().take(80).collect::<String>())
            .filter(|s| !s.is_empty());
        let mut snap_preview_enc: Option<String> = reply_preview_hint
            .map(|s| s.trim().chars().take(240).collect::<String>())
            .filter(|s| !s.is_empty())
            .map(|raw| self.cipher.encrypt_text(&raw, conversacion_id))
            .transpose()
            .map_err(ApiError::internal)?;

        if let Some(reply_id) = id_mensaje_respondido {
            let reply_row: Option<(String, String, String)> = sqlx::query_as(
                "SELECT m.id_conversacion, u.nombre, m.contenido
                   FROM mensajes m
                   JOIN usuarios u ON u.id = m.id_autor
                  WHERE m.id = $1",
            )
            .bind(reply_id)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten();
            if let Some((reply_conv, r_author, r_enc_body)) = reply_row {
                if reply_conv != conversacion_id {
                    return Err(ApiError::bad_request("Mensaje citado inválido."));
                }
                snap_author = Some(r_author);
                snap_preview_enc = Some(r_enc_body);
            } else if !reply_id.starts_with("msg_") || reply_id.len() > 80 {
                return Err(ApiError::bad_request("Mensaje citado inválido."));
            }
        }

        // Verify referenced attachment ID belongs to THIS conversation (prevents cross-chat spoofing)
        let mut doc_attachment_id: Option<String> = None;
        if trimmed.starts_with("ATTACHMENT|") {
            let Some(aid) = extract_attachment_id_from_content(trimmed) else {
                return Err(ApiError::bad_request("Referencia de adjunto inválida."));
            };
            let att_row: Option<(String, bool, String)> = sqlx::query_as(
                "SELECT id_conversacion, es_imagen, nombre_original
                   FROM adjuntos WHERE archivo_id = $1",
            )
            .bind(&aid)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten();
            let Some((att_conv, is_image, orig_name)) = att_row else {
                return Err(ApiError::forbidden(
                    "El adjunto referenciado no pertenece a esta conversación.",
                ));
            };
            if att_conv != conversacion_id {
                return Err(ApiError::forbidden(
                    "El adjunto referenciado no pertenece a esta conversación.",
                ));
            }
            let is_voice_note = trimmed.contains("VOICE_NOTE|")
                || orig_name.to_ascii_lowercase().starts_with("nota_voz_");
            if !is_image && !is_voice_note {
                // Non-auto-downloaded document (PDF, ZIP, etc.): keep blob until recipients download or 30d TTL
                doc_attachment_id = Some(aid);
            }
        }

        let msg_id = format!("msg_{}", Uuid::now_v7().simple());
        let now_utc = Utc::now();
        let now_str = now_utc.format("%Y-%m-%d %H:%M:%S").to_string();
        let expires_str = (now_utc + Duration::days(EPHEMERAL_MESSAGE_TTL_DAYS))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        let enc_body = self
            .cipher
            .encrypt_text(trimmed, conversacion_id)
            .map_err(ApiError::internal)?;

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| ApiError::internal("Error iniciando envío de mensaje."))?;
        sqlx::query(
            "INSERT INTO mensajes (
                id, id_autor, id_conversacion, contenido, fecha_envio,
                id_mensaje_respondido, id_tipo_mensaje, respuesta_autor_snap, respuesta_preview_snap
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(&msg_id)
        .bind(actor_id)
        .bind(conversacion_id)
        .bind(&enc_body)
        .bind(&now_str)
        .bind(id_mensaje_respondido)
        .bind(valid_type)
        .bind(snap_author.as_deref())
        .bind(snap_preview_enc.as_deref())
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error guardando mensaje."))?;

        enqueue_pending_deliveries(
            &mut tx,
            &msg_id,
            conversacion_id,
            actor_id,
            &now_str,
            &expires_str,
            doc_attachment_id.as_deref(),
        )
        .await?;

        sqlx::query(
            "UPDATE participantes SET id_ultimo_mensaje_leido = $1
              WHERE id_conversacion = $2 AND id_usuario = $3",
        )
        .bind(&msg_id)
        .bind(conversacion_id)
        .bind(actor_id)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error actualizando lectura."))?;

        let row = sqlx::query(
            "SELECT m.id, m.id_autor, u.nombre, u.id_publico, m.id_conversacion,
                    m.contenido, m.fecha_envio, m.id_mensaje_respondido,
                    COALESCE(ur.nombre, m.respuesta_autor_snap) AS resp_autor,
                    COALESCE(mr.contenido, m.respuesta_preview_snap) AS resp_contenido,
                    m.id_tipo_mensaje, tm.nombre AS tipo_nombre
               FROM mensajes m
               JOIN usuarios u ON u.id = m.id_autor
               JOIN tipo_mensaje tm ON tm.id = m.id_tipo_mensaje
               LEFT JOIN mensajes mr ON mr.id = m.id_mensaje_respondido
               LEFT JOIN usuarios ur ON ur.id = mr.id_autor
              WHERE m.id = $1",
        )
        .bind(&msg_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error recuperando mensaje guardado."))?;

        tx.commit()
            .await
            .map_err(|_| ApiError::internal("Error confirmando mensaje."))?;

        Ok(map_mensaje_row(&row, &self.cipher))
    }

    /// Persists an authoritative server-generated call duration log entry (`CALL_LOG|<secs>|<peak>`)
    /// into `MENSAJES` when a multi-participant call ends (drops from `>= 2` to `<= 1`).
    pub async fn insert_call_log_message(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        duration_secs: u64,
        peak_participants: usize,
    ) -> DbResult<MensajeDto> {
        let author_id = if ensure_participant(&self.pool, conversacion_id, actor_id)
            .await
            .is_ok()
        {
            actor_id.to_owned()
        } else {
            sqlx::query_scalar::<_, String>(
                "SELECT id_usuario FROM participantes WHERE id_conversacion = $1 LIMIT 1",
            )
            .bind(conversacion_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| ApiError::internal("Error buscando participante."))?
            .ok_or_else(|| ApiError::not_found("Conversación sin participantes."))?
        };

        let msg_id = format!("msg_{}", Uuid::now_v7().simple());
        let now_str = Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let body = format!(
            "CALL_LOG|{}|{}",
            duration_secs.max(1),
            peak_participants.max(2)
        );

        let enc_body = self
            .cipher
            .encrypt_text(&body, conversacion_id)
            .map_err(ApiError::internal)?;

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| ApiError::internal("Error guardando registro de llamada."))?;
        sqlx::query(
            "INSERT INTO mensajes (id, id_autor, id_conversacion, contenido, fecha_envio, id_mensaje_respondido, id_tipo_mensaje)
             VALUES ($1, $2, $3, $4, $5, NULL, 'tipo_llamada')",
        )
        .bind(&msg_id)
        .bind(&author_id)
        .bind(conversacion_id)
        .bind(&enc_body)
        .bind(&now_str)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error guardando registro de llamada."))?;

        let expires_str = (Utc::now() + Duration::days(EPHEMERAL_MESSAGE_TTL_DAYS))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        enqueue_pending_deliveries(
            &mut tx,
            &msg_id,
            conversacion_id,
            "",
            &now_str,
            &expires_str,
            None,
        )
        .await?;

        let row = sqlx::query(
            "SELECT m.id, m.id_autor, u.nombre, u.id_publico, m.id_conversacion,
                    m.contenido, m.fecha_envio, m.id_mensaje_respondido,
                    COALESCE(ur.nombre, m.respuesta_autor_snap) AS resp_autor,
                    COALESCE(mr.contenido, m.respuesta_preview_snap) AS resp_contenido,
                    m.id_tipo_mensaje, tm.nombre AS tipo_nombre
               FROM mensajes m
               JOIN usuarios u ON u.id = m.id_autor
               JOIN tipo_mensaje tm ON tm.id = m.id_tipo_mensaje
               LEFT JOIN mensajes mr ON mr.id = m.id_mensaje_respondido
               LEFT JOIN usuarios ur ON ur.id = mr.id_autor
              WHERE m.id = $1",
        )
        .bind(&msg_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error recuperando registro de llamada."))?;
        tx.commit()
            .await
            .map_err(|_| ApiError::internal("Error confirmando registro de llamada."))?;

        Ok(map_mensaje_row(&row, &self.cipher))
    }

    // -------------------------------------------------------------------------
    // EPHEMERAL STORE-AND-FORWARD ACK, 30-DAY EXPIRATION SWEEP & BACKUP SECRET
    // -------------------------------------------------------------------------

    /// Returns the authenticated account's 256-bit backup secret (64 hex chars), lazily generating
    /// and encrypting it at rest with `DataCipher` bound to `backup_key:<user_id>` if not yet present.
    pub async fn get_or_create_backup_key(&self, user_id: &str) -> DbResult<String> {
        let aad = format!("backup_key:{user_id}");
        let existing: Option<String> =
            sqlx::query_scalar("SELECT backup_secret FROM usuarios WHERE id = $1")
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|_| ApiError::internal("Error consultando clave de copia de seguridad."))?
                .flatten();
        if let Some(enc) = existing {
            let dec = self.cipher.decrypt_text(&enc, &aad);
            if dec.len() == 64 && dec.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Ok(dec);
            }
        }
        let fresh_hex = generate_session_token();
        let enc_fresh = self
            .cipher
            .encrypt_text(&fresh_hex, &aad)
            .map_err(ApiError::internal)?;
        sqlx::query("UPDATE usuarios SET backup_secret = $1 WHERE id = $2")
            .bind(&enc_fresh)
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(|_| ApiError::internal("Error guardando clave de copia de seguridad."))?;
        Ok(fresh_hex)
    }

    /// Confirms that `actor_id` durably persisted `message_ids` (and any inline image/voice media)
    /// into their local client vault. Any message whose pending-recipient queue drops to `0` is
    /// **immediately deleted from PostgreSQL** (and its unreferenced media blob returned for physical
    /// disk deletion — zero long-term server bloat!).
    ///
    /// Returns `(acknowledged_count, fully_delivered_triples: Vec<(msg_id, conv_id, author_id)>, orphan_disk_files)`.
    pub async fn acknowledge_delivered_messages(
        &self,
        actor_id: &str,
        message_ids: &[String],
    ) -> DbResult<(usize, Vec<(String, String, String)>, Vec<String>)> {
        if message_ids.is_empty() {
            return Ok((0, Vec::new(), Vec::new()));
        }
        let mut unique_ids: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for id in message_ids.iter().take(200) {
            let clean = id.trim();
            if !clean.is_empty() && clean.len() <= 80 && seen.insert(clean.to_owned()) {
                unique_ids.push(clean.to_owned());
            }
        }
        if unique_ids.is_empty() {
            return Ok((0, Vec::new(), Vec::new()));
        }

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| ApiError::internal("Error iniciando confirmación de entrega."))?;

        let mut acked = 0usize;
        let mut fully_delivered = Vec::new();
        let mut orphan_files = Vec::new();

        for msg_id in &unique_ids {
            let res = sqlx::query(
                "DELETE FROM mensaje_entregas_pendientes
                  WHERE id_mensaje = $1 AND id_destinatario = $2",
            )
            .bind(msg_id)
            .bind(actor_id)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::internal("Error confirmando entrega de mensaje."))?;

            if res.rows_affected() == 0 {
                continue;
            }
            acked += 1;

            let remaining: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM mensaje_entregas_pendientes WHERE id_mensaje = $1",
            )
            .bind(msg_id)
            .fetch_one(&mut *tx)
            .await
            .unwrap_or(1);

            if remaining == 0 {
                let row_opt: Option<(String, String, String)> = sqlx::query_as(
                    "SELECT id_autor, id_conversacion, contenido
                       FROM mensajes WHERE id = $1 FOR UPDATE",
                )
                .bind(msg_id)
                .fetch_optional(&mut *tx)
                .await
                .ok()
                .flatten();

                if let Some((author_id, conv_id, enc_body)) = row_opt {
                    let plain = self.cipher.decrypt_text(&enc_body, &conv_id);
                    let _ = sqlx::query("DELETE FROM mensajes WHERE id = $1")
                        .bind(msg_id)
                        .execute(&mut *tx)
                        .await;

                    if let Some(aid) = extract_attachment_id_from_content(&plain) {
                        if let Some(orphan) =
                            try_purge_attachment_if_unused(&mut tx, &aid, false).await
                        {
                            orphan_files.push(orphan);
                        }
                    }
                    fully_delivered.push((msg_id.clone(), conv_id, author_id));
                }
            }
        }

        tx.commit()
            .await
            .map_err(|_| ApiError::internal("Error confirmando purga efímera."))?;
        Ok((acked, fully_delivered, orphan_files))
    }

    /// Records that `actor_id` downloaded a non-auto-downloaded document attachment (`archivo_id`).
    /// Once all recipients have downloaded it (and no pending message references it), immediately
    /// deletes the database row and returns `Some(storage_name)` for physical disk deletion!
    pub async fn mark_document_downloaded(
        &self,
        actor_id: &str,
        archivo_id: &str,
    ) -> DbResult<Option<String>> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| ApiError::internal("Error registrando descarga de adjunto."))?;

        let res = sqlx::query(
            "DELETE FROM adjunto_descargas_pendientes
              WHERE archivo_id = $1 AND id_destinatario = $2",
        )
        .bind(archivo_id)
        .bind(actor_id)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error actualizando cola de descarga."))?;

        let orphan = if res.rows_affected() > 0 {
            try_purge_attachment_if_unused(&mut tx, archivo_id, false).await
        } else {
            None
        };

        tx.commit()
            .await
            .map_err(|_| ApiError::internal("Error confirmando limpieza de adjunto."))?;
        Ok(orphan)
    }

    /// Sweeps all pending message/attachment deliveries older than **30 days** (`expira_en <= now`):
    /// - Records a delivery-failure notice in `mensaje_errores_entrega` for each original author
    /// - Purges expired pending deliveries, orphaned `mensajes` rows, expired `adjuntos` / `adjuntos_blob`,
    ///   and expired failure notices (> 30 days)
    /// - Returns `(Vec<(author_id, DeliveryFailureDto)>, orphan_disk_files)` so online authors are
    ///   notified immediately via WebSocket and disk files are physically unlinked.
    pub async fn sweep_expired_deliveries(
        &self,
        now_override_utc: Option<&str>,
    ) -> DbResult<(Vec<(String, DeliveryFailureDto)>, Vec<String>)> {
        let now_str = now_override_utc.map_or_else(
            || Utc::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            str::to_owned,
        );
        let notice_exp_str = (Utc::now() + Duration::days(EPHEMERAL_MESSAGE_TTL_DAYS))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| ApiError::internal("Error iniciando purga de mensajes expirados."))?;

        // 1. Collect all expired pending deliveries (recipient stayed offline >= 30 days)
        let expired_rows: Vec<(String, String, String, String, String)> = sqlx::query_as(
            "SELECT e.id_mensaje, e.id_conversacion, e.id_destinatario, e.id_autor,
                    COALESCE(u.nombre, 'Usuario') AS dest_nombre
               FROM mensaje_entregas_pendientes e
               LEFT JOIN usuarios u ON u.id = e.id_destinatario
              WHERE e.expira_en <= $1",
        )
        .bind(&now_str)
        .fetch_all(&mut *tx)
        .await
        .unwrap_or_default();

        let mut failures_out = Vec::new();
        let mut affected_msg_ids = HashSet::new();

        for (msg_id, conv_id, dest_id, author_id, dest_name) in &expired_rows {
            affected_msg_ids.insert(msg_id.clone());
            if !author_id.is_empty() && author_id != dest_id {
                let fid = format!("err_{}", Uuid::now_v7().simple());
                let _ = sqlx::query(
                    "INSERT INTO mensaje_errores_entrega (
                        id, id_autor, id_mensaje, id_conversacion, id_destinatario,
                        destinatario_nombre, creado_en, expira_en
                     ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                )
                .bind(&fid)
                .bind(author_id)
                .bind(msg_id)
                .bind(conv_id)
                .bind(dest_id)
                .bind(dest_name)
                .bind(&now_str)
                .bind(&notice_exp_str)
                .execute(&mut *tx)
                .await;

                failures_out.push((
                    author_id.clone(),
                    DeliveryFailureDto {
                        id: fid,
                        message_id: msg_id.clone(),
                        conversacion_id: conv_id.clone(),
                        recipient_id: dest_id.clone(),
                        recipient_name: dest_name.clone(),
                        expired_at: now_str.clone(),
                    },
                ));
            }
        }

        // 2. Delete expired pending delivery rows
        let _ = sqlx::query("DELETE FROM mensaje_entregas_pendientes WHERE expira_en <= $1")
            .bind(&now_str)
            .execute(&mut *tx)
            .await;

        // 3. Delete expired document download queues
        let expired_doc_ids: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT archivo_id FROM adjunto_descargas_pendientes WHERE expira_en <= $1",
        )
        .bind(&now_str)
        .fetch_all(&mut *tx)
        .await
        .unwrap_or_default();
        let _ = sqlx::query("DELETE FROM adjunto_descargas_pendientes WHERE expira_en <= $1")
            .bind(&now_str)
            .execute(&mut *tx)
            .await;

        // 4. Purge any `mensajes` that now have 0 pending deliveries (expired or already delivered)
        let mut orphan_files = Vec::new();
        for msg_id in affected_msg_ids {
            let rem: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM mensaje_entregas_pendientes WHERE id_mensaje = $1",
            )
            .bind(&msg_id)
            .fetch_one(&mut *tx)
            .await
            .unwrap_or(0);
            if rem == 0 {
                let row_opt: Option<(String, String)> = sqlx::query_as(
                    "SELECT id_conversacion, contenido FROM mensajes WHERE id = $1",
                )
                .bind(&msg_id)
                .fetch_optional(&mut *tx)
                .await
                .ok()
                .flatten();
                let _ = sqlx::query("DELETE FROM mensajes WHERE id = $1")
                    .bind(&msg_id)
                    .execute(&mut *tx)
                    .await;
                if let Some((conv_id, enc_body)) = row_opt {
                    let plain = self.cipher.decrypt_text(&enc_body, &conv_id);
                    if let Some(aid) = extract_attachment_id_from_content(&plain) {
                        if let Some(orphan) =
                            try_purge_attachment_if_unused(&mut tx, &aid, true).await
                        {
                            orphan_files.push(orphan);
                        }
                    }
                }
            }
        }

        for aid in expired_doc_ids {
            if let Some(orphan) = try_purge_attachment_if_unused(&mut tx, &aid, true).await {
                if !orphan_files.contains(&orphan) {
                    orphan_files.push(orphan);
                }
            }
        }

        // 5. Also clean up old failure notices > 30 days
        let _ = sqlx::query("DELETE FROM mensaje_errores_entrega WHERE expira_en <= $1")
            .bind(&now_str)
            .execute(&mut *tx)
            .await;

        tx.commit()
            .await
            .map_err(|_| ApiError::internal("Error confirmando purga de expirados."))?;
        Ok((failures_out, orphan_files))
    }

    /// Removes acknowledged delivery-failure notices for `actor_id`.
    pub async fn ack_delivery_failures(
        &self,
        actor_id: &str,
        failure_ids: &[String],
    ) -> DbResult<usize> {
        let mut deleted = 0usize;
        for fid in failure_ids.iter().take(200) {
            let res = sqlx::query(
                "DELETE FROM mensaje_errores_entrega WHERE id = $1 AND id_autor = $2",
            )
            .bind(fid.trim())
            .bind(actor_id)
            .execute(&self.pool)
            .await
            .map_err(|_| ApiError::internal("Error confirmando aviso de expiración."))?;
            deleted += usize::try_from(res.rows_affected()).unwrap_or(0);
        }
        Ok(deleted)
    }

    /// Deletes a message ONLY if:
    /// 1. `actor_id` is the original author (and it isn't already deleted),
    /// 2. No more than 5 minutes (300 s) have elapsed since `fecha_envio`, AND
    /// 3. No other participant in the conversation has read/seen it yet.
    ///
    /// Replaces the message in place with a clean tombstone (`"Mensaje eliminado"`, `"Audio eliminado"`,
    /// or `"Foto eliminada"`) and returns `(conversacion_id, tombstone_text, optional_orphan_upload_filename)`
    /// so any unreferenced attachment file is physically deleted from server storage.
    pub async fn delete_mensaje_authorized(
        &self,
        actor_id: &str,
        mensaje_id: &str,
    ) -> DbResult<(String, String, Option<String>)> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| ApiError::internal("Error iniciando eliminación de mensaje."))?;

        let (msg_seq, id_autor, id_conv, contenido, fecha_envio, id_tipo): (
            i64,
            String,
            String,
            String,
            String,
            String,
        ) = sqlx::query_as(
            "SELECT seq, id_autor, id_conversacion, contenido, fecha_envio, id_tipo_mensaje
               FROM mensajes
              WHERE id = $1
                FOR UPDATE",
        )
        .bind(mensaje_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error buscando mensaje."))?
        .ok_or_else(|| ApiError::not_found("Mensaje no encontrado."))?;

        if id_tipo == "tipo_eliminado" {
            return Err(ApiError::bad_request("Este mensaje ya fue eliminado."));
        }
        if actor_id != id_autor {
            return Err(ApiError::forbidden(
                "Solo puedes eliminar tus propios mensajes.",
            ));
        }

        // Rule 1: Must be within 5 minutes (300 seconds) of sending (canonical UTC)
        let sent_dt = NaiveDateTime::parse_from_str(fecha_envio.trim(), "%Y-%m-%d %H:%M:%S")
            .map_err(|_| ApiError::internal("Fecha de mensaje inválida."))?;
        let elapsed_secs = (Utc::now().naive_utc() - sent_dt).num_seconds();
        if elapsed_secs > MAX_DELETE_MESSAGE_SECS {
            return Err(ApiError::forbidden(
                "Solo puedes eliminar un mensaje durante los primeros 5 minutos tras enviarlo.",
            ));
        }

        // Rule 2: Must NOT have been seen by any other participant in the conversation
        let seen_by_other: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1
                  FROM participantes p
                  JOIN mensajes mr ON mr.id = p.id_ultimo_mensaje_leido
                 WHERE p.id_conversacion = $1
                   AND p.id_usuario != $2
                   AND mr.seq >= $3
             )",
        )
        .bind(&id_conv)
        .bind(actor_id)
        .bind(msg_seq)
        .fetch_one(&mut *tx)
        .await
        .unwrap_or(false);
        if seen_by_other {
            return Err(ApiError::forbidden(
                "No puedes eliminar este mensaje porque ya ha sido visto por otro usuario.",
            ));
        }

        let contenido = self.cipher.decrypt_text(&contenido, &id_conv);
        let att_archivo_id = extract_attachment_id_from_content(&contenido);
        let att_meta: Option<(bool, String, Option<String>, Option<String>)> =
            if let Some(aid) = att_archivo_id.as_deref() {
                sqlx::query_as(
                    "SELECT es_imagen, nombre_original, sha256, storage_name
                       FROM adjuntos WHERE archivo_id = $1",
                )
                .bind(aid)
                .fetch_optional(&mut *tx)
                .await
                .ok()
                .flatten()
            } else {
                None
            };

        let is_audio = id_tipo == "tipo_media"
            || att_meta.as_ref().is_some_and(|(_, name, _, _)| {
                let lower = name.to_ascii_lowercase();
                lower.ends_with(".wav") || lower.ends_with(".ogg") || lower.ends_with(".mp3")
            })
            || contenido.contains("Nota de voz");
        let is_photo = !is_audio
            && (id_tipo == "medios"
                || att_meta.as_ref().is_some_and(|(is_img, _, _, _)| *is_img));

        let tombstone = if is_audio {
            "Audio eliminado".to_owned()
        } else if is_photo {
            "Foto eliminada".to_owned()
        } else {
            "Mensaje eliminado".to_owned()
        };

        let enc_tombstone = self
            .cipher
            .encrypt_text(&tombstone, &id_conv)
            .map_err(ApiError::internal)?;
        sqlx::query(
            "UPDATE mensajes SET contenido = $1, id_tipo_mensaje = 'tipo_eliminado' WHERE id = $2",
        )
        .bind(&enc_tombstone)
        .bind(mensaje_id)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error eliminando mensaje."))?;

        let mut orphan_disk_file: Option<String> = None;
        if let Some(aid) = att_archivo_id {
            let (sha_opt, storage_opt) = att_meta
                .map(|(_, _, sha, stor)| (sha, stor))
                .unwrap_or((None, None));
            let resolved_storage = storage_opt.unwrap_or_else(|| aid.clone());

            let _ = sqlx::query("DELETE FROM adjuntos WHERE archivo_id = $1")
                .bind(&aid)
                .execute(&mut *tx)
                .await;

            let remaining_refs: i64 = if let Some(sha) = sha_opt.as_deref() {
                sqlx::query_scalar(
                    "SELECT COUNT(*) FROM adjuntos
                      WHERE sha256 = $1 OR storage_name = $2 OR archivo_id = $2",
                )
                .bind(sha)
                .bind(&resolved_storage)
                .fetch_one(&mut *tx)
                .await
                .unwrap_or(0)
            } else {
                sqlx::query_scalar(
                    "SELECT COUNT(*) FROM adjuntos WHERE storage_name = $1 OR archivo_id = $1",
                )
                .bind(&resolved_storage)
                .fetch_one(&mut *tx)
                .await
                .unwrap_or(0)
            };

            if remaining_refs == 0 {
                if let Some(sha) = sha_opt.as_deref() {
                    let _ = sqlx::query("DELETE FROM adjuntos_blob WHERE sha256 = $1")
                        .bind(sha)
                        .execute(&mut *tx)
                        .await;
                }
                orphan_disk_file = Some(resolved_storage);
            }
        }

        tx.commit()
            .await
            .map_err(|_| ApiError::internal("Error confirmando eliminación de mensaje."))?;

        Ok((id_conv, tombstone, orphan_disk_file))
    }

    pub async fn mark_conversation_read(
        &self,
        actor_id: &str,
        conversacion_id: &str,
    ) -> DbResult<()> {
        ensure_participant(&self.pool, conversacion_id, actor_id).await?;
        let last_msg: Option<String> = sqlx::query_scalar(
            "SELECT id FROM mensajes WHERE id_conversacion = $1 ORDER BY seq DESC LIMIT 1",
        )
        .bind(conversacion_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();

        sqlx::query(
            "UPDATE participantes SET id_ultimo_mensaje_leido = $1
              WHERE id_conversacion = $2 AND id_usuario = $3",
        )
        .bind(&last_msg)
        .bind(conversacion_id)
        .bind(actor_id)
        .execute(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error marcando como leído."))?;
        Ok(())
    }

    pub async fn mark_conversation_unread(
        &self,
        actor_id: &str,
        conversacion_id: &str,
    ) -> DbResult<()> {
        ensure_participant(&self.pool, conversacion_id, actor_id).await?;
        let latest_peer_seq: Option<i64> = sqlx::query_scalar(
            "SELECT seq FROM mensajes
              WHERE id_conversacion = $1 AND id_autor != $2
              ORDER BY seq DESC LIMIT 1",
        )
        .bind(conversacion_id)
        .bind(actor_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();

        let prev_id: Option<String> = match latest_peer_seq {
            Some(seq_val) => sqlx::query_scalar(
                "SELECT id FROM mensajes
                  WHERE id_conversacion = $1 AND seq < $2
                  ORDER BY seq DESC LIMIT 1",
            )
            .bind(conversacion_id)
            .bind(seq_val)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten(),
            None => None,
        };

        sqlx::query(
            "UPDATE participantes SET id_ultimo_mensaje_leido = $1
              WHERE id_conversacion = $2 AND id_usuario = $3",
        )
        .bind(&prev_id)
        .bind(conversacion_id)
        .bind(actor_id)
        .execute(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error marcando como no leído."))?;
        Ok(())
    }

    /// Looks up an already-stored content-addressed blob by SHA-256 hex digest.
    /// Returns `(storage_name, tamano_bytes, es_imagen)`.
    pub async fn find_blob_by_sha256(&self, sha256_hex: &str) -> Option<(String, u64, bool)> {
        let clean = sha256_hex.trim().to_ascii_lowercase();
        if clean.len() != 64 || !clean.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let (name, sz, img): (String, i64, bool) = sqlx::query_as(
            "SELECT storage_name, tamano_bytes, es_imagen FROM adjuntos_blob WHERE sha256 = $1",
        )
        .bind(&clean)
        .fetch_optional(&self.pool)
        .await
        .ok()??;
        Some((name, u64::try_from(sz).unwrap_or(0), img))
    }

    /// Deduplicates an attachment upload without transferring file bytes: if a blob with `sha256_hex`
    /// already exists on disk, binds a fresh `archivo_id` in `ADJUNTOS` pointing to the single physical blob.
    pub async fn try_reuse_attachment_by_sha256(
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
        ensure_participant(&self.pool, conversacion_id, actor_id).await?;

        let blob: Option<(String, i64, bool)> = sqlx::query_as(
            "SELECT storage_name, tamano_bytes, es_imagen FROM adjuntos_blob WHERE sha256 = $1",
        )
        .bind(&clean_sha)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let Some((storage_name, size_i64, is_img)) = blob else {
            return Ok(None);
        };

        let safe_ext = safe_reuse_display_ext(original_name, is_img);
        let archivo_id = format!("att_{}.{safe_ext}", Uuid::now_v7().simple());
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

        sqlx::query(
            "INSERT INTO adjuntos (archivo_id, id_conversacion, id_autor, nombre_original, tamano_bytes, es_imagen, creado_en, sha256, storage_name)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(&archivo_id)
        .bind(conversacion_id)
        .bind(actor_id)
        .bind(&clean_orig)
        .bind(size_i64)
        .bind(is_img)
        .bind(&now_str)
        .bind(&clean_sha)
        .bind(&storage_name)
        .execute(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error vinculando adjunto deduplicado."))?;

        let resp = UploadAttachmentResponse {
            url: format!("/api/v1/attachments/{archivo_id}"),
            archivo_id,
            file_name: clean_orig,
            size_bytes: u64::try_from(size_i64).unwrap_or(0),
            is_image: is_img,
        };
        Ok(Some((resp, storage_name)))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn record_attachment_dedup(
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
        ensure_participant(&self.pool, conversacion_id, actor_id).await?;
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let sz = i64::try_from(tamano_bytes).unwrap_or(0);

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| ApiError::internal("Error iniciando registro de adjunto."))?;
        sqlx::query(
            "INSERT INTO adjuntos_blob (sha256, storage_name, tamano_bytes, es_imagen, creado_en)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (sha256) DO NOTHING",
        )
        .bind(sha256_hex)
        .bind(storage_name)
        .bind(sz)
        .bind(es_imagen)
        .bind(&now_str)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error registrando blob de adjunto."))?;

        sqlx::query(
            "INSERT INTO adjuntos (archivo_id, id_conversacion, id_autor, nombre_original, tamano_bytes, es_imagen, creado_en, sha256, storage_name)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(archivo_id)
        .bind(conversacion_id)
        .bind(actor_id)
        .bind(nombre_original)
        .bind(sz)
        .bind(es_imagen)
        .bind(&now_str)
        .bind(sha256_hex)
        .bind(storage_name)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error registrando adjunto."))?;

        tx.commit()
            .await
            .map_err(|_| ApiError::internal("Error confirmando adjunto."))?;
        Ok(())
    }

    /// IDOR-proof attachment check: verifies `actor_id` participates in the conversation that owns `archivo_id`
    /// and returns `(original_name, is_image, disk_storage_filename)`.
    pub async fn verify_attachment_access(
        &self,
        actor_id: &str,
        archivo_id: &str,
    ) -> DbResult<(String, bool, String)> {
        let (conv_id, orig_name, is_img, storage_opt): (String, String, bool, Option<String>) =
            sqlx::query_as(
                "SELECT id_conversacion, nombre_original, es_imagen, storage_name
                   FROM adjuntos WHERE archivo_id = $1",
            )
            .bind(archivo_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| ApiError::internal("Error verificando adjunto."))?
            .ok_or_else(|| ApiError::not_found("Archivo no encontrado."))?;

        ensure_participant(&self.pool, &conv_id, actor_id).await?;
        let disk_name = storage_opt.unwrap_or_else(|| archivo_id.to_owned());
        Ok((orig_name, is_img, disk_name))
    }

    // -------------------------------------------------------------------------
    // FRIENDS & FRIEND REQUESTS (REAL REGISTERED USERS ONLY!)
    // -------------------------------------------------------------------------

    pub async fn send_friend_request(&self, actor_id: &str, handle: &str) -> DbResult<String> {
        let clean = handle.trim().trim_start_matches('@').to_lowercase();
        if clean.is_empty() {
            return Err(ApiError::bad_request("Introduce un @usuario válido."));
        }
        let target_id: String = sqlx::query_scalar(
            "SELECT id FROM usuarios
              WHERE LOWER(id_publico) = $1 OR LOWER(correo) = $1
              LIMIT 1",
        )
        .bind(&clean)
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error buscando usuario."))?
        .ok_or_else(|| {
            ApiError::not_found(format!(
                "No existe ningún usuario registrado con @{clean}."
            ))
        })?;

        if target_id == actor_id {
            return Err(ApiError::bad_request(
                "No puedes enviarte una solicitud a ti mismo.",
            ));
        }

        if are_friends(&self.pool, actor_id, &target_id).await {
            return Err(ApiError::conflict(
                "Este usuario ya está en tu lista de amigos.",
            ));
        }

        let reverse_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM solicitudes
                 WHERE id_solicitante = $1 AND id_solicitado = $2
             )",
        )
        .bind(&target_id)
        .bind(actor_id)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false);

        if reverse_exists {
            self.accept_friend_request(actor_id, &target_id).await?;
            return Ok(target_id);
        }

        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        sqlx::query(
            "INSERT INTO solicitudes (id_solicitante, id_solicitado, fecha_envio)
             VALUES ($1, $2, $3)
             ON CONFLICT (id_solicitante, id_solicitado) DO NOTHING",
        )
        .bind(actor_id)
        .bind(&target_id)
        .bind(&now_str)
        .execute(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error enviando solicitud."))?;
        Ok(target_id)
    }

    pub async fn accept_friend_request(&self, actor_id: &str, requester_id: &str) -> DbResult<()> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| ApiError::internal("Error aceptando solicitud."))?;

        let deleted = sqlx::query(
            "DELETE FROM solicitudes WHERE id_solicitante = $1 AND id_solicitado = $2",
        )
        .bind(requester_id)
        .bind(actor_id)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error limpiando solicitud."))?;
        if deleted.rows_affected() == 0 {
            return Err(ApiError::not_found("Solicitud de amistad no encontrada."));
        }

        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        sqlx::query(
            "INSERT INTO amigos (id_usuario_1, id_usuario_2, fecha_inicio)
             VALUES ($1, $2, $3)
             ON CONFLICT (id_usuario_1, id_usuario_2) DO NOTHING",
        )
        .bind(actor_id)
        .bind(requester_id)
        .bind(&now_str)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error creando amistad."))?;

        // Ensure a 1-on-1 DM exists between both new friends
        let existing_dm: Option<String> = sqlx::query_scalar(
            "SELECT c.id FROM conversacion c
               JOIN participantes p1 ON p1.id_conversacion = c.id AND p1.id_usuario = $1
               JOIN participantes p2 ON p2.id_conversacion = c.id AND p2.id_usuario = $2
              WHERE c.id_propietario IS NULL
                AND (SELECT COUNT(*) FROM participantes p3 WHERE p3.id_conversacion = c.id) = 2
              LIMIT 1",
        )
        .bind(actor_id)
        .bind(requester_id)
        .fetch_optional(&mut *tx)
        .await
        .ok()
        .flatten();

        if existing_dm.is_none() {
            let dm_id = format!("conv_dm_{}", Uuid::now_v7().simple());
            sqlx::query(
                "INSERT INTO conversacion (id, fecha_creacion, nombre, url_foto, id_propietario, descripcion)
                 VALUES ($1, $2, NULL, NULL, NULL, 'Conversación directa')",
            )
            .bind(&dm_id)
            .bind(&now_str)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::internal("Error creando chat directo."))?;
            sqlx::query(
                "INSERT INTO participantes (id_conversacion, id_usuario, fecha_union, id_ultimo_mensaje_leido)
                 VALUES ($1, $2, $3, NULL), ($1, $4, $3, NULL)",
            )
            .bind(&dm_id)
            .bind(actor_id)
            .bind(&now_str)
            .bind(requester_id)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::internal("Error añadiendo participantes DM."))?;
        }

        tx.commit()
            .await
            .map_err(|_| ApiError::internal("Error confirmando amistad."))?;
        Ok(())
    }

    pub async fn reject_or_cancel_request(&self, actor_id: &str, other_id: &str) -> DbResult<()> {
        sqlx::query(
            "DELETE FROM solicitudes
              WHERE (id_solicitante = $1 AND id_solicitado = $2)
                 OR (id_solicitante = $2 AND id_solicitado = $1)",
        )
        .bind(actor_id)
        .bind(other_id)
        .execute(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error cancelando solicitud."))?;
        Ok(())
    }

    pub async fn remove_friend(&self, actor_id: &str, friend_id: &str) -> DbResult<()> {
        sqlx::query(
            "DELETE FROM amigos
              WHERE (id_usuario_1 = $1 AND id_usuario_2 = $2)
                 OR (id_usuario_1 = $2 AND id_usuario_2 = $1)",
        )
        .bind(actor_id)
        .bind(friend_id)
        .execute(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error eliminando amigo."))?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // WEEKLY SCHEDULES & BUSY DATES
    // -------------------------------------------------------------------------

    pub async fn insert_horario(
        &self,
        actor_id: &str,
        nombre: &str,
        dias: &str,
        inicio: &str,
        fin: &str,
    ) -> DbResult<String> {
        let clean = nombre.trim();
        if clean.is_empty() {
            return Err(ApiError::bad_request(
                "El nombre del horario es obligatorio.",
            ));
        }
        let id = format!("hor_{}", Uuid::now_v7().simple());
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM horarios_semanales WHERE id_usuario = $1")
                .bind(actor_id)
                .fetch_one(&self.pool)
                .await
                .unwrap_or(0);
        if count >= 40 {
            return Err(ApiError::bad_request(
                "Has alcanzado el límite máximo de 40 horarios recurrentes.",
            ));
        }
        sqlx::query(
            "INSERT INTO horarios_semanales (id, id_usuario, nombre_horario, dias_semana, hora_inicio, hora_fin)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(&id)
        .bind(actor_id)
        .bind(clean)
        .bind(dias.trim())
        .bind(inicio.trim())
        .bind(fin.trim())
        .execute(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error creando horario."))?;
        Ok(id)
    }

    pub async fn update_horario(
        &self,
        actor_id: &str,
        id: &str,
        nombre: &str,
        dias: &str,
        inicio: &str,
        fin: &str,
    ) -> DbResult<()> {
        let res = sqlx::query(
            "UPDATE horarios_semanales
                SET nombre_horario = $1, dias_semana = $2, hora_inicio = $3, hora_fin = $4
              WHERE id = $5 AND id_usuario = $6",
        )
        .bind(nombre.trim())
        .bind(dias.trim())
        .bind(inicio.trim())
        .bind(fin.trim())
        .bind(id)
        .bind(actor_id)
        .execute(&self.pool)
        .await
        .map_err(|_| ApiError::internal("Error actualizando horario."))?;
        if res.rows_affected() == 0 {
            return Err(ApiError::forbidden("No puedes editar este horario."));
        }
        Ok(())
    }

    pub async fn delete_horario(&self, actor_id: &str, id: &str) -> DbResult<()> {
        sqlx::query("DELETE FROM horarios_semanales WHERE id = $1 AND id_usuario = $2")
            .bind(id)
            .bind(actor_id)
            .execute(&self.pool)
            .await
            .map_err(|_| ApiError::internal("Error eliminando horario."))?;
        Ok(())
    }

    pub async fn insert_fecha_ocupada(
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
        let Some(new_start) = parse_calendar_dt(clean_inicio, false) else {
            return Err(ApiError::bad_request(
                "Formato de fecha inválido (esperado YYYY-MM-DD HH:MM).",
            ));
        };
        let Some(new_end) = parse_calendar_dt(clean_fin, true) else {
            return Err(ApiError::bad_request(
                "Formato de fecha de fin inválido (esperado YYYY-MM-DD HH:MM).",
            ));
        };
        if new_end <= new_start {
            return Err(ApiError::bad_request(
                "La fecha y hora de fin deben ser posteriores a la de inicio.",
            ));
        }
        if (new_end.date() - new_start.date()).num_days() > 365 {
            return Err(ApiError::bad_request(
                "Un evento ocupado no puede superar 365 días seguidos.",
            ));
        }
        let server_today = Local::now().date_naive();
        if new_start.date() < server_today {
            return Err(ApiError::bad_request(
                "No puedes añadir eventos en fechas pasadas.",
            ));
        }

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|_| ApiError::internal("Error iniciando transacción de calendario."))?;

        // Serialize concurrent calendar writes for the same user so rapid duplicate clicks
        // cannot race past the overlap check.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(format!("cal_busy:{actor_id}"))
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::internal("Error sincronizando calendario del usuario."))?;

        // 1) Check overlaps against existing specific busy dates.
        let existing_busy: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT fecha_inicio, fecha_fin, motivo FROM fechas_ocupadas WHERE id_usuario = $1",
        )
        .bind(actor_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error consultando fechas ocupadas."))?;

        for (ex_inicio, ex_fin, ex_motivo) in &existing_busy {
            if let (Some(ex_start), Some(ex_end)) = (
                parse_calendar_dt(ex_inicio, false),
                parse_calendar_dt(ex_fin, true),
            ) {
                if new_start < ex_end && ex_start < new_end {
                    let label = ex_motivo
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("otro evento");
                    return Err(ApiError::bad_request(format!(
                        "Esa fecha y franja horaria ya está ocupada ({label})."
                    )));
                }
            }
        }

        // 2) Check overlaps against the user's recurring weekly schedules.
        let existing_schedules: Vec<(String, String, String, String)> = sqlx::query_as(
            "SELECT nombre_horario, dias_semana, hora_inicio, hora_fin
               FROM horarios_semanales
              WHERE id_usuario = $1",
        )
        .bind(actor_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error consultando horarios recurrentes."))?;

        if !existing_schedules.is_empty() {
            let end_of_day = NaiveTime::from_hms_opt(23, 59, 59).unwrap_or(NaiveTime::MIN);
            let mut cur_day = new_start.date();
            let last_day = new_end.date();
            while cur_day <= last_day {
                let day_start = if cur_day == new_start.date() {
                    new_start.time()
                } else {
                    NaiveTime::MIN
                };
                let day_end = if cur_day == last_day {
                    new_end.time()
                } else {
                    end_of_day
                };
                if day_end > day_start {
                    let code = weekday_es_code(cur_day.weekday());
                    for (nombre, dias, h_ini, h_fin) in &existing_schedules {
                        if !schedule_includes_day(dias, code) {
                            continue;
                        }
                        if let (Some(hs), Some(he)) = (parse_hhmm(h_ini), parse_hhmm(h_fin)) {
                            let overlaps = if he > hs {
                                day_start < he && hs < day_end
                            } else if he < hs {
                                // Overnight recurring shift: [hs, 23:59:59] U [00:00, he]
                                day_start < he || day_end > hs
                            } else {
                                false
                            };
                            if overlaps {
                                return Err(ApiError::bad_request(format!(
                                    "Esa franja ya está ocupada por tu horario recurrente '{}'.",
                                    nombre.trim()
                                )));
                            }
                        }
                    }
                }
                let Some(next_day) = cur_day.succ_opt() else {
                    break;
                };
                cur_day = next_day;
            }
        }

        let id = format!("ocup_{}", Uuid::now_v7().simple());
        sqlx::query(
            "INSERT INTO fechas_ocupadas (id, id_usuario, fecha_inicio, fecha_fin, motivo)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(&id)
        .bind(actor_id)
        .bind(clean_inicio)
        .bind(clean_fin)
        .bind(motivo.trim())
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::internal("Error guardando fecha ocupada."))?;

        tx.commit()
            .await
            .map_err(|_| ApiError::internal("Error confirmando fecha ocupada."))?;
        Ok(id)
    }

    /// Allows deleting any owned busy date (including past events!).
    pub async fn delete_fecha_ocupada(&self, actor_id: &str, id: &str) -> DbResult<()> {
        sqlx::query("DELETE FROM fechas_ocupadas WHERE id = $1 AND id_usuario = $2")
            .bind(id)
            .bind(actor_id)
            .execute(&self.pool)
            .await
            .map_err(|_| ApiError::internal("Error eliminando fecha ocupada."))?;
        Ok(())
    }
}

// =============================================================================
// INTERNAL ASYNC POSTGRESQL HELPERS
// =============================================================================

fn parse_calendar_dt(raw: &str, default_end_of_day: bool) -> Option<NaiveDateTime> {
    let clean = raw.trim();
    if let Ok(dt) = NaiveDateTime::parse_from_str(clean, "%Y-%m-%d %H:%M") {
        return Some(dt);
    }
    if let Ok(dt) = NaiveDateTime::parse_from_str(clean, "%Y-%m-%d %H:%M:%S") {
        return Some(dt);
    }
    if let Ok(d) = NaiveDate::parse_from_str(clean, "%Y-%m-%d") {
        return if default_end_of_day {
            d.and_hms_opt(23, 59, 59)
        } else {
            d.and_hms_opt(0, 0, 0)
        };
    }
    None
}

fn parse_hhmm(raw: &str) -> Option<NaiveTime> {
    let clean = raw.trim();
    NaiveTime::parse_from_str(clean, "%H:%M")
        .or_else(|_| NaiveTime::parse_from_str(clean, "%H:%M:%S"))
        .ok()
}

const fn weekday_es_code(w: Weekday) -> &'static str {
    match w {
        Weekday::Mon => "L",
        Weekday::Tue => "M",
        Weekday::Wed => "X",
        Weekday::Thu => "J",
        Weekday::Fri => "V",
        Weekday::Sat => "S",
        Weekday::Sun => "D",
    }
}

fn schedule_includes_day(dias_csv: &str, code: &str) -> bool {
    dias_csv
        .split(',')
        .any(|tok| tok.trim().eq_ignore_ascii_case(code))
}

fn map_unique_user_error(err: &sqlx::Error) -> &'static str {
    if let sqlx::Error::Database(db_err) = err {
        if let Some(constraint) = db_err.constraint() {
            if constraint.contains("correo") {
                return "Ya existe una cuenta registrada con ese correo electrónico.";
            }
            if constraint.contains("handle") || constraint.contains("id_publico") {
                return "Ese identificador @usuario ya está en uso por otra cuenta.";
            }
            if constraint.contains("nombre") {
                return "Ese nombre de usuario ya existe. Elige otro nombre único.";
            }
        }
    }
    "Ese nombre, @usuario o correo ya está en uso por otra cuenta."
}

fn safe_reuse_display_ext(original_name: &str, is_img: bool) -> &'static str {
    let ext = std::path::Path::new(original_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "png",
        "jpg" | "jpeg" => "jpg",
        "webp" => "webp",
        "gif" => "gif",
        "jxl" => "jxl",
        "heic" | "heif" => "heic",
        "svg" => "svg",
        "pdf" => "pdf",
        "txt" => "txt",
        "md" => "md",
        "csv" => "csv",
        "json" => "json",
        "zip" => "zip",
        "7z" => "7z",
        "tar" => "tar",
        "gz" => "gz",
        "doc" | "docx" => "docx",
        "xls" | "xlsx" => "xlsx",
        "ppt" | "pptx" => "pptx",
        "mp3" => "mp3",
        "wav" => "wav",
        "ogg" => "ogg",
        _ if is_img => "png",
        _ => "bin",
    }
}

async fn enqueue_pending_deliveries(
    tx: &mut Transaction<'_, Postgres>,
    msg_id: &str,
    conversacion_id: &str,
    exclude_author_id: &str,
    now_str: &str,
    expires_str: &str,
    doc_attachment_id: Option<&str>,
) -> DbResult<()> {
    let recipients: Vec<String> = sqlx::query_scalar(
        "SELECT id_usuario FROM participantes
          WHERE id_conversacion = $1 AND id_usuario != $2",
    )
    .bind(conversacion_id)
    .bind(exclude_author_id)
    .fetch_all(&mut **tx)
    .await
    .unwrap_or_default();

    for dest_id in recipients {
        let _ = sqlx::query(
            "INSERT INTO mensaje_entregas_pendientes (
                id_mensaje, id_conversacion, id_destinatario, id_autor, creado_en, expira_en
             ) VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (id_mensaje, id_destinatario) DO NOTHING",
        )
        .bind(msg_id)
        .bind(conversacion_id)
        .bind(&dest_id)
        .bind(exclude_author_id)
        .bind(now_str)
        .bind(expires_str)
        .execute(&mut **tx)
        .await;

        if let Some(aid) = doc_attachment_id {
            let _ = sqlx::query(
                "INSERT INTO adjunto_descargas_pendientes (archivo_id, id_destinatario, expira_en)
                 VALUES ($1, $2, $3)
                 ON CONFLICT (archivo_id, id_destinatario) DO NOTHING",
            )
            .bind(aid)
            .bind(&dest_id)
            .bind(expires_str)
            .execute(&mut **tx)
            .await;
        }
    }
    Ok(())
}

async fn try_purge_attachment_if_unused(
    tx: &mut Transaction<'_, Postgres>,
    archivo_id: &str,
    force_ignore_doc_queue: bool,
) -> Option<String> {
    if !force_ignore_doc_queue {
        let pending_downloads: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM adjunto_descargas_pendientes WHERE archivo_id = $1",
        )
        .bind(archivo_id)
        .fetch_one(&mut **tx)
        .await
        .unwrap_or(0);
        if pending_downloads > 0 {
            return None;
        }
    }

    let meta: Option<(Option<String>, Option<String>)> =
        sqlx::query_as("SELECT sha256, storage_name FROM adjuntos WHERE archivo_id = $1")
            .bind(archivo_id)
            .fetch_optional(&mut **tx)
            .await
            .ok()
            .flatten();
    let (sha_opt, storage_opt) = meta?;
    let resolved_storage = storage_opt.unwrap_or_else(|| archivo_id.to_owned());

    let _ = sqlx::query("DELETE FROM adjuntos WHERE archivo_id = $1")
        .bind(archivo_id)
        .execute(&mut **tx)
        .await;

    let remaining_refs: i64 = if let Some(sha) = sha_opt.as_deref() {
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM adjuntos
              WHERE sha256 = $1 OR storage_name = $2 OR archivo_id = $2",
        )
        .bind(sha)
        .bind(&resolved_storage)
        .fetch_one(&mut **tx)
        .await
        .unwrap_or(0)
    } else {
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM adjuntos WHERE storage_name = $1 OR archivo_id = $1",
        )
        .bind(&resolved_storage)
        .fetch_one(&mut **tx)
        .await
        .unwrap_or(0)
    };

    if remaining_refs == 0 {
        if let Some(sha) = sha_opt.as_deref() {
            let _ = sqlx::query("DELETE FROM adjuntos_blob WHERE sha256 = $1")
                .bind(sha)
                .execute(&mut **tx)
                .await;
        }
        Some(resolved_storage)
    } else {
        None
    }
}

async fn query_delivery_failures_for_author(
    pool: &PgPool,
    author_id: &str,
) -> DbResult<Vec<DeliveryFailureDto>> {
    let rows = sqlx::query(
        "SELECT id, id_mensaje, id_conversacion, id_destinatario, destinatario_nombre, creado_en
           FROM mensaje_errores_entrega
          WHERE id_autor = $1
          ORDER BY creado_en ASC
          LIMIT 200",
    )
    .bind(author_id)
    .fetch_all(pool)
    .await
    .map_err(|_| ApiError::internal("Error leyendo avisos de entrega fallida."))?;

    Ok(rows
        .iter()
        .map(|r| DeliveryFailureDto {
            id: r.get(0),
            message_id: r.get(1),
            conversacion_id: r.get(2),
            recipient_id: r.get(3),
            recipient_name: r.get(4),
            expired_at: r.get(5),
        })
        .collect())
}

async fn delete_conversation_and_collect_orphans(
    tx: &mut Transaction<'_, Postgres>,
    conversacion_id: &str,
) -> DbResult<(Vec<String>, Option<String>)> {
    let group_photo: Option<String> =
        sqlx::query_scalar("SELECT url_foto FROM conversacion WHERE id = $1")
            .bind(conversacion_id)
            .fetch_optional(&mut **tx)
            .await
            .ok()
            .flatten();

    let att_candidates: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT archivo_id, sha256, storage_name FROM adjuntos WHERE id_conversacion = $1",
    )
    .bind(conversacion_id)
    .fetch_all(&mut **tx)
    .await
    .unwrap_or_default();

    sqlx::query("DELETE FROM conversacion WHERE id = $1")
        .bind(conversacion_id)
        .execute(&mut **tx)
        .await
        .map_err(|_| ApiError::internal("Error eliminando conversación."))?;

    // Check which deduplicated blobs now have 0 remaining references across ALL conversations
    let mut orphan_files = Vec::new();
    let mut checked = HashSet::new();
    for (aid, sha_opt, storage_opt) in att_candidates {
        let resolved = storage_opt.unwrap_or(aid);
        if !checked.insert(resolved.clone()) {
            continue;
        }
        let remaining: i64 = if let Some(sha) = sha_opt.as_deref() {
            sqlx::query_scalar(
                "SELECT COUNT(*) FROM adjuntos
                  WHERE sha256 = $1 OR storage_name = $2 OR archivo_id = $2",
            )
            .bind(sha)
            .bind(&resolved)
            .fetch_one(&mut **tx)
            .await
            .unwrap_or(0)
        } else {
            sqlx::query_scalar(
                "SELECT COUNT(*) FROM adjuntos WHERE storage_name = $1 OR archivo_id = $1",
            )
            .bind(&resolved)
            .fetch_one(&mut **tx)
            .await
            .unwrap_or(0)
        };
        if remaining == 0 {
            if let Some(sha) = sha_opt.as_deref() {
                let _ = sqlx::query("DELETE FROM adjuntos_blob WHERE sha256 = $1")
                    .bind(sha)
                    .execute(&mut **tx)
                    .await;
            }
            orphan_files.push(resolved);
        }
    }

    let orphan_avatar = group_photo.filter(|url| url.starts_with("/api/v1/avatars/"));
    Ok((orphan_files, orphan_avatar))
}

async fn ensure_participant(pool: &PgPool, conversacion_id: &str, user_id: &str) -> DbResult<()> {
    let ok: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM participantes
             WHERE id_conversacion = $1 AND id_usuario = $2
         )",
    )
    .bind(conversacion_id)
    .bind(user_id)
    .fetch_one(pool)
    .await
    .unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "No tienes acceso a esta conversación.",
        ))
    }
}

async fn resolve_group_role(
    pool: &PgPool,
    conversacion_id: &str,
    user_id: &str,
) -> DbResult<String> {
    ensure_participant(pool, conversacion_id, user_id).await?;
    let owner_opt: Option<Option<String>> =
        sqlx::query_scalar("SELECT id_propietario FROM conversacion WHERE id = $1")
            .bind(conversacion_id)
            .fetch_optional(pool)
            .await
            .map_err(|_| ApiError::internal("Error consultando conversación."))?;
    let Some(owner) = owner_opt else {
        return Err(ApiError::not_found("Conversación no encontrada."));
    };
    if owner.as_deref() == Some(user_id) {
        return Ok("rol_owner".to_owned());
    }
    let role: Option<String> = sqlx::query_scalar(
        "SELECT id_rol FROM permisos_grupo
          WHERE id_conversacion = $1 AND id_usuario = $2
          LIMIT 1",
    )
    .bind(conversacion_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    Ok(role.unwrap_or_else(|| "rol_member".to_owned()))
}

fn map_usuario_row(row: &PgRow) -> UsuarioDto {
    UsuarioDto {
        id: row.get(0),
        nombre: row.get(1),
        correo: row.get(2),
        fecha_creacion: row.get(3),
        descripcion: row.get(4),
        estado_id: row.get(5),
        estado_nombre: row.get(6),
        url_foto_perfil: row.get(7),
        id_publico: row.get(8),
        ultima_conexion: row.get(9),
    }
}

fn map_mensaje_row(row: &PgRow, cipher: &DataCipher) -> MensajeDto {
    let conv_id: String = row.get(4);
    let raw_contenido: String = row.get(5);
    let contenido = cipher.decrypt_text(&raw_contenido, &conv_id);
    let raw_resp: Option<String> = row.get(9);
    let resp_preview = raw_resp.map(|r| cipher.decrypt_text(&r, &conv_id));
    let tags = extract_hashtags(&contenido);
    MensajeDto {
        id: row.get(0),
        id_autor: row.get(1),
        autor_nombre: row.get(2),
        autor_id_publico: row.get(3),
        id_conversacion: conv_id,
        contenido,
        fecha_envio: row.get(6),
        id_mensaje_respondido: row.get(7),
        respuesta_autor_nombre: row.get(8),
        respuesta_contenido_preview: resp_preview,
        id_tipo_mensaje: row.get(10),
        tipo_mensaje_nombre: row.get(11),
        etiquetas_cluster: tags,
    }
}

async fn query_usuario_by_id(pool: &PgPool, user_id: &str) -> DbResult<UsuarioDto> {
    let row = sqlx::query(
        "SELECT u.id, u.nombre, u.correo, u.fecha_creacion, u.descripcion,
                u.estado, e.nombre AS estado_nombre, u.url_foto_perfil, u.id_publico, u.ultima_conexion
           FROM usuarios u
           JOIN estados e ON e.id = u.estado
          WHERE u.id = $1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| ApiError::internal("Error leyendo usuario."))?
    .ok_or_else(|| ApiError::not_found("Usuario no encontrado."))?;

    Ok(map_usuario_row(&row))
}

async fn query_usuario_by_id_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: &str,
) -> DbResult<UsuarioDto> {
    let row = sqlx::query(
        "SELECT u.id, u.nombre, u.correo, u.fecha_creacion, u.descripcion,
                u.estado, e.nombre AS estado_nombre, u.url_foto_perfil, u.id_publico, u.ultima_conexion
           FROM usuarios u
           JOIN estados e ON e.id = u.estado
          WHERE u.id = $1",
    )
    .bind(user_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| ApiError::internal("Error leyendo usuario."))?
    .ok_or_else(|| ApiError::not_found("Usuario no encontrado."))?;

    Ok(map_usuario_row(&row))
}

async fn query_estados(pool: &PgPool) -> DbResult<Vec<EstadoDto>> {
    let rows = sqlx::query("SELECT id, nombre, descripcion FROM estados ORDER BY seq ASC")
        .fetch_all(pool)
        .await
        .map_err(|_| ApiError::internal("Error leyendo estados."))?;

    Ok(rows
        .iter()
        .map(|r| EstadoDto {
            id: r.get(0),
            nombre: r.get(1),
            descripcion: r.get(2),
        })
        .collect())
}

async fn query_conversaciones(
    pool: &PgPool,
    cipher: &DataCipher,
    user_id: &str,
) -> DbResult<Vec<ConversacionDto>> {
    let rows = sqlx::query(
        "SELECT c.id,
                c.fecha_creacion,
                CASE
                    WHEN c.id_propietario IS NULL THEN COALESCE(
                        (SELECT u.nombre FROM participantes p3
                           JOIN usuarios u ON u.id = p3.id_usuario
                          WHERE p3.id_conversacion = c.id AND p3.id_usuario != $1
                          LIMIT 1),
                        COALESCE(c.nombre, 'Chat Directo')
                    )
                    ELSE COALESCE(c.nombre, 'Grupo')
                END AS resolved_title,
                CASE
                    WHEN c.id_propietario IS NULL THEN (
                        SELECT u.url_foto_perfil FROM participantes p3
                          JOIN usuarios u ON u.id = p3.id_usuario
                         WHERE p3.id_conversacion = c.id AND p3.id_usuario != $1
                         LIMIT 1
                    )
                    ELSE c.url_foto
                END AS resolved_photo,
                c.id_propietario,
                c.descripcion,
                (SELECT COUNT(*) FROM participantes p2 WHERE p2.id_conversacion = c.id) AS total_p,
                (SELECT m.contenido FROM mensajes m WHERE m.id_conversacion = c.id ORDER BY m.seq DESC LIMIT 1) AS last_body,
                (SELECT m.fecha_envio FROM mensajes m WHERE m.id_conversacion = c.id ORDER BY m.seq DESC LIMIT 1) AS last_ts,
                CASE
                    WHEN c.id_propietario IS NULL THEN COALESCE(
                        (SELECT u.estado FROM participantes p3
                           JOIN usuarios u ON u.id = p3.id_usuario
                          WHERE p3.id_conversacion = c.id AND p3.id_usuario != $1
                          LIMIT 1),
                        'est_offline'
                    )
                    ELSE CASE
                        WHEN EXISTS(
                            SELECT 1 FROM participantes p3
                              JOIN usuarios u ON u.id = p3.id_usuario
                             WHERE p3.id_conversacion = c.id
                               AND p3.id_usuario != $1
                               AND u.estado != 'est_offline'
                        ) THEN 'est_online'
                        ELSE 'est_offline'
                    END
                END AS peer_estado,
                (SELECT COUNT(*)
                   FROM mensajes m
                  WHERE m.id_conversacion = c.id
                    AND m.id_autor != $1
                    AND (
                        p.id_ultimo_mensaje_leido IS NULL
                        OR m.seq > COALESCE(
                            (SELECT m_read.seq FROM mensajes m_read WHERE m_read.id = p.id_ultimo_mensaje_leido),
                            0
                        )
                    )
                ) AS unread_count
           FROM conversacion c
           JOIN participantes p ON p.id_conversacion = c.id
          WHERE p.id_usuario = $1
          ORDER BY COALESCE(
              (SELECT m.fecha_envio FROM mensajes m WHERE m.id_conversacion = c.id ORDER BY m.seq DESC LIMIT 1),
              c.fecha_creacion
          ) DESC, c.seq DESC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .map_err(|_| ApiError::internal("Error leyendo conversaciones."))?;

    Ok(rows
        .iter()
        .map(|row| {
            let conv_id: String = row.get(0);
            let total_p: i64 = row.get(6);
            let unread: i64 = row.get(10);
            let raw_preview: Option<String> = row.get(7);
            let clean_preview = raw_preview.map(|enc| {
                let raw = cipher.decrypt_text(&enc, &conv_id);
                if let Some(rest) = raw.strip_prefix("GROUP_EVENT|") {
                    rest.to_owned()
                } else if let Some(rest) = raw.strip_prefix("ATTACHMENT|") {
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
            ConversacionDto {
                id: conv_id,
                fecha_creacion: row.get(1),
                titulo: row.get(2),
                url_foto: row.get(3),
                id_propietario: row.get(4),
                descripcion: row.get(5),
                total_participantes: usize::try_from(total_p).unwrap_or(1),
                ultimo_mensaje_preview: clean_preview,
                ultima_actividad: row.get(8),
                estado_id: row.get(9),
                mensajes_no_leidos: usize::try_from(unread).unwrap_or(0),
            }
        })
        .collect())
}

async fn query_amigos(pool: &PgPool, user_id: &str) -> DbResult<Vec<AmigoDto>> {
    let rows = sqlx::query(
        "SELECT u.id, u.nombre, u.correo, u.fecha_creacion, u.descripcion,
                u.estado, e.nombre AS estado_nombre, u.url_foto_perfil, u.id_publico, u.ultima_conexion,
                a.fecha_inicio
           FROM amigos a
           JOIN usuarios u ON u.id = CASE
                WHEN a.id_usuario_1 = $1 THEN a.id_usuario_2
                ELSE a.id_usuario_1
           END
           JOIN estados e ON e.id = u.estado
          WHERE a.id_usuario_1 = $1 OR a.id_usuario_2 = $1
          ORDER BY u.nombre ASC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .map_err(|_| ApiError::internal("Error leyendo amigos."))?;

    Ok(rows
        .iter()
        .map(|row| {
            let mut amigo = map_usuario_row(row);
            // Protect friends' private email addresses
            amigo.correo.clear();
            AmigoDto {
                amigo,
                fecha_inicio: row.get(10),
            }
        })
        .collect())
}

async fn are_friends(pool: &PgPool, u1: &str, u2: &str) -> bool {
    if u1 == u2 {
        return true;
    }
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(
            SELECT 1 FROM amigos
             WHERE (id_usuario_1 = $1 AND id_usuario_2 = $2)
                OR (id_usuario_1 = $2 AND id_usuario_2 = $1)
         )",
    )
    .bind(u1)
    .bind(u2)
    .fetch_one(pool)
    .await
    .unwrap_or(false)
}

async fn query_solicitudes_pendientes(pool: &PgPool, user_id: &str) -> DbResult<Vec<SolicitudDto>> {
    let rows = sqlx::query(
        "SELECT s.id_solicitante, u1.nombre, u1.id_publico, u1.descripcion, u1.url_foto_perfil,
                s.id_solicitado, u2.nombre, u2.id_publico, u2.url_foto_perfil, s.fecha_envio
           FROM solicitudes s
           JOIN usuarios u1 ON u1.id = s.id_solicitante
           JOIN usuarios u2 ON u2.id = s.id_solicitado
          WHERE s.id_solicitado = $1
          ORDER BY s.fecha_envio DESC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .map_err(|_| ApiError::internal("Error leyendo solicitudes pendientes."))?;

    Ok(rows
        .iter()
        .map(|r| SolicitudDto {
            id_solicitante: r.get(0),
            nombre_solicitante: r.get(1),
            id_publico_solicitante: r.get(2),
            descripcion_solicitante: r.get(3),
            url_foto_solicitante: r.get(4),
            id_solicitado: r.get(5),
            nombre_solicitado: r.get(6),
            id_publico_solicitado: r.get(7),
            url_foto_solicitado: r.get(8),
            fecha_envio: r.get(9),
        })
        .collect())
}

async fn query_solicitudes_enviadas(pool: &PgPool, user_id: &str) -> DbResult<Vec<SolicitudDto>> {
    let rows = sqlx::query(
        "SELECT s.id_solicitante, u1.nombre, u1.id_publico, u2.descripcion, u1.url_foto_perfil,
                s.id_solicitado, u2.nombre, u2.id_publico, u2.url_foto_perfil, s.fecha_envio
           FROM solicitudes s
           JOIN usuarios u1 ON u1.id = s.id_solicitante
           JOIN usuarios u2 ON u2.id = s.id_solicitado
          WHERE s.id_solicitante = $1
          ORDER BY s.fecha_envio DESC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .map_err(|_| ApiError::internal("Error leyendo solicitudes enviadas."))?;

    Ok(rows
        .iter()
        .map(|r| SolicitudDto {
            id_solicitante: r.get(0),
            nombre_solicitante: r.get(1),
            id_publico_solicitante: r.get(2),
            descripcion_solicitante: r.get(3),
            url_foto_solicitante: r.get(4),
            id_solicitado: r.get(5),
            nombre_solicitado: r.get(6),
            id_publico_solicitado: r.get(7),
            url_foto_solicitado: r.get(8),
            fecha_envio: r.get(9),
        })
        .collect())
}

/// Only returns weekly schedules of `user_id` and users who share a conversation or friendship with `user_id`.
async fn query_horarios_visible(pool: &PgPool, user_id: &str) -> DbResult<Vec<HorarioSemanalDto>> {
    let rows = sqlx::query(
        "SELECT h.id, h.id_usuario, u.nombre, h.nombre_horario, h.dias_semana, h.hora_inicio, h.hora_fin
           FROM horarios_semanales h
           JOIN usuarios u ON u.id = h.id_usuario
          WHERE h.id_usuario = $1
             OR h.id_usuario IN (
                 SELECT p2.id_usuario FROM participantes p1
                   JOIN participantes p2 ON p2.id_conversacion = p1.id_conversacion
                  WHERE p1.id_usuario = $1
             )
             OR h.id_usuario IN (
                 SELECT CASE WHEN id_usuario_1 = $1 THEN id_usuario_2 ELSE id_usuario_1 END
                   FROM amigos
                  WHERE id_usuario_1 = $1 OR id_usuario_2 = $1
             )
          ORDER BY h.seq ASC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .map_err(|_| ApiError::internal("Error leyendo horarios."))?;

    Ok(rows
        .iter()
        .map(|r| HorarioSemanalDto {
            id: r.get(0),
            id_usuario: r.get(1),
            usuario_nombre: r.get(2),
            nombre_horario: r.get(3),
            dias_semana: r.get(4),
            hora_inicio: r.get(5),
            hora_fin: r.get(6),
        })
        .collect())
}

async fn query_fechas_ocupadas_visible(
    pool: &PgPool,
    user_id: &str,
) -> DbResult<Vec<FechaOcupadaDto>> {
    let rows = sqlx::query(
        "SELECT f.id, f.id_usuario, u.nombre, f.fecha_inicio, f.fecha_fin, f.motivo
           FROM fechas_ocupadas f
           JOIN usuarios u ON u.id = f.id_usuario
          WHERE f.id_usuario = $1
             OR f.id_usuario IN (
                 SELECT p2.id_usuario FROM participantes p1
                   JOIN participantes p2 ON p2.id_conversacion = p1.id_conversacion
                  WHERE p1.id_usuario = $1
             )
             OR f.id_usuario IN (
                 SELECT CASE WHEN id_usuario_1 = $1 THEN id_usuario_2 ELSE id_usuario_1 END
                   FROM amigos
                  WHERE id_usuario_1 = $1 OR id_usuario_2 = $1
             )
          ORDER BY f.fecha_inicio ASC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .map_err(|_| ApiError::internal("Error leyendo fechas ocupadas."))?;

    Ok(rows
        .iter()
        .map(|r| FechaOcupadaDto {
            id: r.get(0),
            id_usuario: r.get(1),
            usuario_nombre: r.get(2),
            fecha_inicio: r.get(3),
            fecha_fin: r.get(4),
            motivo: r.get(5),
        })
        .collect())
}

async fn query_proveedores(
    pool: &PgPool,
    user_id: &str,
) -> DbResult<Vec<ProveedorCalendarioDto>> {
    let rows = sqlx::query(
        "SELECT p.id, p.nombre, p.descripcion, i.id, i.fecha_expiracion
           FROM proveedores_calendario p
           LEFT JOIN integracion_calendarios i
             ON i.id_proveedor = p.id AND i.id_usuario = $1
          ORDER BY p.nombre ASC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .map_err(|_| ApiError::internal("Error leyendo proveedores."))?;

    Ok(rows
        .iter()
        .map(|r| ProveedorCalendarioDto {
            id_proveedor: r.get(0),
            nombre: r.get(1),
            descripcion: r.get(2),
            integracion_id: r.get(3),
            fecha_expiracion: r.get(4),
        })
        .collect())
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

async fn query_user_timeout(
    pool: &PgPool,
    conversacion_id: &str,
    user_id: &str,
) -> Option<(u64, String)> {
    let expira_en: String = sqlx::query_scalar(
        "SELECT expira_en FROM expulsiones_temporales
          WHERE id_conversacion = $1 AND id_usuario = $2",
    )
    .bind(conversacion_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .ok()??;

    let exp_dt = NaiveDateTime::parse_from_str(expira_en.trim(), "%Y-%m-%d %H:%M:%S").ok()?;
    let rem = (exp_dt - Local::now().naive_local()).num_seconds();
    if rem > 0 {
        Some((u64::try_from(rem).unwrap_or(1), expira_en))
    } else {
        let _ = sqlx::query(
            "DELETE FROM expulsiones_temporales WHERE id_conversacion = $1 AND id_usuario = $2",
        )
        .bind(conversacion_id)
        .bind(user_id)
        .execute(pool)
        .await;
        None
    }
}

async fn query_active_timeouts_visible(
    pool: &PgPool,
    user_id: &str,
) -> DbResult<Vec<ExpulsionTemporalDto>> {
    let now_naive = Local::now().naive_local();
    let now_str = now_naive.format("%Y-%m-%d %H:%M:%S").to_string();
    let _ = sqlx::query("DELETE FROM expulsiones_temporales WHERE expira_en <= $1")
        .bind(&now_str)
        .execute(pool)
        .await;

    let rows = sqlx::query(
        "SELECT e.id_conversacion, e.id_usuario, e.expira_en
           FROM expulsiones_temporales e
           JOIN participantes p
             ON p.id_conversacion = e.id_conversacion AND p.id_usuario = $1
          WHERE e.expira_en > $2",
    )
    .bind(user_id)
    .bind(&now_str)
    .fetch_all(pool)
    .await
    .map_err(|_| ApiError::internal("Error leyendo expulsiones temporales."))?;

    Ok(rows
        .iter()
        .filter_map(|r| {
            let conv_id: String = r.get(0);
            let uid: String = r.get(1);
            let expira_en: String = r.get(2);
            let rem = NaiveDateTime::parse_from_str(expira_en.trim(), "%Y-%m-%d %H:%M:%S")
                .map(|dt| (dt - now_naive).num_seconds().max(0))
                .unwrap_or(0);
            if rem > 0 {
                Some(ExpulsionTemporalDto {
                    id_conversacion: conv_id,
                    id_usuario: uid,
                    expira_en,
                    segundos_restantes: u64::try_from(rem).unwrap_or(0),
                })
            } else {
                None
            }
        })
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
