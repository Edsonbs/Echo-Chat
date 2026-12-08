//! Strongly typed view and persistence models for the SQLite MER tables,
//! strict multi-admin group permission hierarchy, hardware auto-detection, and weekly schedules.

/// Strict group permission role hierarchy (`CONVERSACION`, `PERMISOS_GRUPO`, `ROLES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RolGrupoNivel {
    /// Group creator/owner (`CONVERSACION.id_propietario` + `rol_owner`).
    Propietario,
    /// Multi-administrator (`rol_admin`).
    Admin,
    /// Standard group member (`rol_member`, `rol_audio`).
    Miembro,
}

impl RolGrupoNivel {
    /// Maps a SQLite `ROLES.id` (`rol_owner`, `rol_admin`, `rol_member`, etc.) to its hierarchy tier.
    #[must_use]
    pub fn from_rol_id(rol_id: &str) -> Self {
        match rol_id {
            "rol_owner" | "propietario" => Self::Propietario,
            "rol_admin" | "admin" => Self::Admin,
            _ => Self::Miembro,
        }
    }

    /// Returns `true` if this role can edit group properties (`nombre`, `descripcion`, `url_foto`).
    #[must_use]
    pub const fn can_edit_group_properties(self) -> bool {
        matches!(self, Self::Propietario | Self::Admin)
    }

    /// Returns `true` if this role can add new participants to the group.
    #[must_use]
    pub const fn can_add_participants(self) -> bool {
        matches!(self, Self::Propietario | Self::Admin)
    }

    /// Returns `true` if this role can promote `target` from `Miembro` to `Admin`.
    #[must_use]
    pub fn can_promote_to_admin(self, target: Self) -> bool {
        matches!(self, Self::Propietario | Self::Admin) && target == Self::Miembro
    }

    /// Returns `true` if this role can demote `target` from `Admin` back to `Miembro` (Owner only).
    #[must_use]
    pub fn can_demote_admin(self, target: Self) -> bool {
        self == Self::Propietario && target == Self::Admin
    }

    /// Returns `true` if this role can transfer group ownership to another participant (Owner only).
    #[must_use]
    pub fn can_transfer_ownership(self, is_self: bool) -> bool {
        self == Self::Propietario && !is_self
    }

    /// Returns `true` if this role can expel (`kick`) a participant with `target` role:
    /// - `Propietario` can expel any `Admin` or `Miembro` (except self).
    /// - `Admin` can ONLY expel `Miembro` (never `Propietario` or another `Admin`).
    /// - `Miembro` cannot expel anyone.
    #[must_use]
    pub fn can_expel(self, target: Self, is_self: bool) -> bool {
        if is_self {
            return false;
        }
        match self {
            Self::Propietario => target != Self::Propietario,
            Self::Admin => target == Self::Miembro,
            Self::Miembro => false,
        }
    }

    /// Returns `true` if this role can delete the entire group for everyone (`Propietario` only).
    #[must_use]
    pub fn can_delete_group(self) -> bool {
        self == Self::Propietario
    }

    /// Returns `true` if this user can delete a message in the chat.
    #[must_use]
    pub const fn can_delete_message(self, is_author: bool, is_group: bool) -> bool {
        is_author || (is_group && matches!(self, Self::Propietario | Self::Admin))
    }
}

/// Record from the `ESTADOS` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EstadoRecord {
    /// Primary key (`id`).
    pub id: String,
    /// Unique status name (`En línea`, `Ausente`, `No molestar`, `En Sala 3D`).
    pub nombre: String,
    /// Optional status description.
    pub descripcion: Option<String>,
}

/// Record from the `USUARIOS` table joined with `ESTADOS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsuarioRecord {
    /// Primary key (`id`).
    pub id: String,
    /// Unique display name (`nombre`).
    pub nombre: String,
    /// Unique email (`correo`).
    pub correo: String,
    /// Account creation timestamp (`fecha_creacion`).
    pub fecha_creacion: String,
    /// Bio or role description (`descripcion`).
    pub descripcion: Option<String>,
    /// Foreign key to `ESTADOS(id)` (`estado`).
    pub estado_id: String,
    /// Resolved human-readable status name from `ESTADOS.nombre`.
    pub estado_nombre: String,
    /// Optional avatar URL or color token (`url_foto_perfil`).
    pub url_foto_perfil: Option<String>,
    /// Public handle (`@id_publico`).
    pub id_publico: String,
    /// Last seen timestamp (`ultima_conexion`).
    pub ultima_conexion: Option<String>,
}

impl UsuarioRecord {
    /// Returns the 2-letter uppercase avatar initials for `self.nombre`.
    #[must_use]
    pub fn initials(&self) -> String {
        let mut chars = self
            .nombre
            .split_whitespace()
            .filter_map(|word| word.chars().next());
        let first = chars.next().unwrap_or('E').to_ascii_uppercase();
        let second = chars.next().map(|c| c.to_ascii_uppercase());
        second.map_or_else(|| first.to_string(), |s| format!("{first}{s}"))
    }
}

/// Enriched friend request from `SOLICITUDES` joined with `USUARIOS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SolicitudDetail {
    /// Requester user ID (`id_solicitante`).
    pub id_solicitante: String,
    /// Requester display name (`USUARIOS.nombre`).
    pub nombre_solicitante: String,
    /// Requester public tag (`USUARIOS.id_publico`).
    pub id_publico_solicitante: String,
    /// Requester bio (`USUARIOS.descripcion`).
    pub descripcion_solicitante: Option<String>,
    /// Requester profile photo URL or color (`USUARIOS.url_foto_perfil`).
    pub url_foto_solicitante: Option<String>,
    /// Target user ID (`id_solicitado`).
    pub id_solicitado: String,
    /// Target user display name (`USUARIOS.nombre`).
    pub nombre_solicitado: String,
    /// Target user public tag (`USUARIOS.id_publico`).
    pub id_publico_solicitado: String,
    /// Target profile photo URL or color (`USUARIOS.url_foto_perfil`).
    pub url_foto_solicitado: Option<String>,
    /// Timestamp when the request was sent (`fecha_envio`).
    pub fecha_envio: String,
}

/// Enriched friendship record from `AMIGOS` joined with `USUARIOS` and `ESTADOS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmigoDetail {
    /// Friend's user profile.
    pub amigo: UsuarioRecord,
    /// Timestamp when the friendship started (`fecha_inicio`).
    pub fecha_inicio: String,
}

/// Enriched conversation record from `CONVERSACION`, `PARTICIPANTES`, and `PERMISOS_GRUPO`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversacionSummary {
    /// Conversation primary key (`id`).
    pub id: String,
    /// Creation timestamp (`fecha_creacion`).
    pub fecha_creacion: String,
    /// Resolved title (`nombre` for groups, or counterparty's `USUARIOS.nombre` for 1-on-1 DMs).
    pub titulo: String,
    /// Optional photo/badge token (`url_foto`).
    pub url_foto: Option<String>,
    /// Optional owner user ID (`id_propietario`; `Some` for groups, `None` for direct chats).
    pub id_propietario: Option<String>,
    /// Topic or description (`descripcion`).
    pub descripcion: Option<String>,
    /// Total participant count from `PARTICIPANTES`.
    pub total_participantes: usize,
    /// Last message snippet for sidebar preview.
    pub ultimo_mensaje_preview: Option<String>,
    /// Last message timestamp (`YYYY-MM-DD HH:MM:SS`) for sidebar preview (`None` if no messages yet).
    pub ultima_actividad: Option<String>,
    /// Online status ID (`est_online`, `est_idle`, etc.) for the conversation avatar indicator.
    pub estado_id: String,
    /// Dynamic count of unread incoming messages (`MENSAJES` from other authors after `id_ultimo_mensaje_leido`).
    pub mensajes_no_leidos: usize,
}

impl ConversacionSummary {
    /// Returns `true` if this conversation is a multi-member group with an owner.
    #[must_use]
    pub const fn es_grupo(&self) -> bool {
        self.id_propietario.is_some()
    }
}

/// Participant detail combining `PARTICIPANTES`, `USUARIOS`, and `PERMISOS_GRUPO` / `ROLES`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParticipanteDetail {
    /// Participant user profile.
    pub usuario: UsuarioRecord,
    /// Join timestamp (`fecha_union`).
    pub fecha_union: String,
    /// Role ID from `ROLES.id` (`rol_owner`, `rol_admin`, `rol_member`).
    pub rol_id: String,
    /// Assigned role name from `ROLES.nombre` via `PERMISOS_GRUPO` (e.g., `"Propietario"`, `"Administrador"`, `"Miembro"`).
    pub rol_nombre: String,
    /// Last read message ID (`id_ultimo_mensaje_leido`).
    pub id_ultimo_mensaje_leido: Option<String>,
}

impl ParticipanteDetail {
    /// Returns the typed permission tier ([`RolGrupoNivel`]) for this participant.
    #[must_use]
    pub fn nivel_rol(&self) -> RolGrupoNivel {
        RolGrupoNivel::from_rol_id(&self.rol_id)
    }
}

/// Enriched message record from `MENSAJES` joined with author `USUARIOS`, `TIPO_MENSAJE`, and parent reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MensajeDetail {
    /// Message primary key (`MENSAJES.id`).
    pub id: String,
    /// Author user ID (`MENSAJES.id_autor`).
    pub id_autor: String,
    /// Author display name (`USUARIOS.nombre`).
    pub autor_nombre: String,
    /// Author public tag (`USUARIOS.id_publico`).
    pub autor_id_publico: String,
    /// Conversation ID (`MENSAJES.id_conversacion`).
    pub id_conversacion: String,
    /// Message body (`MENSAJES.contenido`).
    /// For `'medios'` or `'documento'` messages, stores `"ATTACHMENT|<path>|<filename>|<size_bytes>|<caption>"`.
    pub contenido: String,
    /// Send timestamp (`MENSAJES.fecha_envio`).
    pub fecha_envio: String,
    /// Optional parent message ID (`MENSAJES.id_mensaje_respondido`).
    pub id_mensaje_respondido: Option<String>,
    /// Resolved author name of the replied-to message, if `id_mensaje_respondido` is `Some`.
    pub respuesta_autor_nombre: Option<String>,
    /// Resolved content preview of the replied-to message, if `id_mensaje_respondido` is `Some`.
    pub respuesta_contenido_preview: Option<String>,
    /// Message type ID (`MENSAJES.id_tipo_mensaje`).
    pub id_tipo_mensaje: String,
    /// Message type name (`TIPO_MENSAJE.nombre`).
    pub tipo_mensaje_nombre: String,
    /// Extracted `#marca` cluster tags from `contenido`.
    pub etiquetas_cluster: Vec<String>,
}

/// Parsed attachment metadata embedded inside a `'medios'` or `'documento'` message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAttachment {
    /// Local path inside `./attachments/`.
    pub file_path: String,
    /// Real file name (`Especificacion.pdf`, `captura.png`).
    pub file_name: String,
    /// Real file size in bytes.
    pub size_bytes: u64,
    /// Optional text caption accompanying the attachment.
    pub caption: String,
    /// Whether this attachment is a supported image (`JPG`, `JPEG`, `JPEG-XL`, `HEIC`, `WEBP`, `PNG`, `SVG`).
    pub is_image: bool,
}

impl ParsedAttachment {
    /// Returns `true` if this attachment is a playable audio / voice-note file (`.wav`, `.mp3`, `.ogg`).
    #[must_use]
    pub fn is_voice_or_audio(&self) -> bool {
        let lower_name = self.file_name.to_lowercase();
        let lower_path = self.file_path.to_lowercase();
        self.caption.starts_with("VOICE_NOTE|")
            || lower_name.ends_with(".wav")
            || lower_path.ends_with(".wav")
    }

    /// Parses optional voice-note metadata embedded in `caption`
    /// (`VOICE_NOTE|<duration_secs>|<sample_rate_hz>|<bit_depth>|<bars_csv>`).
    #[must_use]
    pub fn voice_note_meta(&self) -> Option<(f32, u32, u32, Vec<f32>)> {
        let rest = self.caption.strip_prefix("VOICE_NOTE|")?;
        let mut parts = rest.splitn(4, '|');
        let duration_secs = parts.next()?.parse::<f32>().ok()?;
        let sample_rate_hz = parts.next()?.parse::<u32>().ok()?;
        let bit_depth = parts.next()?.parse::<u32>().ok()?;
        let bars: Vec<f32> = parts
            .next()
            .unwrap_or("")
            .split(',')
            .filter_map(|s| s.parse::<u8>().ok())
            .map(|v| (f32::from(v) / 100.0).clamp(0.08, 1.0))
            .collect();
        Some((duration_secs, sample_rate_hz, bit_depth, bars))
    }

    /// Returns a clean uppercase format badge label (`"PNG"`, `"JPG"`, `"WEBP"`, `"JPEG-XL"`, `"HEIC"`, `"SVG"`, `"GIF"`, `"WAV"`).
    #[must_use]
    pub fn format_label(&self) -> String {
        let ext = std::path::Path::new(&self.file_name)
            .extension()
            .and_then(|e| e.to_str())
            .or_else(|| {
                std::path::Path::new(&self.file_path)
                    .extension()
                    .and_then(|e| e.to_str())
            })
            .map(str::to_lowercase)
            .unwrap_or_default();

        match ext.as_str() {
            "jpg" | "jpeg" => "JPEG".to_owned(),
            "jxl" => "JPEG-XL".to_owned(),
            "heic" | "heif" => "HEIC".to_owned(),
            "webp" => "WEBP".to_owned(),
            "png" => "PNG".to_owned(),
            "svg" => "SVG".to_owned(),
            "gif" => "GIF".to_owned(),
            "" => "IMAGEN".to_owned(),
            other => other.to_uppercase(),
        }
    }
}

impl MensajeDetail {
    /// Returns `true` if this message was deleted by its author and replaced with a tombstone.
    #[must_use]
    pub fn is_deleted_tombstone(&self) -> bool {
        self.id_tipo_mensaje == "tipo_eliminado"
    }

    /// Parses attachment metadata if this message carries a real file or image attachment.
    #[must_use]
    pub fn parsed_attachment(&self) -> Option<ParsedAttachment> {
        if self.is_deleted_tombstone() {
            return None;
        }
        let rest = self.contenido.strip_prefix("ATTACHMENT|")?;
        let mut parts = rest.splitn(4, '|');
        let file_path = parts.next()?.to_owned();
        let file_name = parts.next()?.to_owned();
        let size_bytes = parts.next()?.parse::<u64>().unwrap_or(0);
        let caption = parts.next().unwrap_or("").to_owned();
        let lower_name = file_name.to_lowercase();
        let lower_path = file_path.to_lowercase();
        let check = |s: &str| {
            s.ends_with(".png")
                || s.ends_with(".jpg")
                || s.ends_with(".jpeg")
                || s.ends_with(".jxl")
                || s.ends_with(".heic")
                || s.ends_with(".heif")
                || s.ends_with(".webp")
                || s.ends_with(".svg")
                || s.ends_with(".gif")
        };
        let is_image = self.id_tipo_mensaje == "medios" || check(&lower_name) || check(&lower_path);

        Some(ParsedAttachment {
            file_path,
            file_name,
            size_bytes,
            caption,
            is_image,
        })
    }

    /// Returns human-readable plain text for previews and clipboard copy.
    #[must_use]
    pub fn plain_text_display(&self) -> String {
        if let Some(rest) = self.contenido.strip_prefix("GROUP_EVENT|") {
            return rest.to_owned();
        }
        if let Some(att) = self.parsed_attachment() {
            if let Some((dur, sr, bits, _)) = att.voice_note_meta() {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let secs = dur.round() as u32;
                let sr_label = if sr == 44_100 {
                    "44.1 kHz".to_owned()
                } else {
                    format!("{} kHz", sr / 1000)
                };
                return format!(
                    "Nota de voz ({}:{:02} • {sr_label} / {bits} bits)",
                    secs / 60,
                    secs % 60
                );
            }
            if att.caption.trim().is_empty() {
                format!("[Archivo: {}]", att.file_name)
            } else {
                format!("[{}] {}", att.file_name, att.caption)
            }
        } else {
            self.contenido.clone()
        }
    }
}

/// Enriched busy date block from `FECHAS_OCUPADAS` joined with `USUARIOS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FechaOcupadaDetail {
    /// Primary key (`FECHAS_OCUPADAS.id`).
    pub id: String,
    /// User ID (`FECHAS_OCUPADAS.id_usuario`).
    pub id_usuario: String,
    /// User display name (`USUARIOS.nombre`).
    pub usuario_nombre: String,
    /// Start timestamp/date (`FECHAS_OCUPADAS.fecha_inicio`, e.g. `"2026-11-20 10:00"`).
    pub fecha_inicio: String,
    /// End timestamp/date (`FECHAS_OCUPADAS.fecha_fin`, e.g. `"2026-11-20 13:00"`).
    pub fecha_fin: String,
    /// Busy reason (`FECHAS_OCUPADAS.motivo`).
    pub motivo: Option<String>,
}

/// Recurring weekly schedule from `HORARIOS_SEMANALES` joined with `USUARIOS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HorarioSemanalRecord {
    /// Primary key (`HORARIOS_SEMANALES.id`).
    pub id: String,
    /// User ID (`HORARIOS_SEMANALES.id_usuario`).
    pub id_usuario: String,
    /// User display name (`USUARIOS.nombre`).
    pub usuario_nombre: String,
    /// Schedule profile name (`"Trabajo"`, `"Estudios / Máster"`, `"Entrenamiento"`).
    pub nombre_horario: String,
    /// Active days of the week (`"L,M,X,J,V"` where `L`=Lun, `M`=Mar, `X`=Mié, `J`=Jue, `V`=Vie, `S`=Sáb, `D`=Dom).
    pub dias_semana: String,
    /// Start time (`"09:30"`).
    pub hora_inicio: String,
    /// End time (`"17:30"`).
    pub hora_fin: String,
}

impl HorarioSemanalRecord {
    /// Returns `true` if `day_code` (`"L"`, `"M"`, `"X"`, `"J"`, `"V"`, `"S"`, `"D"`) is active in this schedule.
    #[must_use]
    pub fn includes_day(&self, day_code: &str) -> bool {
        self.dias_semana
            .split(',')
            .any(|d| d.trim().eq_ignore_ascii_case(day_code))
    }
}

/// Auto-detected and user-configurable hardware profile from `CONFIGURACION_DISPOSITIVO`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfiguracionDispositivoRecord {
    /// Primary key (`cfg_principal`).
    pub id: String,
    /// Detected GPU adapter name (`AMD Radeon RX 7900 XT`, etc.).
    pub gpu_nombre: String,
    /// Active preferred video codec (`AV1`, `HEVC`, `VP9`, `H.264`).
    pub codec_preferido: String,
    /// Native monitor horizontal resolution in pixels (`3440`, `2560`, `1920`).
    pub monitor_ancho_nativo: u32,
    /// Native monitor vertical resolution in pixels (`1440`, `1080`).
    pub monitor_alto_nativo: u32,
    /// Current screen-share horizontal resolution (locked to native aspect ratio).
    pub res_captura_ancho: u32,
    /// Current screen-share vertical resolution (minimum `720`).
    pub res_captura_alto: u32,
    /// Target capture framerate (`24`, `30`, `60`, `90`, `120`).
    pub fps: u32,
    /// Target video bitrate in Mbps (`2..=25`).
    pub bitrate_mbps: u32,
    /// Audio sample rate in Hz (`44100`, `48000`, `96000`, `192000`).
    pub audio_sample_rate_hz: u32,
    /// Audio bit depth (`8`, `16`, `24`, `32`).
    pub audio_bit_depth: u32,
    /// Active call audio mode (`"2D"` standard stereo vs `"3D"` spatial POV).
    pub modo_audio_llamada: String,
    /// Timestamp of initial hardware probe.
    pub fecha_sondeo: String,
}

impl ConfiguracionDispositivoRecord {
    /// Exact native monitor aspect ratio ($W_{\text{nativa}} / H_{\text{nativa}}$).
    #[must_use]
    pub fn aspect_ratio(&self) -> f64 {
        f64::from(self.monitor_ancho_nativo.max(1280))
            / f64::from(self.monitor_alto_nativo.max(720))
    }

    /// Generates aspect-ratio-locked resolution presets from the selected monitor's exact native
    /// resolution down to `720p` vertical minimum (never offering anything above native).
    #[must_use]
    pub fn aspect_ratio_presets(&self) -> Vec<(u32, u32, String)> {
        let native_h = self.monitor_alto_nativo.max(720);
        let native_w = self.monitor_ancho_nativo.max(1280);
        let mut heights = vec![native_h];
        for candidate_h in [2160_u32, 1440, 1080, 900, 720] {
            if candidate_h < native_h && !heights.contains(&candidate_h) {
                heights.push(candidate_h);
            }
        }
        if !heights.contains(&720) && native_h >= 720 {
            heights.push(720);
        }

        let align = self.codec_alignment();
        let ratio = self.aspect_ratio();
        let mut presets: Vec<(u32, u32, String)> = Vec::new();
        for h in heights {
            let (w, ah) = Self::align_resolution_with_aspect(
                if h == native_h {
                    native_w
                } else {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    {
                        ((f64::from(h) * ratio).round() as u32).min(native_w)
                    }
                },
                h,
                native_w,
                native_h,
                align,
            );
            if presets.iter().any(|(pw, ph, _)| *pw == w && *ph == ah) {
                continue;
            }
            let label = if h == native_h {
                format!("{w}x{ah} (Nativa)")
            } else {
                format!("{w}x{ah}")
            };
            presets.push((w, ah, label));
        }
        presets
    }

    /// Returns the required hardware macroblock/superblock alignment for the currently selected codec:
    /// `64` for AV1 (AMD VCN4 superblocks) and `16` for H.264 / H.265 (HEVC).
    #[must_use]
    pub fn codec_alignment(&self) -> u32 {
        if self.codec_preferido.to_ascii_uppercase().contains("AV1") {
            64
        } else {
            16
        }
    }

    /// Rounds `(req_w, req_h)` to exact multiples of `align` (16 or 64) while preserving
    /// `max_w / max_h` aspect ratio and staying within `[640x360 ..= max_w x max_h]`.
    #[must_use]
    fn align_resolution_with_aspect(
        req_w: u32,
        req_h: u32,
        max_w: u32,
        max_h: u32,
        align: u32,
    ) -> (u32, u32) {
        let align_dim = |val: u32, cap: u32, min_val: u32| -> u32 {
            let cap_aligned = (cap / align) * align;
            let min_aligned = min_val.div_ceil(align) * align;
            let rounded = ((val + (align / 2)) / align) * align;
            let upper = cap_aligned.max(min_aligned);
            rounded.clamp(min_aligned, upper)
        };
        let ah = align_dim(req_h, max_h, 720.min(max_h));
        let ratio = f64::from(max_w) / f64::from(max_h.max(1));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let aspect_w = (f64::from(ah) * ratio).round() as u32;
        let base_w = if req_w.abs_diff(aspect_w) <= align {
            aspect_w
        } else {
            req_w
        };
        let aw = align_dim(base_w, max_w, 640);
        (aw, ah)
    }

    /// Calculates `(width, height, was_clamped)` when the user edits the Vertical (Height) axis.
    /// Strictly enforces `720 <= height <= monitor_alto_nativo` and rounds both axes to exact
    /// multiples of 16 (or 64 for AV1) preserving the monitor aspect ratio.
    #[must_use]
    pub fn compute_from_height(&self, requested_height: u32) -> (u32, u32, bool) {
        let max_h = self.monitor_alto_nativo.max(720);
        let max_w = self.monitor_ancho_nativo.max(1280);
        let clamped = requested_height < 720 || requested_height > max_h;
        let h = requested_height.clamp(720, max_h);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let raw_w = if h == max_h {
            max_w
        } else {
            ((f64::from(h) * self.aspect_ratio()).round() as u32).min(max_w)
        };
        let (aw, ah) = Self::align_resolution_with_aspect(
            raw_w,
            h,
            max_w,
            max_h,
            self.codec_alignment(),
        );
        (aw, ah, clamped)
    }

    /// Calculates `(width, height, was_clamped)` when the user edits the Horizontal (Width) axis.
    /// Strictly enforces `720p <= resolution <= native` and rounds both axes to exact
    /// multiples of 16 (or 64 for AV1) preserving the monitor aspect ratio.
    #[must_use]
    pub fn compute_from_width(&self, requested_width: u32) -> (u32, u32, bool) {
        let max_h = self.monitor_alto_nativo.max(720);
        let max_w = self.monitor_ancho_nativo.max(1280);
        let ratio = self.aspect_ratio();
        let align = self.codec_alignment();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let raw_h = (f64::from(requested_width) / ratio).round() as u32;
        if raw_h < 720 {
            let (min_w, min_h, _) = self.compute_from_height(720);
            (min_w, min_h, true)
        } else if requested_width > max_w || raw_h > max_h {
            let (aw, ah) = Self::align_resolution_with_aspect(max_w, max_h, max_w, max_h, align);
            (aw, ah, true)
        } else {
            let h = raw_h.clamp(720, max_h);
            let w = if h == max_h {
                max_w
            } else {
                requested_width.min(max_w)
            };
            let (aw, ah) = Self::align_resolution_with_aspect(w, h, max_w, max_h, align);
            (aw, ah, false)
        }
    }

    /// Returns the allowed screen-share FPS options capped by the selected monitor's refresh rate
    /// and a strict `120 FPS` ceiling:
    /// - `>= 120 Hz` -> `[24, 30, 60, 90, 120]`
    /// - `90..119 Hz` -> `[24, 30, 60, 90]`
    /// - `60..89 Hz` (e.g. `60 Hz` or `75 Hz`) -> `[24, 30, 60]`
    /// - `30..59 Hz` -> `[24, 30]`
    #[must_use]
    pub fn allowed_fps_for_refresh_rate(refresh_rate_hz: u32) -> Vec<u32> {
        let cap = refresh_rate_hz.clamp(24, 120);
        let mut out: Vec<u32> = [24_u32, 30, 60, 90, 120]
            .into_iter()
            .filter(|&fps| fps <= cap)
            .collect();
        if out.is_empty() {
            out.push(24);
        }
        out
    }
}

/// Calendar provider and connection status from `PROVEEDORES_CALENDARIO` & `INTEGRACION_CALENDARIOS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProveedorCalendarioStatus {
    /// Provider primary key (`PROVEEDORES_CALENDARIO.id`).
    pub id_proveedor: String,
    /// Provider name (`Google Calendar`, `Microsoft Outlook`, `Apple iCloud`).
    pub nombre: String,
    /// Provider description (`descripcion`).
    pub descripcion: Option<String>,
    /// Integration ID if the active user has linked this provider in `INTEGRACION_CALENDARIOS`.
    pub integracion_id: Option<String>,
    /// Expiration date if linked (`INTEGRACION_CALENDARIOS.fecha_expiracion`).
    pub fecha_expiracion: Option<String>,
}
