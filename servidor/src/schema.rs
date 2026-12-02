//! Production SQLite MER schema for `echo-server`.
//!
//! Seeds ONLY static catalog tables (`ESTADOS`, `ROLES`, `TIPO_MENSAJE`, `PROVEEDORES_CALENDARIO`).
//! Contains ZERO pre-created demo users, ZERO demo groups, and ZERO demo messages.

use rusqlite::Connection;

/// Complete DDL for the 13 MER tables + `HORARIOS_SEMANALES` + `SESIONES` + `ADJUNTOS` + `MENSAJES_FTS`.
pub const SERVER_SCHEMA_DDL: &str = r"
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS ESTADOS (
    id TEXT PRIMARY KEY,
    nombre TEXT NOT NULL UNIQUE,
    descripcion TEXT
);

CREATE TABLE IF NOT EXISTS USUARIOS (
    id TEXT PRIMARY KEY,
    nombre TEXT NOT NULL UNIQUE,
    correo TEXT NOT NULL UNIQUE,
    contrasena TEXT NOT NULL,
    fecha_creacion TEXT NOT NULL,
    descripcion TEXT,
    estado TEXT NOT NULL,
    url_foto_perfil TEXT,
    id_publico TEXT NOT NULL UNIQUE,
    ultima_conexion TEXT,
    FOREIGN KEY (estado) REFERENCES ESTADOS(id)
);

CREATE TABLE IF NOT EXISTS SESIONES (
    token_hash TEXT PRIMARY KEY,
    id_usuario TEXT NOT NULL,
    creado_en TEXT NOT NULL,
    expira_en TEXT NOT NULL,
    revocado INTEGER NOT NULL DEFAULT 0,
    FOREIGN KEY (id_usuario) REFERENCES USUARIOS(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS SOLICITUDES (
    id_solicitante TEXT NOT NULL,
    id_solicitado TEXT NOT NULL,
    fecha_envio TEXT NOT NULL,
    PRIMARY KEY (id_solicitante, id_solicitado),
    FOREIGN KEY (id_solicitante) REFERENCES USUARIOS(id) ON DELETE CASCADE,
    FOREIGN KEY (id_solicitado) REFERENCES USUARIOS(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS AMIGOS (
    id_usuario_1 TEXT NOT NULL,
    id_usuario_2 TEXT NOT NULL,
    fecha_inicio TEXT NOT NULL,
    PRIMARY KEY (id_usuario_1, id_usuario_2),
    FOREIGN KEY (id_usuario_1) REFERENCES USUARIOS(id) ON DELETE CASCADE,
    FOREIGN KEY (id_usuario_2) REFERENCES USUARIOS(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS ROLES (
    id TEXT PRIMARY KEY,
    nombre TEXT NOT NULL UNIQUE,
    descripcion TEXT
);

CREATE TABLE IF NOT EXISTS CONVERSACION (
    id TEXT PRIMARY KEY,
    fecha_creacion TEXT NOT NULL,
    nombre TEXT,
    url_foto TEXT,
    id_propietario TEXT,
    descripcion TEXT,
    FOREIGN KEY (id_propietario) REFERENCES USUARIOS(id)
);

CREATE TABLE IF NOT EXISTS PERMISOS_GRUPO (
    id_rol TEXT NOT NULL,
    id_usuario TEXT NOT NULL,
    id_conversacion TEXT NOT NULL,
    PRIMARY KEY (id_rol, id_usuario, id_conversacion),
    FOREIGN KEY (id_rol) REFERENCES ROLES(id),
    FOREIGN KEY (id_usuario) REFERENCES USUARIOS(id) ON DELETE CASCADE,
    FOREIGN KEY (id_conversacion) REFERENCES CONVERSACION(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS PARTICIPANTES (
    id_conversacion TEXT NOT NULL,
    id_usuario TEXT NOT NULL,
    fecha_union TEXT NOT NULL,
    id_ultimo_mensaje_leido TEXT,
    PRIMARY KEY (id_conversacion, id_usuario),
    FOREIGN KEY (id_conversacion) REFERENCES CONVERSACION(id) ON DELETE CASCADE,
    FOREIGN KEY (id_usuario) REFERENCES USUARIOS(id) ON DELETE CASCADE,
    FOREIGN KEY (id_ultimo_mensaje_leido) REFERENCES MENSAJES(id) ON DELETE SET NULL
);

CREATE TABLE IF NOT EXISTS TIPO_MENSAJE (
    id TEXT PRIMARY KEY,
    nombre TEXT NOT NULL UNIQUE,
    descripcion TEXT
);

CREATE TABLE IF NOT EXISTS MENSAJES (
    id TEXT PRIMARY KEY,
    id_autor TEXT NOT NULL,
    id_conversacion TEXT NOT NULL,
    contenido TEXT NOT NULL,
    fecha_envio TEXT NOT NULL,
    id_mensaje_respondido TEXT,
    id_tipo_mensaje TEXT NOT NULL,
    FOREIGN KEY (id_autor) REFERENCES USUARIOS(id) ON DELETE CASCADE,
    FOREIGN KEY (id_conversacion) REFERENCES CONVERSACION(id) ON DELETE CASCADE,
    FOREIGN KEY (id_mensaje_respondido) REFERENCES MENSAJES(id) ON DELETE SET NULL,
    FOREIGN KEY (id_tipo_mensaje) REFERENCES TIPO_MENSAJE(id)
);

CREATE TABLE IF NOT EXISTS ADJUNTOS (
    archivo_id TEXT PRIMARY KEY,
    id_conversacion TEXT NOT NULL,
    id_autor TEXT NOT NULL,
    nombre_original TEXT NOT NULL,
    tamano_bytes INTEGER NOT NULL,
    es_imagen INTEGER NOT NULL DEFAULT 0,
    creado_en TEXT NOT NULL,
    sha256 TEXT,
    storage_name TEXT,
    FOREIGN KEY (id_conversacion) REFERENCES CONVERSACION(id) ON DELETE CASCADE,
    FOREIGN KEY (id_autor) REFERENCES USUARIOS(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS ADJUNTOS_BLOB (
    sha256 TEXT PRIMARY KEY,
    storage_name TEXT NOT NULL,
    tamano_bytes INTEGER NOT NULL,
    es_imagen INTEGER NOT NULL DEFAULT 0,
    creado_en TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS EXPULSIONES_TEMPORALES (
    id_conversacion TEXT NOT NULL,
    id_usuario TEXT NOT NULL,
    expulsado_por TEXT NOT NULL,
    expira_en TEXT NOT NULL,
    PRIMARY KEY (id_conversacion, id_usuario),
    FOREIGN KEY (id_conversacion) REFERENCES CONVERSACION(id) ON DELETE CASCADE,
    FOREIGN KEY (id_usuario) REFERENCES USUARIOS(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS CODIGOS_VERIFICACION (
    id TEXT PRIMARY KEY,
    correo TEXT NOT NULL,
    proposito TEXT NOT NULL,
    codigo_hash TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    expira_en TEXT NOT NULL,
    intentos INTEGER NOT NULL DEFAULT 0,
    creado_en TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS FECHAS_OCUPADAS (
    id TEXT PRIMARY KEY,
    id_usuario TEXT NOT NULL,
    fecha_inicio TEXT NOT NULL,
    fecha_fin TEXT NOT NULL,
    motivo TEXT,
    FOREIGN KEY (id_usuario) REFERENCES USUARIOS(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS PROVEEDORES_CALENDARIO (
    id TEXT PRIMARY KEY,
    nombre TEXT NOT NULL UNIQUE,
    descripcion TEXT
);

CREATE TABLE IF NOT EXISTS INTEGRACION_CALENDARIOS (
    id TEXT PRIMARY KEY,
    id_usuario TEXT NOT NULL,
    id_proveedor TEXT NOT NULL,
    token_acceso TEXT NOT NULL,
    token_renovar TEXT,
    fecha_expiracion TEXT,
    FOREIGN KEY (id_usuario) REFERENCES USUARIOS(id) ON DELETE CASCADE,
    FOREIGN KEY (id_proveedor) REFERENCES PROVEEDORES_CALENDARIO(id)
);

CREATE TABLE IF NOT EXISTS HORARIOS_SEMANALES (
    id TEXT PRIMARY KEY,
    id_usuario TEXT NOT NULL,
    nombre_horario TEXT NOT NULL,
    dias_semana TEXT NOT NULL,
    hora_inicio TEXT NOT NULL,
    hora_fin TEXT NOT NULL,
    FOREIGN KEY (id_usuario) REFERENCES USUARIOS(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_sesiones_usuario ON SESIONES(id_usuario);
CREATE INDEX IF NOT EXISTS idx_mensajes_conv ON MENSAJES(id_conversacion, fecha_envio);
CREATE INDEX IF NOT EXISTS idx_fechas_ocupadas_u ON FECHAS_OCUPADAS(id_usuario, fecha_inicio);
CREATE INDEX IF NOT EXISTS idx_horarios_u ON HORARIOS_SEMANALES(id_usuario);
CREATE INDEX IF NOT EXISTS idx_adjuntos_conv ON ADJUNTOS(id_conversacion);

CREATE VIRTUAL TABLE IF NOT EXISTS MENSAJES_FTS USING fts5(
    id UNINDEXED,
    id_conversacion UNINDEXED,
    contenido
);

CREATE TRIGGER IF NOT EXISTS trg_mensajes_fts_insert
AFTER INSERT ON MENSAJES
BEGIN
    INSERT INTO MENSAJES_FTS(id, id_conversacion, contenido)
    VALUES (new.id, new.id_conversacion, new.contenido);
END;

CREATE TRIGGER IF NOT EXISTS trg_mensajes_fts_delete
AFTER DELETE ON MENSAJES
BEGIN
    DELETE FROM MENSAJES_FTS WHERE id = old.id;
END;

CREATE TRIGGER IF NOT EXISTS trg_mensajes_fts_update
AFTER UPDATE OF contenido ON MENSAJES
BEGIN
    DELETE FROM MENSAJES_FTS WHERE id = old.id;
    INSERT INTO MENSAJES_FTS(id, id_conversacion, contenido)
    VALUES (new.id, new.id_conversacion, new.contenido);
END;
";

/// Safely applies additive migrations to existing production SQLite databases.
pub fn run_schema_migrations(conn: &Connection) {
    // Ignore errors when columns already exist on upgraded databases.
    let _ = conn.execute("ALTER TABLE ADJUNTOS ADD COLUMN sha256 TEXT", []);
    let _ = conn.execute("ALTER TABLE ADJUNTOS ADD COLUMN storage_name TEXT", []);
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_adjuntos_sha256 ON ADJUNTOS(sha256)",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_adjuntos_storage ON ADJUNTOS(storage_name)",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_expulsiones_expira ON EXPULSIONES_TEMPORALES(expira_en)",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_codigos_expira ON CODIGOS_VERIFICACION(expira_en)",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_participantes_usuario ON PARTICIPANTES(id_usuario)",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_amigos_u2 ON AMIGOS(id_usuario_2)",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_solicitudes_solicitado ON SOLICITUDES(id_solicitado)",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_permisos_conv_user ON PERMISOS_GRUPO(id_conversacion, id_usuario)",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_sesiones_expira ON SESIONES(expira_en)",
        [],
    );
}

/// Inserts ONLY static lookup reference tables (`ESTADOS`, `ROLES`, `TIPO_MENSAJE`, `PROVEEDORES_CALENDARIO`).
/// Strictly ZERO demo users, ZERO demo groups, ZERO demo messages!
pub fn seed_static_catalogs(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch(
        r"
INSERT OR IGNORE INTO ESTADOS (id, nombre, descripcion) VALUES
    ('est_online',  'En línea',     'Activo y disponible para mensajes o llamadas'),
    ('est_spatial', 'En Sala 3D',   'Conectado en Habitación Virtual 3D con audio HRTF'),
    ('est_idle',    'Ausente',      'Inactivo temporalmente'),
    ('est_dnd',     'No molestar',  'Notificaciones acústicas silenciadas'),
    ('est_offline', 'Desconectado', 'Fuera de línea');

INSERT OR IGNORE INTO ROLES (id, nombre, descripcion) VALUES
    ('rol_owner',  'Propietario',      'Control total del grupo, canales y calendario'),
    ('rol_admin',  'Administrador',    'Moderación de miembros, hilos y permisos'),
    ('rol_audio',  'Ingeniero DSP 3D', 'Streaming Opus y Screen Share'),
    ('rol_member', 'Miembro',          'Participación estándar en chat, hilos y sala 3D');

INSERT OR IGNORE INTO TIPO_MENSAJE (id, nombre, descripcion) VALUES
    ('tipo_texto',     'Texto',              'Mensaje de texto enriquecido con @ y #'),
    ('tipo_hilo',      'Hilo',               'Respuesta contextual dentro de un hilo'),
    ('tipo_media',     'Multimedia',         'Nota de voz o clip multimedia'),
    ('medios',         'Imagen / Medios',    'Imagen adjunta o pegada desde portapapeles'),
    ('documento',      'Documento',          'Archivo o documento adjunto'),
    ('tipo_enlace',    'Enlace Enriquecido', 'Enlace compartido'),
    ('tipo_sistema',   'Sistema',            'Evento del sistema'),
    ('tipo_llamada',   'Llamada',            'Registro automático de duración de llamada'),
    ('tipo_eliminado', 'Eliminado',          'Mensaje eliminado por el autor');

INSERT OR IGNORE INTO PROVEEDORES_CALENDARIO (id, nombre, descripcion) VALUES
    ('prov_google',  'Google Calendar',   'Sincronización con Google Calendar'),
    ('prov_outlook', 'Microsoft Outlook', 'Sincronización con Microsoft Outlook'),
    ('prov_apple',   'Apple iCloud',      'Sincronización con Apple iCloud');
",
    )
}
