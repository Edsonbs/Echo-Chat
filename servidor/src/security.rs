//! Defense-in-depth cryptographic primitives, input validation, upload sanitization,
//! and sliding-window anti-brute-force rate limiting for `echo-server`.

use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use argon2::password_hash::SaltString;
use argon2::{Algorithm, Argon2, Params, PasswordHash, PasswordHasher, PasswordVerifier, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};

/// Maximum message body length in characters (prevents memory/DB abuse).
pub const MAX_MESSAGE_LEN: usize = 4_096;
/// Maximum uploaded profile avatar bytes (4 MB).
pub const MAX_AVATAR_BYTES: usize = 4 * 1024 * 1024;
/// Maximum uploaded chat attachment bytes (15 MB).
pub const MAX_ATTACHMENT_BYTES: usize = 15 * 1024 * 1024;
/// Maximum WebSocket JSON text frame payload bytes (64 KB — server carries ZERO call audio/video!).
pub const MAX_WS_PAYLOAD_BYTES: usize = 64 * 1024;
/// Session lifetime in days before re-authentication is required.
pub const SESSION_LIFETIME_DAYS: i64 = 30;
/// Verification code lifetime in seconds (10 minutes).
pub const VERIFICATION_CODE_TTL_SECS: i64 = 600;
/// Maximum allowed age in seconds for deleting an unseen message (5 minutes).
pub const MAX_DELETE_MESSAGE_SECS: i64 = 300;
/// Allowed discrete timeout levels (30s, 60s, 3m, 5m, 15m, 30m, 1h, 2h, 1d, 1w).
pub const ALLOWED_TIMEOUT_SECONDS: [u64; 10] = [
    30,
    60,
    180,
    300,
    900,
    1_800,
    3_600,
    7_200,
    86_400,
    604_800,
];

/// Curated allowlist of mainstream email providers enforced server-side during registration
/// (prevents fake/disposable/random domains even though client source is open).
pub const ALLOWED_EMAIL_DOMAINS: &[&str] = &[
    // Google
    "gmail.com",
    "googlemail.com",
    // Microsoft
    "outlook.com",
    "outlook.es",
    "hotmail.com",
    "hotmail.es",
    "live.com",
    "live.es",
    "msn.com",
    // Proton
    "proton.me",
    "protonmail.com",
    "protonmail.ch",
    "pm.me",
    // Apple
    "icloud.com",
    "me.com",
    "mac.com",
    // Yahoo
    "yahoo.com",
    "yahoo.es",
    "ymail.com",
    // Mainstream privacy & international providers
    "gmx.com",
    "gmx.es",
    "gmx.net",
    "zoho.com",
    "zohomail.eu",
    "tuta.com",
    "tuta.io",
    "tutanota.com",
    "fastmail.com",
    "aol.com",
    "mail.com",
];

/// Precomputed dummy Argon2id hash executed when a login email does not exist,
/// mitigating timing side-channel user enumeration.
const DUMMY_ARGON2_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$YWFhYWFhYWFhYWFhYWFhYQ$w5M8mL6o5G6K+0r4o7e6n5m4l3k2j1h0g9f8e7d6c5b";

fn build_argon2() -> Argon2<'static> {
    // OWASP 2024 recommended minimum for lightweight servers (19 MiB RAM, 2 iterations, 1 lane):
    // resistant to GPU cracking while avoiding CPU/RAM exhaustion on modest hardware.
    let params = Params::new(19_456, 2, 1, Some(32)).unwrap_or_default();
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

/// Hashes a plaintext password with Argon2id and a cryptographically random 128-bit OS salt.
pub fn hash_password(password: &str) -> Result<String, String> {
    let salt = SaltString::generate(&mut OsRng);
    build_argon2()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| format!("password hashing failed: {e}"))
}

/// Constant-time Argon2id password verification.
#[must_use]
pub fn verify_password(password: &str, stored_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored_hash) else {
        return false;
    };
    build_argon2()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Executes a dummy Argon2id check when an email is unknown so login response latency
/// does not leak whether an account exists.
pub fn dummy_password_check(password: &str) {
    let _ = verify_password(password, DUMMY_ARGON2_HASH);
}

/// Generates a cryptographically random 256-bit (64 hex chars) opaque session token.
#[must_use]
pub fn generate_session_token() -> String {
    let mut bytes = [0_u8; 32];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Hashes an opaque session token with SHA-256 before storing or querying `SESIONES`.
/// Even if the SQLite database file were compromised, active bearer tokens cannot be recovered.
#[must_use]
pub fn hash_token(raw_token: &str) -> String {
    sha256_bytes_hex(raw_token.as_bytes())
}

/// Computes lowercase hex SHA-256 digest of arbitrary bytes (used for token hashing & attachment deduplication).
#[must_use]
pub fn sha256_bytes_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Generates a cryptographically uniform 6-digit numeric verification code (`000000..=999999`) via `OsRng`.
#[must_use]
pub fn generate_verification_code() -> String {
    const LIMIT: u32 = 4_294_000_000;
    loop {
        let mut buf = [0_u8; 4];
        OsRng.fill_bytes(&mut buf);
        let n = u32::from_le_bytes(buf);
        if n < LIMIT {
            return format!("{:06}", n % 1_000_000);
        }
    }
}

/// Masks an email address for UI hints (e.g. `alice@gmail.com` -> `al***e@gmail.com`).
#[must_use]
pub fn mask_email(email: &str) -> String {
    let Some((local, domain)) = email.split_once('@') else {
        return "***".to_owned();
    };
    let chars: Vec<char> = local.chars().collect();
    if chars.len() <= 2 {
        format!("{}***@{domain}", chars.first().copied().unwrap_or('*'))
    } else {
        format!(
            "{}{}***{}@{domain}",
            chars[0],
            chars[1],
            chars[chars.len() - 1]
        )
    }
}

/// Returns `true` if `secs` matches one of the 10 discrete temporary timeout levels.
#[must_use]
pub fn is_valid_timeout_duration(secs: u64) -> bool {
    ALLOWED_TIMEOUT_SECONDS.contains(&secs)
}

/// Validates email syntax and length.
pub fn validate_email(email: &str) -> Result<String, &'static str> {
    let clean = email.trim().to_lowercase();
    if clean.len() < 5 || clean.len() > 120 {
        return Err("El correo debe tener entre 5 y 120 caracteres.");
    }
    let parts: Vec<&str> = clean.split('@').collect();
    if parts.len() != 2
        || parts[0].is_empty()
        || parts[1].len() < 3
        || !parts[1].contains('.')
        || clean.contains(char::is_whitespace)
    {
        return Err("Formato de correo electrónico inválido.");
    }
    Ok(clean)
}

/// Validates email syntax AND strictly enforces the server-side allowlist of popular email providers.
pub fn validate_popular_email(email: &str) -> Result<String, &'static str> {
    let clean = validate_email(email)?;
    let domain = clean.split('@').nth(1).unwrap_or_default();
    if !ALLOWED_EMAIL_DOMAINS.contains(&domain) {
        return Err(
            "Solo se permiten correos de proveedores populares (Gmail, Outlook, Hotmail, Proton, iCloud, Yahoo, etc.).",
        );
    }
    Ok(clean)
}

/// Validates public `@handle` (`3..=24` ASCII lowercase letters, digits, underscores).
pub fn validate_handle(handle: &str) -> Result<String, &'static str> {
    let clean = handle.trim().trim_start_matches('@').to_lowercase();
    if clean.len() < 3 || clean.len() > 24 {
        return Err("El identificador @usuario debe tener entre 3 y 24 caracteres.");
    }
    if !clean
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err("El @usuario solo puede contener letras minúsculas, números y guion bajo (_).");
    }
    Ok(clean)
}

/// Validates user display name (`2..=48` characters, no control characters).
pub fn validate_display_name(name: &str) -> Result<String, &'static str> {
    let clean = name.trim().to_owned();
    if clean.chars().count() < 2 || clean.chars().count() > 48 {
        return Err("El nombre visible debe tener entre 2 y 48 caracteres.");
    }
    if clean.chars().any(char::is_control) {
        return Err("El nombre contiene caracteres no permitidos.");
    }
    Ok(clean)
}

/// Enforces strong password policy (`>= 8` chars, `<= 128` chars to prevent DoS hashing).
pub fn validate_password(password: &str) -> Result<(), &'static str> {
    let len = password.chars().count();
    if len < 8 {
        return Err("La contraseña debe tener al menos 8 caracteres.");
    }
    if len > 128 {
        return Err("La contraseña no puede superar los 128 caracteres.");
    }
    Ok(())
}

/// Validates a safe server-generated storage filename (blocks path traversal `..`, `/`, `\`).
#[must_use]
pub fn is_safe_storage_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
}

/// Constant-time byte slice equality check (mitigates timing side-channels on 2FA verification hashes).
#[must_use]
pub fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Validates a 64-character lowercase/uppercase hex string (SHA-256 digest or X25519 public key).
#[must_use]
pub fn is_valid_hex_64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Validates an avatar/group photo field so modified clients CANNOT inject arbitrary external URLs
/// (blocks SSRF, IP-grabbing tracking pixels, and path traversal).
/// Accepts only: empty string, `#RRGGBB` hex color, or `/api/v1/avatars/av_<safe>.png`.
pub fn validate_safe_avatar_or_color(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.len() == 7
        && trimmed.starts_with('#')
        && trimmed.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
    {
        return Ok(trimmed.to_owned());
    }
    if let Some(fname) = trimmed.strip_prefix("/api/v1/avatars/") {
        if fname.starts_with("av_") && fname.ends_with(".png") && is_safe_storage_filename(fname) {
            return Ok(trimmed.to_owned());
        }
    }
    Err("Foto o color inválido: solo se permiten colores #RRGGBB o avatares subidos al servidor.")
}

/// Validates a presence status identifier against the static catalog.
pub fn validate_status_id(status: &str) -> Result<&'static str, &'static str> {
    match status.trim() {
        "est_online" => Ok("est_online"),
        "est_spatial" => Ok("est_spatial"),
        "est_idle" => Ok("est_idle"),
        "est_dnd" => Ok("est_dnd"),
        "est_offline" => Ok("est_offline"),
        _ => Err("Estado de presencia inválido."),
    }
}

/// Validates uploaded avatar bytes via real image decoding, center-crops to square,
/// resizes to max `256x256` RGBA, and re-encodes as clean PNG (neutralizing polyglots & EXIF leaks).
pub fn sanitize_avatar_image(raw_bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
    if raw_bytes.is_empty() || raw_bytes.len() > MAX_AVATAR_BYTES {
        return Err("La foto de perfil debe pesar menos de 4 MB.");
    }
    let format = image::guess_format(raw_bytes)
        .map_err(|_| "Formato de imagen no soportado (usa PNG, JPG o WebP).")?;
    if !matches!(
        format,
        image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP
    ) {
        return Err("Solo se permiten imágenes PNG, JPG o WebP para la foto de perfil.");
    }
    let decoded = image::load_from_memory_with_format(raw_bytes, format)
        .map_err(|_| "Imagen corrupta o inválida.")?;
    let side = decoded.width().min(decoded.height()).max(1);
    let x = (decoded.width().saturating_sub(side)) / 2;
    let y = (decoded.height().saturating_sub(side)) / 2;
    let square = decoded.crop_imm(x, y, side, side);
    let resized = square.resize_exact(256, 256, image::imageops::FilterType::Lanczos3);
    let mut out = Cursor::new(Vec::new());
    resized
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|_| "Error al procesar la imagen de perfil.")?;
    Ok(out.into_inner())
}

/// Returns `true` if `ext` or magic bytes correspond to a video container (strictly blocked to conserve server storage).
#[must_use]
pub fn is_video_payload(ext: &str, raw_bytes: &[u8]) -> bool {
    if matches!(
        ext,
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "3gp" | "3g2" | "mpg"
            | "mpeg" | "ogv" | "ts" | "mts" | "m2ts" | "vob" | "rmvb" | "rm" | "asf" | "divx"
            | "f4v" | "h264" | "h265" | "hevc" | "m2v" | "mxf" | "nut" | "qt" | "svi" | "y4m"
    ) {
        return true;
    }
    // Matroska / WebM EBML header
    if raw_bytes.len() >= 4 && raw_bytes[0..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        return true;
    }
    // AVI RIFF....AVI
    if raw_bytes.len() >= 12 && &raw_bytes[0..4] == b"RIFF" && &raw_bytes[8..12] == b"AVI " {
        return true;
    }
    // FLV header
    if raw_bytes.len() >= 4 && &raw_bytes[0..3] == b"FLV" && raw_bytes[3] == 0x01 {
        return true;
    }
    // ASF / WMV GUID header
    if raw_bytes.len() >= 16
        && raw_bytes[0..16]
            == [
                0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00,
                0x62, 0xCE, 0x6C,
            ]
    {
        return true;
    }
    // MPEG-PS / MPEG-1/2 pack & sequence start codes
    if raw_bytes.len() >= 4
        && (raw_bytes[0..4] == [0x00, 0x00, 0x01, 0xBA]
            || raw_bytes[0..4] == [0x00, 0x00, 0x01, 0xB3])
    {
        return true;
    }
    // Ogg container carrying Theora / Dirac / Ogg Skeleton video stream
    let head = &raw_bytes[..raw_bytes.len().min(64)];
    if head.len() >= 36
        && &head[0..4] == b"OggS"
        && (head.windows(7).any(|w| w == b"\x80theora")
            || head.windows(5).any(|w| w == b"BBCD\0")
            || head.windows(8).any(|w| w == b"fishead\0"))
    {
        return true;
    }
    // YUV4MPEG2 raw video header
    if raw_bytes.len() >= 9 && &raw_bytes[0..9] == b"YUV4MPEG2" {
        return true;
    }
    // ISOBMFF ftyp box: distinguish HEIC/JXL images from MP4/MOV/3GP videos!
    if raw_bytes.len() >= 12 && &raw_bytes[4..8] == b"ftyp" {
        let brand = &raw_bytes[8..12];
        let is_video_brand = matches!(
            brand,
            b"isom"
                | b"iso2"
                | b"iso5"
                | b"iso6"
                | b"mp41"
                | b"mp42"
                | b"M4V "
                | b"M4VH"
                | b"M4VP"
                | b"qt  "
                | b"avc1"
                | b"3gp4"
                | b"3gp5"
                | b"3gp6"
                | b"3g2a"
                | b"dash"
                | b"MSNV"
                | b"NDXC"
                | b"f4v "
        );
        if is_video_brand {
            return true;
        }
    }
    false
}

/// Sanitizes an attachment filename for safe inclusion inside HTTP `Content-Disposition` headers
/// (strips control chars, CRLF injection, quotes, and path separators).
#[must_use]
pub fn sanitize_download_filename(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '"' | '\\' | '/' | '\0'))
        .take(120)
        .collect();
    if cleaned.trim().is_empty() {
        "archivo.bin".to_owned()
    } else {
        cleaned
    }
}

/// Validates SVG bytes against active scripting / XSS vectors (`<script`, `javascript:`, inline `on*=` handlers).
fn is_safe_svg_payload(raw_bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(raw_bytes) else {
        return false;
    };
    let lower = text.to_ascii_lowercase();
    if !lower.contains("<svg") {
        return false;
    }
    let dangerous = [
        "<script",
        "javascript:",
        "vbscript:",
        "<foreignobject",
        "<!entity",
        "onload=",
        "onerror=",
        "onclick=",
        "onmouseover=",
        "onfocus=",
        "onanimationstart=",
    ];
    !dangerous.iter().any(|pat| lower.contains(pat))
}

/// Sanitizes a chat attachment against strict storage & security rules:
/// - **Blocks all video files** (by extension AND magic bytes) to conserve server storage.
/// - **Supports images**: `JPG`, `JPEG`, `JPEG-XL (jxl)`, `HEIC/HEIF`, `WEBP`, `PNG`, and sanitized `SVG`.
/// - **Allows safe documents/audio** while blocking executables (`.exe`, `.bat`, `.ps1`, `.sh`, `.html`).
pub fn sanitize_attachment_extension(
    original_name: &str,
    raw_bytes: &[u8],
) -> Result<(&'static str, bool), &'static str> {
    let ext = std::path::Path::new(original_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase)
        .unwrap_or_default();

    // 1. Strictly reject all videos (extension or binary signature)
    if is_video_payload(&ext, raw_bytes) {
        return Err("No está permitido enviar archivos de vídeo para ahorrar almacenamiento en el servidor.");
    }

    // 2. Raster images recognized natively by magic bytes (PNG, JPG/JPEG, WebP, animated GIF)
    if let Ok(fmt) = image::guess_format(raw_bytes) {
        return match fmt {
            image::ImageFormat::Png => Ok(("png", true)),
            image::ImageFormat::Jpeg => Ok(("jpg", true)),
            image::ImageFormat::WebP => Ok(("webp", true)),
            image::ImageFormat::Gif => Ok(("gif", true)),
            _ => Ok(("bin", false)),
        };
    }

    // 3. JPEG-XL (codestream FF 0A or ISOBMFF JXL container)
    let is_jxl_magic = (raw_bytes.len() >= 2 && raw_bytes[0] == 0xFF && raw_bytes[1] == 0x0A)
        || (raw_bytes.len() >= 12
            && raw_bytes[0..12]
                == [0x00, 0x00, 0x00, 0x0C, 0x4A, 0x58, 0x4C, 0x20, 0x0D, 0x0A, 0x87, 0x0A]);
    if is_jxl_magic || ext == "jxl" {
        return Ok(("jxl", true));
    }

    // 4. HEIC / HEIF (ISOBMFF ftyp with heic/heix/mif1/msf1/hevc brand)
    let is_heic_magic = raw_bytes.len() >= 12
        && &raw_bytes[4..8] == b"ftyp"
        && matches!(
            &raw_bytes[8..12],
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1" | b"heim" | b"heis"
        );
    if is_heic_magic || ext == "heic" || ext == "heif" {
        return Ok(("heic", true));
    }

    // 5. Sanitized SVG vector graphics
    if ext == "svg" {
        if is_safe_svg_payload(raw_bytes) {
            return Ok(("svg", true));
        }
        return Err("Archivo SVG rechazado por seguridad (contiene scripts o formato inválido).");
    }

    // 6. Safe non-video documents / archives / audio
    let safe_ext = match ext.as_str() {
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
        _ => "bin",
    };
    Ok((safe_ext, false))
}

/// Memory-bounded sliding-window rate limiter protecting auth and API routes against brute-force & DoS.
pub struct RateLimiter {
    window: Duration,
    max_requests: usize,
    buckets: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl RateLimiter {
    /// Creates a new rate limiter permitting `max_requests` per `window` per key (IP / account).
    #[must_use]
    pub fn new(max_requests: usize, window: Duration) -> Self {
        Self {
            window,
            max_requests,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    /// Returns `true` if the request is allowed, or `false` if the caller exceeded the limit.
    #[must_use]
    pub fn check_and_record(&self, key: &str) -> bool {
        let now = Instant::now();
        let Ok(mut map) = self.buckets.lock() else {
            return false;
        };

        // Bound memory usage if attacked from many spoofed/botnet IPs
        if map.len() > 8_192 {
            map.retain(|_, dq| {
                dq.back()
                    .is_some_and(|last| now.saturating_duration_since(*last) < self.window)
            });
        }

        let entries = map.entry(key.to_owned()).or_default();
        while let Some(&front) = entries.front() {
            if now.saturating_duration_since(front) >= self.window {
                entries.pop_front();
            } else {
                break;
            }
        }

        if entries.len() >= self.max_requests {
            return false;
        }
        entries.push_back(now);
        true
    }
}

/// Authenticated encryption at rest (**ChaCha20-Poly1305 AEAD, 256-bit key**) protecting
/// persisted messages in PostgreSQL and attachment blobs on server disk.
///
/// - Uses random 96-bit CSPRNG nonces (`OsRng`) per message/blob and binds Associated Data (`AAD`,
///   such as `conversacion_id` or `storage_name`) so ciphertexts cannot be forged, tampered with,
///   or relocated across chats.
/// - Fully backwards-compatible with legacy unencrypted records created prior to encryption at rest.
#[derive(Clone)]
pub struct DataCipher {
    key: [u8; 32],
}

const ENC_TEXT_PREFIX: &str = "enc:v1:";
const ENC_BLOB_MAGIC: &[u8; 8] = b"ECHOENC1";

impl DataCipher {
    /// Creates a cipher directly from a 256-bit key (used for deterministic tests).
    #[must_use]
    pub const fn from_raw_key(key: [u8; 32]) -> Self {
        Self { key }
    }

    /// Loads the 256-bit master key from `ECHO_ENCRYPTION_KEY` (64 hex chars) or
    /// `<data_dir>/.echo_master.key`. If neither exists, generates a fresh CSPRNG 256-bit key
    /// and saves it atomically with strict `0o600` permissions on Unix.
    pub fn load_or_create(data_dir: &Path) -> Result<Self, String> {
        if let Ok(env_hex) = std::env::var("ECHO_ENCRYPTION_KEY") {
            let trimmed = env_hex.trim();
            if !trimmed.is_empty() {
                return Self::from_hex_key(trimmed)
                    .map_err(|e| format!("ECHO_ENCRYPTION_KEY inválida: {e}"));
            }
        }

        let key_path = data_dir.join(".echo_master.key");
        if let Ok(stored) = std::fs::read_to_string(&key_path) {
            return Self::from_hex_key(stored.trim())
                .map_err(|e| format!("Clave maestra corrupta en {}: {e}", key_path.display()));
        }

        let mut key = [0_u8; 32];
        OsRng.fill_bytes(&mut key);
        let hex_key = hex::encode(key);
        std::fs::write(&key_path, &hex_key).map_err(|e| {
            format!(
                "No se pudo guardar la clave maestra en {}: {e}",
                key_path.display()
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(Self { key })
    }

    fn from_hex_key(hex_str: &str) -> Result<Self, String> {
        let bytes = hex::decode(hex_str).map_err(|_| "debe ser hexadecimal válido (64 caracteres)")?;
        if bytes.len() != 32 {
            return Err(format!("longitud esperada 32 bytes (64 hex), recibidos {}", bytes.len()));
        }
        let mut key = [0_u8; 32];
        key.copy_from_slice(&bytes);
        Ok(Self { key })
    }

    /// Encrypts UTF-8 message content with ChaCha20-Poly1305 AEAD bound to `aad` (`conversacion_id`).
    pub fn encrypt_text(&self, plaintext: &str, aad: &str) -> Result<String, String> {
        let cipher = ChaCha20Poly1305::new_from_slice(&self.key)
            .map_err(|_| "Error inicializando cifrador de mensajes.".to_owned())?;
        let mut nonce_bytes = [0_u8; 12];
        OsRng.fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ct = cipher
            .encrypt(
                nonce,
                Payload {
                    msg: plaintext.as_bytes(),
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| "Error cifrando mensaje.".to_owned())?;
        Ok(format!(
            "{ENC_TEXT_PREFIX}{}:{}",
            hex::encode(nonce_bytes),
            hex::encode(ct)
        ))
    }

    /// Transparently decrypts `enc:v1:...` messages bound to `aad`; passes legacy plaintext through unchanged.
    #[must_use]
    pub fn decrypt_text(&self, stored: &str, aad: &str) -> String {
        let Some(rest) = stored.strip_prefix(ENC_TEXT_PREFIX) else {
            return stored.to_owned();
        };
        let Some((nonce_hex, ct_hex)) = rest.split_once(':') else {
            return "[Mensaje cifrado ilegible]".to_owned();
        };
        let (Ok(nonce_bytes), Ok(ct)) = (hex::decode(nonce_hex), hex::decode(ct_hex)) else {
            return "[Mensaje cifrado ilegible]".to_owned();
        };
        if nonce_bytes.len() != 12 {
            return "[Mensaje cifrado ilegible]".to_owned();
        }
        let Ok(cipher) = ChaCha20Poly1305::new_from_slice(&self.key) else {
            return "[Mensaje cifrado ilegible]".to_owned();
        };
        match cipher.decrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: &ct,
                aad: aad.as_bytes(),
            },
        ) {
            Ok(plain) => String::from_utf8(plain)
                .unwrap_or_else(|_| "[Mensaje cifrado con formato inválido]".to_owned()),
            Err(_) => "[Mensaje cifrado — clave no coincidente]".to_owned(),
        }
    }

    /// Encrypts a binary attachment blob for disk storage (`ECHOENC1 || nonce12 || ct+tag`).
    pub fn encrypt_blob(&self, plaintext: &[u8], aad: &str) -> Result<Vec<u8>, String> {
        let cipher = ChaCha20Poly1305::new_from_slice(&self.key)
            .map_err(|_| "Error inicializando cifrador de archivos.".to_owned())?;
        let mut nonce_bytes = [0_u8; 12];
        OsRng.fill_bytes(&mut nonce_bytes);
        let ct = cipher
            .encrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: plaintext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| "Error cifrando archivo adjunto.".to_owned())?;
        let mut out = Vec::with_capacity(ENC_BLOB_MAGIC.len() + 12 + ct.len());
        out.extend_from_slice(ENC_BLOB_MAGIC);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ct);
        Ok(out)
    }

    /// Transparently decrypts an `ECHOENC1` blob; passes legacy unencrypted blobs through unchanged.
    pub fn decrypt_blob(&self, stored: &[u8], aad: &str) -> Result<Vec<u8>, String> {
        if !stored.starts_with(ENC_BLOB_MAGIC) {
            return Ok(stored.to_vec());
        }
        if stored.len() < ENC_BLOB_MAGIC.len() + 12 + 16 {
            return Err("Archivo cifrado truncado o corrupto.".to_owned());
        }
        let nonce_bytes = &stored[ENC_BLOB_MAGIC.len()..ENC_BLOB_MAGIC.len() + 12];
        let ct = &stored[ENC_BLOB_MAGIC.len() + 12..];
        let cipher = ChaCha20Poly1305::new_from_slice(&self.key)
            .map_err(|_| "Error inicializando descifrador de archivos.".to_owned())?;
        cipher
            .decrypt(
                Nonce::from_slice(nonce_bytes),
                Payload {
                    msg: ct,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| "Fallo de integridad al descifrar el archivo adjunto.".to_owned())
    }
}
