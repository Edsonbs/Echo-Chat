//! Idempotent catalog seed for local client SQLite cache (`ESTADOS`, `ROLES`, `TIPO_MENSAJE`, `PROVEEDORES_CALENDARIO`).
//!
//! Strictly ZERO pre-created demo users, ZERO demo groups, and ZERO demo messages.

use rusqlite::Connection;

/// Placeholder fallback ID when no user is authenticated yet.
pub const LOCAL_USER_ID: &str = "";

/// Seeds ONLY static lookup tables inside a single transaction.
/// Never inserts demo users, friendships, conversations, or messages.
///
/// # Errors
///
/// Returns a [`rusqlite::Error`] if the seed transaction fails.
pub fn seed_if_empty(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch(CATALOG_SEED_SQL)?;
    Ok(())
}

const CATALOG_SEED_SQL: &str = r"
BEGIN TRANSACTION;

INSERT OR IGNORE INTO ESTADOS (id, nombre, descripcion) VALUES
    ('est_online',  'En línea',     'Activo y disponible para mensajes o llamadas'),
    ('est_spatial', 'En Sala 3D',   'Conectado en Habitación Virtual 3D con audio HRTF'),
    ('est_idle',    'Ausente',      'Inactivo temporalmente'),
    ('est_dnd',     'No molestar',  'Notificaciones acústicas silenciadas'),
    ('est_offline', 'Desconectado', 'Fuera de línea');

INSERT OR IGNORE INTO ROLES (id, nombre, descripcion) VALUES
    ('rol_owner',  'Propietario',      'Control total del grupo, canales y calendario'),
    ('rol_admin',  'Administrador',    'Moderación de miembros, hilos y permisos'),
    ('rol_audio',  'Ingeniero DSP 3D', 'Streaming Opus 510 kbps y Screen Share AV1'),
    ('rol_member', 'Miembro',          'Participación estándar en chat, hilos y sala 3D');

INSERT OR IGNORE INTO TIPO_MENSAJE (id, nombre, descripcion) VALUES
    ('tipo_texto',   'Texto',              'Mensaje de texto enriquecido con @ y #'),
    ('tipo_hilo',    'Hilo',               'Respuesta contextual dentro de un hilo'),
    ('tipo_media',   'Multimedia',         'Imagen comprimida, clip de audio o GIF'),
    ('medios',       'Imagen / Medios',    'Imagen adjunta o pegada desde portapapeles'),
    ('documento',    'Documento',          'Archivo o documento adjunto desde el PC'),
    ('tipo_enlace',  'Enlace Enriquecido', 'Tarjeta de enlace compartido'),
    ('tipo_sistema', 'Sistema',            'Evento de sala 3D o calendario sincronizado');

INSERT OR IGNORE INTO PROVEEDORES_CALENDARIO (id, nombre, descripcion) VALUES
    ('prov_google',  'Google Calendar',   'Sincronización bidireccional OAuth2 con Google Workspace'),
    ('prov_outlook', 'Microsoft Outlook', 'Sincronización con Microsoft Graph Calendar API'),
    ('prov_apple',   'Apple iCloud',      'Sincronización CalDAV con iCloud Calendar');

COMMIT;
";
