//! SQLite DDL schema implementing the exact 13 Entity-Relationship Model (MER) tables
//! plus an `FTS5` virtual table for instant full-text and `#marca` cluster search.

/// Path to the persistent local SQLite database file in the application root directory.
pub const DEFAULT_DATABASE_PATH: &str = "./echo_chat.db";

/// Exact DDL script for the 13 MER tables, foreign key enforcement, and `FTS5` search index.
pub const MER_SCHEMA_DDL: &str = r"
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

CREATE TABLE IF NOT EXISTS SOLICITUDES (
    id_solicitante TEXT NOT NULL,
    id_solicitado TEXT NOT NULL,
    fecha_envio TEXT NOT NULL,
    PRIMARY KEY (id_solicitante, id_solicitado),
    FOREIGN KEY (id_solicitante) REFERENCES USUARIOS(id),
    FOREIGN KEY (id_solicitado) REFERENCES USUARIOS(id)
);

CREATE TABLE IF NOT EXISTS AMIGOS (
    id_usuario_1 TEXT NOT NULL,
    id_usuario_2 TEXT NOT NULL,
    fecha_inicio TEXT NOT NULL,
    PRIMARY KEY (id_usuario_1, id_usuario_2),
    FOREIGN KEY (id_usuario_1) REFERENCES USUARIOS(id),
    FOREIGN KEY (id_usuario_2) REFERENCES USUARIOS(id)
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
    FOREIGN KEY (id_usuario) REFERENCES USUARIOS(id),
    FOREIGN KEY (id_conversacion) REFERENCES CONVERSACION(id)
);

CREATE TABLE IF NOT EXISTS PARTICIPANTES (
    id_conversacion TEXT NOT NULL,
    id_usuario TEXT NOT NULL,
    fecha_union TEXT NOT NULL,
    id_ultimo_mensaje_leido TEXT,
    PRIMARY KEY (id_conversacion, id_usuario),
    FOREIGN KEY (id_conversacion) REFERENCES CONVERSACION(id),
    FOREIGN KEY (id_usuario) REFERENCES USUARIOS(id),
    FOREIGN KEY (id_ultimo_mensaje_leido) REFERENCES MENSAJES(id)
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
    FOREIGN KEY (id_autor) REFERENCES USUARIOS(id),
    FOREIGN KEY (id_conversacion) REFERENCES CONVERSACION(id),
    FOREIGN KEY (id_mensaje_respondido) REFERENCES MENSAJES(id),
    FOREIGN KEY (id_tipo_mensaje) REFERENCES TIPO_MENSAJE(id)
);

CREATE TABLE IF NOT EXISTS FECHAS_OCUPADAS (
    id TEXT PRIMARY KEY,
    id_usuario TEXT NOT NULL,
    fecha_inicio TEXT NOT NULL,
    fecha_fin TEXT NOT NULL,
    motivo TEXT,
    FOREIGN KEY (id_usuario) REFERENCES USUARIOS(id)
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
    FOREIGN KEY (id_usuario) REFERENCES USUARIOS(id),
    FOREIGN KEY (id_proveedor) REFERENCES PROVEEDORES_CALENDARIO(id)
);

CREATE TABLE IF NOT EXISTS HORARIOS_SEMANALES (
    id TEXT PRIMARY KEY,
    id_usuario TEXT NOT NULL,
    nombre_horario TEXT NOT NULL,
    dias_semana TEXT NOT NULL,
    hora_inicio TEXT NOT NULL,
    hora_fin TEXT NOT NULL,
    FOREIGN KEY (id_usuario) REFERENCES USUARIOS(id)
);

CREATE TABLE IF NOT EXISTS CONFIGURACION_DISPOSITIVO (
    id TEXT PRIMARY KEY,
    gpu_nombre TEXT NOT NULL,
    codec_preferido TEXT NOT NULL,
    monitor_ancho_nativo INTEGER NOT NULL,
    monitor_alto_nativo INTEGER NOT NULL,
    res_captura_ancho INTEGER NOT NULL,
    res_captura_alto INTEGER NOT NULL,
    fps INTEGER NOT NULL,
    bitrate_mbps INTEGER NOT NULL,
    audio_sample_rate_hz INTEGER NOT NULL,
    audio_bit_depth INTEGER NOT NULL,
    modo_audio_llamada TEXT NOT NULL,
    fecha_sondeo TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS CHATS_SILENCIADOS (
    id_conversacion TEXT PRIMARY KEY,
    silenciado_hasta INTEGER
);

CREATE INDEX IF NOT EXISTS idx_horarios_semanales_usuario
    ON HORARIOS_SEMANALES(id_usuario);

CREATE INDEX IF NOT EXISTS idx_mensajes_conversacion_fecha
    ON MENSAJES(id_conversacion, fecha_envio);

CREATE INDEX IF NOT EXISTS idx_fechas_ocupadas_usuario
    ON FECHAS_OCUPADAS(id_usuario, fecha_inicio);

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
";
