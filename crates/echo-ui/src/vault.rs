//! Per-account crash-safe local message/media vault (`%LOCALAPPDATA%\EchoChat\vault_<user_id>\`),
//! account-bound ChaCha20-Poly1305 encrypted `.echobackup` export/import, and E2EE History Sync codec.
//!
//! Guarantees:
//! - **Zero corruption on sudden power loss**: SQLite runs in `WAL` mode with `synchronous = FULL`;
//!   exports write to `<file>.tmp`, call `sync_all()`, and atomically rename; imports verify every
//!   AEAD chunk + `CHUNK_EOF` digest and stage media BEFORE committing ONE single atomic transaction.
//! - **Strict chronological ordering**: every message is keyed by canonical UTC epoch milliseconds
//!   (`fecha_envio_ms`) and inserted via `INSERT OR IGNORE`, so messages arriving before or during
//!   a backup import or group history sync ALWAYS sort at their exact original send date/time.
//! - **Account-bound encryption (Open-Source safe)**: `.echobackup` files are encrypted with a key
//!   derived from Echo's domain pepper + the authenticated user's server-held 256-bit `backup_secret`
//!   + `owner_user_id` + per-file random salt, so ONLY the exact same authenticated Echo Chat account
//!   can decrypt them.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use chrono::{DateTime, NaiveDateTime, Utc};
use echo_net::client::compute_sha256_hex;
use echo_net::protocol::DeliveryFailureDto;
use echo_storage::models::{ConversacionSummary, MensajeDetail};
use rand::rngs::OsRng;
use rand::RngCore;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use x25519_dalek::{PublicKey, StaticSecret};

use crate::session::app_data_dir;

/// Binary magic identifying an Echo Chat account-bound encrypted backup archive.
const BACKUP_MAGIC: &[u8; 8] = b"ECHOBKP1";
/// Binary archive schema version.
const BACKUP_VERSION: u16 = 1;
/// Application-specific domain separation pepper (combined with server-held per-account 256-bit secret).
const APP_BACKUP_DOMAIN_PEPPER: &[u8] = b"EchoChat::AccountBoundBackup::v1::ChaCha20Poly1305";

const CHUNK_CONVERSATIONS: u8 = 1;
const CHUNK_MESSAGES_BATCH: u8 = 2;
const CHUNK_MEDIA_FILE: u8 = 3;
const CHUNK_EOF: u8 = 255;

/// Max allowed single media file size (15 MB — matches server attachment guard).
const MAX_VAULT_MEDIA_BYTES: usize = 15 * 1024 * 1024;
/// Raw media chunk size for E2EE History Sync over WebSocket (22 KB raw -> ~45 KB hex JSON < 64 KB limit).
pub const HISTORY_SYNC_MEDIA_CHUNK_BYTES: usize = 22 * 1024;

/// Delivery status tracked locally per message in the client's vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LocalDeliveryStatus {
    /// Sent by local user; still waiting in the server's ephemeral transit queue for >=1 recipient.
    Pending,
    /// Confirmed delivered to all recipients (or received by us) — purged from server disk!
    Delivered,
    /// Undelivered to at least one offline recipient after the 30-day TTL and purged from server.
    Expired(String),
    /// Deleted by author within 5 minutes before being seen.
    Deleted,
}

impl LocalDeliveryStatus {
    /// Encodes status into `(status_code, optional_detail)` for SQLite storage.
    #[must_use]
    pub fn to_db(&self) -> (&'static str, Option<&str>) {
        match self {
            Self::Pending => ("pending", None),
            Self::Delivered => ("delivered", None),
            Self::Expired(who) => ("expired", Some(who.as_str())),
            Self::Deleted => ("deleted", None),
        }
    }

    /// Decodes `(status_code, optional_detail)` from SQLite.
    #[must_use]
    pub fn from_db(code: &str, detail: Option<String>) -> Self {
        match code {
            "pending" => Self::Pending,
            "expired" => Self::Expired(detail.unwrap_or_default()),
            "deleted" => Self::Deleted,
            _ => Self::Delivered,
        }
    }
}

/// Serializable conversation header stored in the local vault and `.echobackup` archives.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultConversationRecord {
    /// Conversation ID.
    pub id: String,
    /// Display title.
    pub titulo: String,
    /// Optional topic/description.
    pub descripcion: Option<String>,
    /// Optional avatar URL or color hex.
    pub url_foto: Option<String>,
    /// Group owner ID (`None` for 1-on-1 DMs).
    pub id_propietario: Option<String>,
    /// Latest message timestamp.
    pub ultima_actividad: Option<String>,
}

/// Serializable message record stored in the local vault, `.echobackup`, and E2EE History Sync.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultMessageRecord {
    /// Immutable server-assigned message UUID.
    pub id: String,
    /// Conversation ID.
    pub conversacion_id: String,
    /// Author user ID.
    pub id_autor: String,
    /// Author display name.
    pub autor_nombre: String,
    /// Author `@handle`.
    pub autor_id_publico: String,
    /// Message text or `ATTACHMENT|...` descriptor.
    pub contenido: String,
    /// Original UTC timestamp string (`YYYY-MM-DD HH:MM:SS`).
    pub fecha_envio: String,
    /// Canonical UTC epoch milliseconds for exact chronological sorting.
    pub fecha_envio_ms: i64,
    /// Optional replied message ID.
    pub id_mensaje_respondido: Option<String>,
    /// Optional replied message author name.
    pub respuesta_autor_nombre: Option<String>,
    /// Optional replied message snippet.
    pub respuesta_contenido_preview: Option<String>,
    /// Message type ID.
    pub id_tipo_mensaje: String,
    /// Message type label.
    pub tipo_mensaje_nombre: String,
    /// Extracted `#hashtags`.
    pub etiquetas_cluster: Vec<String>,
    /// Local delivery state (`pending`, `delivered`, `expired`, `deleted`).
    #[serde(default = "default_status_delivered")]
    pub delivery_status: String,
    /// Optional delivery error recipient detail when `delivery_status == "expired"`.
    #[serde(default)]
    pub delivery_error_detail: Option<String>,
    /// Optional attachment URL ref (`/api/v1/attachments/...`).
    #[serde(default)]
    pub media_ref: Option<String>,
    /// Optional local filename inside `vault_<user_id>/media/`.
    #[serde(default)]
    pub media_local_name: Option<String>,
    /// Optional SHA-256 hex digest of the local media file.
    #[serde(default)]
    pub media_sha256: Option<String>,
}

fn default_status_delivered() -> String {
    "delivered".to_owned()
}

impl VaultMessageRecord {
    /// Converts a UI [`MensajeDetail`] into a [`VaultMessageRecord`].
    #[must_use]
    pub fn from_detail(
        msg: &MensajeDetail,
        status: &LocalDeliveryStatus,
        media_ref: Option<String>,
        media_local_name: Option<String>,
        media_sha256: Option<String>,
    ) -> Self {
        let (st, det) = status.to_db();
        Self {
            id: msg.id.clone(),
            conversacion_id: msg.id_conversacion.clone(),
            id_autor: msg.id_autor.clone(),
            autor_nombre: msg.autor_nombre.clone(),
            autor_id_publico: msg.autor_id_publico.clone(),
            contenido: msg.contenido.clone(),
            fecha_envio: msg.fecha_envio.clone(),
            fecha_envio_ms: canonical_utc_millis(&msg.fecha_envio),
            id_mensaje_respondido: msg.id_mensaje_respondido.clone(),
            respuesta_autor_nombre: msg.respuesta_autor_nombre.clone(),
            respuesta_contenido_preview: msg.respuesta_contenido_preview.clone(),
            id_tipo_mensaje: msg.id_tipo_mensaje.clone(),
            tipo_mensaje_nombre: msg.tipo_mensaje_nombre.clone(),
            etiquetas_cluster: msg.etiquetas_cluster.clone(),
            delivery_status: st.to_owned(),
            delivery_error_detail: det.map(str::to_owned),
            media_ref,
            media_local_name,
            media_sha256,
        }
    }

    /// Converts back into a UI [`MensajeDetail`].
    #[must_use]
    pub fn to_detail(&self) -> MensajeDetail {
        MensajeDetail {
            id: self.id.clone(),
            id_autor: self.id_autor.clone(),
            autor_nombre: self.autor_nombre.clone(),
            autor_id_publico: self.autor_id_publico.clone(),
            id_conversacion: self.conversacion_id.clone(),
            contenido: self.contenido.clone(),
            fecha_envio: self.fecha_envio.clone(),
            id_mensaje_respondido: self.id_mensaje_respondido.clone(),
            respuesta_autor_nombre: self.respuesta_autor_nombre.clone(),
            respuesta_contenido_preview: self.respuesta_contenido_preview.clone(),
            id_tipo_mensaje: self.id_tipo_mensaje.clone(),
            tipo_mensaje_nombre: self.tipo_mensaje_nombre.clone(),
            etiquetas_cluster: self.etiquetas_cluster.clone(),
        }
    }
}

/// Summary statistics for the local account vault (displayed in Settings -> Backups & Storage).
#[derive(Debug, Clone, Default)]
pub struct VaultStorageStats {
    /// Absolute directory path (`%LOCALAPPDATA%\EchoChat\vault_<user_id>`).
    pub vault_dir: PathBuf,
    /// Total messages stored locally in `history.db`.
    pub total_messages: usize,
    /// Total conversations with locally stored history.
    pub total_conversations: usize,
    /// Total persistent media files inside `media/`.
    pub total_media_files: usize,
    /// Combined disk size in bytes (`history.db` + `media/`).
    pub total_bytes: u64,
}

/// Result summary returned after exporting an encrypted `.echobackup` file.
#[derive(Debug, Clone)]
pub struct BackupExportSummary {
    /// Destination path written atomically.
    pub dest_path: PathBuf,
    /// Exported conversations count.
    pub conversations: usize,
    /// Exported messages count.
    pub messages: usize,
    /// Exported media files count.
    pub media_files: usize,
    /// Final encrypted archive size in bytes.
    pub archive_bytes: u64,
}

/// Result summary returned after crash-safe atomic import of an `.echobackup` file.
#[derive(Debug, Clone)]
pub struct BackupImportSummary {
    /// Newly inserted messages (excluding duplicates already present).
    pub imported_messages: usize,
    /// Messages already present locally (preserved untouched).
    pub skipped_duplicates: usize,
    /// Restored persistent media files.
    pub imported_media_files: usize,
}

/// Latest local preview info per conversation (used to enrich sidebar previews when server purged delivered rows).
#[derive(Debug, Clone)]
pub struct VaultConvPreview {
    /// Latest message body.
    pub contenido: String,
    /// Latest message timestamp.
    pub fecha_envio: String,
}

/// Parses an Echo server/client timestamp string into canonical UTC epoch milliseconds
/// so chronological sorting is 100% deterministic across formats (`YYYY-MM-DD HH:MM:SS`, RFC3339, etc.).
#[must_use]
pub fn canonical_utc_millis(raw: &str) -> i64 {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return dt.with_timezone(&Utc).timestamp_millis();
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S%.f") {
        return naive.and_utc().timestamp_millis();
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S") {
        return naive.and_utc().timestamp_millis();
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M") {
        return naive.and_utc().timestamp_millis();
    }
    0
}

/// Returns the deterministic per-account vault root directory (`%LOCALAPPDATA%\EchoChat\vault_<user_id>`).
#[must_use]
pub fn vault_dir_for_user(user_id: &str) -> PathBuf {
    let safe_uid: String = user_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(64)
        .collect();
    let folder = if safe_uid.is_empty() {
        "vault_default".to_owned()
    } else {
        format!("vault_{safe_uid}")
    };
    app_data_dir().join(folder)
}

/// Crash-safe per-account persistent local history & media vault backed by SQLite WAL (`synchronous = FULL`).
#[derive(Debug, Clone)]
pub struct LocalHistoryVault {
    owner_user_id: String,
    vault_dir: PathBuf,
    db_path: PathBuf,
    media_dir: PathBuf,
}

impl LocalHistoryVault {
    /// Opens (or initializes) the persistent local vault for `user_id` under `%LOCALAPPDATA%\EchoChat\`.
    /// Automatically cleans up any interrupted `import_staging_*` folders left by a prior power loss.
    ///
    /// # Errors
    ///
    /// Returns an error string if the directory or SQLite schema cannot be initialized.
    pub fn open_for_user(user_id: &str) -> Result<Self, String> {
        let dir = vault_dir_for_user(user_id);
        Self::open_at(user_id, dir)
    }

    /// Opens (or initializes) a vault at an explicit directory (also used by deterministic unit tests).
    ///
    /// # Errors
    ///
    /// Returns an error string if filesystem or SQLite initialization fails.
    pub fn open_at(user_id: &str, vault_dir: PathBuf) -> Result<Self, String> {
        let media_dir = vault_dir.join("media");
        fs::create_dir_all(&media_dir)
            .map_err(|e| format!("No se pudo crear la carpeta local de historial: {e}"))?;

        // Sweep any leftover crash-interrupted staging directories from a prior power cut
        if let Ok(entries) = fs::read_dir(&vault_dir) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    if name.starts_with("import_staging_") || name.ends_with(".tmp") {
                        let p = entry.path();
                        if p.is_dir() {
                            let _ = fs::remove_dir_all(&p);
                        } else {
                            let _ = fs::remove_file(&p);
                        }
                    }
                }
            }
        }

        let db_path = vault_dir.join("history.db");
        let vault = Self {
            owner_user_id: user_id.to_owned(),
            vault_dir,
            db_path,
            media_dir,
        };
        vault.init_schema()?;
        Ok(vault)
    }

    /// Returns the root directory of this account's local vault.
    #[must_use]
    pub fn vault_dir(&self) -> &Path {
        &self.vault_dir
    }

    /// Returns the persistent media directory of this account's local vault.
    #[must_use]
    pub fn media_dir(&self) -> &Path {
        &self.media_dir
    }

    /// Returns the owner user ID bound to this vault.
    #[must_use]
    pub fn owner_user_id(&self) -> &str {
        &self.owner_user_id
    }

    fn open_conn(&self) -> Result<Connection, String> {
        let conn = Connection::open(&self.db_path)
            .map_err(|e| format!("No se pudo abrir history.db: {e}"))?;
        let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;
             PRAGMA temp_store = MEMORY;",
        )
        .map_err(|e| format!("Error configurando SQLite WAL: {e}"))?;
        Ok(conn)
    }

    fn init_schema(&self) -> Result<(), String> {
        let conn = self.open_conn()?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS vault_meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS vault_conversations (
                id TEXT PRIMARY KEY,
                titulo TEXT NOT NULL,
                descripcion TEXT,
                url_foto TEXT,
                id_propietario TEXT,
                ultima_actividad TEXT
            );
            CREATE TABLE IF NOT EXISTS vault_messages (
                id TEXT PRIMARY KEY,
                conversacion_id TEXT NOT NULL,
                id_autor TEXT NOT NULL,
                autor_nombre TEXT NOT NULL,
                autor_id_publico TEXT NOT NULL,
                contenido TEXT NOT NULL,
                fecha_envio TEXT NOT NULL,
                fecha_envio_ms INTEGER NOT NULL,
                id_mensaje_respondido TEXT,
                respuesta_autor_nombre TEXT,
                respuesta_contenido_preview TEXT,
                id_tipo_mensaje TEXT NOT NULL,
                tipo_mensaje_nombre TEXT NOT NULL,
                etiquetas_json TEXT NOT NULL,
                delivery_status TEXT NOT NULL DEFAULT 'delivered',
                delivery_error_detail TEXT,
                media_ref TEXT,
                media_local_name TEXT,
                media_sha256 TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_vault_msgs_conv_ts
                ON vault_messages (conversacion_id, fecha_envio_ms ASC, id ASC);
            CREATE INDEX IF NOT EXISTS idx_vault_msgs_media_ref
                ON vault_messages (media_ref);",
        )
        .map_err(|e| format!("Error creando tablas locales: {e}"))?;

        let _ = conn.execute(
            "INSERT OR REPLACE INTO vault_meta (key, value) VALUES ('owner_user_id', ?1), ('schema_version', '1')",
            params![&self.owner_user_id],
        );
        Ok(())
    }

    /// Persists conversation metadata (idempotently updating title/avatar/description).
    pub fn upsert_conversations(&self, convs: &[ConversacionSummary]) {
        let Ok(mut conn) = self.open_conn() else {
            return;
        };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate) else {
            return;
        };
        for c in convs {
            let _ = tx.execute(
                "INSERT INTO vault_conversations (id, titulo, descripcion, url_foto, id_propietario, ultima_actividad)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET
                    titulo = excluded.titulo,
                    descripcion = excluded.descripcion,
                    url_foto = excluded.url_foto,
                    id_propietario = excluded.id_propietario,
                    ultima_actividad = COALESCE(excluded.ultima_actividad, vault_conversations.ultima_actividad)",
                params![
                    &c.id,
                    &c.titulo,
                    &c.descripcion,
                    &c.url_foto,
                    &c.id_propietario,
                    &c.ultima_actividad,
                ],
            );
        }
        let _ = tx.commit();
    }

    /// Atomically persists a batch of messages (`INSERT OR IGNORE` by `id` -> zero duplicates,
    /// zero corruption, exact chronological timestamps preserved!).
    ///
    /// Returns `(inserted_count, skipped_count)`.
    ///
    /// # Errors
    ///
    /// Returns an error if the atomic SQLite transaction fails.
    pub fn upsert_messages_atomic(
        &self,
        records: &[VaultMessageRecord],
    ) -> Result<(usize, usize), String> {
        if records.is_empty() {
            return Ok((0, 0));
        }
        let mut conn = self.open_conn()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| format!("Error iniciando transacción local: {e}"))?;

        let mut inserted = 0usize;
        let mut skipped = 0usize;

        for r in records {
            if r.id.trim().is_empty() || r.conversacion_id.trim().is_empty() {
                continue;
            }
            let tags_json = serde_json::to_string(&r.etiquetas_cluster)
                .unwrap_or_else(|_| "[]".to_owned());
            let ts_ms = if r.fecha_envio_ms > 0 {
                r.fecha_envio_ms
            } else {
                canonical_utc_millis(&r.fecha_envio)
            };

            let changed = tx
                .execute(
                    "INSERT OR IGNORE INTO vault_messages (
                        id, conversacion_id, id_autor, autor_nombre, autor_id_publico,
                        contenido, fecha_envio, fecha_envio_ms,
                        id_mensaje_respondido, respuesta_autor_nombre, respuesta_contenido_preview,
                        id_tipo_mensaje, tipo_mensaje_nombre, etiquetas_json,
                        delivery_status, delivery_error_detail,
                        media_ref, media_local_name, media_sha256
                     ) VALUES (
                        ?1, ?2, ?3, ?4, ?5,
                        ?6, ?7, ?8,
                        ?9, ?10, ?11,
                        ?12, ?13, ?14,
                        ?15, ?16,
                        ?17, ?18, ?19
                     )",
                    params![
                        &r.id,
                        &r.conversacion_id,
                        &r.id_autor,
                        &r.autor_nombre,
                        &r.autor_id_publico,
                        &r.contenido,
                        &r.fecha_envio,
                        ts_ms,
                        &r.id_mensaje_respondido,
                        &r.respuesta_autor_nombre,
                        &r.respuesta_contenido_preview,
                        &r.id_tipo_mensaje,
                        &r.tipo_mensaje_nombre,
                        &tags_json,
                        &r.delivery_status,
                        &r.delivery_error_detail,
                        &r.media_ref,
                        &r.media_local_name,
                        &r.media_sha256,
                    ],
                )
                .map_err(|e| format!("Error guardando mensaje local: {e}"))?;

            if changed > 0 {
                inserted += 1;
            } else {
                skipped += 1;
                // If media_local_name was newly supplied for an existing message without media, bind it!
                if let (Some(ref local_name), Some(ref sha)) =
                    (&r.media_local_name, &r.media_sha256)
                {
                    let _ = tx.execute(
                        "UPDATE vault_messages
                            SET media_local_name = COALESCE(media_local_name, ?2),
                                media_sha256 = COALESCE(media_sha256, ?3)
                          WHERE id = ?1",
                        params![&r.id, local_name, sha],
                    );
                }
            }
        }

        tx.commit()
            .map_err(|e| format!("Error confirmando transacción local: {e}"))?;
        Ok((inserted, skipped))
    }

    /// Persists a single media file durably into `vault_<user_id>/media/` (write `.tmp` -> `sync_all()` -> rename)
    /// and binds it to any messages referencing `remote_ref` (`/api/v1/attachments/...`).
    ///
    /// Returns `(local_file_name, full_path, sha256_hex)`.
    ///
    /// # Errors
    ///
    /// Returns an error if the file exceeds 15 MB or cannot be durably written.
    pub fn store_media_bytes(
        &self,
        remote_ref: &str,
        original_file_name: &str,
        bytes: &[u8],
    ) -> Result<(String, PathBuf, String), String> {
        if bytes.is_empty() || bytes.len() > MAX_VAULT_MEDIA_BYTES {
            return Err("Archivo multimedia vacío o superior a 15 MB.".to_owned());
        }
        let sha256 = compute_sha256_hex(bytes);
        let safe_ext: String = Path::new(original_file_name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| {
                e.chars()
                    .filter(char::is_ascii_alphanumeric)
                    .take(8)
                    .collect::<String>()
                    .to_ascii_lowercase()
            })
            .filter(|e| !e.is_empty())
            .unwrap_or_else(|| "bin".to_owned());
        let local_name = format!("m_{}.{safe_ext}", &sha256[..24]);
        let dest = self.media_dir.join(&local_name);

        if !dest.exists() {
            let tmp = self
                .media_dir
                .join(format!("{local_name}.{}.tmp", Uuid::now_v7().simple()));
            let mut f =
                File::create(&tmp).map_err(|e| format!("Error creando archivo multimedia: {e}"))?;
            f.write_all(bytes)
                .map_err(|e| format!("Error escribiendo archivo multimedia: {e}"))?;
            f.sync_all()
                .map_err(|e| format!("Error sincronizando archivo multimedia: {e}"))?;
            drop(f);
            if fs::rename(&tmp, &dest).is_err() {
                if !dest.exists() {
                    fs::copy(&tmp, &dest)
                        .map_err(|e| format!("Error finalizando archivo multimedia: {e}"))?;
                }
                let _ = fs::remove_file(&tmp);
            }
        }

        if !remote_ref.trim().is_empty() {
            if let Ok(conn) = self.open_conn() {
                let _ = conn.execute(
                    "UPDATE vault_messages
                        SET media_ref = ?1, media_local_name = ?2, media_sha256 = ?3
                      WHERE media_ref = ?1 OR contenido LIKE ?4",
                    params![remote_ref, &local_name, &sha256, format!("ATTACHMENT|{remote_ref}|%")],
                );
            }
        }

        Ok((local_name, dest, sha256))
    }

    /// Copies an existing local file (e.g. a newly sent or downloaded attachment) durably into the vault's `media/` dir.
    ///
    /// # Errors
    ///
    /// Returns an error if the source file cannot be read or written durably.
    pub fn ingest_media_file(
        &self,
        remote_ref: &str,
        original_file_name: &str,
        source_path: &Path,
    ) -> Result<(String, PathBuf, String), String> {
        let bytes = fs::read(source_path)
            .map_err(|e| format!("No se pudo leer el archivo multimedia local: {e}"))?;
        self.store_media_bytes(remote_ref, original_file_name, &bytes)
    }

    /// Updates a message's local delivery status (`delivered`, `expired`, or `deleted` tombstone).
    pub fn mark_message_delivered(&self, msg_id: &str) {
        if let Ok(conn) = self.open_conn() {
            let _ = conn.execute(
                "UPDATE vault_messages
                    SET delivery_status = 'delivered', delivery_error_detail = NULL
                  WHERE id = ?1 AND delivery_status = 'pending'",
                params![msg_id],
            );
        }
    }

    /// Marks a sent message as undelivered/expired after the 30-day server TTL.
    pub fn mark_message_expired(&self, failure: &DeliveryFailureDto) {
        if let Ok(conn) = self.open_conn() {
            let _ = conn.execute(
                "UPDATE vault_messages
                    SET delivery_status = 'expired', delivery_error_detail = ?2
                  WHERE id = ?1 AND delivery_status != 'deleted'",
                params![&failure.message_id, &failure.recipient_name],
            );
        }
    }

    /// Applies an author tombstone deletion inside the local vault.
    pub fn apply_message_deleted_tombstone(&self, msg_id: &str, tombstone: &str) {
        if let Ok(conn) = self.open_conn() {
            let _ = conn.execute(
                "UPDATE vault_messages
                    SET contenido = ?2,
                        id_tipo_mensaje = 'tipo_eliminado',
                        tipo_mensaje_nombre = 'Eliminado',
                        delivery_status = 'deleted',
                        media_ref = NULL,
                        media_local_name = NULL
                  WHERE id = ?1",
                params![msg_id, tombstone],
            );
        }
    }

    /// Loads ALL messages for `conversacion_id` strictly sorted chronologically `(fecha_envio_ms ASC, id ASC)`.
    #[must_use]
    pub fn load_conversation_messages(&self, conversacion_id: &str) -> Vec<VaultMessageRecord> {
        let Ok(conn) = self.open_conn() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, conversacion_id, id_autor, autor_nombre, autor_id_publico,
                    contenido, fecha_envio, fecha_envio_ms,
                    id_mensaje_respondido, respuesta_autor_nombre, respuesta_contenido_preview,
                    id_tipo_mensaje, tipo_mensaje_nombre, etiquetas_json,
                    delivery_status, delivery_error_detail,
                    media_ref, media_local_name, media_sha256
               FROM vault_messages
              WHERE conversacion_id = ?1
              ORDER BY fecha_envio_ms ASC, id ASC",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![conversacion_id], map_vault_msg_row) else {
            return Vec::new();
        };
        rows.flatten().collect()
    }

    /// Loads the set of already-stored message IDs for `conversacion_id` (used to diff History Sync manifests!).
    #[must_use]
    pub fn list_message_ids_in_conv(&self, conversacion_id: &str) -> HashSet<String> {
        let Ok(conn) = self.open_conn() else {
            return HashSet::new();
        };
        let Ok(mut stmt) =
            conn.prepare("SELECT id FROM vault_messages WHERE conversacion_id = ?1")
        else {
            return HashSet::new();
        };
        let Ok(rows) = stmt.query_map(params![conversacion_id], |r| r.get::<_, String>(0)) else {
            return HashSet::new();
        };
        rows.flatten().collect()
    }

    /// Loads a map of `remote_attachment_ref -> local_file_path` for every persisted media file in this vault.
    #[must_use]
    pub fn load_media_path_map(&self) -> HashMap<String, PathBuf> {
        let mut out = HashMap::new();
        let Ok(conn) = self.open_conn() else {
            return out;
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT DISTINCT media_ref, media_local_name
               FROM vault_messages
              WHERE media_ref IS NOT NULL AND media_local_name IS NOT NULL",
        ) else {
            return out;
        };
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        }) {
            for (mref, fname) in rows.flatten() {
                let p = self.media_dir.join(&fname);
                if p.exists() {
                    out.insert(mref, p);
                }
            }
        }
        out
    }

    /// Loads the latest local message preview & timestamp for each conversation (for sidebar hydration).
    #[must_use]
    pub fn load_latest_previews_by_conv(&self) -> HashMap<String, VaultConvPreview> {
        let mut out = HashMap::new();
        let Ok(conn) = self.open_conn() else {
            return out;
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT m.conversacion_id, m.contenido, m.fecha_envio
               FROM vault_messages m
               JOIN (
                   SELECT conversacion_id, MAX(fecha_envio_ms) AS max_ts
                     FROM vault_messages
                    GROUP BY conversacion_id
               ) latest
                 ON latest.conversacion_id = m.conversacion_id
                AND latest.max_ts = m.fecha_envio_ms",
        ) else {
            return out;
        };
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        }) {
            for (cid, contenido, fecha_envio) in rows.flatten() {
                out.insert(
                    cid,
                    VaultConvPreview {
                        contenido,
                        fecha_envio,
                    },
                );
            }
        }
        out
    }

    /// Computes live storage statistics for Settings -> Backups & Storage.
    #[must_use]
    pub fn compute_stats(&self) -> VaultStorageStats {
        let mut stats = VaultStorageStats {
            vault_dir: self.vault_dir.clone(),
            ..VaultStorageStats::default()
        };
        if let Ok(conn) = self.open_conn() {
            stats.total_messages = conn
                .query_row("SELECT COUNT(*) FROM vault_messages", [], |r| {
                    r.get::<_, i64>(0)
                })
                .ok()
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(0);
            stats.total_conversations = conn
                .query_row(
                    "SELECT COUNT(DISTINCT conversacion_id) FROM vault_messages",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .ok()
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(0);
        }
        let mut total_bytes = fs::metadata(&self.db_path).map_or(0, |m| m.len());
        if let Ok(wal_meta) = fs::metadata(self.vault_dir.join("history.db-wal")) {
            total_bytes = total_bytes.saturating_add(wal_meta.len());
        }
        if let Ok(entries) = fs::read_dir(&self.media_dir) {
            for entry in entries.flatten() {
                if let Ok(meta) = entry.metadata() {
                    if meta.is_file() {
                        stats.total_media_files += 1;
                        total_bytes = total_bytes.saturating_add(meta.len());
                    }
                }
            }
        }
        stats.total_bytes = total_bytes;
        stats
    }

    /// Exports the entire local account vault (conversations, messages, delivery states, and media)
    /// into a single account-bound ChaCha20-Poly1305 encrypted `.echobackup` archive.
    ///
    /// **100% Crash-Safe**: writes to `<dest>.tmp`, calls `sync_all()`, then atomically renames.
    ///
    /// # Errors
    ///
    /// Returns a clear error string if key derivation, disk I/O, or encryption fails.
    #[allow(clippy::too_many_lines)]
    pub fn export_encrypted_backup(
        &self,
        dest_path: &Path,
        backup_secret_hex: &str,
    ) -> Result<BackupExportSummary, String> {
        let secret_bytes = decode_hex_32(backup_secret_hex)
            .ok_or_else(|| "Clave de copia de seguridad de la cuenta no disponible aún.".to_owned())?;

        let conn = self.open_conn()?;

        let conversations: Vec<VaultConversationRecord> = {
            let mut stmt = conn
                .prepare(
                    "SELECT id, titulo, descripcion, url_foto, id_propietario, ultima_actividad
                       FROM vault_conversations ORDER BY id ASC",
                )
                .map_err(|e| format!("Error leyendo conversaciones locales: {e}"))?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(VaultConversationRecord {
                        id: r.get(0)?,
                        titulo: r.get(1)?,
                        descripcion: r.get(2)?,
                        url_foto: r.get(3)?,
                        id_propietario: r.get(4)?,
                        ultima_actividad: r.get(5)?,
                    })
                })
                .map_err(|e| format!("Error iterando conversaciones: {e}"))?;
            rows.flatten().collect()
        };

        let messages: Vec<VaultMessageRecord> = {
            let mut stmt = conn
                .prepare(
                    "SELECT id, conversacion_id, id_autor, autor_nombre, autor_id_publico,
                            contenido, fecha_envio, fecha_envio_ms,
                            id_mensaje_respondido, respuesta_autor_nombre, respuesta_contenido_preview,
                            id_tipo_mensaje, tipo_mensaje_nombre, etiquetas_json,
                            delivery_status, delivery_error_detail,
                            media_ref, media_local_name, media_sha256
                       FROM vault_messages
                      ORDER BY conversacion_id ASC, fecha_envio_ms ASC, id ASC",
                )
                .map_err(|e| format!("Error leyendo mensajes locales: {e}"))?;
            let rows = stmt
                .query_map([], map_vault_msg_row)
                .map_err(|e| format!("Error iterando mensajes locales: {e}"))?;
            rows.flatten().collect()
        };

        // Collect unique media filenames referenced by stored messages
        let mut media_names: Vec<String> = Vec::new();
        let mut seen_media = HashSet::new();
        for m in &messages {
            if let Some(ref fname) = m.media_local_name {
                if seen_media.insert(fname.clone()) && self.media_dir.join(fname).exists() {
                    media_names.push(fname.clone());
                }
            }
        }

        let owner_hash = compute_owner_hash(&self.owner_user_id);
        let mut salt = [0_u8; 32];
        OsRng.fill_bytes(&mut salt);
        let key = derive_backup_aead_key(&self.owner_user_id, &secret_bytes, &salt);
        let cipher = ChaCha20Poly1305::new((&key).into());

        // Write into a sibling `.tmp` file so power loss mid-export NEVER produces a half-written backup!
        let tmp_path = dest_path.with_extension(format!(
            "echobackup.{}.tmp",
            Uuid::now_v7().simple()
        ));
        if let Some(parent) = tmp_path.parent() {
            let _ = fs::create_dir_all(parent);
        }

        let write_result: Result<u64, String> = (|| {
            let file = File::create(&tmp_path)
                .map_err(|e| format!("No se pudo crear archivo temporal de copia: {e}"))?;
            let mut writer = BufWriter::new(file);

            // Header (76 bytes)
            let mut header = Vec::with_capacity(76);
            header.extend_from_slice(BACKUP_MAGIC);
            header.extend_from_slice(&BACKUP_VERSION.to_le_bytes());
            header.extend_from_slice(&owner_hash);
            header.extend_from_slice(&salt);
            header.extend_from_slice(&0_u16.to_le_bytes());
            writer
                .write_all(&header)
                .map_err(|e| format!("Error escribiendo cabecera de copia: {e}"))?;

            let mut running_manifest = Vec::new();
            running_manifest.extend_from_slice(&header);
            let mut chunk_idx = 0_u64;

            fn write_chunk(
                writer: &mut BufWriter<File>,
                cipher: &ChaCha20Poly1305,
                owner_hash: &[u8; 32],
                running_manifest: &mut Vec<u8>,
                chunk_idx: &mut u64,
                kind: u8,
                plaintext: &[u8],
            ) -> Result<(), String> {
                let mut nonce_bytes = [0_u8; 12];
                OsRng.fill_bytes(&mut nonce_bytes);
                let aad = build_chunk_aad(owner_hash, *chunk_idx, kind);
                let ct = cipher
                    .encrypt(
                        Nonce::from_slice(&nonce_bytes),
                        Payload {
                            msg: plaintext,
                            aad: &aad,
                        },
                    )
                    .map_err(|_| "Error cifrando bloque de copia de seguridad.".to_owned())?;
                let ct_len = u32::try_from(ct.len())
                    .map_err(|_| "Bloque de copia demasiado grande.".to_owned())?;

                writer
                    .write_all(&[kind])
                    .and_then(|()| writer.write_all(&chunk_idx.to_le_bytes()))
                    .and_then(|()| writer.write_all(&ct_len.to_le_bytes()))
                    .and_then(|()| writer.write_all(&nonce_bytes))
                    .and_then(|()| writer.write_all(&ct))
                    .map_err(|e| format!("Error escribiendo bloque cifrado: {e}"))?;

                let digest_hex = compute_sha256_hex(plaintext);
                running_manifest.extend_from_slice(&chunk_idx.to_le_bytes());
                running_manifest.push(kind);
                running_manifest.extend_from_slice(digest_hex.as_bytes());
                *chunk_idx = chunk_idx.saturating_add(1);
                Ok(())
            }

            // 1. Conversations metadata chunk
            let convs_json = serde_json::to_vec(&conversations)
                .map_err(|e| format!("Error serializando conversaciones: {e}"))?;
            write_chunk(
                &mut writer,
                &cipher,
                &owner_hash,
                &mut running_manifest,
                &mut chunk_idx,
                CHUNK_CONVERSATIONS,
                &convs_json,
            )?;

            // 2. Message batches (100 per chunk)
            for batch in messages.chunks(100) {
                let batch_json = serde_json::to_vec(batch)
                    .map_err(|e| format!("Error serializando mensajes: {e}"))?;
                write_chunk(
                    &mut writer,
                    &cipher,
                    &owner_hash,
                    &mut running_manifest,
                    &mut chunk_idx,
                    CHUNK_MESSAGES_BATCH,
                    &batch_json,
                )?;
            }

            // 3. Referenced media files
            let mut exported_media = 0usize;
            for fname in &media_names {
                let path = self.media_dir.join(fname);
                let Ok(raw) = fs::read(&path) else {
                    continue;
                };
                if raw.is_empty() || raw.len() > MAX_VAULT_MEDIA_BYTES {
                    continue;
                }
                let sha = compute_sha256_hex(&raw);
                let name_bytes = fname.as_bytes();
                let Ok(name_len) = u16::try_from(name_bytes.len()) else {
                    continue;
                };
                let mut frame = Vec::with_capacity(2 + 64 + name_bytes.len() + raw.len());
                frame.extend_from_slice(&name_len.to_le_bytes());
                frame.extend_from_slice(sha.as_bytes());
                frame.extend_from_slice(name_bytes);
                frame.extend_from_slice(&raw);
                write_chunk(
                    &mut writer,
                    &cipher,
                    &owner_hash,
                    &mut running_manifest,
                    &mut chunk_idx,
                    CHUNK_MEDIA_FILE,
                    &frame,
                )?;
                exported_media += 1;
            }
            let _ = exported_media;

            // 4. Authenticated EOF trailer proving completeness (rejects power-loss truncation!)
            let eof_digest = compute_sha256_hex(&running_manifest);
            let mut eof_payload = Vec::with_capacity(8 + 64);
            eof_payload.extend_from_slice(&chunk_idx.to_le_bytes());
            eof_payload.extend_from_slice(eof_digest.as_bytes());
            write_chunk(
                &mut writer,
                &cipher,
                &owner_hash,
                &mut running_manifest,
                &mut chunk_idx,
                CHUNK_EOF,
                &eof_payload,
            )?;

            writer
                .flush()
                .map_err(|e| format!("Error vaciando búfer de disco: {e}"))?;
            let inner = writer
                .into_inner()
                .map_err(|e| format!("Error cerrando archivo temporal: {e}"))?;
            inner
                .sync_all()
                .map_err(|e| format!("Error sincronizando archivo a disco: {e}"))?;
            let size = inner.metadata().map_or(0, |m| m.len());
            Ok(size)
        })();

        let archive_bytes = match write_result {
            Ok(sz) => sz,
            Err(err) => {
                let _ = fs::remove_file(&tmp_path);
                return Err(err);
            }
        };

        // Atomic swap into final destination path
        if dest_path.exists() {
            let _ = fs::remove_file(dest_path);
        }
        if let Err(err) = fs::rename(&tmp_path, dest_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("No se pudo finalizar el archivo de copia: {err}"));
        }

        Ok(BackupExportSummary {
            dest_path: dest_path.to_path_buf(),
            conversations: conversations.len(),
            messages: messages.len(),
            media_files: media_names.len(),
            archive_bytes,
        })
    }

    /// Validates, decrypts, and atomically merges an account-bound `.echobackup` file into this vault.
    ///
    /// **100% Crash-Safe 2-Phase Commit:**
    /// 1. Validates magic, owner account hash, every ChaCha20-Poly1305 chunk tag, and the `CHUNK_EOF`
    ///    integrity digest BEFORE touching `history.db` or `media/` (staging media in a temp dir).
    /// 2. Commits all messages in ONE atomic `BEGIN IMMEDIATE ... INSERT OR IGNORE ... COMMIT` transaction,
    ///    preserving exact original timestamps and never overwriting or duplicating live messages!
    ///
    /// # Errors
    ///
    /// Returns a clear error string on wrong account, corrupted/truncated file, or I/O error,
    /// leaving existing local history 100% intact.
    #[allow(clippy::too_many_lines)]
    pub fn import_encrypted_backup(
        &self,
        source_path: &Path,
        backup_secret_hex: &str,
    ) -> Result<BackupImportSummary, String> {
        let secret_bytes = decode_hex_32(backup_secret_hex)
            .ok_or_else(|| "Clave de copia de seguridad de la cuenta no disponible aún.".to_owned())?;

        let file = File::open(source_path)
            .map_err(|e| format!("No se pudo abrir el archivo de copia: {e}"))?;
        let mut reader = BufReader::new(file);

        // 1. Validate 76-byte header
        let mut header = [0_u8; 76];
        reader
            .read_exact(&mut header)
            .map_err(|_| "Archivo de copia inválido o incompleto.".to_owned())?;
        if &header[0..8] != BACKUP_MAGIC {
            return Err("El archivo seleccionado no es una copia válida de Echo Chat.".to_owned());
        }
        let version = u16::from_le_bytes([header[8], header[9]]);
        if version != BACKUP_VERSION {
            return Err(format!(
                "Versión de copia de seguridad no compatible (v{version})."
            ));
        }

        let mut file_owner_hash = [0_u8; 32];
        file_owner_hash.copy_from_slice(&header[10..42]);
        let expected_owner_hash = compute_owner_hash(&self.owner_user_id);
        if !constant_time_eq_32(&file_owner_hash, &expected_owner_hash) {
            return Err(
                "Esta copia de seguridad pertenece a otra cuenta de Echo Chat y no puede importarse aquí."
                    .to_owned(),
            );
        }

        let mut salt = [0_u8; 32];
        salt.copy_from_slice(&header[42..74]);
        let key = derive_backup_aead_key(&self.owner_user_id, &secret_bytes, &salt);
        let cipher = ChaCha20Poly1305::new((&key).into());

        // Phase 1: Stream-verify every chunk + stage extracted media into an isolated temp directory
        let staging_dir = self
            .vault_dir
            .join(format!("import_staging_{}", Uuid::now_v7().simple()));
        fs::create_dir_all(&staging_dir)
            .map_err(|e| format!("Error creando carpeta temporal de importación: {e}"))?;

        let mut staged_convs: Vec<VaultConversationRecord> = Vec::new();
        let mut staged_msgs: Vec<VaultMessageRecord> = Vec::new();
        let mut staged_media_names: Vec<String> = Vec::new();

        let phase1: Result<(), String> = (|| {
            let mut running_manifest = Vec::new();
            running_manifest.extend_from_slice(&header);
            let mut expected_chunk_idx = 0_u64;
            let mut saw_valid_eof = false;

            loop {
                let mut kind_buf = [0_u8; 1];
                match reader.read(&mut kind_buf) {
                    Ok(0) => break,
                    Ok(1) => {}
                    Ok(_) => return Err("Lectura inesperada del archivo de copia.".to_owned()),
                    Err(e) => return Err(format!("Error leyendo archivo de copia: {e}")),
                }
                let kind = kind_buf[0];

                let mut meta = [0_u8; 8 + 4 + 12];
                reader.read_exact(&mut meta).map_err(|_| {
                    "La copia está truncada o dañada (operación cancelada sin modificar tus datos)."
                        .to_owned()
                })?;

                let chunk_idx = u64::from_le_bytes([
                    meta[0], meta[1], meta[2], meta[3], meta[4], meta[5], meta[6], meta[7],
                ]);
                if chunk_idx != expected_chunk_idx {
                    return Err(
                        "Orden de bloques corrupto en la copia (operación cancelada).".to_owned(),
                    );
                }

                let ct_len = u32::from_le_bytes([meta[8], meta[9], meta[10], meta[11]]) as usize;
                if ct_len < 16 || ct_len > MAX_VAULT_MEDIA_BYTES + 1024 * 1024 {
                    return Err("Tamaño de bloque inválido en la copia de seguridad.".to_owned());
                }

                let nonce_bytes = &meta[12..24];
                let mut ct = vec![0_u8; ct_len];
                reader.read_exact(&mut ct).map_err(|_| {
                    "La copia está incompleta (posible corte durante la exportación).".to_owned()
                })?;

                let aad = build_chunk_aad(&file_owner_hash, chunk_idx, kind);
                let plain = cipher
                    .decrypt(
                        Nonce::from_slice(nonce_bytes),
                        Payload {
                            msg: &ct,
                            aad: &aad,
                        },
                    )
                    .map_err(|_| {
                        "No se pudo descifrar la copia: archivo alterado o cuenta incompatible."
                            .to_owned()
                    })?;

                if kind == CHUNK_EOF {
                    if plain.len() != 72 {
                        return Err("Marcador final de copia inválido.".to_owned());
                    }
                    let declared_count = u64::from_le_bytes([
                        plain[0], plain[1], plain[2], plain[3], plain[4], plain[5], plain[6],
                        plain[7],
                    ]);
                    let expected_eof_digest = compute_sha256_hex(&running_manifest);
                    if declared_count != expected_chunk_idx
                        || &plain[8..72] != expected_eof_digest.as_bytes()
                    {
                        return Err(
                            "Verificación de integridad final fallida (archivo incompleto)."
                                .to_owned(),
                        );
                    }
                    saw_valid_eof = true;
                    break;
                }

                let digest_hex = compute_sha256_hex(&plain);
                running_manifest.extend_from_slice(&chunk_idx.to_le_bytes());
                running_manifest.push(kind);
                running_manifest.extend_from_slice(digest_hex.as_bytes());
                expected_chunk_idx = expected_chunk_idx.saturating_add(1);

                match kind {
                    CHUNK_CONVERSATIONS => {
                        let list: Vec<VaultConversationRecord> = serde_json::from_slice(&plain)
                            .map_err(|_| "Metadatos de conversaciones corruptos en la copia.".to_owned())?;
                        staged_convs.extend(list);
                    }
                    CHUNK_MESSAGES_BATCH => {
                        let batch: Vec<VaultMessageRecord> = serde_json::from_slice(&plain)
                            .map_err(|_| "Lote de mensajes corrupto en la copia.".to_owned())?;
                        staged_msgs.extend(batch);
                    }
                    CHUNK_MEDIA_FILE => {
                        if plain.len() < 66 {
                            return Err("Bloque multimedia corrupto en la copia.".to_owned());
                        }
                        let name_len = u16::from_le_bytes([plain[0], plain[1]]) as usize;
                        if plain.len() < 66 + name_len {
                            return Err("Cabecera multimedia truncada en la copia.".to_owned());
                        }
                        let expected_sha = std::str::from_utf8(&plain[2..66])
                            .map_err(|_| "Hash multimedia inválido.".to_owned())?;
                        let raw_name = std::str::from_utf8(&plain[66..66 + name_len])
                            .map_err(|_| "Nombre multimedia inválido.".to_owned())?;
                        let safe_name = sanitize_vault_media_name(raw_name)
                            .ok_or_else(|| "Nombre de archivo inseguro en la copia.".to_owned())?;
                        let media_bytes = &plain[66 + name_len..];
                        if compute_sha256_hex(media_bytes) != expected_sha {
                            return Err(
                                "Integridad SHA-256 de archivo multimedia fallida.".to_owned(),
                            );
                        }
                        let dest_stage = staging_dir.join(&safe_name);
                        let mut f = File::create(&dest_stage).map_err(|e| {
                            format!("Error preparando archivo multimedia importado: {e}")
                        })?;
                        f.write_all(media_bytes)
                            .map_err(|e| format!("Error escribiendo multimedia temporal: {e}"))?;
                        f.sync_all()
                            .map_err(|e| format!("Error sincronizando multimedia temporal: {e}"))?;
                        staged_media_names.push(safe_name);
                    }
                    _ => {
                        return Err("Tipo de bloque desconocido en la copia de seguridad.".to_owned());
                    }
                }
            }

            if !saw_valid_eof {
                return Err(
                    "La copia de seguridad está incompleta (falta bloque de cierre verificado). Ningún dato fue modificado."
                        .to_owned(),
                );
            }
            Ok(())
        })();

        if let Err(err) = phase1 {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(err);
        }

        // Phase 2: Move verified media into `media/` (non-destructive) and commit ONE atomic SQLite tx!
        let mut imported_media = 0usize;
        for fname in &staged_media_names {
            let src = staging_dir.join(fname);
            let dst = self.media_dir.join(fname);
            if !dst.exists() {
                if fs::rename(&src, &dst).is_err() {
                    if fs::copy(&src, &dst).is_ok() {
                        imported_media += 1;
                    }
                } else {
                    imported_media += 1;
                }
            }
        }

        let commit_res: Result<(usize, usize), String> = (|| {
            let mut conn = self.open_conn()?;
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(|e| format!("Error iniciando transacción atómica de importación: {e}"))?;

            for c in &staged_convs {
                let _ = tx.execute(
                    "INSERT OR IGNORE INTO vault_conversations (id, titulo, descripcion, url_foto, id_propietario, ultima_actividad)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        &c.id,
                        &c.titulo,
                        &c.descripcion,
                        &c.url_foto,
                        &c.id_propietario,
                        &c.ultima_actividad,
                    ],
                );
            }

            let mut inserted = 0usize;
            let mut skipped = 0usize;
            for r in &staged_msgs {
                if r.id.trim().is_empty() || r.conversacion_id.trim().is_empty() {
                    continue;
                }
                let tags_json = serde_json::to_string(&r.etiquetas_cluster)
                    .unwrap_or_else(|_| "[]".to_owned());
                let ts_ms = if r.fecha_envio_ms > 0 {
                    r.fecha_envio_ms
                } else {
                    canonical_utc_millis(&r.fecha_envio)
                };
                let changed = tx
                    .execute(
                        "INSERT OR IGNORE INTO vault_messages (
                            id, conversacion_id, id_autor, autor_nombre, autor_id_publico,
                            contenido, fecha_envio, fecha_envio_ms,
                            id_mensaje_respondido, respuesta_autor_nombre, respuesta_contenido_preview,
                            id_tipo_mensaje, tipo_mensaje_nombre, etiquetas_json,
                            delivery_status, delivery_error_detail,
                            media_ref, media_local_name, media_sha256
                         ) VALUES (
                            ?1, ?2, ?3, ?4, ?5,
                            ?6, ?7, ?8,
                            ?9, ?10, ?11,
                            ?12, ?13, ?14,
                            ?15, ?16,
                            ?17, ?18, ?19
                         )",
                        params![
                            &r.id,
                            &r.conversacion_id,
                            &r.id_autor,
                            &r.autor_nombre,
                            &r.autor_id_publico,
                            &r.contenido,
                            &r.fecha_envio,
                            ts_ms,
                            &r.id_mensaje_respondido,
                            &r.respuesta_autor_nombre,
                            &r.respuesta_contenido_preview,
                            &r.id_tipo_mensaje,
                            &r.tipo_mensaje_nombre,
                            &tags_json,
                            &r.delivery_status,
                            &r.delivery_error_detail,
                            &r.media_ref,
                            &r.media_local_name,
                            &r.media_sha256,
                        ],
                    )
                    .map_err(|e| format!("Error fusionando mensaje importado: {e}"))?;
                if changed > 0 {
                    inserted += 1;
                } else {
                    skipped += 1;
                }
            }

            tx.commit()
                .map_err(|e| format!("Error confirmando importación atómica: {e}"))?;
            Ok((inserted, skipped))
        })();

        let _ = fs::remove_dir_all(&staging_dir);

        let (imported_messages, skipped_duplicates) = commit_res?;
        Ok(BackupImportSummary {
            imported_messages,
            skipped_duplicates,
            imported_media_files: imported_media,
        })
    }

    /// Queries a single message's delivery status by ID.
    #[must_use]
    pub fn get_message_delivery_status(&self, msg_id: &str) -> Option<LocalDeliveryStatus> {
        let conn = self.open_conn().ok()?;
        let pair: Option<(String, Option<String>)> = conn
            .query_row(
                "SELECT delivery_status, delivery_error_detail FROM vault_messages WHERE id = ?1",
                params![msg_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        pair.map(|(code, det)| LocalDeliveryStatus::from_db(&code, det))
    }
}

// =============================================================================
// END-TO-END ENCRYPTED HISTORY SYNC PROTOCOL (X25519 + ChaCha20-Poly1305)
// =============================================================================

/// Plaintext payload exchanged inside `WsPacket::HistorySyncPayload` (encrypted E2EE between donor & requester).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HistorySyncFrame {
    /// Donor -> Requester: compact catalog of all message IDs available in `conversacion_id`.
    Manifest {
        /// Ordered list of available message IDs.
        message_ids: Vec<String>,
    },
    /// Requester -> Donor: exact subset of message IDs missing from the requester's local vault
    /// (enables zero-waste seamless resume when Failover Donor #2/#3 takes over mid-transfer!).
    WantMessages {
        /// Missing message IDs requested.
        missing_ids: Vec<String>,
    },
    /// Donor -> Requester: batch of up to 20 historical messages (chronologically ordered).
    MessageBatch {
        /// Messages in this batch.
        messages: Vec<VaultMessageRecord>,
    },
    /// Donor -> Requester: one chunk of a referenced media file (image / voice note), verified by SHA-256.
    MediaChunk {
        /// Original attachment ref (`/api/v1/attachments/...`).
        media_ref: String,
        /// Safe original filename.
        file_name: String,
        /// Full-file SHA-256 hex digest.
        sha256: String,
        /// Zero-based chunk index.
        chunk_idx: u32,
        /// Total chunks for this file.
        total_chunks: u32,
        /// Hex-encoded chunk bytes.
        data_hex: String,
    },
    /// Donor -> Requester: signals all requested messages & media have been transmitted.
    Complete {
        /// Total messages sent by this donor.
        total_sent: usize,
    },
}

/// Ephemeral X25519 + ChaCha20-Poly1305 cipher session for 1-to-1 E2EE History Sync.
pub struct HistorySyncKeypair {
    secret: StaticSecret,
    /// 64-character hex public key transmitted in `HistorySyncRequest` / `HistorySyncAccept`.
    pub public_key_hex: String,
}

impl std::fmt::Debug for HistorySyncKeypair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HistorySyncKeypair")
            .field("public_key_hex", &self.public_key_hex)
            .finish()
    }
}

impl HistorySyncKeypair {
    /// Generates a fresh ephemeral X25519 keypair.
    #[must_use]
    pub fn generate() -> Self {
        let mut raw = [0_u8; 32];
        OsRng.fill_bytes(&mut raw);
        let secret = StaticSecret::from(raw);
        let public = PublicKey::from(&secret);
        Self {
            secret,
            public_key_hex: hex::encode(public.as_bytes()),
        }
    }

    /// Derives a shared 256-bit ChaCha20-Poly1305 cipher bound to `(request_id, peer_pubkey_hex)`.
    ///
    /// # Errors
    ///
    /// Returns an error if `peer_pubkey_hex` is not a valid 64-char hex X25519 public key.
    pub fn derive_cipher(
        &self,
        request_id: &str,
        peer_pubkey_hex: &str,
    ) -> Result<ChaCha20Poly1305, String> {
        let peer_bytes = decode_hex_32(peer_pubkey_hex)
            .ok_or_else(|| "Clave pública X25519 del par inválida.".to_owned())?;
        let peer_pk = PublicKey::from(peer_bytes);
        let shared = self.secret.diffie_hellman(&peer_pk);
        let mut material = Vec::with_capacity(64 + request_id.len());
        material.extend_from_slice(b"EchoChat::HistorySync::v1::");
        material.extend_from_slice(shared.as_bytes());
        material.extend_from_slice(request_id.as_bytes());
        let key_hex = compute_sha256_hex(&material);
        let key_bytes = decode_hex_32(&key_hex)
            .ok_or_else(|| "Error derivando clave de sincronización.".to_owned())?;
        Ok(ChaCha20Poly1305::new((&key_bytes).into()))
    }
}

/// Encrypts a [`HistorySyncFrame`] with ChaCha20-Poly1305 AEAD bound to `(request_id, conv_id, seq)`.
///
/// # Errors
///
/// Returns an error if serialization or encryption fails.
pub fn encrypt_history_sync_frame(
    cipher: &ChaCha20Poly1305,
    request_id: &str,
    conversacion_id: &str,
    seq: u64,
    frame: &HistorySyncFrame,
) -> Result<(String, String), String> {
    let plain = serde_json::to_vec(frame).map_err(|e| format!("Error serializando frame: {e}"))?;
    let mut nonce_bytes = [0_u8; 12];
    OsRng.fill_bytes(&mut nonce_bytes);
    let aad = format!("hsync:{request_id}:{conversacion_id}:{seq}");
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: &plain,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| "Error cifrando paquete de historial.".to_owned())?;
    Ok((hex::encode(nonce_bytes), hex::encode(ct)))
}

/// Decrypts and authenticates a [`HistorySyncFrame`] received over `WsPacket::HistorySyncPayload`.
///
/// # Errors
///
/// Returns an error if nonce/hex decoding, AEAD tag verification, or JSON decoding fails.
pub fn decrypt_history_sync_frame(
    cipher: &ChaCha20Poly1305,
    request_id: &str,
    conversacion_id: &str,
    seq: u64,
    nonce_hex: &str,
    ciphertext_hex: &str,
) -> Result<HistorySyncFrame, String> {
    let nonce_vec =
        hex::decode(nonce_hex).map_err(|_| "Nonce de sincronización inválido.".to_owned())?;
    if nonce_vec.len() != 12 {
        return Err("Longitud de nonce inválida.".to_owned());
    }
    let ct = hex::decode(ciphertext_hex)
        .map_err(|_| "Datos cifrados de sincronización inválidos.".to_owned())?;
    let aad = format!("hsync:{request_id}:{conversacion_id}:{seq}");
    let plain = cipher
        .decrypt(
            Nonce::from_slice(&nonce_vec),
            Payload {
                msg: &ct,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| "Fallo de autenticación E2EE en paquete de historial.".to_owned())?;
    serde_json::from_slice(&plain).map_err(|_| "Paquete de historial malformado.".to_owned())
}

// =============================================================================
// INTERNAL HELPERS
// =============================================================================

fn map_vault_msg_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<VaultMessageRecord> {
    let tags_json: String = row.get(13)?;
    let etiquetas_cluster: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
    Ok(VaultMessageRecord {
        id: row.get(0)?,
        conversacion_id: row.get(1)?,
        id_autor: row.get(2)?,
        autor_nombre: row.get(3)?,
        autor_id_publico: row.get(4)?,
        contenido: row.get(5)?,
        fecha_envio: row.get(6)?,
        fecha_envio_ms: row.get(7)?,
        id_mensaje_respondido: row.get(8)?,
        respuesta_autor_nombre: row.get(9)?,
        respuesta_contenido_preview: row.get(10)?,
        id_tipo_mensaje: row.get(11)?,
        tipo_mensaje_nombre: row.get(12)?,
        etiquetas_cluster,
        delivery_status: row.get(14)?,
        delivery_error_detail: row.get(15)?,
        media_ref: row.get(16)?,
        media_local_name: row.get(17)?,
        media_sha256: row.get(18)?,
    })
}

fn compute_owner_hash(owner_user_id: &str) -> [u8; 32] {
    let mut buf = Vec::with_capacity(32 + owner_user_id.len());
    buf.extend_from_slice(b"echo-bkp-owner:");
    buf.extend_from_slice(owner_user_id.as_bytes());
    let hex_str = compute_sha256_hex(&buf);
    decode_hex_32(&hex_str).unwrap_or([0_u8; 32])
}

fn derive_backup_aead_key(owner_user_id: &str, account_secret: &[u8; 32], salt: &[u8; 32]) -> [u8; 32] {
    // Iterative keyed SHA-256 strengthening (256 rounds) binding app domain pepper + server-held
    // per-account 256-bit secret + owner user ID + random per-file salt.
    let mut state = [0_u8; 32];
    let mut seed = Vec::with_capacity(128 + owner_user_id.len());
    seed.extend_from_slice(APP_BACKUP_DOMAIN_PEPPER);
    seed.extend_from_slice(account_secret);
    seed.extend_from_slice(owner_user_id.as_bytes());
    seed.extend_from_slice(salt);
    let init_hex = compute_sha256_hex(&seed);
    if let Some(b) = decode_hex_32(&init_hex) {
        state = b;
    }
    let mut round_buf = Vec::with_capacity(100);
    for round in 0_u32..256 {
        round_buf.clear();
        round_buf.extend_from_slice(&state);
        round_buf.extend_from_slice(account_secret);
        round_buf.extend_from_slice(salt);
        round_buf.extend_from_slice(&round.to_le_bytes());
        let h = compute_sha256_hex(&round_buf);
        if let Some(b) = decode_hex_32(&h) {
            state = b;
        }
    }
    state
}

fn build_chunk_aad(owner_hash: &[u8; 32], chunk_idx: u64, kind: u8) -> Vec<u8> {
    let mut aad = Vec::with_capacity(8 + 2 + 32 + 8 + 1);
    aad.extend_from_slice(BACKUP_MAGIC);
    aad.extend_from_slice(&BACKUP_VERSION.to_le_bytes());
    aad.extend_from_slice(owner_hash);
    aad.extend_from_slice(&chunk_idx.to_le_bytes());
    aad.push(kind);
    aad
}

fn decode_hex_32(hex_str: &str) -> Option<[u8; 32]> {
    let bytes = hex::decode(hex_str.trim()).ok()?;
    if bytes.len() != 32 {
        return None;
    }
    let mut out = [0_u8; 32];
    out.copy_from_slice(&bytes);
    Some(out)
}

fn constant_time_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0_u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn sanitize_vault_media_name(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw.len() > 96
        || raw.contains('/')
        || raw.contains('\\')
        || raw.contains("..")
        || raw.contains('\0')
    {
        return None;
    }
    if raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
    {
        Some(raw.to_owned())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_msg(id: &str, conv: &str, body: &str, ts: &str) -> VaultMessageRecord {
        VaultMessageRecord {
            id: id.to_owned(),
            conversacion_id: conv.to_owned(),
            id_autor: "u_alice".to_owned(),
            autor_nombre: "Alice".to_owned(),
            autor_id_publico: "alice".to_owned(),
            contenido: body.to_owned(),
            fecha_envio: ts.to_owned(),
            fecha_envio_ms: canonical_utc_millis(ts),
            id_mensaje_respondido: None,
            respuesta_autor_nombre: None,
            respuesta_contenido_preview: None,
            id_tipo_mensaje: "tipo_texto".to_owned(),
            tipo_mensaje_nombre: "Texto".to_owned(),
            etiquetas_cluster: Vec::new(),
            delivery_status: "delivered".to_owned(),
            delivery_error_detail: None,
            media_ref: None,
            media_local_name: None,
            media_sha256: None,
        }
    }

    #[test]
    fn backup_export_import_preserves_chronological_order_and_blocks_wrong_account_or_truncation() {
        let base = std::env::temp_dir().join(format!("echo_vault_test_{}", Uuid::now_v7().simple()));
        let dir_old = base.join("pc_old");
        let dir_new = base.join("pc_new");
        let dir_other = base.join("pc_other_user");
        let backup_file = base.join("alice_backup.echobackup");
        let secret_a = "11".repeat(32);
        let secret_b = "22".repeat(32);

        // 1. Old PC stores historical messages (10:00 and 14:30) + an image file and exports encrypted backup
        let v_old = LocalHistoryVault::open_at("usr_alice", dir_old).expect("open old");
        let (media_name, _, media_sha) = v_old
            .store_media_bytes("/api/v1/attachments/att_1.png", "photo.png", b"PNG_FAKE_BYTES_123456")
            .expect("store media");
        let mut m1 = sample_msg("msg_1", "conv_1", "Buenos días (10:00)", "2026-12-20 10:00:00");
        m1.media_ref = Some("/api/v1/attachments/att_1.png".to_owned());
        m1.media_local_name = Some(media_name.clone());
        m1.media_sha256 = Some(media_sha);
        let m2 = sample_msg("msg_2", "conv_1", "Comida (14:30)", "2026-12-20 14:30:00");
        v_old.upsert_messages_atomic(&[m1, m2]).expect("upsert old");

        let exp = v_old
            .export_encrypted_backup(&backup_file, &secret_a)
            .expect("export backup");
        assert_eq!(exp.messages, 2);
        assert_eq!(exp.media_files, 1);

        // 2. New PC signs in as usr_alice and receives a pending message from 18:00 BEFORE importing backup!
        let v_new = LocalHistoryVault::open_at("usr_alice", dir_new).expect("open new");
        let m3_pending = sample_msg("msg_3", "conv_1", "Llegó antes de importar (18:00)", "2026-12-20 18:00:00");
        v_new.upsert_messages_atomic(&[m3_pending]).expect("insert pending");

        // 3. Import backup -> MUST merge idempotently in EXACT chronological order (10:00, 14:30, 18:00)!
        let imp = v_new
            .import_encrypted_backup(&backup_file, &secret_a)
            .expect("import backup");
        assert_eq!(imp.imported_messages, 2);
        assert_eq!(imp.imported_media_files, 1);

        let loaded = v_new.load_conversation_messages("conv_1");
        assert_eq!(loaded.len(), 3);
        assert_eq!(loaded[0].id, "msg_1");
        assert_eq!(loaded[1].id, "msg_2");
        assert_eq!(loaded[2].id, "msg_3");
        assert!(v_new.media_dir().join(&media_name).exists());

        // Re-importing the exact same backup is 100% idempotent (0 duplicates!)
        let imp2 = v_new
            .import_encrypted_backup(&backup_file, &secret_a)
            .expect("reimport");
        assert_eq!(imp2.imported_messages, 0);
        assert_eq!(imp2.skipped_duplicates, 2);

        // 4. Different account MUST be rejected cleanly!
        let v_other = LocalHistoryVault::open_at("usr_bob", dir_other).expect("open bob");
        assert!(v_other.import_encrypted_backup(&backup_file, &secret_b).is_err());
        assert!(v_other.load_conversation_messages("conv_1").is_empty());

        // 5. Power-loss truncation simulation: cut last 40 bytes -> import MUST fail & leave existing DB intact!
        let raw_bkp = fs::read(&backup_file).expect("read bkp");
        let trunc_file = base.join("truncated.echobackup");
        fs::write(&trunc_file, &raw_bkp[..raw_bkp.len().saturating_sub(40)]).expect("write trunc");
        assert!(v_new.import_encrypted_backup(&trunc_file, &secret_a).is_err());
        assert_eq!(v_new.load_conversation_messages("conv_1").len(), 3);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn history_sync_e2ee_roundtrip_and_tamper_rejection() {
        let req_kp = HistorySyncKeypair::generate();
        let donor_kp = HistorySyncKeypair::generate();
        let c_req = req_kp
            .derive_cipher("sync_42", &donor_kp.public_key_hex)
            .expect("req cipher");
        let c_donor = donor_kp
            .derive_cipher("sync_42", &req_kp.public_key_hex)
            .expect("donor cipher");

        let frame = HistorySyncFrame::WantMessages {
            missing_ids: vec!["msg_1".to_owned(), "msg_2".to_owned()],
        };
        let (nonce, ct) =
            encrypt_history_sync_frame(&c_req, "sync_42", "conv_grp", 7, &frame).expect("enc");
        let dec =
            decrypt_history_sync_frame(&c_donor, "sync_42", "conv_grp", 7, &nonce, &ct).expect("dec");
        assert!(matches!(
            dec,
            HistorySyncFrame::WantMessages { missing_ids } if missing_ids.len() == 2
        ));
        // Wrong sequence number (replay/reorder) MUST fail AEAD verification!
        assert!(
            decrypt_history_sync_frame(&c_donor, "sync_42", "conv_grp", 8, &nonce, &ct).is_err()
        );
    }
}
