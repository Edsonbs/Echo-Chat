//! Production PostgreSQL 16+ MER schema for `echo-server`.
//!
//! Designed for high concurrency (MVCC row-level locking, zero global DB mutex),
//! millions of messages (`BIGSERIAL` monotonic sequence + composite B-tree + native `tsvector` GIN),
//! strict case-insensitive uniqueness on email, `@handle`, and display name (`LOWER(...)` unique indexes),
//! and ZERO pre-created demo users, groups, or messages (only static reference catalogs).

use sqlx::PgPool;

/// Ordered idempotent PostgreSQL DDL statements creating all MER tables,
/// case-insensitive unique expression indexes, high-scale composite indexes,
/// and native Spanish full-text `tsvector` GIN index.
pub const PG_SCHEMA_STATEMENTS: &[&str] = &[
    // 1. Static presence status catalog
    "CREATE TABLE IF NOT EXISTS estados (
        seq BIGSERIAL NOT NULL,
        id TEXT PRIMARY KEY,
        nombre TEXT NOT NULL UNIQUE,
        descripcion TEXT
    )",
    // 2. Registered accounts (strict 1 account per email + case-insensitive unique name & @handle)
    "CREATE TABLE IF NOT EXISTS usuarios (
        id TEXT PRIMARY KEY,
        nombre TEXT NOT NULL,
        correo TEXT NOT NULL,
        contrasena TEXT NOT NULL,
        fecha_creacion TEXT NOT NULL,
        descripcion TEXT,
        estado TEXT NOT NULL REFERENCES estados(id),
        url_foto_perfil TEXT,
        id_publico TEXT NOT NULL,
        ultima_conexion TEXT
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS uq_usuarios_correo_lower ON usuarios (LOWER(correo))",
    "CREATE UNIQUE INDEX IF NOT EXISTS uq_usuarios_handle_lower ON usuarios (LOWER(id_publico))",
    "CREATE UNIQUE INDEX IF NOT EXISTS uq_usuarios_nombre_lower ON usuarios (LOWER(nombre))",
    // 3. Hashed bearer sessions (SHA-256 token digest; zero plaintext tokens at rest)
    "CREATE TABLE IF NOT EXISTS sesiones (
        token_hash TEXT PRIMARY KEY,
        id_usuario TEXT NOT NULL REFERENCES usuarios(id) ON DELETE CASCADE,
        creado_en TEXT NOT NULL,
        expira_en TEXT NOT NULL,
        revocado BOOLEAN NOT NULL DEFAULT FALSE
    )",
    "CREATE INDEX IF NOT EXISTS idx_sesiones_usuario ON sesiones (id_usuario)",
    "CREATE INDEX IF NOT EXISTS idx_sesiones_expira ON sesiones (expira_en)",
    // 4. Friend requests
    "CREATE TABLE IF NOT EXISTS solicitudes (
        id_solicitante TEXT NOT NULL REFERENCES usuarios(id) ON DELETE CASCADE,
        id_solicitado TEXT NOT NULL REFERENCES usuarios(id) ON DELETE CASCADE,
        fecha_envio TEXT NOT NULL,
        PRIMARY KEY (id_solicitante, id_solicitado)
    )",
    "CREATE INDEX IF NOT EXISTS idx_solicitudes_solicitado ON solicitudes (id_solicitado)",
    // 5. Accepted friendships
    "CREATE TABLE IF NOT EXISTS amigos (
        id_usuario_1 TEXT NOT NULL REFERENCES usuarios(id) ON DELETE CASCADE,
        id_usuario_2 TEXT NOT NULL REFERENCES usuarios(id) ON DELETE CASCADE,
        fecha_inicio TEXT NOT NULL,
        PRIMARY KEY (id_usuario_1, id_usuario_2)
    )",
    "CREATE INDEX IF NOT EXISTS idx_amigos_u2 ON amigos (id_usuario_2)",
    // 6. Group role catalog
    "CREATE TABLE IF NOT EXISTS roles (
        id TEXT PRIMARY KEY,
        nombre TEXT NOT NULL UNIQUE,
        descripcion TEXT
    )",
    // 7. Conversations (1-on-1 DMs where id_propietario IS NULL, and groups)
    "CREATE TABLE IF NOT EXISTS conversacion (
        seq BIGSERIAL NOT NULL,
        id TEXT PRIMARY KEY,
        fecha_creacion TEXT NOT NULL,
        nombre TEXT,
        url_foto TEXT,
        id_propietario TEXT REFERENCES usuarios(id) ON DELETE SET NULL,
        descripcion TEXT
    )",
    "CREATE INDEX IF NOT EXISTS idx_conversacion_seq ON conversacion (seq DESC)",
    // 8. Group role assignments
    "CREATE TABLE IF NOT EXISTS permisos_grupo (
        id_rol TEXT NOT NULL REFERENCES roles(id),
        id_usuario TEXT NOT NULL REFERENCES usuarios(id) ON DELETE CASCADE,
        id_conversacion TEXT NOT NULL REFERENCES conversacion(id) ON DELETE CASCADE,
        PRIMARY KEY (id_rol, id_usuario, id_conversacion)
    )",
    "CREATE INDEX IF NOT EXISTS idx_permisos_conv_user ON permisos_grupo (id_conversacion, id_usuario)",
    // 9. Message types catalog
    "CREATE TABLE IF NOT EXISTS tipo_mensaje (
        id TEXT PRIMARY KEY,
        nombre TEXT NOT NULL UNIQUE,
        descripcion TEXT
    )",
    // 10. Chat messages with monotonic `seq` (replaces SQLite rowid) + generated Spanish `tsvector`
    "CREATE TABLE IF NOT EXISTS mensajes (
        seq BIGSERIAL NOT NULL UNIQUE,
        id TEXT PRIMARY KEY,
        id_autor TEXT NOT NULL REFERENCES usuarios(id) ON DELETE CASCADE,
        id_conversacion TEXT NOT NULL REFERENCES conversacion(id) ON DELETE CASCADE,
        contenido TEXT NOT NULL,
        fecha_envio TEXT NOT NULL,
        id_mensaje_respondido TEXT REFERENCES mensajes(id) ON DELETE SET NULL,
        id_tipo_mensaje TEXT NOT NULL REFERENCES tipo_mensaje(id),
        contenido_tsv TSVECTOR GENERATED ALWAYS AS (to_tsvector('spanish', COALESCE(contenido, ''))) STORED
    )",
    "CREATE INDEX IF NOT EXISTS idx_mensajes_conv_seq ON mensajes (id_conversacion, seq)",
    "CREATE INDEX IF NOT EXISTS idx_mensajes_conv_fecha ON mensajes (id_conversacion, fecha_envio)",
    "CREATE INDEX IF NOT EXISTS idx_mensajes_tsv ON mensajes USING GIN (contenido_tsv)",
    // 11. Conversation participants & read cursors (created after mensajes so FK resolves cleanly)
    "CREATE TABLE IF NOT EXISTS participantes (
        id_conversacion TEXT NOT NULL REFERENCES conversacion(id) ON DELETE CASCADE,
        id_usuario TEXT NOT NULL REFERENCES usuarios(id) ON DELETE CASCADE,
        fecha_union TEXT NOT NULL,
        id_ultimo_mensaje_leido TEXT REFERENCES mensajes(id) ON DELETE SET NULL,
        PRIMARY KEY (id_conversacion, id_usuario)
    )",
    "CREATE INDEX IF NOT EXISTS idx_participantes_usuario ON participantes (id_usuario)",
    // 12. Content-addressed deduplicated attachment blobs (1 physical file per SHA-256 hash)
    "CREATE TABLE IF NOT EXISTS adjuntos_blob (
        sha256 TEXT PRIMARY KEY,
        storage_name TEXT NOT NULL,
        tamano_bytes BIGINT NOT NULL,
        es_imagen BOOLEAN NOT NULL DEFAULT FALSE,
        creado_en TEXT NOT NULL
    )",
    // 13. Per-message attachment bindings (reference-counted against adjuntos_blob)
    "CREATE TABLE IF NOT EXISTS adjuntos (
        archivo_id TEXT PRIMARY KEY,
        id_conversacion TEXT NOT NULL REFERENCES conversacion(id) ON DELETE CASCADE,
        id_autor TEXT NOT NULL REFERENCES usuarios(id) ON DELETE CASCADE,
        nombre_original TEXT NOT NULL,
        tamano_bytes BIGINT NOT NULL,
        es_imagen BOOLEAN NOT NULL DEFAULT FALSE,
        creado_en TEXT NOT NULL,
        sha256 TEXT,
        storage_name TEXT
    )",
    "CREATE INDEX IF NOT EXISTS idx_adjuntos_conv ON adjuntos (id_conversacion)",
    "CREATE INDEX IF NOT EXISTS idx_adjuntos_sha256 ON adjuntos (sha256)",
    "CREATE INDEX IF NOT EXISTS idx_adjuntos_storage ON adjuntos (storage_name)",
    // 14. Temporary group timeouts (10 discrete levels: 30s .. 1w)
    "CREATE TABLE IF NOT EXISTS expulsiones_temporales (
        id_conversacion TEXT NOT NULL REFERENCES conversacion(id) ON DELETE CASCADE,
        id_usuario TEXT NOT NULL REFERENCES usuarios(id) ON DELETE CASCADE,
        expulsado_por TEXT NOT NULL,
        expira_en TEXT NOT NULL,
        PRIMARY KEY (id_conversacion, id_usuario)
    )",
    "CREATE INDEX IF NOT EXISTS idx_expulsiones_expira ON expulsiones_temporales (expira_en)",
    // 15. 10-minute 6-digit email verification challenges (register & login 2FA)
    "CREATE TABLE IF NOT EXISTS codigos_verificacion (
        id TEXT PRIMARY KEY,
        correo TEXT NOT NULL,
        proposito TEXT NOT NULL,
        codigo_hash TEXT NOT NULL,
        payload_json TEXT NOT NULL,
        expira_en TEXT NOT NULL,
        intentos INTEGER NOT NULL DEFAULT 0,
        creado_en TEXT NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_codigos_expira ON codigos_verificacion (expira_en)",
    // 16. Personal busy calendar dates
    "CREATE TABLE IF NOT EXISTS fechas_ocupadas (
        id TEXT PRIMARY KEY,
        id_usuario TEXT NOT NULL REFERENCES usuarios(id) ON DELETE CASCADE,
        fecha_inicio TEXT NOT NULL,
        fecha_fin TEXT NOT NULL,
        motivo TEXT
    )",
    "CREATE INDEX IF NOT EXISTS idx_fechas_ocupadas_u ON fechas_ocupadas (id_usuario, fecha_inicio)",
    // 17. External calendar provider catalog
    "CREATE TABLE IF NOT EXISTS proveedores_calendario (
        id TEXT PRIMARY KEY,
        nombre TEXT NOT NULL UNIQUE,
        descripcion TEXT
    )",
    // 18. External calendar OAuth tokens
    "CREATE TABLE IF NOT EXISTS integracion_calendarios (
        id TEXT PRIMARY KEY,
        id_usuario TEXT NOT NULL REFERENCES usuarios(id) ON DELETE CASCADE,
        id_proveedor TEXT NOT NULL REFERENCES proveedores_calendario(id),
        token_acceso TEXT NOT NULL,
        token_renovar TEXT,
        fecha_expiracion TEXT
    )",
    // 19. Recurring weekly schedule profiles
    "CREATE TABLE IF NOT EXISTS horarios_semanales (
        seq BIGSERIAL NOT NULL,
        id TEXT PRIMARY KEY,
        id_usuario TEXT NOT NULL REFERENCES usuarios(id) ON DELETE CASCADE,
        nombre_horario TEXT NOT NULL,
        dias_semana TEXT NOT NULL,
        hora_inicio TEXT NOT NULL,
        hora_fin TEXT NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_horarios_u ON horarios_semanales (id_usuario, seq)",
    // 20. Store-and-Forward ephemeral delivery queue (WhatsApp/Signal model, 30-day TTL)
    //     + per-account encrypted backup secret + decoupled reply/read references.
    "ALTER TABLE usuarios ADD COLUMN IF NOT EXISTS backup_secret TEXT",
    "ALTER TABLE mensajes DROP CONSTRAINT IF EXISTS mensajes_id_mensaje_respondido_fkey",
    "ALTER TABLE participantes DROP CONSTRAINT IF EXISTS participantes_id_ultimo_mensaje_leido_fkey",
    "ALTER TABLE mensajes ADD COLUMN IF NOT EXISTS respuesta_autor_snap TEXT",
    "ALTER TABLE mensajes ADD COLUMN IF NOT EXISTS respuesta_preview_snap TEXT",
    "CREATE TABLE IF NOT EXISTS mensaje_entregas_pendientes (
        id_mensaje TEXT NOT NULL REFERENCES mensajes(id) ON DELETE CASCADE,
        id_conversacion TEXT NOT NULL REFERENCES conversacion(id) ON DELETE CASCADE,
        id_destinatario TEXT NOT NULL REFERENCES usuarios(id) ON DELETE CASCADE,
        id_autor TEXT NOT NULL REFERENCES usuarios(id) ON DELETE CASCADE,
        creado_en TEXT NOT NULL,
        expira_en TEXT NOT NULL,
        PRIMARY KEY (id_mensaje, id_destinatario)
    )",
    "CREATE INDEX IF NOT EXISTS idx_entregas_dest_conv ON mensaje_entregas_pendientes (id_destinatario, id_conversacion)",
    "CREATE INDEX IF NOT EXISTS idx_entregas_expira ON mensaje_entregas_pendientes (expira_en)",
    "CREATE TABLE IF NOT EXISTS mensaje_errores_entrega (
        id TEXT PRIMARY KEY,
        id_autor TEXT NOT NULL REFERENCES usuarios(id) ON DELETE CASCADE,
        id_mensaje TEXT NOT NULL,
        id_conversacion TEXT NOT NULL REFERENCES conversacion(id) ON DELETE CASCADE,
        id_destinatario TEXT NOT NULL,
        destinatario_nombre TEXT NOT NULL,
        creado_en TEXT NOT NULL,
        expira_en TEXT NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_errores_entrega_autor ON mensaje_errores_entrega (id_autor)",
    "CREATE INDEX IF NOT EXISTS idx_errores_entrega_expira ON mensaje_errores_entrega (expira_en)",
    "CREATE TABLE IF NOT EXISTS adjunto_descargas_pendientes (
        archivo_id TEXT NOT NULL REFERENCES adjuntos(archivo_id) ON DELETE CASCADE,
        id_destinatario TEXT NOT NULL REFERENCES usuarios(id) ON DELETE CASCADE,
        expira_en TEXT NOT NULL,
        PRIMARY KEY (archivo_id, id_destinatario)
    )",
    "CREATE INDEX IF NOT EXISTS idx_adj_desc_expira ON adjunto_descargas_pendientes (expira_en)",
];

/// Applies the full idempotent PostgreSQL schema and seeds ONLY static reference catalogs
/// (zero demo users, zero demo groups, zero demo messages).
pub async fn initialize_pg_schema(pool: &PgPool) -> Result<(), String> {
    for stmt in PG_SCHEMA_STATEMENTS {
        sqlx::query(stmt)
            .execute(pool)
            .await
            .map_err(|e| format!("PostgreSQL schema statement failed: {e}"))?;
    }

    seed_static_catalogs(pool).await
}

/// Seeds ONLY static reference lookup tables (`ESTADOS`, `ROLES`, `TIPO_MENSAJE`, `PROVEEDORES_CALENDARIO`).
async fn seed_static_catalogs(pool: &PgPool) -> Result<(), String> {
    let seed_queries: &[&str] = &[
        "INSERT INTO estados (id, nombre, descripcion) VALUES
            ('est_online',  'En línea',     'Disponible para chatear y llamadas 2D/3D'),
            ('est_spatial', 'En Sala 3D',   'Conectado actualmente en llamada de voz'),
            ('est_idle',    'Ausente',      'Inactivo temporalmente'),
            ('est_dnd',     'No molestar',  'Notificaciones silenciadas'),
            ('est_offline', 'Desconectado', 'Sin sesión activa')
         ON CONFLICT (id) DO NOTHING",
        "INSERT INTO roles (id, nombre, descripcion) VALUES
            ('rol_owner',  'Propietario',   'Control total: puede expulsar admins, transferir propiedad o eliminar el grupo'),
            ('rol_admin',  'Administrador', 'Puede editar el grupo, añadir miembros, ascender a admin y expulsar miembros'),
            ('rol_member', 'Miembro',       'Participante estándar del grupo')
         ON CONFLICT (id) DO NOTHING",
        "INSERT INTO tipo_mensaje (id, nombre, descripcion) VALUES
            ('tipo_texto',     'Texto',     'Mensaje estándar con soporte de #etiquetas y @menciones'),
            ('tipo_hilo',      'Hilo',      'Respuesta contextual citada'),
            ('tipo_media',     'Media',     'Audio o nota de voz Hi-Fi'),
            ('medios',         'Medios',    'Imagen compartida (JPG/JPEG/JXL/HEIC/WEBP/PNG/SVG/GIF)'),
            ('documento',      'Documento', 'Archivo adjunto compartido'),
            ('tipo_enlace',    'Enlace',    'Enlace web enriquecido'),
            ('tipo_eliminado', 'Eliminado', 'Mensaje o medio eliminado por su autor'),
            ('tipo_llamada',   'Llamada',   'Registro automático de duración de llamada')
         ON CONFLICT (id) DO NOTHING",
        "INSERT INTO proveedores_calendario (id, nombre, descripcion) VALUES
            ('prov_google',  'Google Calendar', 'Sincronización OAuth2 con Google Calendar'),
            ('prov_outlook', 'Outlook / 365',   'Sincronización con Microsoft Graph Calendar'),
            ('prov_apple',   'Apple iCloud',    'Sincronización CalDAV con iCloud')
         ON CONFLICT (id) DO NOTHING",
    ];

    for q in seed_queries {
        sqlx::query(q)
            .execute(pool)
            .await
            .map_err(|e| format!("PostgreSQL static catalog seed failed: {e}"))?;
    }

    Ok(())
}
