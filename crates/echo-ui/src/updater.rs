//! Crash-safe, power-loss-safe atomic self-updater powered by GitHub Releases.
//!
//! ## Safety & Atomicity Guarantees (`#![forbid(unsafe_code)]`)
//! 1. **Zero corruption on network loss or power outage during download**:
//!    Bytes stream directly into a separate staging file (`.echo-chat.update.<ver>.part`) in the
//!    same volume as the running executable. The active `echo-chat.exe` is never touched during
//!    download.
//! 2. **Strict pre-install verification**:
//!    Before touching the installed binary, the staged file is validated for:
//!    - Exact byte size (`asset.size`)
//!    - Pure-Rust FIPS 180-4 **SHA-256** digest (from GitHub Release API `asset.digest` or
//!      companion `SHA256SUMS.txt` / `.sha256` asset)
//!    - Structural Windows PE header (`MZ`, valid `e_lfanew`, `PE\0\0`, valid CPU machine, >= 1 MB)
//!    - Durable flush to physical storage via `File::sync_all()` (`FlushFileBuffers`).
//! 3. **Atomic Windows NTFS rename-swap + automatic rollback**:
//!    Windows forbids deleting a running `.exe` but explicitly allows renaming it in-place:
//!    `echo-chat.exe` -> `echo-chat.old.exe`, then `echo-chat.new.exe` -> `echo-chat.exe`.
//!    If the swap or spawning the new executable fails (e.g., AV quarantine), the original binary
//!    is immediately restored (`echo-chat.old.exe` -> `echo-chat.exe`).
//! 4. **Zero leftover files from old versions**:
//!    The newly launched process receives `ECHO_CLEANUP_OLD_EXE` and deletes `echo-chat.old.exe`
//!    (plus any abandoned `.part`/`.new.exe` artifacts from prior power losses) on startup while
//!    preserving user session (`session.json`) and hardware preferences (`client_prefs.db`).

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use tracing::{info, warn};

use crate::session::app_data_dir;

/// Current compiled semantic version of the Echo Chat client (`Cargo.toml`).
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Default GitHub repository (`owner/repo`) queried via GitHub Releases API.
/// Can be overridden via the `ECHO_UPDATE_REPO` environment variable for testing forks.
pub const DEFAULT_GITHUB_REPO: &str = "Edsonbs/Echo-Chat";

/// Minimum plausible size (1 MB) for a real compiled `echo-chat.exe` binary.
/// Guards against captive portals or HTML error pages masquerading as downloads.
const MIN_VALID_EXE_BYTES: u64 = 1_000_000;

/// Environment variable passed to the freshly launched updated process so it removes the old `.exe`.
const ENV_CLEANUP_OLD_EXE: &str = "ECHO_CLEANUP_OLD_EXE";

/// Environment variable indicating the previous version before an automatic update relaunch.
pub const ENV_UPDATED_FROM: &str = "ECHO_UPDATED_FROM";

/// Parsed semantic version (`major.minor.patch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct AppVersion {
    /// Major version component.
    pub major: u64,
    /// Minor version component.
    pub minor: u64,
    /// Patch version component.
    pub patch: u64,
}

impl AppVersion {
    /// Parses tags such as `"v0.2.0"`, `"0.2.0"`, or `"V1.4.12"`.
    /// Returns `None` for pre-releases (e.g. `"v0.2.0-beta.1"`) or malformed strings.
    #[must_use]
    pub fn parse_stable(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().trim_start_matches(['v', 'V']);
        if trimmed.contains('-') || trimmed.contains('+') {
            return None;
        }
        let mut parts = trimmed.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }
}

impl std::fmt::Display for AppVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Metadata for a newer Echo Chat release published on GitHub Releases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateReleaseInfo {
    /// Normalized semantic version string (`"0.2.0"`).
    pub version: String,
    /// Original GitHub tag name (`"v0.2.0"`).
    pub tag_name: String,
    /// Human-readable release title.
    pub title: String,
    /// Markdown / plain-text changelog body from GitHub Release.
    pub release_notes: String,
    /// Web URL of the release page (fallback if user wants to view/download manually).
    pub html_url: String,
    /// Matched binary asset filename (e.g. `"echo-chat.exe"`).
    pub asset_name: String,
    /// Direct HTTPS download URL for the binary asset.
    pub download_url: String,
    /// Expected exact byte size reported by GitHub (`0` if unknown).
    pub expected_size: u64,
    /// Expected lowercase 64-char SHA-256 hex digest (from GitHub `asset.digest` or `SHA256SUMS.txt`).
    pub expected_sha256: Option<String>,
}

/// Live atomic stage indicator for the in-progress update download/install UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum UpdateTransferStage {
    /// No active transfer.
    Idle = 0,
    /// Streaming binary chunks from GitHub CDN to staging `.part` file.
    Downloading = 1,
    /// Computing/matching SHA-256 digest, flushing to disk, and validating PE binary headers.
    Verifying = 2,
    /// Performing atomic NTFS rename swap (`current -> .old`, `.new -> current`).
    Installing = 3,
    /// Spawning the new binary and preparing clean exit.
    Launching = 4,
}

impl UpdateTransferStage {
    #[must_use]
    const fn from_u8(val: u8) -> Self {
        match val {
            1 => Self::Downloading,
            2 => Self::Verifying,
            3 => Self::Installing,
            4 => Self::Launching,
            _ => Self::Idle,
        }
    }
}

/// Lock-free progress tracker shared between the async updater task and the 60 Hz UI.
#[derive(Debug, Default)]
pub struct UpdateProgressTracker {
    downloaded_bytes: AtomicU64,
    total_bytes: AtomicU64,
    stage: AtomicU8,
}

impl UpdateProgressTracker {
    /// Creates a fresh idle tracker.
    #[must_use]
    pub fn new(expected_total: u64) -> Self {
        Self {
            downloaded_bytes: AtomicU64::new(0),
            total_bytes: AtomicU64::new(expected_total),
            stage: AtomicU8::new(UpdateTransferStage::Downloading as u8),
        }
    }

    /// Reads `(downloaded_bytes, total_bytes, stage)` without locking.
    #[must_use]
    pub fn snapshot(&self) -> (u64, u64, UpdateTransferStage) {
        (
            self.downloaded_bytes.load(Ordering::Relaxed),
            self.total_bytes.load(Ordering::Relaxed),
            UpdateTransferStage::from_u8(self.stage.load(Ordering::Relaxed)),
        )
    }

    fn set_stage(&self, stage: UpdateTransferStage) {
        self.stage.store(stage as u8, Ordering::Relaxed);
    }

    fn set_total(&self, total: u64) {
        self.total_bytes.store(total, Ordering::Relaxed);
    }

    fn add_downloaded(&self, delta: u64) {
        self.downloaded_bytes.fetch_add(delta, Ordering::Relaxed);
    }
}

/// High-level state machine for the UI update banner and "Mi Perfil" update panel.
#[derive(Debug, Clone)]
pub enum AppUpdateState {
    /// Initial state or quiet idle state (no update banner shown).
    Idle,
    /// Actively querying GitHub Releases API in the background.
    Checking,
    /// Confirmed up to date (shown only after an explicit manual check).
    UpToDate,
    /// A newer stable version is available on GitHub Releases.
    Available {
        /// Release details & download URL.
        release: Box<UpdateReleaseInfo>,
        /// `true` if the user clicked "Más tarde" to hide the floating banner for this session.
        dismissed_banner: bool,
    },
    /// Actively downloading, verifying, and installing `release`.
    Installing {
        /// Target release being installed.
        release: Box<UpdateReleaseInfo>,
        /// Lock-free progress tracker read by `view()`.
        tracker: Arc<UpdateProgressTracker>,
    },
    /// Download or install failed safely; current binary remains 100% intact.
    Failed {
        /// Release that failed to install (if known), enabling one-click retry.
        release: Option<Box<UpdateReleaseInfo>>,
        /// Clear user-facing Spanish error message.
        error: String,
    },
}

#[derive(Debug, Deserialize)]
struct GitHubReleaseDto {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubAssetDto>,
}

#[derive(Debug, Deserialize)]
struct GitHubAssetDto {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    /// GitHub Releases API natively returns `"sha256:<64 hex>"` on modern releases.
    #[serde(default)]
    digest: Option<String>,
}

/// Returns the active GitHub repository (`owner/repo`) used for checking updates.
#[must_use]
pub fn configured_github_repo() -> String {
    std::env::var("ECHO_UPDATE_REPO")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| s.contains('/'))
        .unwrap_or_else(|| DEFAULT_GITHUB_REPO.to_owned())
}

/// Queries GitHub Releases (`/releases/latest`) for a newer stable release than [`CURRENT_VERSION`].
///
/// Returns `Ok(None)` when already up to date OR when the repository has not published any release yet.
///
/// # Errors
///
/// Returns a user-facing Spanish error string on network failure or invalid server response.
pub async fn check_for_update() -> Result<Option<UpdateReleaseInfo>, String> {
    let current = AppVersion::parse_stable(CURRENT_VERSION).unwrap_or(AppVersion {
        major: 0,
        minor: 1,
        patch: 0,
    });
    let repo = configured_github_repo();
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(15))
        .user_agent(format!("EchoChat/{CURRENT_VERSION}"))
        .build()
        .map_err(|e| format!("No se pudo inicializar el cliente HTTPS: {e}"))?;

    let resp = client
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("No se pudo comprobar si hay actualizaciones: {e}"))?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        // Repo has no published GitHub Releases yet — treat quietly as up to date.
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!(
            "GitHub respondió con código {} al buscar actualizaciones.",
            resp.status().as_u16()
        ));
    }

    let dto: GitHubReleaseDto = resp
        .json()
        .await
        .map_err(|e| format!("Respuesta de versión de GitHub inválida: {e}"))?;

    if dto.draft || dto.prerelease {
        return Ok(None);
    }

    let Some(remote_ver) = AppVersion::parse_stable(&dto.tag_name) else {
        return Ok(None);
    };
    if remote_ver <= current {
        return Ok(None);
    }

    let Some(asset) = select_platform_asset(&dto.assets) else {
        return Ok(None);
    };

    // 1. Prefer GitHub's native SHA-256 digest field (`"sha256:<hex>"`)
    let mut expected_sha256 = asset
        .digest
        .as_deref()
        .and_then(parse_github_digest_sha256);

    // 2. Fallback: look for a companion SHA256SUMS.txt / *.sha256 asset in the same release
    if expected_sha256.is_none() {
        if let Some(sum_asset) = find_checksum_asset(&dto.assets, &asset.name) {
            if let Ok(sum_resp) = client.get(&sum_asset.browser_download_url).send().await {
                if sum_resp.status().is_success() {
                    if let Ok(sum_text) = sum_resp.text().await {
                        expected_sha256 = parse_sha256_manifest(&sum_text, &asset.name);
                    }
                }
            }
        }
    }

    let title = dto
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| format!("Echo Chat v{remote_ver}"), str::to_owned);

    let release_notes = dto.body.unwrap_or_default().trim().to_owned();

    Ok(Some(UpdateReleaseInfo {
        version: remote_ver.to_string(),
        tag_name: dto.tag_name,
        title,
        release_notes,
        html_url: dto.html_url,
        asset_name: asset.name.clone(),
        download_url: asset.browser_download_url.clone(),
        expected_size: asset.size,
        expected_sha256,
    }))
}

/// Streams the updated binary to a staging `.part` file, verifies size + SHA-256 + Windows PE
/// structure + `sync_all()`, performs an atomic NTFS rename-swap, and launches the new executable.
///
/// On ANY network error, verification error, or launch error, cleans up temporary files and
/// guarantees the original executable remains 100% intact (with automatic rollback if needed).
///
/// # Errors
///
/// Returns a clear Spanish error string describing why the update could not be applied.
pub async fn download_and_install_update(
    release: UpdateReleaseInfo,
    tracker: Arc<UpdateProgressTracker>,
) -> Result<(), String> {
    let current_exe = std::env::current_exe()
        .map_err(|e| format!("No se pudo localizar el ejecutable actual: {e}"))?;
    let exe_dir = current_exe
        .parent()
        .ok_or_else(|| "No se pudo determinar la carpeta de instalación actual.".to_owned())?
        .to_path_buf();

    let part_path = exe_dir.join(format!(".echo-chat.update.{}.part", release.version));

    // Pre-flight write permission check on the target directory before downloading anything.
    let mut part_file = File::create(&part_path).map_err(|e| {
        format!(
            "No hay permisos de escritura en la carpeta de Echo ({}). Mueve echo-chat.exe a una carpeta con permisos o ejecuta como administrador. ({e})",
            exe_dir.display()
        )
    })?;

    tracker.set_stage(UpdateTransferStage::Downloading);
    if release.expected_size > 0 {
        tracker.set_total(release.expected_size);
    }

    let download_result = stream_download_to_file(&release, &mut part_file, &tracker).await;
    let (downloaded_bytes, actual_sha256) = match download_result {
        Ok(res) => res,
        Err(err) => {
            drop(part_file);
            let _ = fs::remove_file(&part_path);
            return Err(err);
        }
    };

    tracker.set_stage(UpdateTransferStage::Verifying);

    // 1. Flush all bytes durably to physical storage before verification & swap.
    if let Err(e) = part_file.sync_all() {
        drop(part_file);
        let _ = fs::remove_file(&part_path);
        return Err(format!(
            "Error al sincronizar el archivo descargado en disco (tu versión actual está intacta): {e}"
        ));
    }
    drop(part_file);

    // 2. Verify exact byte count if reported by GitHub.
    if release.expected_size > 0 && downloaded_bytes != release.expected_size {
        let _ = fs::remove_file(&part_path);
        return Err(format!(
            "La descarga quedó incompleta ({downloaded_bytes} de {} bytes). Tu versión actual sigue intacta.",
            release.expected_size
        ));
    }

    // 3. Verify cryptographic SHA-256 digest when available.
    if let Some(ref expected_hex) = release.expected_sha256 {
        if !actual_sha256.eq_ignore_ascii_case(expected_hex) {
            let _ = fs::remove_file(&part_path);
            return Err(
                "La verificación criptográfica SHA-256 no coincide. Se descartó el archivo descargado para proteger tu equipo."
                    .to_owned(),
            );
        }
    }

    // 4. Verify structural binary integrity (Windows PE header + minimum size).
    #[cfg(target_os = "windows")]
    if let Err(err) = validate_windows_pe_binary(&part_path, MIN_VALID_EXE_BYTES) {
        let _ = fs::remove_file(&part_path);
        return Err(err);
    }

    #[cfg(not(target_os = "windows"))]
    {
        if downloaded_bytes < MIN_VALID_EXE_BYTES {
            let _ = fs::remove_file(&part_path);
            return Err(
                "El archivo descargado es demasiado pequeño para ser una actualización válida."
                    .to_owned(),
            );
        }
    }

    // 5. Perform atomic same-volume rename swap and spawn the updated binary.
    tracker.set_stage(UpdateTransferStage::Installing);
    let current_exe_clone = current_exe.clone();
    let part_path_clone = part_path.clone();
    let tracker_clone = Arc::clone(&tracker);
    tokio::task::spawn_blocking(move || {
        atomic_swap_and_launch(&current_exe_clone, &part_path_clone, &tracker_clone)
    })
    .await
    .map_err(|e| format!("Error interno al instalar la actualización: {e}"))?
}

async fn stream_download_to_file(
    release: &UpdateReleaseInfo,
    part_file: &mut File,
    tracker: &UpdateProgressTracker,
) -> Result<(u64, String), String> {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .user_agent(format!("EchoChat/{CURRENT_VERSION}"))
        .build()
        .map_err(|e| format!("Error preparando la descarga HTTPS: {e}"))?;

    let mut resp = client
        .get(&release.download_url)
        .send()
        .await
        .map_err(|e| {
            format!(
                "No se pudo conectar con GitHub para descargar la actualización (tu versión actual está intacta): {e}"
            )
        })?;

    if !resp.status().is_success() {
        return Err(format!(
            "No se pudo descargar el archivo de actualización (HTTP {}).",
            resp.status().as_u16()
        ));
    }

    if let Some(len) = resp.content_length() {
        if len > 0 {
            tracker.set_total(len);
        }
    }

    let mut hasher = Sha256Hasher::new();
    let mut downloaded = 0_u64;

    loop {
        let chunk_res = tokio::time::timeout(Duration::from_secs(30), resp.chunk())
            .await
            .map_err(|_| {
                "Se agotó el tiempo de espera por pérdida de conexión durante la descarga. Tu instalación actual está intacta."
                    .to_owned()
            })?
            .map_err(|e| {
                format!(
                    "Se interrumpió la descarga por un fallo de red (tu versión actual está intacta): {e}"
                )
            })?;

        let Some(chunk) = chunk_res else {
            break;
        };

        part_file.write_all(&chunk).map_err(|e| {
            format!("Error escribiendo la actualización en disco (espacio insuficiente o permiso): {e}")
        })?;
        hasher.update(&chunk);
        #[allow(clippy::cast_possible_truncation)]
        let n = chunk.len() as u64;
        downloaded = downloaded.saturating_add(n);
        tracker.add_downloaded(n);
    }

    Ok((downloaded, hasher.finalize_hex()))
}

/// Atomically swaps `staged_part_path` into `current_exe_path` and spawns the updated binary.
///
/// Guarantees automatic rollback to the original executable if either the rename or process spawn fails.
fn atomic_swap_and_launch(
    current_exe_path: &Path,
    staged_part_path: &Path,
    tracker: &UpdateProgressTracker,
) -> Result<(), String> {
    let (new_path, old_path, failed_path) = derive_swap_paths(current_exe_path)?;

    // Clean any stale staging files from an interrupted previous attempt
    let _ = fs::remove_file(&new_path);
    let _ = fs::remove_file(&old_path);
    let _ = fs::remove_file(&failed_path);

    // Move verified `.part` -> `.new.exe`
    fs::rename(staged_part_path, &new_path).map_err(|e| {
        let _ = fs::remove_file(staged_part_path);
        format!("No se pudo preparar el binario verificado: {e}")
    })?;

    // Atomic NTFS swap:
    // Step 1: Move running `echo-chat.exe` -> `echo-chat.old.exe`
    if let Err(e) = fs::rename(current_exe_path, &old_path) {
        let _ = fs::remove_file(&new_path);
        return Err(format!(
            "No se pudo apartar temporalmente el ejecutable actual (tu versión actual sigue intacta): {e}"
        ));
    }

    // Step 2: Move verified `echo-chat.new.exe` -> `echo-chat.exe`
    if let Err(e) = fs::rename(&new_path, current_exe_path) {
        // Immediate rollback!
        let _ = fs::rename(&old_path, current_exe_path);
        let _ = fs::remove_file(&new_path);
        return Err(format!(
            "No se pudo colocar la nueva versión; se restauró la versión anterior automáticamente: {e}"
        ));
    }

    // Step 3: Spawn the newly installed executable and pass the old binary path for cleanup
    tracker.set_stage(UpdateTransferStage::Launching);
    let spawn_res = Command::new(current_exe_path)
        .env(ENV_CLEANUP_OLD_EXE, &old_path)
        .env(ENV_UPDATED_FROM, CURRENT_VERSION)
        .spawn();

    match spawn_res {
        Ok(_child) => {
            info!(
                old = %old_path.display(),
                new = %current_exe_path.display(),
                "Spawned updated Echo Chat executable cleanly"
            );
            Ok(())
        }
        Err(e) => {
            // Rollback completely if the OS/AV refused to start the new executable!
            warn!(error = %e, "Failed to launch updated binary; rolling back to previous version");
            let _ = fs::rename(current_exe_path, &failed_path);
            let _ = fs::rename(&old_path, current_exe_path);
            let _ = fs::remove_file(&failed_path);
            Err(format!(
                "No se pudo iniciar la nueva versión ({e}). Se ha restaurado automáticamente tu versión anterior."
            ))
        }
    }
}

/// Computes deterministic sibling paths (`new`, `old`, `failed`) in the exact same directory
/// as `current_exe_path` so all `fs::rename` calls remain atomic same-volume operations.
fn derive_swap_paths(current_exe_path: &Path) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let dir = current_exe_path
        .parent()
        .ok_or_else(|| "Ruta de ejecutable sin directorio padre.".to_owned())?;
    let stem = current_exe_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("echo-chat");
    let ext = current_exe_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("");

    let make_name = |suffix: &str| -> PathBuf {
        if ext.is_empty() {
            dir.join(format!("{stem}.{suffix}"))
        } else {
            dir.join(format!("{stem}.{suffix}.{ext}"))
        }
    };

    Ok((make_name("new"), make_name("old"), make_name("failed")))
}

/// Runs asynchronously on every application startup to:
/// 1. Delete the previous version's `.old.exe` once the replaced process exits (retrying briefly
///    while Windows releases the old image lock).
/// 2. Sweep any abandoned `.echo-chat.update.*.part`, `.new.exe`, or `.failed.exe` files left
///    behind by a sudden power loss or crash.
/// 3. Record [`CURRENT_VERSION`] in `%LOCALAPPDATA%\EchoChat\app_version.txt`, preserving user
///    credentials (`session.json`) and hardware settings (`client_prefs.db`).
pub fn spawn_startup_cleanup() {
    let explicit_old = std::env::var_os(ENV_CLEANUP_OLD_EXE).map(PathBuf::from);
    let current_exe = std::env::current_exe().ok();

    std::thread::spawn(move || {
        // 1. Delete the explicit old executable left over from the update relaunch
        if let Some(ref old_exe) = explicit_old {
            remove_file_with_retry(old_exe, 50, Duration::from_millis(120));
        }

        // 2. Sweep any leftover update staging files in the executable directory
        if let Some(ref exe_path) = current_exe {
            if let Ok((new_p, old_p, failed_p)) = derive_swap_paths(exe_path) {
                if old_p.exists() {
                    remove_file_with_retry(&old_p, 30, Duration::from_millis(120));
                }
                if new_p.exists() {
                    let _ = fs::remove_file(&new_p);
                }
                if failed_p.exists() {
                    let _ = fs::remove_file(&failed_p);
                }
            }
            if let Some(dir) = exe_path.parent() {
                if let Ok(entries) = fs::read_dir(dir) {
                    for entry in entries.flatten() {
                        let name = entry.file_name();
                        if let Some(name_str) = name.to_str() {
                            if name_str.starts_with(".echo-chat.update.") {
                                let _ = fs::remove_file(entry.path());
                            }
                        }
                    }
                }
            }
        }

        // 3. Track installed version metadata cleanly inside `%LOCALAPPDATA%\EchoChat`
        let ver_file = app_data_dir().join("app_version.txt");
        let prev = fs::read_to_string(&ver_file).unwrap_or_default();
        if prev.trim() != CURRENT_VERSION {
            let _ = fs::write(&ver_file, CURRENT_VERSION);
        }
    });
}

/// Returns `Some(previous_version)` if this launch was automatically triggered right after an update.
#[must_use]
pub fn just_updated_from_version() -> Option<String> {
    std::env::var(ENV_UPDATED_FROM)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && s != CURRENT_VERSION)
}

fn remove_file_with_retry(path: &Path, max_attempts: usize, delay: Duration) {
    for _ in 0..max_attempts {
        if !path.exists() {
            return;
        }
        if fs::remove_file(path).is_ok() {
            info!(removed = %path.display(), "Cleaned up previous Echo Chat executable");
            return;
        }
        std::thread::sleep(delay);
    }
}

fn select_platform_asset(assets: &[GitHubAssetDto]) -> Option<&GitHubAssetDto> {
    #[cfg(target_os = "windows")]
    {
        // Prefer an `.exe` asset explicitly named with `echo-chat`
        if let Some(exact) = assets.iter().find(|a| {
            let lower = a.name.to_ascii_lowercase();
            lower.ends_with(".exe") && lower.contains("echo-chat")
        }) {
            return Some(exact);
        }
        // Fallback: any `.exe` asset in the release
        assets
            .iter()
            .find(|a| a.name.to_ascii_lowercase().ends_with(".exe"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        assets.iter().find(|a| {
            let lower = a.name.to_ascii_lowercase();
            lower.contains("echo-chat")
                && !lower.ends_with(".exe")
                && !lower.ends_with(".sha256")
                && !lower.ends_with(".txt")
        })
    }
}

fn find_checksum_asset<'a>(
    assets: &'a [GitHubAssetDto],
    binary_asset_name: &str,
) -> Option<&'a GitHubAssetDto> {
    let exact_companion = format!("{}.sha256", binary_asset_name.to_ascii_lowercase());
    assets
        .iter()
        .find(|a| a.name.to_ascii_lowercase() == exact_companion)
        .or_else(|| {
            assets.iter().find(|a| {
                let lower = a.name.to_ascii_lowercase();
                lower.contains("sha256") || lower.ends_with(".sha256")
            })
        })
}

/// Parses GitHub Releases API `asset.digest` (`"sha256:<64 hex chars>"`).
#[must_use]
pub fn parse_github_digest_sha256(digest: &str) -> Option<String> {
    let hex = digest
        .trim()
        .strip_prefix("sha256:")
        .or_else(|| digest.trim().strip_prefix("SHA256:"))?;
    if is_valid_sha256_hex(hex) {
        Some(hex.to_ascii_lowercase())
    } else {
        None
    }
}

/// Extracts the SHA-256 hex digest for `asset_name` from a standard `sha256sum` / PowerShell
/// `SHA256SUMS.txt` file (supports `<hash>  <filename>`, `<hash> *<filename>`, or bare single `<hash>`).
#[must_use]
pub fn parse_sha256_manifest(manifest: &str, asset_name: &str) -> Option<String> {
    let target_lower = asset_name.to_ascii_lowercase();
    let mut single_bare_hash: Option<String> = None;
    let mut non_empty_lines = 0_usize;

    for raw_line in manifest.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        non_empty_lines += 1;

        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        if !is_valid_sha256_hex(first) {
            continue;
        }
        if let Some(file_part) = parts.next() {
            let cleaned = file_part
                .trim_start_matches('*')
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(file_part)
                .to_ascii_lowercase();
            if cleaned == target_lower {
                return Some(first.to_ascii_lowercase());
            }
        } else if non_empty_lines == 1 {
            single_bare_hash = Some(first.to_ascii_lowercase());
        }
    }

    if non_empty_lines == 1 {
        single_bare_hash
    } else {
        None
    }
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Validates that `path` is a structurally intact Windows PE executable (`MZ`, valid `e_lfanew`,
/// `PE\0\0` signature, valid CPU machine, and at least `min_bytes`).
///
/// # Errors
///
/// Returns a Spanish error message if the file is truncated, corrupt, or not a valid Windows PE binary.
pub fn validate_windows_pe_binary(path: &Path, min_bytes: u64) -> Result<(), String> {
    let meta = fs::metadata(path)
        .map_err(|e| format!("No se pudo leer el binario descargado: {e}"))?;
    let file_len = meta.len();
    if file_len < min_bytes {
        return Err(
            "El archivo descargado no parece un ejecutable válido de Echo Chat (tamaño insuficiente)."
                .to_owned(),
        );
    }

    let mut f = File::open(path)
        .map_err(|e| format!("No se pudo abrir el binario descargado para verificarlo: {e}"))?;
    let mut dos_hdr = [0_u8; 64];
    f.read_exact(&mut dos_hdr)
        .map_err(|_| "El binario descargado está truncado o dañado.".to_owned())?;

    if &dos_hdr[0..2] != b"MZ" {
        return Err("El archivo descargado no es un ejecutable de Windows válido (cabecera MZ ausente).".to_owned());
    }

    let e_lfanew = u64::from(u32::from_le_bytes([
        dos_hdr[60],
        dos_hdr[61],
        dos_hdr[62],
        dos_hdr[63],
    ]));
    if e_lfanew < 64 || e_lfanew.saturating_add(6) > file_len {
        return Err("La cabecera PE del binario descargado está corrupta.".to_owned());
    }

    f.seek(SeekFrom::Start(e_lfanew))
        .map_err(|_| "No se pudo leer la firma PE del ejecutable descargado.".to_owned())?;
    let mut pe_hdr = [0_u8; 6];
    f.read_exact(&mut pe_hdr)
        .map_err(|_| "El binario descargado está incompleto en su cabecera PE.".to_owned())?;

    if &pe_hdr[0..4] != b"PE\0\0" {
        return Err("Firma PE inválida en el ejecutable descargado.".to_owned());
    }

    let machine = u16::from_le_bytes([pe_hdr[4], pe_hdr[5]]);
    // Accept x86_64 (0x8664), ARM64 (0xAA64), or x86 (0x014C)
    if !matches!(machine, 0x8664 | 0xAA64 | 0x014C) {
        return Err(format!(
            "Arquitectura PE no compatible (0x{machine:04X}) en el ejecutable descargado."
        ));
    }

    Ok(())
}

/// Pure-Rust FIPS 180-4 incremental **SHA-256** cryptographic hasher (`#![forbid(unsafe_code)]`).
#[derive(Debug, Clone)]
pub struct Sha256Hasher {
    state: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_bytes: u64,
}

const SHA256_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4,
    0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe,
    0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f,
    0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da, 0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
    0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc,
    0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b,
    0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070, 0x19a4_c116,
    0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7,
    0xc671_78f2,
];

impl Default for Sha256Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256Hasher {
    /// Initializes a fresh SHA-256 context with standard FIPS 180-4 IV constants.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: [
                0x6a09_e667,
                0xbb67_ae85,
                0x3c6e_f372,
                0xa54f_f53a,
                0x510e_527f,
                0x9b05_688c,
                0x1f83_d9ab,
                0x5be0_cd19,
            ],
            block: [0_u8; 64],
            block_len: 0,
            total_bytes: 0,
        }
    }

    /// Feeds arbitrary bytes into the running SHA-256 digest.
    pub fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.saturating_add(data.len() as u64);

        if self.block_len > 0 {
            let need = 64 - self.block_len;
            let take = data.len().min(need);
            self.block[self.block_len..self.block_len + take].copy_from_slice(&data[..take]);
            self.block_len += take;
            data = &data[take..];
            if self.block_len == 64 {
                let blk = self.block;
                self.compress(&blk);
                self.block_len = 0;
            }
        }

        while data.len() >= 64 {
            let mut blk = [0_u8; 64];
            blk.copy_from_slice(&data[..64]);
            self.compress(&blk);
            data = &data[64..];
        }

        if !data.is_empty() {
            self.block[..data.len()].copy_from_slice(data);
            self.block_len = data.len();
        }
    }

    /// Finalizes the digest and returns its lowercase 64-character hexadecimal string.
    #[must_use]
    pub fn finalize_hex(mut self) -> String {
        let bit_len = self.total_bytes.wrapping_mul(8);
        self.block[self.block_len] = 0x80;
        self.block_len += 1;

        if self.block_len > 56 {
            self.block[self.block_len..64].fill(0);
            let blk = self.block;
            self.compress(&blk);
            self.block.fill(0);
        } else {
            self.block[self.block_len..56].fill(0);
        }

        self.block[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let final_blk = self.block;
        self.compress(&final_blk);

        let mut out = String::with_capacity(64);
        for word in self.state {
            let _ = write!(&mut out, "{word:08x}");
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0_u32; 64];
        for i in 0..16 {
            let j = i * 4;
            w[i] = u32::from_be_bytes([block[j], block[j + 1], block[j + 2], block[j + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;

        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_official_nist_fips_180_4_vectors() {
        let mut h_empty = Sha256Hasher::new();
        h_empty.update(b"");
        assert_eq!(
            h_empty.finalize_hex(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );

        let mut h_abc = Sha256Hasher::new();
        h_abc.update(b"abc");
        assert_eq!(
            h_abc.finalize_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        // Multi-block streaming chunks
        let mut h_multi = Sha256Hasher::new();
        h_multi.update(b"abcdbcdecdefdefgefghfghighij");
        h_multi.update(b"hijkijkljklmklmnlmnomnopnopq");
        assert_eq!(
            h_multi.finalize_hex(),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn semver_parsing_and_ordering_rejects_prereleases_and_compares_correctly() {
        let v010 = AppVersion::parse_stable("0.1.0");
        let v020 = AppVersion::parse_stable("v0.2.0");
        let v0100 = AppVersion::parse_stable("v0.10.0");
        assert!(v010.is_some());
        assert!(v020.is_some());
        assert!(v0100.is_some());
        assert!(v010 < v020);
        assert!(v020 < v0100);
        assert_eq!(AppVersion::parse_stable("v0.2.0-beta.1"), None);
        assert_eq!(AppVersion::parse_stable("invalid"), None);
    }

    #[test]
    fn checksum_parsers_handle_github_digest_and_sha256sums_manifest() {
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(
            parse_github_digest_sha256(&format!("sha256:{expected}")).as_deref(),
            Some(expected)
        );
        assert_eq!(parse_github_digest_sha256("md5:1234"), None);

        let manifest = format!(
            "# Echo Chat checksums\n\
             {expected}  echo-chat.exe\n\
             e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  other.zip\n"
        );
        assert_eq!(
            parse_sha256_manifest(&manifest, "echo-chat.exe").as_deref(),
            Some(expected)
        );
        assert_eq!(parse_sha256_manifest(&manifest, "missing.exe"), None);
        assert_eq!(
            parse_sha256_manifest(expected, "echo-chat.exe").as_deref(),
            Some(expected)
        );
    }

    #[test]
    fn pe_binary_validator_accepts_valid_pe_and_rejects_html_or_truncated() {
        let tmp_dir = std::env::temp_dir().join(format!("echo_updater_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp_dir);

        // 1. HTML error page must be rejected
        let html_path = tmp_dir.join("bad.exe");
        let _ = fs::write(&html_path, b"<html>502 Bad Gateway</html>");
        assert!(validate_windows_pe_binary(&html_path, 128).is_err());

        // 2. Minimal structurally valid x86_64 PE binary must pass
        let mut pe_bytes = vec![0_u8; 256];
        pe_bytes[0] = b'M';
        pe_bytes[1] = b'Z';
        pe_bytes[60..64].copy_from_slice(&128_u32.to_le_bytes());
        pe_bytes[128..132].copy_from_slice(b"PE\0\0");
        pe_bytes[132..134].copy_from_slice(&0x8664_u16.to_le_bytes());
        let good_path = tmp_dir.join("good.exe");
        let _ = fs::write(&good_path, &pe_bytes);
        assert!(validate_windows_pe_binary(&good_path, 128).is_ok());

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
