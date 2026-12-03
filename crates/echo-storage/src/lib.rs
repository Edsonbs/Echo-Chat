//! # `echo-storage`
//!
//! Hexagonal persistence adapter over `SQLite` in `WAL` mode implementing
//! the Entity-Relationship Model (MER) tables, `HORARIOS_SEMANALES`, `CONFIGURACION_DISPOSITIVO`,
//! strict multi-administrator permission rules, and `FTS5` indexing.

#![forbid(unsafe_code)]

pub mod models;
pub mod repository;
pub mod schema;
pub mod seed;
pub mod social_calendar_repo;

#[cfg(test)]
mod tests {
    use echo_domain::error::DomainResult;

    use crate::models::RolGrupoNivel;
    use crate::repository::EchoSqliteDatabase;

    fn insert_test_user(
        db: &EchoSqliteDatabase,
        id: &str,
        nombre: &str,
        handle: &str,
        correo: &str,
    ) -> DomainResult<()> {
        let conn = db.open_connection()?;
        let _ = conn.execute(
            "INSERT INTO USUARIOS (id, nombre, correo, contrasena, fecha_creacion, estado, url_foto_perfil, id_publico)
             VALUES (?1, ?2, ?3, 'hash_test', '2026-11-25 10:00', 'est_online', '#6366F1', ?4)",
            rusqlite::params![id, nombre, correo, handle],
        );
        Ok(())
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn initializes_zero_demo_data_and_enforces_strict_multi_admin_permissions() -> DomainResult<()> {
        let temp_path = std::env::temp_dir().join(format!(
            "echo_mer_test_{}.db",
            uuid::Uuid::now_v7().simple()
        ));
        let db = EchoSqliteDatabase::initialize(&temp_path)?;

        // 1. Fresh DB must have static catalogs ONLY and ZERO pre-created demo users!
        let estados = db.list_estados()?;
        assert_eq!(estados.len(), 5);
        assert!(db.list_todos_usuarios()?.is_empty());

        // Insert real test users explicitly
        insert_test_user(&db, "u_owner", "Owner", "owner_u", "owner@test.com")?;
        insert_test_user(&db, "u_elena", "Elena", "elena_u", "elena@test.com")?;
        insert_test_user(&db, "u_marco", "Marco", "marco_u", "marco@test.com")?;
        insert_test_user(&db, "u_sofia", "Sofia", "sofia_u", "sofia@test.com")?;

        let local_user = db.get_usuario("u_owner")?;
        assert_eq!(local_user.nombre, "Owner");

        // 2. Verify SOLICITUDES -> AMIGOS acceptance creates 1-on-1 DM
        db.enviar_solicitud_por_handle("u_elena", "owner_u")?;
        assert_eq!(db.list_solicitudes_pendientes("u_owner")?.len(), 1);
        db.aceptar_solicitud("u_elena", "u_owner")?;
        assert!(db.list_solicitudes_pendientes("u_owner")?.is_empty());
        assert_eq!(db.list_amigos("u_owner")?.len(), 1);

        // 3. Verify FECHAS_OCUPADAS, HORARIOS_SEMANALES and CONFIGURACION_DISPOSITIVO
        let busy_id = db.insert_fecha_ocupada(
            "u_owner",
            "2026-11-20 16:00",
            "2026-11-20 18:00",
            "Reunión de equipo",
        )?;
        assert_eq!(db.list_fechas_ocupadas()?.len(), 1);
        db.delete_fecha_ocupada(&busy_id)?;

        let new_hor_id = db.insert_horario_semanal(
            "u_owner",
            "Gimnasio",
            "L,X,V",
            "07:00",
            "08:15",
        )?;
        assert_eq!(db.list_horarios_semanales()?.len(), 1);
        db.delete_horario_semanal(&new_hor_id)?;

        let hw_cfg = db.get_or_init_configuracion_dispositivo()?;
        assert_eq!(hw_cfg.codec_preferido, "AV1");
        let (clamped_w, clamped_h, was_clamped) = hw_cfg.compute_from_height(480);
        assert!(was_clamped);
        assert_eq!(clamped_w % 64, 0);
        assert_eq!(clamped_h % 64, 0);
        assert!(clamped_h >= 720);

        // 4. Verify Multi-Admin Hierarchy & Strict Group Permission Matrix
        let selected_members = vec![
            "u_owner".to_owned(),
            "u_elena".to_owned(),
            "u_marco".to_owned(),
            "u_sofia".to_owned(),
        ];
        let group_id = db.create_conversacion(
            "Grupo Multi-Admin",
            "Jerarquía estricta",
            Some("u_owner"),
            &selected_members,
        )?;
        assert_eq!(
            db.get_rol_usuario_en_grupo(&group_id, "u_owner")?,
            RolGrupoNivel::Propietario
        );
        assert_eq!(
            db.get_rol_usuario_en_grupo(&group_id, "u_elena")?,
            RolGrupoNivel::Miembro
        );

        let first_msg = db.insert_mensaje(
            "u_owner",
            &group_id,
            "Mensaje inicial con #mer y #sqlite",
            None,
            "tipo_texto",
        )?;
        let reply_msg = db.insert_mensaje(
            "u_elena",
            &group_id,
            "Respondido con #mer",
            Some(&first_msg),
            "tipo_hilo",
        )?;
        assert!(reply_msg.starts_with("msg_"));
        let filtered = db.list_mensajes(&group_id, Some("#mer"), None)?;
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[1].respuesta_autor_nombre.as_deref(), Some("Owner"));

        // Miembro CANNOT edit group properties
        assert!(db
            .update_conversacion_props_autorizado(
                "u_elena",
                &group_id,
                "Hack",
                "No permitido",
                "#6366F1"
            )
            .is_err());

        // Propietario promotes Elena to Admin
        db.cambiar_rol_participante_autorizado("u_owner", &group_id, "u_elena", "rol_admin")?;
        assert_eq!(
            db.get_rol_usuario_en_grupo(&group_id, "u_elena")?,
            RolGrupoNivel::Admin
        );

        // Admin (Elena) CAN promote Marco (Miembro) to Admin (Multi-Admin!)
        db.cambiar_rol_participante_autorizado("u_elena", &group_id, "u_marco", "rol_admin")?;
        assert_eq!(
            db.get_rol_usuario_en_grupo(&group_id, "u_marco")?,
            RolGrupoNivel::Admin
        );

        // Admin (Elena) CANNOT demote another Admin or expel Admin/Owner
        assert!(db
            .cambiar_rol_participante_autorizado("u_elena", &group_id, "u_marco", "rol_member")
            .is_err());
        assert!(db
            .expulsar_participante_autorizado("u_elena", &group_id, "u_marco")
            .is_err());
        assert!(db
            .expulsar_participante_autorizado("u_elena", &group_id, "u_owner")
            .is_err());

        // Admin (Elena) CAN expel Sofia (Miembro)
        db.expulsar_participante_autorizado("u_elena", &group_id, "u_sofia")?;
        assert_eq!(db.list_participantes(&group_id)?.len(), 3);

        // Only Propietario can demote Marco
        db.cambiar_rol_participante_autorizado("u_owner", &group_id, "u_marco", "rol_member")?;
        assert_eq!(
            db.get_rol_usuario_en_grupo(&group_id, "u_marco")?,
            RolGrupoNivel::Miembro
        );

        // When Propietario leaves, ownership transfers to oldest remaining Admin (Elena)
        db.salir_de_conversacion(&group_id, "u_owner")?;
        assert_eq!(
            db.get_rol_usuario_en_grupo(&group_id, "u_elena")?,
            RolGrupoNivel::Propietario
        );

        // New Propietario (Elena) can delete the entire group
        db.eliminar_grupo_completo("u_elena", &group_id)?;

        let _ = std::fs::remove_file(&temp_path);
        Ok(())
    }

    #[test]
    fn tracks_dynamic_unread_counts_and_iso_timestamps() -> DomainResult<()> {
        let temp_path = std::env::temp_dir().join(format!(
            "echo_unread_test_{}.db",
            uuid::Uuid::now_v7().simple()
        ));
        let db = EchoSqliteDatabase::initialize(&temp_path)?;
        insert_test_user(&db, "u_me", "Yo", "me_u", "me@test.com")?;
        insert_test_user(&db, "u_peer", "Elena", "elena_u", "elena@test.com")?;

        let dm_id = db.create_conversacion(
            "Elena",
            "Directo",
            None,
            &["u_me".to_owned(), "u_peer".to_owned()],
        )?;
        let grp_id = db.create_conversacion(
            "Equipo",
            "Grupo",
            Some("u_me"),
            &["u_me".to_owned(), "u_peer".to_owned()],
        )?;

        // Initial unread count is 0
        let initial_convs = db.list_conversaciones_for_user("u_me")?;
        assert_eq!(
            initial_convs.iter().map(|c| c.mensajes_no_leidos).sum::<usize>(),
            0
        );

        // Peer sends a message in DM -> unread becomes 1
        db.insert_mensaje("u_peer", &dm_id, "Mensaje nuevo", None, "tipo_texto")?;
        let after_dm = db.list_conversaciones_for_user("u_me")?;
        let dm = after_dm.iter().find(|c| c.id == dm_id);
        assert_eq!(dm.map(|c| c.mensajes_no_leidos), Some(1));
        assert!(dm
            .and_then(|c| c.ultima_actividad.as_deref())
            .is_some_and(|ts| ts.len() >= 19));

        // Peer sends a message in group -> total unread becomes 2
        db.insert_mensaje("u_peer", &grp_id, "Mensaje en grupo", None, "tipo_texto")?;
        let after_grp = db.list_conversaciones_for_user("u_me")?;
        assert_eq!(
            after_grp.iter().map(|c| c.mensajes_no_leidos).sum::<usize>(),
            2
        );

        // Marking DM as read drops its unread to 0 and total to 1
        db.marcar_conversacion_leida(&dm_id, "u_me")?;
        let after_read = db.list_conversaciones_for_user("u_me")?;
        assert_eq!(
            after_read
                .iter()
                .find(|c| c.id == dm_id)
                .map(|c| c.mensajes_no_leidos),
            Some(0)
        );
        assert_eq!(
            after_read.iter().map(|c| c.mensajes_no_leidos).sum::<usize>(),
            1
        );

        // Sending own message never increases own unread count
        db.insert_mensaje("u_me", &dm_id, "Respuesta propia", None, "tipo_texto")?;
        let after_own = db.list_conversaciones_for_user("u_me")?;
        assert_eq!(
            after_own
                .iter()
                .find(|c| c.id == dm_id)
                .map(|c| c.mensajes_no_leidos),
            Some(0)
        );

        let _ = std::fs::remove_file(&temp_path);
        Ok(())
    }
}
