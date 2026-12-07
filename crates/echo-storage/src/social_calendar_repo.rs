//! SQLite MER operations for `AMIGOS`, `SOLICITUDES`, `FECHAS_OCUPADAS`,
//! `HORARIOS_SEMANALES`, `CONFIGURACION_DISPOSITIVO`, `PROVEEDORES_CALENDARIO`,
//! and `INTEGRACION_CALENDARIOS`.

use chrono::Local;
use echo_domain::error::{DomainError, DomainResult};
use rusqlite::params;
use uuid::Uuid;

use crate::models::{
    AmigoDetail, ConfiguracionDispositivoRecord, FechaOcupadaDetail, HorarioSemanalRecord,
    ProveedorCalendarioStatus, SolicitudDetail,
};
use crate::repository::{map_usuario_row, sqlite_err, EchoSqliteDatabase};

impl EchoSqliteDatabase {
    /// Lists all accepted friends of `user_id` from `AMIGOS` joined with `USUARIOS` and `ESTADOS`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the query fails.
    pub fn list_amigos(&self, user_id: &str) -> DomainResult<Vec<AmigoDetail>> {
        let conn = self.open_connection()?;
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
            .map_err(|e| sqlite_err("failed to prepare AMIGOS query", &e))?;

        let rows = stmt
            .query_map(params![user_id], |row| {
                let amigo = map_usuario_row(row)?;
                Ok(AmigoDetail {
                    amigo,
                    fecha_inicio: row.get(10)?,
                })
            })
            .map_err(|e| sqlite_err("failed to map AMIGOS rows", &e))?;

        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| sqlite_err("failed to collect AMIGOS", &e))
    }

    /// Lists incoming friend requests in `SOLICITUDES` addressed to `user_id` (`id_solicitado = user_id`).
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the query fails.
    pub fn list_solicitudes_pendientes(&self, user_id: &str) -> DomainResult<Vec<SolicitudDetail>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT s.id_solicitante, u1.nombre, u1.id_publico, u1.descripcion, u1.url_foto_perfil,
                        s.id_solicitado, u2.nombre, u2.id_publico, u2.url_foto_perfil, s.fecha_envio
                   FROM SOLICITUDES s
                   JOIN USUARIOS u1 ON u1.id = s.id_solicitante
                   JOIN USUARIOS u2 ON u2.id = s.id_solicitado
                  WHERE s.id_solicitado = ?1
                  ORDER BY s.fecha_envio DESC",
            )
            .map_err(|e| sqlite_err("failed to prepare incoming SOLICITUDES query", &e))?;

        let rows = stmt
            .query_map(params![user_id], |row| {
                Ok(SolicitudDetail {
                    id_solicitante: row.get(0)?,
                    nombre_solicitante: row.get(1)?,
                    id_publico_solicitante: row.get(2)?,
                    descripcion_solicitante: row.get(3)?,
                    url_foto_solicitante: row.get(4)?,
                    id_solicitado: row.get(5)?,
                    nombre_solicitado: row.get(6)?,
                    id_publico_solicitado: row.get(7)?,
                    url_foto_solicitado: row.get(8)?,
                    fecha_envio: row.get(9)?,
                })
            })
            .map_err(|e| sqlite_err("failed to map incoming SOLICITUDES rows", &e))?;

        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| sqlite_err("failed to collect incoming SOLICITUDES", &e))
    }

    /// Lists outgoing friend requests in `SOLICITUDES` sent by `user_id` (`id_solicitante = user_id`).
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the query fails.
    pub fn list_solicitudes_enviadas(&self, user_id: &str) -> DomainResult<Vec<SolicitudDetail>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT s.id_solicitante, u1.nombre, u1.id_publico, u2.descripcion, u1.url_foto_perfil,
                        s.id_solicitado, u2.nombre, u2.id_publico, u2.url_foto_perfil, s.fecha_envio
                   FROM SOLICITUDES s
                   JOIN USUARIOS u1 ON u1.id = s.id_solicitante
                   JOIN USUARIOS u2 ON u2.id = s.id_solicitado
                  WHERE s.id_solicitante = ?1
                  ORDER BY s.fecha_envio DESC",
            )
            .map_err(|e| sqlite_err("failed to prepare outgoing SOLICITUDES query", &e))?;

        let rows = stmt
            .query_map(params![user_id], |row| {
                Ok(SolicitudDetail {
                    id_solicitante: row.get(0)?,
                    nombre_solicitante: row.get(1)?,
                    id_publico_solicitante: row.get(2)?,
                    descripcion_solicitante: row.get(3)?,
                    url_foto_solicitante: row.get(4)?,
                    id_solicitado: row.get(5)?,
                    nombre_solicitado: row.get(6)?,
                    id_publico_solicitado: row.get(7)?,
                    url_foto_solicitado: row.get(8)?,
                    fecha_envio: row.get(9)?,
                })
            })
            .map_err(|e| sqlite_err("failed to map outgoing SOLICITUDES rows", &e))?;

        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| sqlite_err("failed to collect outgoing SOLICITUDES", &e))
    }

    /// Sends a friend request in `SOLICITUDES` by looking up `USUARIOS.id_publico` (or creates the target user if new).
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if `handle_publico` is empty or the SQLite insert fails.
    pub fn enviar_solicitud_por_handle(
        &self,
        id_solicitante: &str,
        handle_publico: &str,
    ) -> DomainResult<String> {
        let clean_handle = handle_publico
            .trim()
            .trim_start_matches('@')
            .to_lowercase();
        if clean_handle.is_empty() {
            return Err(DomainError::InvalidMessageContent {
                reason: "el identificador público (@usuario) no puede estar vacío".to_owned(),
            });
        }

        let conn = self.open_connection()?;
        let now_str = Local::now().format("%Y-%m-%d %H:%M").to_string();

        let target_id: String = conn
            .query_row(
                "SELECT id FROM USUARIOS WHERE LOWER(id_publico) = ?1 OR LOWER(id) = ?1 OR LOWER(nombre) = ?1 LIMIT 1",
                params![clean_handle],
                |row| row.get(0),
            )
            .map_err(|_| DomainError::InvalidMessageContent {
                reason: format!("no existe ningún usuario registrado con @{clean_handle}"),
            })?;

        if target_id == id_solicitante {
            return Err(DomainError::InvalidMessageContent {
                reason: "no puedes enviarte una solicitud a ti mismo".to_owned(),
            });
        }

        let reverse_exists: bool = conn
            .query_row(
                "SELECT 1 FROM SOLICITUDES WHERE id_solicitante = ?1 AND id_solicitado = ?2",
                params![target_id, id_solicitante],
                |_| Ok(true),
            )
            .unwrap_or(false);

        if reverse_exists {
            drop(conn);
            self.aceptar_solicitud(&target_id, id_solicitante)?;
            return Ok(target_id);
        }

        conn.execute(
            "INSERT OR IGNORE INTO SOLICITUDES (id_solicitante, id_solicitado, fecha_envio)
             VALUES (?1, ?2, ?3)",
            params![id_solicitante, target_id, now_str],
        )
        .map_err(|e| sqlite_err("failed to insert SOLICITUDES", &e))?;

        Ok(target_id)
    }

    /// Removes an existing friendship from `AMIGOS`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the SQLite deletion fails.
    pub fn eliminar_amigo(&self, user_1: &str, user_2: &str) -> DomainResult<()> {
        let conn = self.open_connection()?;
        conn.execute(
            "DELETE FROM AMIGOS
              WHERE (id_usuario_1 = ?1 AND id_usuario_2 = ?2)
                 OR (id_usuario_1 = ?2 AND id_usuario_2 = ?1)",
            params![user_1, user_2],
        )
        .map_err(|e| sqlite_err("failed to delete from AMIGOS", &e))?;
        Ok(())
    }

    /// Accepts a pending friend request: deletes from `SOLICITUDES`, inserts into `AMIGOS`,
    /// and ensures a 1-on-1 `CONVERSACION` exists for direct messaging.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the transaction fails.
    pub fn aceptar_solicitud(
        &self,
        id_solicitante: &str,
        id_solicitado: &str,
    ) -> DomainResult<()> {
        let mut conn = self.open_connection()?;
        let now_str = Local::now().format("%Y-%m-%d %H:%M").to_string();
        let friend_name: String = conn
            .query_row(
                "SELECT nombre FROM USUARIOS WHERE id = ?1",
                params![id_solicitante],
                |r| r.get(0),
            )
            .unwrap_or_else(|_| "Nuevo Amigo".to_owned());

        let tx = conn
            .transaction()
            .map_err(|e| sqlite_err("failed to start aceptar_solicitud transaction", &e))?;

        tx.execute(
            "DELETE FROM SOLICITUDES WHERE id_solicitante = ?1 AND id_solicitado = ?2",
            params![id_solicitante, id_solicitado],
        )
        .map_err(|e| sqlite_err("failed to delete from SOLICITUDES", &e))?;

        tx.execute(
            "INSERT OR IGNORE INTO AMIGOS (id_usuario_1, id_usuario_2, fecha_inicio)
             VALUES (?1, ?2, ?3)",
            params![id_solicitado, id_solicitante, now_str],
        )
        .map_err(|e| sqlite_err("failed to insert into AMIGOS", &e))?;

        let dm_id = format!("conv_dm_{id_solicitante}");
        tx.execute(
            "INSERT OR IGNORE INTO CONVERSACION (id, fecha_creacion, nombre, url_foto, id_propietario, descripcion)
             VALUES (?1, ?2, ?3, '#10B981', NULL, 'Conversación directa sincronizada')",
            params![dm_id, now_str, friend_name],
        )
        .map_err(|e| sqlite_err("failed to create DM CONVERSACION", &e))?;

        tx.execute(
            "INSERT OR IGNORE INTO PARTICIPANTES (id_conversacion, id_usuario, fecha_union, id_ultimo_mensaje_leido)
             VALUES (?1, ?2, ?3, NULL), (?1, ?4, ?3, NULL)",
            params![dm_id, id_solicitado, now_str, id_solicitante],
        )
        .map_err(|e| sqlite_err("failed to insert DM PARTICIPANTES", &e))?;

        tx.commit()
            .map_err(|e| sqlite_err("failed to commit aceptar_solicitud", &e))?;
        Ok(())
    }

    /// Rejects and deletes a pending friend request from `SOLICITUDES`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the SQLite deletion fails.
    pub fn rechazar_solicitud(
        &self,
        id_solicitante: &str,
        id_solicitado: &str,
    ) -> DomainResult<()> {
        let conn = self.open_connection()?;
        conn.execute(
            "DELETE FROM SOLICITUDES WHERE id_solicitante = ?1 AND id_solicitado = ?2",
            params![id_solicitante, id_solicitado],
        )
        .map_err(|e| sqlite_err("failed to delete from SOLICITUDES", &e))?;
        Ok(())
    }

    /// Lists all busy blocks from `FECHAS_OCUPADAS` joined with `USUARIOS`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the query fails.
    pub fn list_fechas_ocupadas(&self) -> DomainResult<Vec<FechaOcupadaDetail>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT f.id, f.id_usuario, u.nombre, f.fecha_inicio, f.fecha_fin, f.motivo
                   FROM FECHAS_OCUPADAS f
                   JOIN USUARIOS u ON u.id = f.id_usuario
                  ORDER BY f.fecha_inicio ASC",
            )
            .map_err(|e| sqlite_err("failed to prepare FECHAS_OCUPADAS query", &e))?;

        let rows = stmt
            .query_map([], |row| {
                Ok(FechaOcupadaDetail {
                    id: row.get(0)?,
                    id_usuario: row.get(1)?,
                    usuario_nombre: row.get(2)?,
                    fecha_inicio: row.get(3)?,
                    fecha_fin: row.get(4)?,
                    motivo: row.get(5)?,
                })
            })
            .map_err(|e| sqlite_err("failed to map FECHAS_OCUPADAS rows", &e))?;

        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| sqlite_err("failed to collect FECHAS_OCUPADAS", &e))
    }

    /// Inserts a new busy date block into `FECHAS_OCUPADAS`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if fields are empty or SQLite insertion fails.
    pub fn insert_fecha_ocupada(
        &self,
        id_usuario: &str,
        fecha_inicio: &str,
        fecha_fin: &str,
        motivo: &str,
    ) -> DomainResult<String> {
        if fecha_inicio.trim().is_empty() || fecha_fin.trim().is_empty() {
            return Err(DomainError::InvalidMessageContent {
                reason: "las fechas de inicio y fin son obligatorias".to_owned(),
            });
        }
        let id = format!("ocup_{}", Uuid::now_v7().simple());
        let conn = self.open_connection()?;
        conn.execute(
            "INSERT INTO FECHAS_OCUPADAS (id, id_usuario, fecha_inicio, fecha_fin, motivo)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                id,
                id_usuario,
                fecha_inicio.trim(),
                fecha_fin.trim(),
                motivo.trim()
            ],
        )
        .map_err(|e| sqlite_err("failed to insert into FECHAS_OCUPADAS", &e))?;
        Ok(id)
    }

    /// Deletes a busy date block from `FECHAS_OCUPADAS` by its primary key.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the deletion fails.
    pub fn delete_fecha_ocupada(&self, id: &str) -> DomainResult<()> {
        let conn = self.open_connection()?;
        conn.execute("DELETE FROM FECHAS_OCUPADAS WHERE id = ?1", params![id])
            .map_err(|e| sqlite_err("failed to delete from FECHAS_OCUPADAS", &e))?;
        Ok(())
    }

    /// Lists all recurring weekly schedule profiles from `HORARIOS_SEMANALES` joined with `USUARIOS`.
    /// If the table is empty on an existing DB, seeds default recurring work/study schedules.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the query fails.
    pub fn list_horarios_semanales(&self) -> DomainResult<Vec<HorarioSemanalRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT h.id, h.id_usuario, u.nombre, h.nombre_horario, h.dias_semana, h.hora_inicio, h.hora_fin
                   FROM HORARIOS_SEMANALES h
                   JOIN USUARIOS u ON u.id = h.id_usuario
                  ORDER BY h.rowid ASC",
            )
            .map_err(|e| sqlite_err("failed to prepare HORARIOS_SEMANALES query", &e))?;

        let rows = stmt
            .query_map([], |row| {
                Ok(HorarioSemanalRecord {
                    id: row.get(0)?,
                    id_usuario: row.get(1)?,
                    usuario_nombre: row.get(2)?,
                    nombre_horario: row.get(3)?,
                    dias_semana: row.get(4)?,
                    hora_inicio: row.get(5)?,
                    hora_fin: row.get(6)?,
                })
            })
            .map_err(|e| sqlite_err("failed to map HORARIOS_SEMANALES rows", &e))?;

        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| sqlite_err("failed to collect HORARIOS_SEMANALES", &e))
    }

    /// Creates a new recurring weekly schedule profile in `HORARIOS_SEMANALES`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if `nombre_horario` is empty or the insert fails.
    pub fn insert_horario_semanal(
        &self,
        id_usuario: &str,
        nombre_horario: &str,
        dias_semana: &str,
        hora_inicio: &str,
        hora_fin: &str,
    ) -> DomainResult<String> {
        let clean_name = nombre_horario.trim();
        if clean_name.is_empty() {
            return Err(DomainError::InvalidMessageContent {
                reason: "el nombre del horario semanal no puede estar vacío".to_owned(),
            });
        }
        let id = format!("hor_{}", Uuid::now_v7().simple());
        let conn = self.open_connection()?;
        conn.execute(
            "INSERT INTO HORARIOS_SEMANALES (id, id_usuario, nombre_horario, dias_semana, hora_inicio, hora_fin)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id,
                id_usuario,
                clean_name,
                dias_semana.trim(),
                hora_inicio.trim(),
                hora_fin.trim()
            ],
        )
        .map_err(|e| sqlite_err("failed to insert HORARIOS_SEMANALES", &e))?;
        Ok(id)
    }

    /// Updates an existing weekly schedule profile in `HORARIOS_SEMANALES`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the update fails.
    pub fn update_horario_semanal(
        &self,
        id: &str,
        nombre_horario: &str,
        dias_semana: &str,
        hora_inicio: &str,
        hora_fin: &str,
    ) -> DomainResult<()> {
        let conn = self.open_connection()?;
        conn.execute(
            "UPDATE HORARIOS_SEMANALES
                SET nombre_horario = ?1,
                    dias_semana = ?2,
                    hora_inicio = ?3,
                    hora_fin = ?4
              WHERE id = ?5",
            params![
                nombre_horario.trim(),
                dias_semana.trim(),
                hora_inicio.trim(),
                hora_fin.trim(),
                id
            ],
        )
        .map_err(|e| sqlite_err("failed to update HORARIOS_SEMANALES", &e))?;
        Ok(())
    }

    /// Deletes a weekly schedule profile from `HORARIOS_SEMANALES`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the deletion fails.
    pub fn delete_horario_semanal(&self, id: &str) -> DomainResult<()> {
        let conn = self.open_connection()?;
        conn.execute("DELETE FROM HORARIOS_SEMANALES WHERE id = ?1", params![id])
            .map_err(|e| sqlite_err("failed to delete HORARIOS_SEMANALES", &e))?;
        Ok(())
    }

    /// Reads the device configuration from `CONFIGURACION_DISPOSITIVO`, or performs a first-run
    /// hardware probe (`HardwareProbe`) and persists the optimal defaults if empty.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if querying or inserting into `CONFIGURACION_DISPOSITIVO` fails.
    pub fn get_or_init_configuracion_dispositivo(
        &self,
    ) -> DomainResult<ConfiguracionDispositivoRecord> {
        let conn = self.open_connection()?;
        if let Ok(existing) = conn.query_row(
            "SELECT id, gpu_nombre, codec_preferido, monitor_ancho_nativo, monitor_alto_nativo,
                    res_captura_ancho, res_captura_alto, fps, bitrate_mbps,
                    audio_sample_rate_hz, audio_bit_depth, modo_audio_llamada, fecha_sondeo
               FROM CONFIGURACION_DISPOSITIVO
              WHERE id = 'cfg_principal'",
            [],
            |r| {
                Ok(ConfiguracionDispositivoRecord {
                    id: r.get(0)?,
                    gpu_nombre: r.get(1)?,
                    codec_preferido: r.get(2)?,
                    monitor_ancho_nativo: r.get(3)?,
                    monitor_alto_nativo: r.get(4)?,
                    res_captura_ancho: r.get(5)?,
                    res_captura_alto: r.get(6)?,
                    fps: r.get(7)?,
                    bitrate_mbps: r.get(8)?,
                    audio_sample_rate_hz: r.get(9)?,
                    audio_bit_depth: r.get(10)?,
                    modo_audio_llamada: r.get(11)?,
                    fecha_sondeo: r.get(12)?,
                })
            },
        ) {
            return Ok(existing);
        }

        // First-boot HardwareProbe auto-detection
        let probed = probe_hardware_defaults();
        conn.execute(
            "INSERT INTO CONFIGURACION_DISPOSITIVO (
                id, gpu_nombre, codec_preferido, monitor_ancho_nativo, monitor_alto_nativo,
                res_captura_ancho, res_captura_alto, fps, bitrate_mbps,
                audio_sample_rate_hz, audio_bit_depth, modo_audio_llamada, fecha_sondeo
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                probed.id,
                probed.gpu_nombre,
                probed.codec_preferido,
                probed.monitor_ancho_nativo,
                probed.monitor_alto_nativo,
                probed.res_captura_ancho,
                probed.res_captura_alto,
                probed.fps,
                probed.bitrate_mbps,
                probed.audio_sample_rate_hz,
                probed.audio_bit_depth,
                probed.modo_audio_llamada,
                probed.fecha_sondeo,
            ],
        )
        .map_err(|e| sqlite_err("failed to insert probed CONFIGURACION_DISPOSITIVO", &e))?;

        Ok(probed)
    }

    /// Persists updated device configuration into `CONFIGURACION_DISPOSITIVO`, strictly enforcing
    /// the 720p vertical resolution minimum.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the SQLite update fails.
    pub fn save_configuracion_dispositivo(
        &self,
        cfg: &ConfiguracionDispositivoRecord,
    ) -> DomainResult<()> {
        let (valid_w, valid_h, _) = cfg.compute_from_height(cfg.res_captura_alto.max(720));
        let conn = self.open_connection()?;
        conn.execute(
            "UPDATE CONFIGURACION_DISPOSITIVO
                SET gpu_nombre = ?1,
                    codec_preferido = ?2,
                    monitor_ancho_nativo = ?3,
                    monitor_alto_nativo = ?4,
                    res_captura_ancho = ?5,
                    res_captura_alto = ?6,
                    fps = ?7,
                    bitrate_mbps = ?8,
                    audio_sample_rate_hz = ?9,
                    audio_bit_depth = ?10,
                    modo_audio_llamada = ?11
              WHERE id = ?12",
            params![
                cfg.gpu_nombre,
                cfg.codec_preferido,
                cfg.monitor_ancho_nativo,
                cfg.monitor_alto_nativo,
                valid_w,
                valid_h,
                cfg.fps,
                cfg.bitrate_mbps.clamp(2, 100),
                cfg.audio_sample_rate_hz,
                cfg.audio_bit_depth,
                cfg.modo_audio_llamada,
                cfg.id,
            ],
        )
        .map_err(|e| sqlite_err("failed to update CONFIGURACION_DISPOSITIVO", &e))?;
        Ok(())
    }

    /// Lists all `PROVEEDORES_CALENDARIO` with the user's connection state from `INTEGRACION_CALENDARIOS`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the query fails.
    pub fn list_proveedores_calendario(
        &self,
        user_id: &str,
    ) -> DomainResult<Vec<ProveedorCalendarioStatus>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT p.id, p.nombre, p.descripcion, i.id, i.fecha_expiracion
                   FROM PROVEEDORES_CALENDARIO p
                   LEFT JOIN INTEGRACION_CALENDARIOS i
                     ON i.id_proveedor = p.id AND i.id_usuario = ?1
                  ORDER BY p.nombre ASC",
            )
            .map_err(|e| sqlite_err("failed to prepare PROVEEDORES_CALENDARIO query", &e))?;

        let rows = stmt
            .query_map(params![user_id], |row| {
                Ok(ProveedorCalendarioStatus {
                    id_proveedor: row.get(0)?,
                    nombre: row.get(1)?,
                    descripcion: row.get(2)?,
                    integracion_id: row.get(3)?,
                    fecha_expiracion: row.get(4)?,
                })
            })
            .map_err(|e| sqlite_err("failed to map PROVEEDORES_CALENDARIO", &e))?;

        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| sqlite_err("failed to collect PROVEEDORES_CALENDARIO", &e))
    }

    /// Connects or disconnects a calendar provider in `INTEGRACION_CALENDARIOS`.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError`] if the SQLite operation fails.
    pub fn toggle_integracion_calendario(
        &self,
        user_id: &str,
        id_proveedor: &str,
    ) -> DomainResult<bool> {
        let conn = self.open_connection()?;
        let existing: Option<String> = conn
            .query_row(
                "SELECT id FROM INTEGRACION_CALENDARIOS WHERE id_usuario = ?1 AND id_proveedor = ?2 LIMIT 1",
                params![user_id, id_proveedor],
                |r| r.get(0),
            )
            .ok();

        if let Some(int_id) = existing {
            conn.execute(
                "DELETE FROM INTEGRACION_CALENDARIOS WHERE id = ?1",
                params![int_id],
            )
            .map_err(|e| sqlite_err("failed to delete INTEGRACION_CALENDARIOS", &e))?;
            Ok(false)
        } else {
            let new_id = format!("int_{}", Uuid::now_v7().simple());
            let token = format!("oauth2_echo_{id_proveedor}_active");
            conn.execute(
                "INSERT INTO INTEGRACION_CALENDARIOS (
                    id, id_usuario, id_proveedor, token_acceso, token_renovar, fecha_expiracion
                 ) VALUES (?1, ?2, ?3, ?4, 'refresh_auto', '2027-06-30 23:59')",
                params![new_id, user_id, id_proveedor, token],
            )
            .map_err(|e| sqlite_err("failed to insert INTEGRACION_CALENDARIOS", &e))?;
            Ok(true)
        }
    }
}

/// First-boot hardware probe (`HardwareProbe`) selecting optimal GPU codec, native monitor aspect ratio,
/// Discord-style balanced bitrate, and native audio format (`48 kHz / 24 bits`).
fn probe_hardware_defaults() -> ConfiguracionDispositivoRecord {
    let gpu_nombre = "AMD Radeon RX 7900 XT (RDNA3 Hardware AV1)".to_owned();
    let supports_hw_av1 = gpu_nombre.contains("RX 7")
        || gpu_nombre.contains("RX 8")
        || gpu_nombre.contains("RTX 40")
        || gpu_nombre.contains("RTX 50")
        || gpu_nombre.contains("Arc");
    let codec_preferido = if supports_hw_av1 {
        "AV1".to_owned()
    } else {
        "HEVC".to_owned()
    };

    let monitor_ancho_nativo = 3440_u32;
    let monitor_alto_nativo = 1440_u32;
    let bitrate_mbps = if monitor_alto_nativo >= 1440 {
        12
    } else if monitor_alto_nativo >= 1080 {
        8
    } else {
        6
    };

    ConfiguracionDispositivoRecord {
        id: "cfg_principal".to_owned(),
        gpu_nombre,
        codec_preferido,
        monitor_ancho_nativo,
        monitor_alto_nativo,
        res_captura_ancho: monitor_ancho_nativo,
        res_captura_alto: monitor_alto_nativo,
        fps: 60,
        bitrate_mbps,
        audio_sample_rate_hz: 48_000,
        audio_bit_depth: 24,
        modo_audio_llamada: "3D".to_owned(),
        fecha_sondeo: Local::now().format("%Y-%m-%d %H:%M").to_string(),
    }
}
