//! Core SQLite repository (`./echo_chat.db`) for `ESTADOS`, `USUARIOS`, `CONVERSACION`,
//! `PARTICIPANTES`, `PERMISOS_GRUPO`, `ROLES`, `TIPO_MENSAJE`, and `MENSAJES` (with `FTS5`).
//!
//! Enforces the strict Multi-Administrator & Owner Group Permission Matrix.

use std::path::{Path, PathBuf};

use chrono::{Local, TimeZone};
use echo_domain::error::{DomainError, DomainResult};
use echo_domain::message::extract_cluster_tags;
use rusqlite::{params, Connection};
use tracing::info;
use uuid::Uuid;

use crate::models::{
    ConversacionSummary, EstadoRecord, MensajeDetail, ParticipanteDetail, RolGrupoNivel,
    UsuarioRecord,
};
use crate::schema::{DEFAULT_DATABASE_PATH, MER_SCHEMA_DDL};
use crate::seed::{seed_if_empty, LOCAL_USER_ID};

/// Persistent SQLite adapter backed by `./echo_chat.db` in `WAL` mode with `FOREIGN KEYS` enforced.
#[derive(Debug, Clone)]
pub struct EchoSqliteDatabase {
    db_path: PathBuf,
}

impl Default for EchoSqliteDatabase {
    fn default() -> Self {
        Self {
            db_path: PathBuf::from(DEFAULT_DATABASE_PATH),
        }
    }
}

impl EchoSqliteDatabase {
    /// Connects to `./echo_chat.db` (or a custom path), configures `WAL` mode and `foreign_keys = ON`,
    /// runs the MER schema migration, and seeds initial data if empty.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::AdapterFailure`] if opening, migrating, or seeding SQLite fails.
    pub fn initialize(path: impl AsRef<Path>) -> DomainResult<Self> {
        let db_path = path.as_ref().to_path_buf();
        let db = Self { db_path };
        let conn = db.open_connection()?;
        conn.execute_batch(MER_SCHEMA_DDL)
            .map_err(|e| sqlite_err("failed to run MER DDL migration", &e))?;
        seed_if_empty(&conn).map_err(|e| sqlite_err("failed to seed initial MER records", &e))?;

        // Ensure 'medios' and 'documento' exist in TIPO_MENSAJE for existing DB files
        let _ = conn.execute_batch(
            "INSERT OR IGNORE INTO TIPO_MENSAJE (id, nombre, descripcion) VALUES
                ('medios', 'Imagen / Medios', 'Imagen adjunta o pegada desde portapapeles'),
                ('documento', 'Documento', 'Archivo o documento adjunto desde el PC');",
        );

        migrate_legacy_timestamps_and_read_state(&conn)
            .map_err(|e| sqlite_err("failed to migrate legacy timestamps and read pointers", &e))?;

        info!(
            path = %db.db_path.display(),
            "Initialized SQLite WAL database with MER tables"
        );
        Ok(db)
    }

    /// Opens a configured connection with `PRAGMA foreign_keys = ON` and `PRAGMA journal_mode = WAL`.
    pub(crate) fn open_connection(&self) -> DomainResult<Connection> {
        let conn = Connection::open(&self.db_path)
            .map_err(|e| sqlite_err("failed to open ./echo_chat.db", &e))?;
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")
            .map_err(|e| sqlite_err("failed to set SQLite PRAGMAs", &e))?;
        Ok(conn)
    }

    /// Fetches a single user profile from `USUARIOS` joined with `ESTADOS`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the user does not exist or the query fails.
    pub fn get_usuario(&self, user_id: &str) -> DomainResult<UsuarioRecord> {
        let conn = self.open_connection()?;
        conn.query_row(
            "SELECT u.id, u.nombre, u.correo, u.fecha_creacion, u.descripcion,
                    u.estado, e.nombre, u.url_foto_perfil, u.id_publico, u.ultima_conexion
               FROM USUARIOS u
               JOIN ESTADOS e ON e.id = u.estado
              WHERE u.id = ?1",
            params![user_id],
            map_usuario_row,
        )
        .map_err(|e| sqlite_err("failed to query USUARIOS record", &e))
    }

    /// Lists all available status definitions from `ESTADOS`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the query fails.
    pub fn list_estados(&self) -> DomainResult<Vec<EstadoRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare("SELECT id, nombre, descripcion FROM ESTADOS ORDER BY rowid ASC")
            .map_err(|e| sqlite_err("failed to prepare ESTADOS query", &e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(EstadoRecord {
                    id: row.get(0)?,
                    nombre: row.get(1)?,
                    descripcion: row.get(2)?,
                })
            })
            .map_err(|e| sqlite_err("failed to map ESTADOS rows", &e))?;

        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| sqlite_err("failed to collect ESTADOS", &e))
    }

    /// Updates a user's active status (`USUARIOS.estado`) referencing `ESTADOS(id)`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the foreign key or update fails.
    pub fn update_usuario_estado(&self, user_id: &str, estado_id: &str) -> DomainResult<()> {
        let conn = self.open_connection()?;
        conn.execute(
            "UPDATE USUARIOS SET estado = ?1, ultima_conexion = 'Ahora mismo' WHERE id = ?2",
            params![estado_id, user_id],
        )
        .map_err(|e| sqlite_err("failed to update USUARIOS.estado", &e))?;
        Ok(())
    }

    /// Updates all editable profile attributes of a user in `USUARIOS`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if required fields are empty or the SQLite update fails.
    #[allow(clippy::too_many_arguments)]
    pub fn update_usuario_perfil(
        &self,
        user_id: &str,
        nombre: &str,
        id_publico: &str,
        correo: &str,
        descripcion: &str,
        estado_id: &str,
        url_foto_perfil: &str,
    ) -> DomainResult<()> {
        let clean_name = nombre.trim();
        let clean_handle = id_publico.trim().trim_start_matches('@').to_lowercase();
        let clean_mail = correo.trim();
        if clean_name.is_empty() || clean_handle.is_empty() || clean_mail.is_empty() {
            return Err(DomainError::InvalidMessageContent {
                reason: "nombre, @id_publico y correo no pueden estar vacíos".to_owned(),
            });
        }

        let conn = self.open_connection()?;
        conn.execute(
            "UPDATE USUARIOS
                SET nombre = ?1,
                    id_publico = ?2,
                    correo = ?3,
                    descripcion = ?4,
                    estado = ?5,
                    url_foto_perfil = ?6,
                    ultima_conexion = 'Ahora mismo'
              WHERE id = ?7",
            params![
                clean_name,
                clean_handle,
                clean_mail,
                descripcion.trim(),
                estado_id,
                url_foto_perfil.trim(),
                user_id
            ],
        )
        .map_err(|e| sqlite_err("failed to update USUARIOS profile", &e))?;
        Ok(())
    }

    /// Looks up a user profile in `USUARIOS` by `@id_publico`, `id`, or `nombre`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if no matching user is found.
    pub fn get_usuario_por_handle(&self, handle_or_id: &str) -> DomainResult<UsuarioRecord> {
        let clean = handle_or_id.trim().trim_start_matches('@').to_lowercase();
        let conn = self.open_connection()?;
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
        .map_err(|e| sqlite_err("failed to query USUARIOS by handle", &e))
    }

    /// Lists all registered users in `USUARIOS` joined with `ESTADOS`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the query fails.
    pub fn list_todos_usuarios(&self) -> DomainResult<Vec<UsuarioRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT u.id, u.nombre, u.correo, u.fecha_creacion, u.descripcion,
                        u.estado, e.nombre, u.url_foto_perfil, u.id_publico, u.ultima_conexion
                   FROM USUARIOS u
                   JOIN ESTADOS e ON e.id = u.estado
                  ORDER BY u.nombre ASC",
            )
            .map_err(|e| sqlite_err("failed to prepare list_todos_usuarios query", &e))?;
        let rows = stmt
            .query_map([], map_usuario_row)
            .map_err(|e| sqlite_err("failed to map list_todos_usuarios rows", &e))?;

        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| sqlite_err("failed to collect list_todos_usuarios", &e))
    }

    /// Lists all conversations in `CONVERSACION` where `user_id` is in `PARTICIPANTES`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the SQL query fails.
    pub fn list_conversaciones_for_user(
        &self,
        user_id: &str,
    ) -> DomainResult<Vec<ConversacionSummary>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT c.id,
                        c.fecha_creacion,
                        COALESCE(c.nombre, 'Conversación Directa') AS titulo,
                        c.url_foto,
                        c.id_propietario,
                        c.descripcion,
                        (SELECT COUNT(*) FROM PARTICIPANTES p2 WHERE p2.id_conversacion = c.id) AS total_p,
                        (SELECT m.contenido FROM MENSAJES m WHERE m.id_conversacion = c.id ORDER BY m.rowid DESC LIMIT 1),
                        (SELECT m.fecha_envio FROM MENSAJES m WHERE m.id_conversacion = c.id ORDER BY m.rowid DESC LIMIT 1) AS last_ts,
                        COALESCE(
                            (SELECT u.estado FROM PARTICIPANTES p3
                               JOIN USUARIOS u ON u.id = p3.id_usuario
                              WHERE p3.id_conversacion = c.id AND p3.id_usuario != ?1
                              LIMIT 1),
                            'est_online'
                        ) AS peer_estado,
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
            .map_err(|e| sqlite_err("failed to prepare CONVERSACION query", &e))?;

        let rows = stmt
            .query_map(params![user_id], |row| {
                let count_i64: i64 = row.get(6)?;
                let total_participantes = usize::try_from(count_i64).unwrap_or(1);
                let unread_i64: i64 = row.get(10)?;
                let mensajes_no_leidos = usize::try_from(unread_i64).unwrap_or(0);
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
                Ok(ConversacionSummary {
                    id: row.get(0)?,
                    fecha_creacion: row.get(1)?,
                    titulo: row.get(2)?,
                    url_foto: row.get(3)?,
                    id_propietario: row.get(4)?,
                    descripcion: row.get(5)?,
                    total_participantes,
                    ultimo_mensaje_preview: clean_preview,
                    ultima_actividad: row.get(8)?,
                    estado_id: row.get(9)?,
                    mensajes_no_leidos,
                })
            })
            .map_err(|e| sqlite_err("failed to map CONVERSACION rows", &e))?;

        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| sqlite_err("failed to collect CONVERSACION rows", &e))
    }

    /// Creates a new group or direct `CONVERSACION`, registers `PARTICIPANTES`, and assigns `PERMISOS_GRUPO`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the transaction fails.
    pub fn create_conversacion(
        &self,
        nombre: &str,
        descripcion: &str,
        owner_id: Option<&str>,
        participant_ids: &[String],
    ) -> DomainResult<String> {
        let trimmed = nombre.trim();
        if trimmed.is_empty() {
            return Err(DomainError::InvalidMessageContent {
                reason: "el nombre de la conversación no puede estar vacío".to_owned(),
            });
        }

        let conv_id = format!("conv_{}", Uuid::now_v7().simple());
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction()
            .map_err(|e| sqlite_err("failed to begin CONVERSACION transaction", &e))?;

        tx.execute(
            "INSERT INTO CONVERSACION (id, fecha_creacion, nombre, url_foto, id_propietario, descripcion)
             VALUES (?1, ?2, ?3, '#6366F1', ?4, ?5)",
            params![conv_id, now_str, trimmed, owner_id, descripcion.trim()],
        )
        .map_err(|e| sqlite_err("failed to insert CONVERSACION", &e))?;

        for uid in participant_ids {
            tx.execute(
                "INSERT OR IGNORE INTO PARTICIPANTES (id_conversacion, id_usuario, fecha_union, id_ultimo_mensaje_leido)
                 VALUES (?1, ?2, ?3, NULL)",
                params![conv_id, uid, now_str],
            )
            .map_err(|e| sqlite_err("failed to insert PARTICIPANTES", &e))?;

            let rol = if Some(uid.as_str()) == owner_id {
                "rol_owner"
            } else {
                "rol_member"
            };
            tx.execute(
                "INSERT OR IGNORE INTO PERMISOS_GRUPO (id_rol, id_usuario, id_conversacion)
                 VALUES (?1, ?2, ?3)",
                params![rol, uid, conv_id],
            )
            .map_err(|e| sqlite_err("failed to insert PERMISOS_GRUPO", &e))?;
        }

        tx.commit()
            .map_err(|e| sqlite_err("failed to commit CONVERSACION", &e))?;
        Ok(conv_id)
    }

    /// Lists all `PARTICIPANTES` and their `ROLES` (`PERMISOS_GRUPO`) for a conversation.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the query fails.
    pub fn list_participantes(&self, conversacion_id: &str) -> DomainResult<Vec<ParticipanteDetail>> {
        let conn = self.open_connection()?;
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
                  ORDER BY CASE
                      WHEN c.id_propietario = u.id THEN 0
                      ELSE 1
                  END ASC, u.nombre ASC",
            )
            .map_err(|e| sqlite_err("failed to prepare PARTICIPANTES query", &e))?;

        let rows = stmt
            .query_map(params![conversacion_id], |row| {
                let usuario = map_usuario_row(row)?;
                Ok(ParticipanteDetail {
                    usuario,
                    fecha_union: row.get(10)?,
                    id_ultimo_mensaje_leido: row.get(11)?,
                    rol_id: row.get(12)?,
                    rol_nombre: row.get(13)?,
                })
            })
            .map_err(|e| sqlite_err("failed to map PARTICIPANTES rows", &e))?;

        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| sqlite_err("failed to collect PARTICIPANTES", &e))
    }

    /// Resolves the permission tier ([`RolGrupoNivel`]) of `user_id` inside `conversacion_id`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the conversation does not exist.
    pub fn get_rol_usuario_en_grupo(
        &self,
        conversacion_id: &str,
        user_id: &str,
    ) -> DomainResult<RolGrupoNivel> {
        let conn = self.open_connection()?;
        let owner_opt: Option<String> = conn
            .query_row(
                "SELECT id_propietario FROM CONVERSACION WHERE id = ?1",
                params![conversacion_id],
                |r| r.get(0),
            )
            .map_err(|e| sqlite_err("failed to query CONVERSACION.id_propietario", &e))?;

        if owner_opt.as_deref() == Some(user_id) {
            return Ok(RolGrupoNivel::Propietario);
        }

        let rol_id: String = conn
            .query_row(
                "SELECT id_rol FROM PERMISOS_GRUPO WHERE id_conversacion = ?1 AND id_usuario = ?2 LIMIT 1",
                params![conversacion_id, user_id],
                |r| r.get(0),
            )
            .unwrap_or_else(|_| "rol_member".to_owned());

        Ok(RolGrupoNivel::from_rol_id(&rol_id))
    }

    /// Updates a group's mutable properties (`nombre`, `descripcion`, `url_foto`) in `CONVERSACION`.
    /// Strictly allowed ONLY for `Propietario` and `Admin`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if `actor_id` is only a `Miembro` or `nombre` is empty.
    pub fn update_conversacion_props_autorizado(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        nombre: &str,
        descripcion: &str,
        url_foto: &str,
    ) -> DomainResult<()> {
        let actor_rol = self.get_rol_usuario_en_grupo(conversacion_id, actor_id)?;
        if !actor_rol.can_edit_group_properties() {
            return Err(DomainError::InvalidMessageContent {
                reason: "solo el propietario o los administradores pueden editar el grupo"
                    .to_owned(),
            });
        }
        let trimmed = nombre.trim();
        if trimmed.is_empty() {
            return Err(DomainError::InvalidMessageContent {
                reason: "el nombre del grupo no puede estar vacío".to_owned(),
            });
        }
        let conn = self.open_connection()?;
        conn.execute(
            "UPDATE CONVERSACION SET nombre = ?1, descripcion = ?2, url_foto = ?3 WHERE id = ?4",
            params![trimmed, descripcion.trim(), url_foto.trim(), conversacion_id],
        )
        .map_err(|e| sqlite_err("failed to update CONVERSACION properties", &e))?;
        Ok(())
    }

    /// Legacy compatibility wrapper for updating group name and description.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the update fails.
    pub fn update_conversacion_info(
        &self,
        conversacion_id: &str,
        nombre: &str,
        descripcion: &str,
    ) -> DomainResult<()> {
        let trimmed = nombre.trim();
        if trimmed.is_empty() {
            return Err(DomainError::InvalidMessageContent {
                reason: "el nombre del grupo no puede estar vacío".to_owned(),
            });
        }
        let conn = self.open_connection()?;
        conn.execute(
            "UPDATE CONVERSACION SET nombre = ?1, descripcion = ?2 WHERE id = ?3",
            params![trimmed, descripcion.trim(), conversacion_id],
        )
        .map_err(|e| sqlite_err("failed to update CONVERSACION info", &e))?;
        Ok(())
    }

    /// Adds a user to an existing group with `rol_member`, strictly validating that `actor_id` is `Propietario` or `Admin`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if `actor_id` is not `Propietario` or `Admin`.
    pub fn agregar_participante_autorizado(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        new_user_id: &str,
    ) -> DomainResult<()> {
        let actor_rol = self.get_rol_usuario_en_grupo(conversacion_id, actor_id)?;
        if !actor_rol.can_add_participants() {
            return Err(DomainError::InvalidMessageContent {
                reason: "solo el propietario o un administrador pueden añadir miembros".to_owned(),
            });
        }
        self.agregar_participante_grupo(conversacion_id, new_user_id, "rol_member")
    }

    /// Adds a user to an existing group in `PARTICIPANTES` and `PERMISOS_GRUPO`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the SQLite insert fails.
    pub fn agregar_participante_grupo(
        &self,
        conversacion_id: &str,
        user_id: &str,
        rol_id: &str,
    ) -> DomainResult<()> {
        let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction()
            .map_err(|e| sqlite_err("failed to begin agregar_participante_grupo tx", &e))?;

        tx.execute(
            "INSERT OR IGNORE INTO PARTICIPANTES (id_conversacion, id_usuario, fecha_union, id_ultimo_mensaje_leido)
             VALUES (?1, ?2, ?3, NULL)",
            params![conversacion_id, user_id, now_str],
        )
        .map_err(|e| sqlite_err("failed to insert PARTICIPANTES", &e))?;

        tx.execute(
            "DELETE FROM PERMISOS_GRUPO WHERE id_conversacion = ?1 AND id_usuario = ?2",
            params![conversacion_id, user_id],
        )
        .map_err(|e| sqlite_err("failed to clear old PERMISOS_GRUPO", &e))?;

        tx.execute(
            "INSERT INTO PERMISOS_GRUPO (id_rol, id_usuario, id_conversacion)
             VALUES (?1, ?2, ?3)",
            params![rol_id, user_id, conversacion_id],
        )
        .map_err(|e| sqlite_err("failed to insert PERMISOS_GRUPO", &e))?;

        tx.commit()
            .map_err(|e| sqlite_err("failed to commit agregar_participante_grupo", &e))?;
        Ok(())
    }

    /// Expels (`kicks`) a member from a group, strictly enforcing the hierarchy:
    /// - `Propietario` can expel any `Admin` or `Miembro` (except self).
    /// - `Admin` can expel ONLY `Miembro` (never `Propietario` or another `Admin`).
    /// - `Miembro` cannot expel anyone.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if `actor_id` lacks permission over `target_user_id`.
    pub fn expulsar_participante_autorizado(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        target_user_id: &str,
    ) -> DomainResult<()> {
        let actor_rol = self.get_rol_usuario_en_grupo(conversacion_id, actor_id)?;
        let target_rol = self.get_rol_usuario_en_grupo(conversacion_id, target_user_id)?;
        if !actor_rol.can_expel(target_rol, actor_id == target_user_id) {
            return Err(DomainError::InvalidMessageContent {
                reason: "no tienes rango suficiente para expulsar a este participante".to_owned(),
            });
        }
        self.expulsar_participante_grupo(conversacion_id, target_user_id)
    }

    /// Expels (`kicks`) a member from a group by removing them from `PERMISOS_GRUPO` and `PARTICIPANTES`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the SQLite transaction fails.
    pub fn expulsar_participante_grupo(
        &self,
        conversacion_id: &str,
        target_user_id: &str,
    ) -> DomainResult<()> {
        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction()
            .map_err(|e| sqlite_err("failed to begin expulsar_participante_grupo tx", &e))?;

        tx.execute(
            "DELETE FROM PERMISOS_GRUPO WHERE id_conversacion = ?1 AND id_usuario = ?2",
            params![conversacion_id, target_user_id],
        )
        .map_err(|e| sqlite_err("failed to delete member from PERMISOS_GRUPO", &e))?;

        tx.execute(
            "DELETE FROM PARTICIPANTES WHERE id_conversacion = ?1 AND id_usuario = ?2",
            params![conversacion_id, target_user_id],
        )
        .map_err(|e| sqlite_err("failed to delete member from PARTICIPANTES", &e))?;

        tx.commit()
            .map_err(|e| sqlite_err("failed to commit expulsar_participante_grupo", &e))?;
        Ok(())
    }

    /// Promotes or demotes a participant in `PERMISOS_GRUPO` enforcing multi-admin rules:
    /// - `Propietario` and `Admin` can promote any `Miembro` to `rol_admin`.
    /// - Only `Propietario` can demote an `Admin` back to `rol_member`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if `actor_id` lacks permission.
    pub fn cambiar_rol_participante_autorizado(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        target_user_id: &str,
        nuevo_rol_id: &str,
    ) -> DomainResult<()> {
        let actor_rol = self.get_rol_usuario_en_grupo(conversacion_id, actor_id)?;
        let target_rol = self.get_rol_usuario_en_grupo(conversacion_id, target_user_id)?;
        let desired = RolGrupoNivel::from_rol_id(nuevo_rol_id);

        let allowed = match desired {
            RolGrupoNivel::Admin => actor_rol.can_promote_to_admin(target_rol),
            RolGrupoNivel::Miembro => actor_rol.can_demote_admin(target_rol),
            RolGrupoNivel::Propietario => false,
        };

        if !allowed {
            return Err(DomainError::InvalidMessageContent {
                reason: "operación de cambio de rol no permitida por la jerarquía del grupo"
                    .to_owned(),
            });
        }

        self.cambiar_rol_participante(conversacion_id, target_user_id, nuevo_rol_id)
    }

    /// Changes a participant's role in `PERMISOS_GRUPO` (`rol_owner`, `rol_admin`, `rol_audio`, `rol_member`).
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the update fails.
    pub fn cambiar_rol_participante(
        &self,
        conversacion_id: &str,
        user_id: &str,
        nuevo_rol_id: &str,
    ) -> DomainResult<()> {
        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction()
            .map_err(|e| sqlite_err("failed to begin cambiar_rol_participante tx", &e))?;

        tx.execute(
            "DELETE FROM PERMISOS_GRUPO WHERE id_conversacion = ?1 AND id_usuario = ?2",
            params![conversacion_id, user_id],
        )
        .map_err(|e| sqlite_err("failed to delete old PERMISOS_GRUPO", &e))?;

        tx.execute(
            "INSERT INTO PERMISOS_GRUPO (id_rol, id_usuario, id_conversacion)
             VALUES (?1, ?2, ?3)",
            params![nuevo_rol_id, user_id, conversacion_id],
        )
        .map_err(|e| sqlite_err("failed to insert new PERMISOS_GRUPO", &e))?;

        tx.commit()
            .map_err(|e| sqlite_err("failed to commit cambiar_rol_participante", &e))?;
        Ok(())
    }

    /// Transfers group ownership (`CONVERSACION.id_propietario` and `rol_owner`) from `actor_id`
    /// to `new_owner_id`. Strictly allowed ONLY for the current `Propietario`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if `actor_id` is not the current `Propietario`.
    pub fn transferir_propiedad_grupo(
        &self,
        actor_id: &str,
        conversacion_id: &str,
        new_owner_id: &str,
    ) -> DomainResult<()> {
        let actor_rol = self.get_rol_usuario_en_grupo(conversacion_id, actor_id)?;
        if !actor_rol.can_transfer_ownership(actor_id == new_owner_id) {
            return Err(DomainError::InvalidMessageContent {
                reason: "solo el propietario actual puede transferir la propiedad del grupo"
                    .to_owned(),
            });
        }

        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction()
            .map_err(|e| sqlite_err("failed to begin transferir_propiedad_grupo tx", &e))?;

        tx.execute(
            "UPDATE CONVERSACION SET id_propietario = ?1 WHERE id = ?2",
            params![new_owner_id, conversacion_id],
        )
        .map_err(|e| sqlite_err("failed to update CONVERSACION.id_propietario", &e))?;

        tx.execute(
            "DELETE FROM PERMISOS_GRUPO WHERE id_conversacion = ?1 AND id_usuario IN (?2, ?3)",
            params![conversacion_id, actor_id, new_owner_id],
        )
        .map_err(|e| sqlite_err("failed to clear roles during ownership transfer", &e))?;

        tx.execute(
            "INSERT INTO PERMISOS_GRUPO (id_rol, id_usuario, id_conversacion) VALUES
                ('rol_admin', ?1, ?3),
                ('rol_owner', ?2, ?3)",
            params![actor_id, new_owner_id, conversacion_id],
        )
        .map_err(|e| sqlite_err("failed to assign new owner and admin roles", &e))?;

        tx.commit()
            .map_err(|e| sqlite_err("failed to commit transferir_propiedad_grupo", &e))?;
        Ok(())
    }

    /// Permanently deletes an entire group (`PERMISOS_GRUPO`, `PARTICIPANTES`, `MENSAJES`, `CONVERSACION`).
    /// Strictly allowed ONLY for the group `Propietario`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if `actor_id` is not the `Propietario`.
    pub fn eliminar_grupo_completo(
        &self,
        actor_id: &str,
        conversacion_id: &str,
    ) -> DomainResult<()> {
        let actor_rol = self.get_rol_usuario_en_grupo(conversacion_id, actor_id)?;
        if !actor_rol.can_delete_group() {
            return Err(DomainError::InvalidMessageContent {
                reason: "solo el propietario puede eliminar el grupo para todos".to_owned(),
            });
        }

        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction()
            .map_err(|e| sqlite_err("failed to begin eliminar_grupo_completo tx", &e))?;

        tx.execute(
            "UPDATE PARTICIPANTES SET id_ultimo_mensaje_leido = NULL WHERE id_conversacion = ?1",
            params![conversacion_id],
        )
        .map_err(|e| sqlite_err("failed to clear PARTICIPANTES read pointers", &e))?;

        tx.execute(
            "UPDATE MENSAJES SET id_mensaje_respondido = NULL WHERE id_conversacion = ?1",
            params![conversacion_id],
        )
        .map_err(|e| sqlite_err("failed to clear MENSAJES reply pointers", &e))?;

        tx.execute(
            "DELETE FROM PERMISOS_GRUPO WHERE id_conversacion = ?1",
            params![conversacion_id],
        )
        .map_err(|e| sqlite_err("failed to delete PERMISOS_GRUPO", &e))?;

        tx.execute(
            "DELETE FROM PARTICIPANTES WHERE id_conversacion = ?1",
            params![conversacion_id],
        )
        .map_err(|e| sqlite_err("failed to delete PARTICIPANTES", &e))?;

        tx.execute(
            "DELETE FROM MENSAJES WHERE id_conversacion = ?1",
            params![conversacion_id],
        )
        .map_err(|e| sqlite_err("failed to delete MENSAJES", &e))?;

        tx.execute(
            "DELETE FROM CONVERSACION WHERE id = ?1",
            params![conversacion_id],
        )
        .map_err(|e| sqlite_err("failed to delete CONVERSACION", &e))?;

        tx.commit()
            .map_err(|e| sqlite_err("failed to commit eliminar_grupo_completo", &e))?;
        Ok(())
    }

    /// Removes `user_id` from a conversation (`Salir del Grupo`).
    /// If `user_id` was the `Propietario`, transfers ownership automatically to the oldest `Admin`
    /// (or oldest `Miembro` if no admins remain). If no participants remain, deletes the group.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the SQLite transaction fails.
    pub fn salir_de_conversacion(&self, conversacion_id: &str, user_id: &str) -> DomainResult<()> {
        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction()
            .map_err(|e| sqlite_err("failed to begin salir_de_conversacion tx", &e))?;

        tx.execute(
            "DELETE FROM PERMISOS_GRUPO WHERE id_conversacion = ?1 AND id_usuario = ?2",
            params![conversacion_id, user_id],
        )
        .map_err(|e| sqlite_err("failed to remove user from PERMISOS_GRUPO", &e))?;

        tx.execute(
            "DELETE FROM PARTICIPANTES WHERE id_conversacion = ?1 AND id_usuario = ?2",
            params![conversacion_id, user_id],
        )
        .map_err(|e| sqlite_err("failed to remove user from PARTICIPANTES", &e))?;

        let current_owner: Option<String> = tx
            .query_row(
                "SELECT id_propietario FROM CONVERSACION WHERE id = ?1",
                params![conversacion_id],
                |r| r.get(0),
            )
            .ok()
            .flatten();

        // Prefer oldest remaining Admin first, then oldest remaining Member
        let next_member: Option<String> = tx
            .query_row(
                "SELECT p.id_usuario
                   FROM PARTICIPANTES p
                   LEFT JOIN PERMISOS_GRUPO pg
                     ON pg.id_conversacion = p.id_conversacion AND pg.id_usuario = p.id_usuario
                  WHERE p.id_conversacion = ?1
                  ORDER BY CASE WHEN pg.id_rol = 'rol_admin' THEN 0 ELSE 1 END ASC,
                           p.fecha_union ASC
                  LIMIT 1",
                params![conversacion_id],
                |r| r.get(0),
            )
            .ok();

        if let Some(successor_id) = next_member {
            if current_owner.as_deref() == Some(user_id) {
                tx.execute(
                    "UPDATE CONVERSACION SET id_propietario = ?1 WHERE id = ?2",
                    params![successor_id, conversacion_id],
                )
                .map_err(|e| sqlite_err("failed to transfer CONVERSACION ownership", &e))?;

                tx.execute(
                    "DELETE FROM PERMISOS_GRUPO WHERE id_conversacion = ?1 AND id_usuario = ?2",
                    params![conversacion_id, successor_id],
                )
                .map_err(|e| sqlite_err("failed to clear successor old role", &e))?;

                tx.execute(
                    "INSERT INTO PERMISOS_GRUPO (id_rol, id_usuario, id_conversacion)
                     VALUES ('rol_owner', ?1, ?2)",
                    params![successor_id, conversacion_id],
                )
                .map_err(|e| sqlite_err("failed to assign rol_owner to successor", &e))?;
            }
        } else {
            // No participants remain: clean up the entire conversation
            tx.execute(
                "UPDATE MENSAJES SET id_mensaje_respondido = NULL WHERE id_conversacion = ?1",
                params![conversacion_id],
            )
            .map_err(|e| sqlite_err("failed to unlink replies", &e))?;
            tx.execute(
                "DELETE FROM PERMISOS_GRUPO WHERE id_conversacion = ?1",
                params![conversacion_id],
            )
            .map_err(|e| sqlite_err("failed to clean PERMISOS_GRUPO", &e))?;
            tx.execute(
                "DELETE FROM MENSAJES WHERE id_conversacion = ?1",
                params![conversacion_id],
            )
            .map_err(|e| sqlite_err("failed to clean MENSAJES", &e))?;
            tx.execute(
                "DELETE FROM CONVERSACION WHERE id = ?1",
                params![conversacion_id],
            )
            .map_err(|e| sqlite_err("failed to delete empty CONVERSACION", &e))?;
        }

        tx.commit()
            .map_err(|e| sqlite_err("failed to commit salir_de_conversacion", &e))?;
        Ok(())
    }

    /// Marks a conversation as read by updating `PARTICIPANTES.id_ultimo_mensaje_leido`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the update fails.
    pub fn marcar_conversacion_leida(
        &self,
        conversacion_id: &str,
        user_id: &str,
    ) -> DomainResult<()> {
        let conn = self.open_connection()?;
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
            params![last_msg, conversacion_id, user_id],
        )
        .map_err(|e| sqlite_err("failed to mark PARTICIPANTES read", &e))?;
        Ok(())
    }

    /// Marks a conversation as unread by rewinding `PARTICIPANTES.id_ultimo_mensaje_leido`
    /// to the message immediately preceding the latest incoming message from another user.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the update fails.
    pub fn marcar_conversacion_no_leida(
        &self,
        conversacion_id: &str,
        user_id: &str,
    ) -> DomainResult<()> {
        let conn = self.open_connection()?;
        let latest_peer_rowid: Option<i64> = conn
            .query_row(
                "SELECT rowid FROM MENSAJES
                  WHERE id_conversacion = ?1 AND id_autor != ?2
                  ORDER BY rowid DESC LIMIT 1",
                params![conversacion_id, user_id],
                |r| r.get(0),
            )
            .ok();

        let prev_msg_id: Option<String> = match latest_peer_rowid {
            Some(peer_rowid) => conn
                .query_row(
                    "SELECT id FROM MENSAJES
                      WHERE id_conversacion = ?1 AND rowid < ?2
                      ORDER BY rowid DESC LIMIT 1",
                    params![conversacion_id, peer_rowid],
                    |r| r.get(0),
                )
                .ok(),
            None => None,
        };

        conn.execute(
            "UPDATE PARTICIPANTES SET id_ultimo_mensaje_leido = ?1
              WHERE id_conversacion = ?2 AND id_usuario = ?3",
            params![prev_msg_id, conversacion_id, user_id],
        )
        .map_err(|e| sqlite_err("failed to mark PARTICIPANTES unread", &e))?;
        Ok(())
    }

    /// Deletes a single message from `MENSAJES` if `actor_id` is the message author or a group `Propietario`/`Admin`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if unauthorized or the SQLite deletion fails.
    pub fn eliminar_mensaje_autorizado(
        &self,
        actor_id: &str,
        mensaje_id: &str,
    ) -> DomainResult<()> {
        let conn = self.open_connection()?;
        let (id_autor, id_conv, is_group): (String, String, bool) = conn
            .query_row(
                "SELECT m.id_autor, m.id_conversacion, c.id_propietario IS NOT NULL
                   FROM MENSAJES m
                   JOIN CONVERSACION c ON c.id = m.id_conversacion
                  WHERE m.id = ?1",
                params![mensaje_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(|e| sqlite_err("failed to lookup message for deletion", &e))?;
        drop(conn);

        let actor_rol = self.get_rol_usuario_en_grupo(&id_conv, actor_id)?;
        if !actor_rol.can_delete_message(actor_id == id_autor, is_group) {
            return Err(DomainError::InvalidMessageContent {
                reason: "no tienes permiso para eliminar este mensaje".to_owned(),
            });
        }

        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction()
            .map_err(|e| sqlite_err("failed to begin eliminar_mensaje_autorizado tx", &e))?;

        tx.execute(
            "UPDATE PARTICIPANTES SET id_ultimo_mensaje_leido = NULL WHERE id_ultimo_mensaje_leido = ?1",
            params![mensaje_id],
        )
        .map_err(|e| sqlite_err("failed to clear PARTICIPANTES read pointer", &e))?;

        tx.execute(
            "UPDATE MENSAJES SET id_mensaje_respondido = NULL WHERE id_mensaje_respondido = ?1",
            params![mensaje_id],
        )
        .map_err(|e| sqlite_err("failed to clear child reply references", &e))?;

        tx.execute("DELETE FROM MENSAJES WHERE id = ?1", params![mensaje_id])
            .map_err(|e| sqlite_err("failed to delete from MENSAJES", &e))?;

        tx.commit()
            .map_err(|e| sqlite_err("failed to commit eliminar_mensaje_autorizado", &e))?;
        Ok(())
    }

    /// Lists messages in `MENSAJES` for a conversation (optionally filtered by `#marca` or `FTS5` search).
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the query fails.
    pub fn list_mensajes(
        &self,
        conversacion_id: &str,
        cluster_filter: Option<&str>,
        search_query: Option<&str>,
    ) -> DomainResult<Vec<MensajeDetail>> {
        let conn = self.open_connection()?;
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
            .map_err(|e| sqlite_err("failed to prepare MENSAJES query", &e))?;

        let rows = stmt
            .query_map(params![conversacion_id], |row| {
                let contenido: String = row.get(5)?;
                let tags = extract_cluster_tags(&contenido)
                    .into_iter()
                    .map(|t| t.to_string())
                    .collect();
                Ok(MensajeDetail {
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
            .map_err(|e| sqlite_err("failed to map MENSAJES rows", &e))?;

        let all_msgs = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| sqlite_err("failed to collect MENSAJES", &e))?;

        Ok(all_msgs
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
                        let q_low = q.to_lowercase();
                        m.contenido.to_lowercase().contains(&q_low)
                            || m.autor_nombre.to_lowercase().contains(&q_low)
                    });
                matches_tag && matches_search
            })
            .collect())
    }

    /// Inserts a new message into `MENSAJES` and updates `PARTICIPANTES.id_ultimo_mensaje_leido`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if validation or SQLite insertion fails.
    pub fn insert_mensaje(
        &self,
        id_autor: &str,
        id_conversacion: &str,
        contenido: &str,
        id_mensaje_respondido: Option<&str>,
        id_tipo_mensaje: &str,
    ) -> DomainResult<String> {
        let trimmed = contenido.trim();
        if trimmed.is_empty() {
            return Err(DomainError::InvalidMessageContent {
                reason: "message content cannot be empty".to_owned(),
            });
        }

        let msg_id = format!("msg_{}", Uuid::now_v7().simple());
        let timestamp_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction()
            .map_err(|e| sqlite_err("failed to begin insert_mensaje transaction", &e))?;

        tx.execute(
            "INSERT INTO MENSAJES (
                id, id_autor, id_conversacion, contenido, fecha_envio, id_mensaje_respondido, id_tipo_mensaje
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                msg_id,
                id_autor,
                id_conversacion,
                trimmed,
                timestamp_str,
                id_mensaje_respondido,
                id_tipo_mensaje
            ],
        )
        .map_err(|e| sqlite_err("failed to insert into MENSAJES", &e))?;

        tx.execute(
            "UPDATE PARTICIPANTES SET id_ultimo_mensaje_leido = ?1
              WHERE id_conversacion = ?2 AND id_usuario = ?3",
            params![msg_id, id_conversacion, id_autor],
        )
        .map_err(|e| sqlite_err("failed to update PARTICIPANTES.id_ultimo_mensaje_leido", &e))?;

        tx.commit()
            .map_err(|e| sqlite_err("failed to commit insert_mensaje transaction", &e))?;

        Ok(msg_id)
    }

    /// Lists all locally muted conversations mapped to `Some(unix_timestamp_secs)` or `None` (indefinite mute).
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if querying `CHATS_SILENCIADOS` fails.
    pub fn list_muted_conversations(
        &self,
    ) -> DomainResult<std::collections::HashMap<String, Option<i64>>> {
        let conn = self.open_connection()?;
        let _ = conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS CHATS_SILENCIADOS (
                id_conversacion TEXT PRIMARY KEY,
                silenciado_hasta INTEGER
            );",
        );
        let mut stmt = conn
            .prepare("SELECT id_conversacion, silenciado_hasta FROM CHATS_SILENCIADOS")
            .map_err(|e| sqlite_err("failed to prepare CHATS_SILENCIADOS query", &e))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?)))
            .map_err(|e| sqlite_err("failed to query CHATS_SILENCIADOS", &e))?;
        let mut out = std::collections::HashMap::new();
        for item in rows {
            let (cid, until) = item.map_err(|e| sqlite_err("failed to read CHATS_SILENCIADOS row", &e))?;
            out.insert(cid, until);
        }
        Ok(out)
    }

    /// Mutes notifications for `conversacion_id` until `until_unix_secs` (`None` = indefinite).
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if writing `CHATS_SILENCIADOS` fails.
    pub fn set_conversation_mute(
        &self,
        conversacion_id: &str,
        until_unix_secs: Option<i64>,
    ) -> DomainResult<()> {
        let conn = self.open_connection()?;
        let _ = conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS CHATS_SILENCIADOS (
                id_conversacion TEXT PRIMARY KEY,
                silenciado_hasta INTEGER
            );",
        );
        conn.execute(
            "INSERT OR REPLACE INTO CHATS_SILENCIADOS (id_conversacion, silenciado_hasta) VALUES (?1, ?2)",
            params![conversacion_id, until_unix_secs],
        )
        .map_err(|e| sqlite_err("failed to upsert CHATS_SILENCIADOS", &e))?;
        Ok(())
    }

    /// Unmutes notifications for `conversacion_id`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if deleting from `CHATS_SILENCIADOS` fails.
    pub fn clear_conversation_mute(&self, conversacion_id: &str) -> DomainResult<()> {
        let conn = self.open_connection()?;
        let _ = conn.execute(
            "DELETE FROM CHATS_SILENCIADOS WHERE id_conversacion = ?1",
            params![conversacion_id],
        );
        Ok(())
    }

    /// Returns the default local user identifier constant.
    #[must_use]
    pub const fn local_user_id() -> &'static str {
        LOCAL_USER_ID
    }
}

/// Non-destructively upgrades legacy `MENSAJES.fecha_envio` rows (such as `"11:42"` or `" Ayer"`)
/// into canonical `YYYY-MM-DD HH:MM:SS` timestamps (recovering the exact creation time from UUIDv7
/// message IDs when available) and initializes stale NULL read pointers on legacy seeded conversations
/// once so historical seed messages do not falsely report as unread.
fn migrate_legacy_timestamps_and_read_state(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS SCHEMA_META (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );",
    )?;

    // 1. Upgrade any legacy non-ISO `fecha_envio` rows in MENSAJES
    let mut stmt = conn.prepare(
        "SELECT m.id, m.fecha_envio, c.fecha_creacion
           FROM MENSAJES m
           JOIN CONVERSACION c ON c.id = m.id_conversacion",
    )?;
    let candidates: Vec<(String, String, String)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    for (msg_id, raw_ts, conv_created) in candidates {
        let trimmed = raw_ts.trim();
        if is_iso_datetime_prefix(trimmed) {
            continue;
        }
        let upgraded = recover_legacy_timestamp(&msg_id, trimmed, &conv_created);
        conn.execute(
            "UPDATE MENSAJES SET fecha_envio = ?1 WHERE id = ?2",
            params![upgraded, msg_id],
        )?;
    }

    // 2. One-time initialization of NULL read pointers on legacy seed conversations
    let already_migrated: i64 = conn.query_row(
        "SELECT COUNT(*) FROM SCHEMA_META WHERE key = 'init_seed_read_pointers_v1'",
        [],
        |r| r.get(0),
    )?;
    if already_migrated == 0 {
        let mut p_stmt = conn.prepare(
            "SELECT p.id_conversacion,
                    (SELECT m.id FROM MENSAJES m WHERE m.id_conversacion = p.id_conversacion ORDER BY m.rowid DESC LIMIT 1)
               FROM PARTICIPANTES p
              WHERE p.id_usuario = ?1 AND p.id_ultimo_mensaje_leido IS NULL",
        )?;
        let rows: Vec<(String, Option<String>)> = p_stmt
            .query_map(params![LOCAL_USER_ID], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(p_stmt);

        for (conv_id, last_msg_opt) in rows {
            if let Some(last_msg_id) = last_msg_opt {
                conn.execute(
                    "UPDATE PARTICIPANTES SET id_ultimo_mensaje_leido = ?1
                      WHERE id_conversacion = ?2 AND id_usuario = ?3",
                    params![last_msg_id, conv_id, LOCAL_USER_ID],
                )?;
            }
        }

        conn.execute(
            "INSERT OR REPLACE INTO SCHEMA_META (key, value) VALUES ('init_seed_read_pointers_v1', 'done')",
            [],
        )?;
    }

    Ok(())
}

fn is_iso_datetime_prefix(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 16
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[7] == b'-'
        && bytes[8..10].iter().all(u8::is_ascii_digit)
}

fn recover_legacy_timestamp(msg_id: &str, raw_ts: &str, conv_created: &str) -> String {
    // 1. If the ID embeds a UUIDv7 (`msg_<32-hex>`), recover the exact real Unix millisecond timestamp!
    if let Some(hex_part) = msg_id.strip_prefix("msg_") {
        if hex_part.len() == 32 {
            if let Ok(uuid) = Uuid::parse_str(hex_part) {
                let bytes = uuid.as_bytes();
                let version = (bytes[6] >> 4) & 0x0F;
                if version == 7 {
                    let ms = (u64::from(bytes[0]) << 40)
                        | (u64::from(bytes[1]) << 32)
                        | (u64::from(bytes[2]) << 24)
                        | (u64::from(bytes[3]) << 16)
                        | (u64::from(bytes[4]) << 8)
                        | u64::from(bytes[5]);
                    if let Ok(ms_i64) = i64::try_from(ms) {
                        if let Some(dt_utc) = chrono::DateTime::from_timestamp_millis(ms_i64) {
                            let local_dt = Local.from_utc_datetime(&dt_utc.naive_utc());
                            return local_dt.format("%Y-%m-%d %H:%M:%S").to_string();
                        }
                    }
                }
            }
        }
    }

    // 2. Fallback for static seed messages (`msg_001..msg_008` with `"11:42"` or `"Ayer"`):
    // Combine the conversation's creation date with the stored HH:MM (or 18:30:00 if non-time text).
    let base_date = conv_created
        .split_whitespace()
        .next()
        .filter(|d| d.len() == 10 && d.as_bytes()[4] == b'-')
        .unwrap_or("2026-10-15");

    let time_part = if raw_ts.len() == 5 && raw_ts.as_bytes()[2] == b':' {
        format!("{raw_ts}:00")
    } else if raw_ts.len() == 8 && raw_ts.as_bytes()[2] == b':' && raw_ts.as_bytes()[5] == b':' {
        raw_ts.to_owned()
    } else {
        "18:30:00".to_owned()
    };

    format!("{base_date} {time_part}")
}

pub(crate) fn map_usuario_row(row: &rusqlite::Row<'_>) -> Result<UsuarioRecord, rusqlite::Error> {
    Ok(UsuarioRecord {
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

pub(crate) fn sqlite_err(context: &str, err: &rusqlite::Error) -> DomainError {
    DomainError::AdapterFailure {
        subsystem: "sqlite-mer",
        details: format!("{context}: {err}"),
    }
}
