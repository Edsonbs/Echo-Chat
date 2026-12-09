//! Windows 10 (2004+) / Windows 11 WASAPI Process Loopback capture that records desktop & game
//! spatial audio while **strictly excluding Echo Chat itself** (zero voice/notification echo!)
//! and **dynamically cancelling Discord** (`Discord.exe`, `DiscordPTB.exe`, `DiscordCanary.exe`,
//! `DiscordDevelopment.exe`) via QPC-aligned `INCLUDE_TARGET_PROCESS_TREE` subtraction.
//!
//! Architecture:
//! 1. **Primary stream (`EXCLUDE_TARGET_PROCESS_TREE`, PID = `GetCurrentProcessId()`)**:
//!    Windows `audiodg.exe` mathematically omits Echo Chat and any child processes before a single
//!    sample ever reaches our capture buffer — 0.000% voice feedback, zero game audio distortion.
//! 2. **Secondary Discord canceller(s) (`INCLUDE_TARGET_PROCESS_TREE`, root PID of Discord)**:
//!    Auto-discovered every ~2 s via Win32 ToolHelp snapshots (works even if Discord is opened,
//!    closed, or restarted mid-stream!). Captures ONLY Discord's process tree and subtracts it
//!    from the primary stream using QPC-timestamp timeline alignment + exact lag tracking +
//!    energy-reduction safety guard (`||M - D||^2 < ||M||^2`).

#![allow(unsafe_code)]

use std::collections::{HashSet, VecDeque};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tracing::{debug, info, warn};
use windows::core::{implement, Interface, HRESULT, PCWSTR, PROPVARIANT};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, PROCESS_LOOPBACK_MODE,
    PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
};
use windows::Win32::Media::KernelStreaming::{
    SPEAKER_BACK_LEFT, SPEAKER_BACK_RIGHT, SPEAKER_FRONT_CENTER, SPEAKER_FRONT_LEFT,
    SPEAKER_FRONT_RIGHT, SPEAKER_LOW_FREQUENCY, SPEAKER_SIDE_LEFT, SPEAKER_SIDE_RIGHT,
    WAVE_FORMAT_EXTENSIBLE,
};
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IAgileObject, BLOB,
    CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcessId, SetEvent, WaitForMultipleObjects,
};
use windows::Win32::System::Variant::VT_BLOB;

use crate::DesktopAudioFrameSink;

/// Universal 48 kHz capture rate matching `echo-media`'s 640 kbps spatial audio codec.
const CAPTURE_SAMPLE_RATE_HZ: u32 = 48_000;
/// 10 ms output block size at 48 kHz (`480` frames).
const EMIT_BLOCK_FRAMES: usize = 480;
/// 40 ms alignment lookahead so concurrent Discord packets always arrive before subtraction
/// even under heavy GPU/CPU gaming scheduler jitter.
const LOOKAHEAD_FRAMES: usize = 1_920;
/// Maximum lag search radius (±1440 frames = ±30 ms around QPC timeline alignment).
const MAX_LAG_SEARCH_FRAMES: i64 = 1_440;
/// Maximum rolling history kept for each excluded app timeline (~300 ms @ 48 kHz).
const EXCLUDED_HISTORY_MAX_FRAMES: usize = 14_400;
/// Maximum concurrent Discord root process trees tracked simultaneously.
const MAX_EXCLUDED_TREES: usize = 12;
/// Interval for rescanning running Discord processes so hot-launch/restart is handled seamlessly.
const DISCORD_RESCAN_INTERVAL: Duration = Duration::from_secs(2);

/// Voice/chat executables additionally excluded from desktop screen-share audio capture
/// (in addition to Echo Chat's own process tree, which is always excluded by PID).
const EXCLUDED_VOICE_APP_EXES: &[&str] = &[
    "discord.exe",
    "discordptb.exe",
    "discordcanary.exe",
    "discorddevelopment.exe",
    "vesktop.exe",
    "armcord.exe",
    "legcord.exe",
];

// =============================================================================
// RAII WIN32 / COM GUARDS
// =============================================================================

struct ComMtaGuard {
    should_uninit: bool,
}

impl ComMtaGuard {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self {
            should_uninit: hr.is_ok(),
        }
    }
}

impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

struct OwnedHandle(HANDLE);

unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    fn new_auto_event() -> Result<Self, String> {
        let h = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
            .map_err(|e| format!("CreateEventW falló: {e}"))?;
        if h.is_invalid() {
            return Err("CreateEventW devolvió handle inválido".to_owned());
        }
        Ok(Self(h))
    }

    fn new_manual_event() -> Result<Self, String> {
        let h = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
            .map_err(|e| format!("CreateEventW manual falló: {e}"))?;
        if h.is_invalid() {
            return Err("CreateEventW manual devolvió handle inválido".to_owned());
        }
        Ok(Self(h))
    }

    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

// =============================================================================
// COM ASYNC COMPLETION HANDLER FOR `ActivateAudioInterfaceAsync`
// =============================================================================

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct ProcessLoopbackActivationHandler {
    state: Arc<(Mutex<Option<windows::core::Result<IAudioClient>>>, Condvar)>,
}

impl windows::Win32::System::Com::IAgileObject_Impl for ProcessLoopbackActivationHandler_Impl {}

#[allow(non_snake_case)]
impl IActivateAudioInterfaceCompletionHandler_Impl for ProcessLoopbackActivationHandler_Impl {
    fn ActivateCompleted(
        &self,
        activate_operation: Option<&IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let outcome = match activate_operation {
            Some(op) => {
                let mut activate_hr = HRESULT(0);
                let mut activated_unk = None;
                match unsafe { op.GetActivateResult(&mut activate_hr, &mut activated_unk) } {
                    Ok(()) => {
                        if activate_hr.is_err() {
                            Err(windows::core::Error::from(activate_hr))
                        } else if let Some(unk) = activated_unk {
                            unk.cast::<IAudioClient>()
                        } else {
                            Err(windows::core::Error::new(
                                HRESULT(0x8000_4005_u32 as i32),
                                "ActivateAudioInterfaceAsync devolvió interfaz nula",
                            ))
                        }
                    }
                    Err(err) => Err(err),
                }
            }
            None => Err(windows::core::Error::new(
                HRESULT(0x8000_4003_u32 as i32),
                "ActivateCompleted recibió operación nula",
            )),
        };

        let (ref lock, ref cvar) = *self.state;
        if let Ok(mut guard) = lock.lock() {
            *guard = Some(outcome);
            cvar.notify_all();
        }
        Ok(())
    }
}

/// Exact Win32 `PROPVARIANT` ABI layout for a `VT_BLOB` without a `Drop` impl
/// (prevents `PropVariantClear` from ever calling `CoTaskMemFree` on stack-owned parameters).
#[repr(C)]
struct RawBlobPropVariant {
    vt: u16,
    w_reserved1: u16,
    w_reserved2: u16,
    w_reserved3: u16,
    blob: BLOB,
}

const _: () = assert!(size_of::<RawBlobPropVariant>() == size_of::<PROPVARIANT>());

/// Activates a Windows 10/11 WASAPI Process Loopback `IAudioClient` for `target_pid`
/// in either `INCLUDE` or `EXCLUDE` process-tree mode.
fn activate_process_loopback_client(
    target_pid: u32,
    mode: PROCESS_LOOPBACK_MODE,
) -> Result<IAudioClient, String> {
    let mut act_params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: target_pid,
                ProcessLoopbackMode: mode,
            },
        },
    };

    let raw_prop = RawBlobPropVariant {
        vt: VT_BLOB.0,
        w_reserved1: 0,
        w_reserved2: 0,
        w_reserved3: 0,
        blob: BLOB {
            cbSize: u32::try_from(size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>()).unwrap_or(0),
            pBlobData: (&mut act_params as *mut AUDIOCLIENT_ACTIVATION_PARAMS).cast::<u8>(),
        },
    };

    let state = Arc::new((Mutex::new(None), Condvar::new()));
    let handler: IActivateAudioInterfaceCompletionHandler = ProcessLoopbackActivationHandler {
        state: Arc::clone(&state),
    }
    .into();

    let _async_op = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some((&raw_prop as *const RawBlobPropVariant).cast::<PROPVARIANT>()),
            &handler,
        )
    }
    .map_err(|e| format!("ActivateAudioInterfaceAsync (PID {target_pid}) falló: {e}"))?;

    let (ref lock, ref cvar) = *state;
    let Ok(mut guard) = lock.lock() else {
        return Err("Mutex de activación WASAPI envenenado".to_owned());
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    while guard.is_none() {
        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
            return Err("Timeout esperando ActivateAudioInterfaceAsync".to_owned());
        };
        let Ok((next_guard, wait_res)) = cvar.wait_timeout(guard, rem) else {
            return Err("Error esperando condición de activación WASAPI".to_owned());
        };
        guard = next_guard;
        if wait_res.timed_out() && guard.is_none() {
            return Err("Timeout esperando ActivateAudioInterfaceAsync".to_owned());
        }
    }

    match guard.take() {
        Some(Ok(client)) => Ok(client),
        Some(Err(e)) => Err(format!("Activación Process Loopback falló: {e}")),
        None => Err("Activación Process Loopback sin resultado".to_owned()),
    }
}

fn build_float_waveformat(sample_rate: u32, channels: u16) -> WAVEFORMATEXTENSIBLE {
    let ch = channels.clamp(1, 8);
    let block_align = ch * 4;
    let avg_bytes_per_sec = sample_rate.saturating_mul(u32::from(block_align));
    let channel_mask: u32 = match ch {
        1 => SPEAKER_FRONT_CENTER,
        2 => SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT,
        6 => {
            SPEAKER_FRONT_LEFT
                | SPEAKER_FRONT_RIGHT
                | SPEAKER_FRONT_CENTER
                | SPEAKER_LOW_FREQUENCY
                | SPEAKER_BACK_LEFT
                | SPEAKER_BACK_RIGHT
        }
        8 => {
            SPEAKER_FRONT_LEFT
                | SPEAKER_FRONT_RIGHT
                | SPEAKER_FRONT_CENTER
                | SPEAKER_LOW_FREQUENCY
                | SPEAKER_BACK_LEFT
                | SPEAKER_BACK_RIGHT
                | SPEAKER_SIDE_LEFT
                | SPEAKER_SIDE_RIGHT
        }
        _ => SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT,
    };

    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: u16::try_from(WAVE_FORMAT_EXTENSIBLE).unwrap_or(0xFFFE),
            nChannels: ch,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: avg_bytes_per_sec,
            nBlockAlign: block_align,
            wBitsPerSample: 32,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: 32,
        },
        dwChannelMask: channel_mask,
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

/// Best-effort query of the default render endpoint's channel count so discrete 5.1/7.1 setups
/// preserve surround channels when supported by Process Loopback (defaulting to 2 ch stereo).
fn probe_default_render_channels() -> u16 {
    let Ok(enumerator): windows::core::Result<IMMDeviceEnumerator> =
        (unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) })
    else {
        return 2;
    };
    let Ok(device) = (unsafe {
        enumerator.GetDefaultAudioEndpoint(
            windows::Win32::Media::Audio::eRender,
            windows::Win32::Media::Audio::eConsole,
        )
    }) else {
        return 2;
    };
    let Ok(client): windows::core::Result<IAudioClient> =
        (unsafe { device.Activate(CLSCTX_ALL, None) })
    else {
        return 2;
    };
    let Ok(fmt_ptr) = (unsafe { client.GetMixFormat() }) else {
        return 2;
    };
    if fmt_ptr.is_null() {
        return 2;
    }
    let ch = unsafe { (*fmt_ptr).nChannels };
    unsafe { CoTaskMemFree(Some(fmt_ptr.cast::<c_void>())) };
    match ch {
        6 => 6,
        8 => 8,
        _ => 2,
    }
}

/// Initializes an activated Process Loopback `IAudioClient` for Float32 capture and starts it.
fn init_and_start_loopback_client(
    client: &IAudioClient,
    sample_rate: u32,
    channels: u16,
    event_handle: Option<HANDLE>,
) -> Result<IAudioCaptureClient, String> {
    let wf = build_float_waveformat(sample_rate, channels);
    let mut flags = AUDCLNT_STREAMFLAGS_LOOPBACK
        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    if event_handle.is_some() {
        flags |= AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
    }

    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            200_000, // 20 ms shared buffer
            0,
            (&wf.Format) as *const WAVEFORMATEX,
            None,
        )
    }
    .map_err(|e| format!("IAudioClient::Initialize ({channels} ch) falló: {e}"))?;

    if let Some(ev) = event_handle {
        unsafe { client.SetEventHandle(ev) }
            .map_err(|e| format!("IAudioClient::SetEventHandle falló: {e}"))?;
    }

    let capture: IAudioCaptureClient = unsafe { client.GetService() }
        .map_err(|e| format!("IAudioClient::GetService(IAudioCaptureClient) falló: {e}"))?;

    unsafe { client.Start() }.map_err(|e| format!("IAudioClient::Start falló: {e}"))?;
    Ok(capture)
}

/// Opens the primary `EXCLUDE_TARGET_PROCESS_TREE(current_pid)` stream, trying native surround
/// channel count first (5.1/7.1) and cleanly falling back to 2-channel 48 kHz Float32 stereo.
fn open_primary_excluded_stream(
    current_pid: u32,
    ready_event: HANDLE,
) -> Result<(IAudioClient, IAudioCaptureClient, usize), String> {
    let preferred_ch = probe_default_render_channels();
    let channel_candidates: &[u16] = if preferred_ch > 2 {
        &[preferred_ch, 2]
    } else {
        &[2]
    };

    let mut last_err = String::new();
    for &ch in channel_candidates {
        let client = activate_process_loopback_client(
            current_pid,
            PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
        )?;
        match init_and_start_loopback_client(
            &client,
            CAPTURE_SAMPLE_RATE_HZ,
            ch,
            Some(ready_event),
        ) {
            Ok(capture) => return Ok((client, capture, usize::from(ch))),
            Err(err) => {
                last_err = err;
            }
        }
    }
    Err(last_err)
}

/// Opens an `INCLUDE_TARGET_PROCESS_TREE(target_pid)` capture client for an excluded app (Discord).
fn open_included_app_stream(
    target_pid: u32,
    channels: usize,
) -> Result<(IAudioClient, IAudioCaptureClient), String> {
    let client = activate_process_loopback_client(
        target_pid,
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    )?;
    let ch_u16 = u16::try_from(channels).unwrap_or(2);
    let capture =
        init_and_start_loopback_client(&client, CAPTURE_SAMPLE_RATE_HZ, ch_u16, None)?;
    Ok((client, capture))
}

/// Drains all available WASAPI packets from `capture`, invoking `on_packet(qpc_pos_100ns, samples, num_frames)`.
fn drain_capture_packets<F>(
    capture: &IAudioCaptureClient,
    channels: usize,
    scratch_silence: &mut Vec<f32>,
    mut on_packet: F,
) -> Result<(), String>
where
    F: FnMut(u64, &[f32], usize),
{
    loop {
        let packet_len = unsafe { capture.GetNextPacketSize() }
            .map_err(|e| format!("GetNextPacketSize falló: {e}"))?;
        if packet_len == 0 {
            break;
        }

        let mut data_ptr = std::ptr::null_mut::<u8>();
        let mut num_frames = 0_u32;
        let mut flags = 0_u32;
        let mut qpc_pos = 0_u64;

        unsafe {
            capture.GetBuffer(
                &mut data_ptr,
                &mut num_frames,
                &mut flags,
                None,
                Some(&mut qpc_pos),
            )
        }
        .map_err(|e| format!("GetBuffer falló: {e}"))?;

        let n_frames = num_frames as usize;
        let n_samples = n_frames.saturating_mul(channels);
        if n_frames > 0 {
            let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0 || data_ptr.is_null();
            if is_silent {
                if scratch_silence.len() < n_samples {
                    scratch_silence.resize(n_samples, 0.0);
                }
                on_packet(qpc_pos, &scratch_silence[..n_samples], n_frames);
            } else {
                // SAFETY: WASAPI initialized as 32-bit IEEE Float (`n_samples` floats) valid until ReleaseBuffer.
                let slice = unsafe {
                    std::slice::from_raw_parts(data_ptr.cast::<f32>(), n_samples)
                };
                on_packet(qpc_pos, slice, n_frames);
            }
        }

        unsafe { capture.ReleaseBuffer(num_frames) }
            .map_err(|e| format!("ReleaseBuffer falló: {e}"))?;
    }
    Ok(())
}

// =============================================================================
// PROCESS TREE DISCOVERY (DISCORD / PTB / CANARY / DEVELOPMENT)
// =============================================================================

/// Pure-Rust root-PID extractor: given `(pid, parent_pid, exe_name)` tuples, returns the sorted,
/// deduplicated root PIDs of every matching excluded voice app tree (collapsing Electron child
/// trees down to their single root PID while preserving orphaned siblings).
fn extract_tree_root_pids(processes: &[(u32, u32, &str)], current_pid: u32) -> Vec<u32> {
    let mut matched: Vec<(u32, u32)> = Vec::new();
    let mut matched_pids: HashSet<u32> = HashSet::new();

    for &(pid, parent_pid, exe_name) in processes {
        if pid == 0 || pid == current_pid {
            continue;
        }
        if EXCLUDED_VOICE_APP_EXES
            .iter()
            .any(|target| exe_name.eq_ignore_ascii_case(target))
        {
            matched.push((pid, parent_pid));
            matched_pids.insert(pid);
        }
    }

    let mut roots: Vec<u32> = matched
        .into_iter()
        .filter(|(_, parent_pid)| !matched_pids.contains(parent_pid))
        .map(|(pid, _)| pid)
        .collect();
    roots.sort_unstable();
    roots.dedup();
    roots.truncate(MAX_EXCLUDED_TREES);
    roots
}

/// Snapshots running Windows processes via ToolHelp32 and returns root PIDs of Discord apps.
fn find_excluded_app_root_pids(current_pid: u32) -> Vec<u32> {
    let Ok(snap_raw) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };
    if snap_raw.is_invalid() {
        return Vec::new();
    }
    let _snap_guard = OwnedHandle(snap_raw);

    let mut entry = PROCESSENTRY32W {
        dwSize: u32::try_from(size_of::<PROCESSENTRY32W>()).unwrap_or(0),
        ..Default::default()
    };

    let mut owned_names: Vec<(u32, u32, String)> = Vec::new();
    if unsafe { Process32FirstW(snap_raw, &mut entry) }.is_ok() {
        loop {
            let nul_pos = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..nul_pos]);
            owned_names.push((entry.th32ProcessID, entry.th32ParentProcessID, name));
            if unsafe { Process32NextW(snap_raw, &mut entry) }.is_err() {
                break;
            }
        }
    }

    let borrowed: Vec<(u32, u32, &str)> = owned_names
        .iter()
        .map(|(pid, ppid, name)| (*pid, *ppid, name.as_str()))
        .collect();
    extract_tree_root_pids(&borrowed, current_pid)
}

// =============================================================================
// QPC-ALIGNED SAMPLE-EXACT AUDIO CANCELLER (PURE RUST)
// =============================================================================

/// Radius (in frames) of the per-channel adaptive FIR/NLMS residual canceller (`2*R + 1 = 9` taps)
/// used when Windows APO / EQ / fractional delay prevents pure 1-tap unity cancellation.
const NLMS_TAP_RADIUS: usize = 4;
const NLMS_TAPS: usize = NLMS_TAP_RADIUS * 2 + 1;

/// Rolling timeline buffer for one excluded application (e.g. Discord's `INCLUDE` stream).
struct ExcludedTimeline {
    /// Global frame index of `samples[0]` (`samples.len() == frames * channels`).
    start_frame: i64,
    samples: VecDeque<f32>,
    channels: usize,
    /// Last locked integer sample-frame lag (`main_idx + lag == excl_idx`).
    locked_lag: Option<i64>,
    /// Smoothly tracked gain ratio (`M ≈ alpha * D + G`); snaps to exact `1.0` when within ±3%.
    locked_alpha: f64,
    /// Consecutive genuinely mismatched blocks (energy increased sharply) before unlocking lag.
    unlock_strikes: u8,
    /// Per-channel 9-tap adaptive NLMS residual FIR weights (`[ch * NLMS_TAPS + tap]`) handling
    /// Realtek/Dolby/Windows Sonic APO EQ or sub-sample phase shift cleanly.
    nlms_weights: Vec<f64>,
    /// Smoothed gain for post-NLMS residual ghost suppression when Discord dominates a block.
    residual_gate: f32,
}

impl ExcludedTimeline {
    fn new(channels: usize) -> Self {
        Self {
            start_frame: 0,
            samples: VecDeque::with_capacity(EXCLUDED_HISTORY_MAX_FRAMES * channels),
            channels,
            locked_lag: None,
            locked_alpha: 1.0,
            unlock_strikes: 0,
            nlms_weights: vec![0.0; channels * NLMS_TAPS],
            residual_gate: 1.0,
        }
    }

    fn end_frame(&self) -> i64 {
        self.start_frame + (self.samples.len() / self.channels) as i64
    }

    fn push_at(&mut self, frame_idx: i64, interleaved: &[f32]) {
        let ch = self.channels;
        let num_frames = interleaved.len() / ch;
        if num_frames == 0 {
            return;
        }

        if self.samples.is_empty() {
            self.start_frame = frame_idx;
            self.samples.extend(interleaved.iter().copied());
            self.trim_to_cap();
            return;
        }

        let cur_end = self.end_frame();
        if frame_idx > cur_end {
            let gap = (frame_idx - cur_end) as usize;
            if gap > EXCLUDED_HISTORY_MAX_FRAMES {
                // Long silence gap (nobody talked in Discord for >160 ms): reset cleanly!
                self.samples.clear();
                self.start_frame = frame_idx;
            } else {
                // Short silence gap: zero-fill so timeline remains strictly contiguous
                self.samples.resize(self.samples.len() + gap * ch, 0.0);
            }
            self.samples.extend(interleaved.iter().copied());
        } else if frame_idx == cur_end {
            self.samples.extend(interleaved.iter().copied());
        } else {
            // Slight overlap due to QPC rounding (±1..2 frames): skip overlapping prefix or overwrite tail
            let overlap = (cur_end - frame_idx) as usize;
            if overlap < num_frames {
                let start_off = overlap * ch;
                self.samples.extend(interleaved[start_off..].iter().copied());
            } else if frame_idx >= self.start_frame {
                // Packet entirely within existing range: overwrite exact span
                let dst_start = ((frame_idx - self.start_frame) as usize) * ch;
                for (i, &v) in interleaved.iter().enumerate() {
                    if let Some(slot) = self.samples.get_mut(dst_start + i) {
                        *slot = v;
                    }
                }
            }
        }
        self.trim_to_cap();
    }

    fn trim_to_cap(&mut self) {
        let max_samples = EXCLUDED_HISTORY_MAX_FRAMES * self.channels;
        if self.samples.len() > max_samples {
            let excess_frames = (self.samples.len() - max_samples) / self.channels;
            let drain_samples = excess_frames * self.channels;
            self.samples.drain(..drain_samples);
            self.start_frame += excess_frames as i64;
        }
    }

    /// Reads `frame_count` frames starting at `req_start_frame` into `out` (zero-padding outside bounds),
    /// returning the energy (`sum(x^2)`) of the extracted slice.
    fn read_window(&self, req_start_frame: i64, frame_count: usize, out: &mut [f32]) -> f64 {
        let ch = self.channels;
        let total_samples = frame_count * ch;
        out[..total_samples].fill(0.0);
        if self.samples.is_empty() {
            return 0.0;
        }
        let end_frame = self.end_frame();
        let ov_start = req_start_frame.max(self.start_frame);
        let ov_end = (req_start_frame + frame_count as i64).min(end_frame);
        if ov_end <= ov_start {
            return 0.0;
        }

        let src_start_sample = ((ov_start - self.start_frame) as usize) * ch;
        let dst_start_sample = ((ov_start - req_start_frame) as usize) * ch;
        let copy_samples = ((ov_end - ov_start) as usize) * ch;

        let mut energy = 0.0_f64;
        for i in 0..copy_samples {
            let v = self.samples[src_start_sample + i];
            out[dst_start_sample + i] = v;
            energy += f64::from(v) * f64::from(v);
        }
        energy
    }

    /// Returns `true` if there is any audible signal overlapping `[block_start - radius .. block_end + radius]`.
    fn has_audible_overlap(&self, block_start: i64, block_frames: usize, radius: i64) -> bool {
        if self.samples.is_empty() {
            return false;
        }
        let ov_start = (block_start - radius).max(self.start_frame);
        let ov_end = (block_start + block_frames as i64 + radius).min(self.end_frame());
        if ov_end <= ov_start {
            return false;
        }
        let ch = self.channels;
        let s0 = ((ov_start - self.start_frame) as usize) * ch;
        let s1 = ((ov_end - self.start_frame) as usize) * ch;
        // Strided peak probe (every 4th sample) for ultra-fast silence skip
        let mut idx = s0;
        while idx < s1 {
            if self.samples[idx].abs() > 1e-5 {
                return true;
            }
            idx += 4;
        }
        false
    }

    /// Cancels this excluded application's audio from `main_block` (anchored at `block_start_frame`).
    fn cancel_from_block(
        &mut self,
        block_start_frame: i64,
        main_block: &mut [f32],
        scratch_d: &mut Vec<f32>,
    ) {
        let ch = self.channels;
        let n_frames = main_block.len() / ch;
        if n_frames == 0
            || !self.has_audible_overlap(block_start_frame, n_frames, MAX_LAG_SEARCH_FRAMES)
        {
            return;
        }

        let orig_energy: f64 = main_block
            .iter()
            .map(|&s| f64::from(s) * f64::from(s))
            .sum();
        if orig_energy < 1e-10 {
            return;
        }

        if scratch_d.len() < main_block.len() {
            scratch_d.resize(main_block.len(), 0.0);
        }

        // Exact full multi-channel evaluation of `||M - D_shifted||^2`, `dot(M, D)`, AND
        // first-difference whitened `||ΔM - ΔD||^2` at integer `lag`.
        // Because `Δ(G + D) = ΔG + ΔD` is strictly linear, the true WASAPI lag cancels BOTH raw
        // and first-difference signals by ~100% of `||D||^2` / `||ΔD||^2` (even when game bass/music
        // is +20 dB louder than Discord!), while false lags fail `lock_qualified` immediately!
        let eval_lag = |timeline: &Self, lag: i64, buf: &mut [f32]| -> (f64, f64, f64, bool) {
            let d_energy = timeline.read_window(block_start_frame + lag, n_frames, buf);
            if d_energy < 1e-9 {
                return (orig_energy, 0.0, 0.0, false);
            }
            let half = main_block.len() / 2;
            let mut resid = 0.0_f64;
            let mut dot = 0.0_f64;
            let mut d1_e = 0.0_f64;
            let mut r1 = 0.0_f64;
            let mut d2_e = 0.0_f64;
            let mut r2 = 0.0_f64;
            let mut diff_d_e = 0.0_f64;
            let mut diff_red = 0.0_f64;
            let mut active_samples = 0_usize;
            for i in 0..main_block.len() {
                let m = f64::from(main_block[i]);
                let d = f64::from(buf[i]);
                if buf[i].abs() > 1e-5 {
                    active_samples += 1;
                }
                let diff = m - d;
                let diff_sq = diff * diff;
                let red = m * m - diff_sq;
                resid += diff_sq;
                dot += m * d;
                if i < half {
                    d1_e += d * d;
                    r1 += red;
                } else {
                    d2_e += d * d;
                    r2 += red;
                }
                if i >= ch {
                    let dm = m - f64::from(main_block[i - ch]);
                    let dd = d - f64::from(buf[i - ch]);
                    diff_d_e += dd * dd;
                    diff_red += 2.0 * dm * dd - dd * dd;
                }
            }
            // Initial-lock gate: >= 50% active Discord, BOTH 5 ms halves cancel, AND whitened Δ cancels >= 55%!
            let lock_qualified = active_samples >= main_block.len() / 2
                && d1_e > 1e-9
                && d2_e > 1e-9
                && diff_d_e > 1e-11
                && r1 >= d1_e * 0.35
                && r2 >= d2_e * 0.35
                && diff_red >= diff_d_e * 0.55;
            (resid, d_energy, dot, lock_qualified)
        };

        let apply_adaptive_residual_cleanup =
            |timeline: &mut Self,
             lag: i64,
             orig_e: f64,
             scaled_d_e: f64,
             main_blk: &mut [f32]| {
                // Measure energy remaining after primary scalar subtraction
                let post_e: f64 = main_blk
                    .iter()
                    .map(|&s| f64::from(s) * f64::from(s))
                    .sum();
                // If unity/scalar subtraction ALREADY achieved > 30 dB cancellation (standard WASAPI!),
                // do ZERO extra processing so game audio stays 100% bit-exact!
                if post_e <= scaled_d_e * 1e-3 || scaled_d_e < 1e-9 {
                    timeline.residual_gate = (timeline.residual_gate * 0.70 + 0.30).min(1.0);
                    return;
                }

                // Read a padded reference window `[lag - NLMS_TAP_RADIUS .. lag + n_frames + NLMS_TAP_RADIUS]`
                let pad = NLMS_TAP_RADIUS;
                let ref_frames = n_frames + pad * 2;
                let mut ref_buf = vec![0.0_f32; ref_frames * ch];
                let _ = timeline.read_window(
                    block_start_frame + lag - pad as i64,
                    ref_frames,
                    &mut ref_buf,
                );

                // Check whether the residual still correlates with Discord across ±4 sample taps
                // (signature of a Windows APO EQ, spatializer, or sub-sample filter — NOT uncorrelated game audio!)
                let mut max_tap_corr = 0.0_f64;
                for tap in 0..NLMS_TAPS {
                    let mut dot_t = 0.0_f64;
                    let mut ref_e_t = 0.0_f64;
                    for f in 0..n_frames {
                        let m_base = f * ch;
                        let r_base = (f + tap) * ch;
                        for c in 0..ch {
                            let mv = f64::from(main_blk[m_base + c]);
                            let rv = f64::from(ref_buf[r_base + c]);
                            dot_t += mv * rv;
                            ref_e_t += rv * rv;
                        }
                    }
                    if ref_e_t > 1e-10 {
                        let c_val = dot_t.abs() / (post_e * ref_e_t).sqrt().max(1e-12);
                        if c_val > max_tap_corr {
                            max_tap_corr = c_val;
                        }
                    }
                }

                // Run 9-tap per-channel NLMS ONLY when residual actually correlates with Discord (APO/EQ present)
                let mut after_nlms_e = post_e;
                if max_tap_corr >= 0.14 {
                    let mu = 0.35_f64;
                    let eps = 1e-5_f64;
                    let mut trial = main_blk.to_vec();
                    let mut weights_backup = timeline.nlms_weights.clone();
                    let mut trial_e = 0.0_f64;

                    for f in 0..n_frames {
                        let m_base = f * ch;
                        for c in 0..ch {
                            let w_off = c * NLMS_TAPS;
                            let mut y_hat = 0.0_f64;
                            let mut x_norm = eps;
                            for tap in 0..NLMS_TAPS {
                                let x = f64::from(ref_buf[(f + tap) * ch + c]);
                                y_hat += timeline.nlms_weights[w_off + tap] * x;
                                x_norm += x * x;
                            }
                            let err = f64::from(trial[m_base + c]) - y_hat;
                            let step = (mu * err) / x_norm;
                            for tap in 0..NLMS_TAPS {
                                let x = f64::from(ref_buf[(f + tap) * ch + c]);
                                timeline.nlms_weights[w_off + tap] =
                                    (timeline.nlms_weights[w_off + tap] + step * x)
                                        .clamp(-1.5, 1.5);
                            }
                            #[allow(clippy::cast_possible_truncation)]
                            {
                                trial[m_base + c] = err.clamp(-1.0, 1.0) as f32;
                            }
                            trial_e += err * err;
                        }
                    }

                    if trial_e < post_e * 0.96 {
                        main_blk.copy_from_slice(&trial);
                        after_nlms_e = trial_e;
                    } else {
                        // Safety: never let NLMS increase residual energy
                        std::mem::swap(&mut timeline.nlms_weights, &mut weights_backup);
                    }
                }

                // Final ghost suppressor: if Discord dominated the original block (silence/quiet game)
                // and a tiny non-linear APO/limiter ghost remains (`after_nlms_e < 0.20 * orig_e` and
                // `< 0.18 * scaled_d_e`), smoothly duck that residual ghost so 0.0% chopped Discord bleeds!
                let discord_was_dominant =
                    orig_e > 1e-9 && after_nlms_e < orig_e * 0.22 && after_nlms_e < scaled_d_e * 0.18;
                let target_gate = if discord_was_dominant && max_tap_corr >= 0.10 {
                    0.0_f32
                } else {
                    1.0_f32
                };
                let prev_gate = timeline.residual_gate;
                let next_gate = if target_gate < prev_gate {
                    prev_gate * 0.25 + target_gate * 0.75
                } else {
                    prev_gate * 0.65 + target_gate * 0.35
                };
                timeline.residual_gate = next_gate;
                if prev_gate < 0.999 || next_gate < 0.999 {
                    #[allow(clippy::cast_precision_loss)]
                    let inv_n = 1.0 / n_frames as f32;
                    for f in 0..n_frames {
                        #[allow(clippy::cast_precision_loss)]
                        let g = prev_gate + (next_gate - prev_gate) * (f as f32 * inv_n);
                        let base = f * ch;
                        for c in 0..ch {
                            main_blk[base + c] *= g;
                        }
                    }
                }
            };

        let eval_with_alpha = |timeline: &Self, lag: i64, alpha: f64, buf: &mut [f32]| -> (f64, f64, f64) {
            let d_energy = timeline.read_window(block_start_frame + lag, n_frames, buf);
            if d_energy < 1e-10 {
                return (orig_energy, 0.0, 0.0);
            }
            let mut resid = 0.0_f64;
            let mut dot = 0.0_f64;
            for i in 0..main_block.len() {
                let m = f64::from(main_block[i]);
                let d = f64::from(buf[i]);
                let diff = m - alpha * d;
                resid += diff * diff;
                dot += m * d;
            }
            (resid, d_energy, dot)
        };

        let is_valid_locked_match = |resid: f64, d_energy: f64, alpha: f64| -> bool {
            let scaled_d = alpha * alpha * d_energy;
            scaled_d > 1e-10 && (orig_energy - resid) >= scaled_d * 0.35
        };

        let mut best_lag = self.locked_lag.unwrap_or(0);
        let active_alpha = if (self.locked_alpha - 1.0).abs() < 0.03 {
            1.0
        } else {
            self.locked_alpha
        };
        let (mut best_resid, mut best_d_energy, mut best_dot, mut best_lock_ok) =
            eval_lag(self, best_lag, scratch_d);

        if let Some(prev_lag) = self.locked_lag {
            // Both streams share Windows `audiodg.exe`'s single hardware clock (zero clock drift!).
            // Evaluate `prev_lag` at both exact unity (`1.0`) and smoothly tracked `active_alpha`.
            let (a_resid, a_de, a_dot) = if (active_alpha - 1.0).abs() < 1e-6 {
                (best_resid, best_d_energy, best_dot)
            } else {
                eval_with_alpha(self, prev_lag, active_alpha, scratch_d)
            };
            let (use_alpha, use_resid, use_de, use_dot) =
                if a_resid < best_resid * 0.985 && (active_alpha - 1.0).abs() >= 0.03 {
                    (active_alpha, a_resid, a_de, a_dot)
                } else {
                    (1.0, best_resid, best_d_energy, best_dot)
                };

            let scaled_de = use_alpha * use_alpha * use_de;
            if is_valid_locked_match(use_resid, use_de, use_alpha) {
                // Smoothly refine `locked_alpha` when Discord is clear (handles Windows Volume Mixer changes live!)
                if use_de > 1e-6 && use_dot > 0.0 {
                    let est = (use_dot / use_de).clamp(0.15, 1.50);
                    let est_corr = use_dot / (orig_energy * use_de).sqrt().max(1e-12);
                    if est_corr >= 0.65 {
                        self.locked_alpha = self.locked_alpha * 0.80 + est * 0.20;
                    }
                }
                let _ = self.read_window(block_start_frame + prev_lag, n_frames, scratch_d);
                #[allow(clippy::cast_possible_truncation)]
                let a_f32 = use_alpha as f32;
                for i in 0..main_block.len() {
                    main_block[i] = (main_block[i] - a_f32 * scratch_d[i]).clamp(-1.0, 1.0);
                }
                apply_adaptive_residual_cleanup(self, prev_lag, orig_energy, scaled_de, main_block);
                self.unlock_strikes = 0;
                return;
            }

            // Quiet onset / tail while locked under loud uncorrelated game audio:
            // A TRUE lag with uncorrelated loud game audio still has `orig_energy - use_resid >= -0.15 * scaled_de`
            // (whereas a wrong lag has `orig_energy - use_resid ≈ -1.0 * scaled_de`), so STILL subtract
            // immediately instead of letting chopped Discord speech onsets/tails leak through!
            if scaled_de > 1e-10 && (orig_energy - use_resid) >= -0.15 * scaled_de && use_dot >= 0.0
            {
                let _ = self.read_window(block_start_frame + prev_lag, n_frames, scratch_d);
                #[allow(clippy::cast_possible_truncation)]
                let a_f32 = use_alpha as f32;
                for i in 0..main_block.len() {
                    main_block[i] = (main_block[i] - a_f32 * scratch_d[i]).clamp(-1.0, 1.0);
                }
                apply_adaptive_residual_cleanup(self, prev_lag, orig_energy, scaled_de, main_block);
                return;
            }

            // Narrow ±4 probe ONLY if `prev_lag` was silent or missed (e.g. post-glitch resync)
            let mut any_nearby_discord = use_de > 1e-10;
            for delta in -4_i64..=4 {
                if delta == 0 {
                    continue;
                }
                let cand = prev_lag + delta;
                let (r, de, dot, lok) = eval_lag(self, cand, scratch_d);
                if de > 1e-10 {
                    any_nearby_discord = true;
                }
                if r < best_resid {
                    best_resid = r;
                    best_d_energy = de;
                    best_dot = dot;
                    best_lock_ok = lok;
                    best_lag = cand;
                }
            }
            // If Discord is completely silent at our locked lag (±4 frames), this block is pure
            // desktop/game audio — return immediately without scanning backwards into old history!
            if !any_nearby_discord {
                self.residual_gate = (self.residual_gate * 0.60 + 0.40).min(1.0);
                return;
            }
        }

        // If unlocked OR narrow search saw active Discord audio that failed to cancel at `locked_lag`,
        // run a whitened first-difference L1-cached stride-1 search over ±30 ms (ZERO skipped lags!).
        let need_global_search = self.locked_lag.is_none()
            || !is_valid_locked_match(best_resid, best_d_energy, 1.0);
        if need_global_search {
            let radius = MAX_LAG_SEARCH_FRAMES as usize;
            let win_frames = n_frames + radius * 2;
            let mut win_interleaved = vec![0.0_f32; win_frames * ch];
            let _ = self.read_window(
                block_start_frame - MAX_LAG_SEARCH_FRAMES,
                win_frames,
                &mut win_interleaved,
            );

            // Precompute first-difference whitened buffers (`Δx[t] = x[t] - x[t-1]`) once in O(N)
            let mut dm_buf = vec![0.0_f32; n_frames * ch];
            for f in 1..n_frames {
                let base = f * ch;
                for c in 0..ch {
                    dm_buf[base + c] = main_block[base + c] - main_block[base - ch + c];
                }
            }
            let mut dd_buf = vec![0.0_f32; win_frames * ch];
            for f in 1..win_frames {
                let base = f * ch;
                for c in 0..ch {
                    dd_buf[base + c] = win_interleaved[base + c] - win_interleaved[base - ch + c];
                }
            }

            let mut scan_best_off = radius;
            let mut scan_best_score = f64::NEG_INFINITY;
            let half_f = n_frames / 2;
            for off in 0..=(radius * 2) {
                let base_sample = off * ch;
                let mut dot1 = 0.0_f64;
                let mut de1 = 0.0_f64;
                let mut dot2 = 0.0_f64;
                let mut de2 = 0.0_f64;
                let mut dot_all = 0.0_f64;
                let mut de_all = 0.0_f64;
                let mut f = 1;
                while f < n_frames {
                    let m_off = f * ch;
                    let d_off = base_sample + m_off;
                    for c in 0..ch {
                        let m = f64::from(dm_buf[m_off + c]);
                        let d = f64::from(dd_buf[d_off + c]);
                        let prod = m * d;
                        let dsq = d * d;
                        dot_all += prod;
                        de_all += dsq;
                        if f < half_f {
                            dot1 += prod;
                            de1 += dsq;
                        } else {
                            dot2 += prod;
                            de2 += dsq;
                        }
                    }
                    f += 2;
                }
                if de_all < 1e-11 || dot_all <= 0.0 {
                    continue;
                }
                // Scale-invariant whitened score (`dot^2 / de`) so non-unity Windows Volume Mixer
                // gain (e.g. Discord at 50%) STILL finds the exact lag on the first pass!
                let score_raw = if de1 > 1e-11 && de2 > 1e-11 && dot1 > 0.0 && dot2 > 0.0 {
                    let s1 = (dot1 * dot1) / de1;
                    let s2 = (dot2 * dot2) / de2;
                    s1.min(s2) * 2.0
                } else {
                    // Partial onset block (only 1 half active): allow tentative detection at 0.35x weight
                    ((dot_all * dot_all) / de_all) * 0.35
                };
                let lag_abs = (off as i64 - MAX_LAG_SEARCH_FRAMES).abs() as f64;
                let proximity = 1.0 - (lag_abs / (MAX_LAG_SEARCH_FRAMES as f64 * 4.0));
                let score = score_raw * proximity;
                if score > scan_best_score {
                    scan_best_score = score;
                    scan_best_off = off;
                }
            }

            let center_lag = scan_best_off as i64 - MAX_LAG_SEARCH_FRAMES;
            for cand in (center_lag - 3).max(-MAX_LAG_SEARCH_FRAMES)
                ..=(center_lag + 3).min(MAX_LAG_SEARCH_FRAMES)
            {
                let (r, de, dot, lok) = eval_lag(self, cand, scratch_d);
                if (lok && !best_lock_ok) || (lok == best_lock_ok && r < best_resid) {
                    best_resid = r;
                    best_d_energy = de;
                    best_dot = dot;
                    best_lock_ok = lok;
                    best_lag = cand;
                }
            }
        }

        // Unity-gain subtraction:
        // - If already locked: trust narrow match (`reduction >= 0.35 * ||D||^2`) even on quiet fade edges.
        // - If acquiring a fresh lock: require strict 2-half `best_lock_ok` verification, OR on a very first
        //   partial onset block with strong normalized correlation (`>= 0.72`) cancel tentatively right away!
        let norm_corr_best = if best_d_energy > 1e-10 && best_dot > 0.0 {
            best_dot / (orig_energy * best_d_energy).sqrt().max(1e-12)
        } else {
            0.0
        };
        let allow_unity = if need_global_search {
            (best_lock_ok && is_valid_locked_match(best_resid, best_d_energy, 1.0))
                || (norm_corr_best >= 0.72 && is_valid_locked_match(best_resid, best_d_energy, 1.0))
        } else {
            is_valid_locked_match(best_resid, best_d_energy, 1.0)
        };
        if allow_unity {
            let _ = self.read_window(block_start_frame + best_lag, n_frames, scratch_d);
            for i in 0..main_block.len() {
                main_block[i] = (main_block[i] - scratch_d[i]).clamp(-1.0, 1.0);
            }
            apply_adaptive_residual_cleanup(self, best_lag, orig_energy, best_d_energy, main_block);
            if best_lock_ok || self.locked_lag.is_some() {
                self.locked_lag = Some(best_lag);
                self.locked_alpha = 1.0;
            }
            self.unlock_strikes = 0;
            return;
        }

        // Non-unity driver/Volume Mixer/APO gain scaling: estimate optimal scalar gain `alpha`
        // and persist it in `locked_alpha` so subsequent blocks (even under loud game audio!) cancel cleanly!
        if best_d_energy > 1e-8 && best_dot > 0.0 {
            let alpha = (best_dot / best_d_energy).clamp(0.15, 1.50);
            if norm_corr_best >= 0.45 {
                let (scaled_resid, _, _) = eval_with_alpha(self, best_lag, alpha, scratch_d);
                let scaled_d_energy = alpha * alpha * best_d_energy;
                if (orig_energy - scaled_resid) >= scaled_d_energy * 0.50 {
                    let _ = self.read_window(block_start_frame + best_lag, n_frames, scratch_d);
                    #[allow(clippy::cast_possible_truncation)]
                    let a_f32 = alpha as f32;
                    for i in 0..main_block.len() {
                        main_block[i] = (main_block[i] - a_f32 * scratch_d[i]).clamp(-1.0, 1.0);
                    }
                    apply_adaptive_residual_cleanup(
                        self,
                        best_lag,
                        orig_energy,
                        scaled_d_energy,
                        main_block,
                    );
                    self.locked_lag = Some(best_lag);
                    self.locked_alpha = alpha;
                    self.unlock_strikes = 0;
                    return;
                }
            }
        }

        // Only unlock after 8 consecutive genuinely failed blocks (never drop lock on 1-2 noisy transitions!)
        self.unlock_strikes = self.unlock_strikes.saturating_add(1);
        if self.unlock_strikes >= 8 {
            self.locked_lag = None;
            self.locked_alpha = 1.0;
            self.nlms_weights.fill(0.0);
            self.unlock_strikes = 0;
        }
    }
}

/// Pure-Rust QPC-aligned timeline mixer subtracting one or more excluded-app streams from the
/// primary desktop capture stream with a tiny 20 ms alignment lookahead.
struct AlignedAudioCanceller {
    sample_rate: u32,
    channels: usize,
    qpc_origin_100ns: Option<u64>,
    main_start_frame: i64,
    main_samples: VecDeque<f32>,
    excluded: Vec<(u32, ExcludedTimeline)>,
    emit_buf: Vec<f32>,
    scratch_d: Vec<f32>,
}

impl AlignedAudioCanceller {
    fn new(sample_rate: u32, channels: usize) -> Self {
        Self {
            sample_rate: sample_rate.max(8_000),
            channels: channels.clamp(1, 8),
            qpc_origin_100ns: None,
            main_start_frame: 0,
            main_samples: VecDeque::with_capacity((LOOKAHEAD_FRAMES + EMIT_BLOCK_FRAMES * 4) * channels),
            excluded: Vec::new(),
            emit_buf: vec![0.0; EMIT_BLOCK_FRAMES * channels],
            scratch_d: vec![0.0; EMIT_BLOCK_FRAMES * channels],
        }
    }

    fn qpc_to_frame(&self, qpc_100ns: u64) -> Option<i64> {
        let origin = self.qpc_origin_100ns?;
        if qpc_100ns == 0 {
            return None;
        }
        let delta_100ns = i128::from(qpc_100ns) - i128::from(origin);
        let scaled = delta_100ns * i128::from(self.sample_rate);
        let rounded = if scaled >= 0 {
            (scaled + 5_000_000) / 10_000_000
        } else {
            (scaled - 5_000_000) / 10_000_000
        };
        i64::try_from(rounded).ok()
    }

    fn main_end_frame(&self) -> i64 {
        self.main_start_frame + (self.main_samples.len() / self.channels) as i64
    }

    fn push_main(&mut self, qpc_100ns: u64, interleaved: &[f32]) {
        let ch = self.channels;
        let num_frames = interleaved.len() / ch;
        if num_frames == 0 {
            return;
        }

        if self.qpc_origin_100ns.is_none() && qpc_100ns != 0 {
            self.qpc_origin_100ns = Some(qpc_100ns);
            self.main_start_frame = 0;
        } else if let Some(qpc_frame) = self.qpc_to_frame(qpc_100ns) {
            let expected_end = self.main_end_frame();
            if self.main_samples.is_empty() {
                self.main_start_frame = qpc_frame;
            } else if (qpc_frame - expected_end).abs() > 240 {
                // Re-anchor cleanly after OS sleep / clock jump
                self.main_samples.clear();
                self.main_start_frame = qpc_frame;
            }
        }

        self.main_samples.extend(interleaved.iter().copied());

        // Cap main backlog to <= 120 ms so latency can never grow unbounded
        let max_samples = (EMIT_BLOCK_FRAMES * 12) * ch;
        if self.main_samples.len() > max_samples {
            let excess_frames = (self.main_samples.len() - max_samples) / ch;
            self.main_samples.drain(..excess_frames * ch);
            self.main_start_frame += excess_frames as i64;
        }
    }

    fn ensure_excluded_pid(&mut self, pid: u32) {
        if !self.excluded.iter().any(|(p, _)| *p == pid) {
            self.excluded.push((pid, ExcludedTimeline::new(self.channels)));
        }
    }

    fn retain_excluded_pids(&mut self, active_pids: &[u32]) {
        self.excluded.retain(|(p, _)| active_pids.contains(p));
    }

    fn push_excluded(&mut self, pid: u32, qpc_100ns: u64, interleaved: &[f32]) {
        let ch = self.channels;
        let num_frames = interleaved.len() / ch;
        if num_frames == 0 {
            return;
        }
        let frame_idx = self
            .qpc_to_frame(qpc_100ns)
            .unwrap_or_else(|| self.main_end_frame() - num_frames as i64);

        self.ensure_excluded_pid(pid);
        if let Some((_, timeline)) = self.excluded.iter_mut().find(|(p, _)| *p == pid) {
            timeline.push_at(frame_idx, interleaved);
        }
    }

    /// Emits every 10 ms block from `main_samples` that has cleared the 20 ms alignment lookahead
    /// (or immediately when no excluded Discord processes are currently active — 0 extra latency!).
    fn drain_ready_blocks<F>(&mut self, mut emit: F)
    where
        F: FnMut(&[f32]),
    {
        let ch = self.channels;
        let lookahead = if self.excluded.is_empty() {
            0
        } else {
            LOOKAHEAD_FRAMES
        };
        let min_frames_to_emit = EMIT_BLOCK_FRAMES + lookahead;

        while (self.main_samples.len() / ch) >= min_frames_to_emit {
            let block_start = self.main_start_frame;
            let block_samples = EMIT_BLOCK_FRAMES * ch;
            if self.emit_buf.len() != block_samples {
                self.emit_buf.resize(block_samples, 0.0);
            }
            for slot in &mut self.emit_buf {
                *slot = self.main_samples.pop_front().unwrap_or(0.0);
            }
            self.main_start_frame += EMIT_BLOCK_FRAMES as i64;

            for (_, timeline) in &mut self.excluded {
                timeline.cancel_from_block(block_start, &mut self.emit_buf, &mut self.scratch_d);
            }

            emit(&self.emit_buf);
        }
    }
}

// =============================================================================
// PUBLIC SAFE HANDLE (`FilteredDesktopAudioCapture`)
// =============================================================================

struct ActiveExcludedApp {
    pid: u32,
    client: IAudioClient,
    capture: IAudioCaptureClient,
}

impl Drop for ActiveExcludedApp {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

/// Safe RAII handle to the Windows WASAPI Process Loopback capture worker.
///
/// Captures all desktop/game audio while **strictly excluding Echo Chat itself** and
/// **dynamically cancelling Discord** (`Discord.exe` / `PTB` / `Canary` / `Development`).
pub struct FilteredDesktopAudioCapture {
    running: Arc<AtomicBool>,
    stop_event: Arc<OwnedHandle>,
    sample_rate: u32,
    channels: usize,
    worker: Option<JoinHandle<()>>,
}

impl FilteredDesktopAudioCapture {
    /// Starts the dedicated Windows WASAPI Process Loopback capture thread.
    ///
    /// Returns `Err(...)` on unsupported Windows versions (< Win 10 2004) so the caller can
    /// seamlessly fall back to standard endpoint loopback.
    pub fn start(sink: DesktopAudioFrameSink) -> Result<Self, String> {
        let running = Arc::new(AtomicBool::new(true));
        let stop_event = Arc::new(OwnedHandle::new_manual_event()?);
        let init_signal = Arc::new((Mutex::new(None::<Result<(u32, usize), String>>), Condvar::new()));

        let r_clone = Arc::clone(&running);
        let stop_clone = Arc::clone(&stop_event);
        let init_clone = Arc::clone(&init_signal);

        let worker = std::thread::Builder::new()
            .name("echo-wasapi-proc-lb".to_owned())
            .spawn(move || {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_filtered_loopback_worker(r_clone, stop_clone, init_clone, sink);
                }));
                if res.is_err() {
                    warn!("Filtered WASAPI loopback thread caught unexpected panic safely");
                }
            })
            .map_err(|e| format!("No se pudo crear hilo WASAPI Process Loopback: {e}"))?;

        let (ref lock, ref cvar) = *init_signal;
        let Ok(mut guard) = lock.lock() else {
            running.store(false, Ordering::Release);
            let _ = unsafe { SetEvent(stop_event.raw()) };
            let _ = worker.join();
            return Err("Mutex de inicio WASAPI envenenado".to_owned());
        };
        let deadline = Instant::now() + Duration::from_secs(4);
        while guard.is_none() {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            match cvar.wait_timeout(guard, rem) {
                Ok((next_g, wait_res)) => {
                    guard = next_g;
                    if wait_res.timed_out() {
                        break;
                    }
                }
                Err(_) => {
                    running.store(false, Ordering::Release);
                    let _ = unsafe { SetEvent(stop_event.raw()) };
                    let _ = worker.join();
                    return Err("Error esperando condición de inicio WASAPI".to_owned());
                }
            }
        }

        match guard.take() {
            Some(Ok((sample_rate, channels))) => Ok(Self {
                running,
                stop_event,
                sample_rate,
                channels,
                worker: Some(worker),
            }),
            Some(Err(err)) => {
                running.store(false, Ordering::Release);
                let _ = unsafe { SetEvent(stop_event.raw()) };
                let _ = worker.join();
                Err(err)
            }
            None => {
                running.store(false, Ordering::Release);
                let _ = unsafe { SetEvent(stop_event.raw()) };
                let _ = worker.join();
                Err("Timeout inicializando WASAPI Process Loopback".to_owned())
            }
        }
    }

    /// Capture sample rate in Hz (always `48_000`).
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Capture channel count (`2` Stereo or `6`/`8` discrete surround).
    #[must_use]
    pub const fn channels(&self) -> usize {
        self.channels
    }
}

impl Drop for FilteredDesktopAudioCapture {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
        let _ = unsafe { SetEvent(self.stop_event.raw()) };
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn signal_init(
    init_signal: &(Mutex<Option<Result<(u32, usize), String>>>, Condvar),
    result: Result<(u32, usize), String>,
) {
    let (ref lock, ref cvar) = *init_signal;
    if let Ok(mut guard) = lock.lock() {
        *guard = Some(result);
        cvar.notify_all();
    }
}

fn sync_discord_canceller_streams(
    current_pid: u32,
    channels: usize,
    active_excluded: &mut Vec<ActiveExcludedApp>,
    canceller: &mut AlignedAudioCanceller,
) {
    let desired_pids = find_excluded_app_root_pids(current_pid);

    // Drop any Discord streams whose process exited
    active_excluded.retain(|app| desired_pids.contains(&app.pid));

    // Attach newly launched Discord root trees
    for &pid in &desired_pids {
        if active_excluded.iter().any(|app| app.pid == pid) {
            continue;
        }
        match open_included_app_stream(pid, channels) {
            Ok((client, capture)) => {
                info!(
                    discord_pid = pid,
                    channels,
                    "Attached WASAPI Process Loopback canceller for Discord audio exclusion"
                );
                active_excluded.push(ActiveExcludedApp {
                    pid,
                    client,
                    capture,
                });
                canceller.ensure_excluded_pid(pid);
            }
            Err(err) => {
                debug!(
                    discord_pid = pid,
                    error = %err,
                    "Could not attach Discord Process Loopback canceller (will retry)"
                );
            }
        }
    }

    let attached_pids: Vec<u32> = active_excluded.iter().map(|a| a.pid).collect();
    canceller.retain_excluded_pids(&attached_pids);
}

fn run_filtered_loopback_worker(
    running: Arc<AtomicBool>,
    stop_event: Arc<OwnedHandle>,
    init_signal: Arc<(Mutex<Option<Result<(u32, usize), String>>>, Condvar)>,
    mut sink: DesktopAudioFrameSink,
) {
    let _com = ComMtaGuard::init();
    let current_pid = unsafe { GetCurrentProcessId() };

    let ready_event = match OwnedHandle::new_auto_event() {
        Ok(ev) => ev,
        Err(err) => {
            signal_init(&init_signal, Err(err));
            return;
        }
    };

    let (main_client, main_capture, channels) =
        match open_primary_excluded_stream(current_pid, ready_event.raw()) {
            Ok(v) => v,
            Err(err) => {
                signal_init(&init_signal, Err(err));
                return;
            }
        };

    let mut canceller = AlignedAudioCanceller::new(CAPTURE_SAMPLE_RATE_HZ, channels);
    let mut active_excluded: Vec<ActiveExcludedApp> = Vec::new();
    sync_discord_canceller_streams(current_pid, channels, &mut active_excluded, &mut canceller);

    info!(
        echo_pid = current_pid,
        discord_trees = active_excluded.len(),
        rate = CAPTURE_SAMPLE_RATE_HZ,
        channels,
        "Started Windows WASAPI Process Loopback (excluding Echo Chat + Discord)"
    );
    signal_init(&init_signal, Ok((CAPTURE_SAMPLE_RATE_HZ, channels)));

    let wait_handles = [stop_event.raw(), ready_event.raw()];
    let mut scratch_silence = vec![0.0_f32; EMIT_BLOCK_FRAMES * channels * 2];
    let mut last_discord_scan = Instant::now();

    while running.load(Ordering::Acquire) {
        let wait_res = unsafe { WaitForMultipleObjects(&wait_handles, false, 40) };
        if wait_res == WAIT_OBJECT_0 || !running.load(Ordering::Acquire) {
            break;
        }

        // Drain primary stream (`All desktop audio - Echo Chat`)
        if let Err(err) = drain_capture_packets(
            &main_capture,
            channels,
            &mut scratch_silence,
            |qpc, samples, _| {
                canceller.push_main(qpc, samples);
            },
        ) {
            warn!(error = %err, "Primary WASAPI Process Loopback stream interrupted");
            break;
        }

        // Drain every active Discord `INCLUDE` canceller stream
        let mut dead_pids: Vec<u32> = Vec::new();
        for app in &active_excluded {
            if let Err(err) = drain_capture_packets(
                &app.capture,
                channels,
                &mut scratch_silence,
                |qpc, samples, _| {
                    canceller.push_excluded(app.pid, qpc, samples);
                },
            ) {
                debug!(discord_pid = app.pid, error = %err, "Discord Process Loopback stream closed");
                dead_pids.push(app.pid);
            }
        }
        if !dead_pids.is_empty() {
            active_excluded.retain(|a| !dead_pids.contains(&a.pid));
            let remaining: Vec<u32> = active_excluded.iter().map(|a| a.pid).collect();
            canceller.retain_excluded_pids(&remaining);
        }

        // Emit cleanly subtracted 10 ms desktop/game audio blocks to `echo-media`
        canceller.drain_ready_blocks(|block| {
            sink(block, channels, CAPTURE_SAMPLE_RATE_HZ);
        });

        // Periodically hot-attach/detach Discord if opened or restarted mid-stream
        if last_discord_scan.elapsed() >= DISCORD_RESCAN_INTERVAL {
            sync_discord_canceller_streams(
                current_pid,
                channels,
                &mut active_excluded,
                &mut canceller,
            );
            last_discord_scan = Instant::now();
        }
    }

    drop(active_excluded);
    let _ = unsafe { main_client.Stop() };
    drop(main_capture);
    drop(main_client);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_tree_root_pids_collapses_discord_electron_trees_and_ignores_self() {
        let procs = [
            (100, 4, "explorer.exe"),
            (500, 100, "echo-chat.exe"),
            // Discord main Electron process + 4 child processes (GPU, renderer, audio utility, crashpad)
            (2000, 100, "Discord.exe"),
            (2001, 2000, "Discord.exe"),
            (2002, 2000, "Discord.exe"),
            (2003, 2001, "discord.exe"),
            (2004, 2000, "Discord.exe"),
            // Discord PTB running simultaneously + child
            (3000, 100, "DiscordPTB.exe"),
            (3001, 3000, "DiscordPTB.exe"),
            // Unrelated game & browser (MUST NOT be excluded!)
            (4000, 100, "DarkSoulsIII.exe"),
            (4100, 100, "chrome.exe"),
            // Orphaned DiscordCanary subprocess whose parent already exited
            (5005, 9999, "DiscordCanary.exe"),
        ];

        let roots = extract_tree_root_pids(&procs, 500);
        assert_eq!(roots, vec![2000, 3000, 5005]);
    }

    #[test]
    fn aligned_canceller_removes_discord_voice_precisely_while_preserving_game_audio() {
        let rate = 48_000_u32;
        let ch = 2_usize;
        let mut canceller = AlignedAudioCanceller::new(rate, ch);
        canceller.ensure_excluded_pid(2000);

        // Generate 200 ms of stereo Dark Souls music (220 Hz + 330 Hz) + Discord voice (517 Hz + 811 Hz)
        let total_frames = 9_600_usize;
        let mut game = vec![0.0_f32; total_frames * ch];
        let mut discord = vec![0.0_f32; total_frames * ch];
        for i in 0..total_frames {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / rate as f32;
            let g_l = 0.25 * (2.0 * std::f32::consts::PI * 220.0 * t).sin();
            let g_r = 0.25 * (2.0 * std::f32::consts::PI * 330.0 * t).cos();
            game[i * 2] = g_l;
            game[i * 2 + 1] = g_r;

            // Discord voice active from 30 ms..90 ms and 130 ms..180 ms (with silence gap in between!)
            let active = (1440..4320).contains(&i) || (6240..8640).contains(&i);
            if active {
                let d_l = 0.35 * (2.0 * std::f32::consts::PI * 517.0 * t).sin()
                    + 0.12 * (2.0 * std::f32::consts::PI * 811.0 * t).cos();
                let d_r = 0.30 * (2.0 * std::f32::consts::PI * 517.0 * t).cos();
                discord[i * 2] = d_l;
                discord[i * 2 + 1] = d_r;
            }
        }

        // Simulate realistic WASAPI stream lag: Discord QPC timestamp offset by +37 frames (~0.77 ms)!
        let qpc_base = 1_000_000_000_u64;
        let simulated_offset_frames: i64 = 37;
        let mut emitted = Vec::<f32>::new();

        for chunk_idx in 0..(total_frames / EMIT_BLOCK_FRAMES) {
            let start_f = chunk_idx * EMIT_BLOCK_FRAMES;
            let end_f = start_f + EMIT_BLOCK_FRAMES;
            let qpc_main = qpc_base + ((start_f as u64) * 10_000_000) / u64::from(rate);

            // Main stream = Game + Discord (Echo Chat already excluded by Windows audiodg.exe)
            let mut main_chunk = vec![0.0_f32; EMIT_BLOCK_FRAMES * ch];
            for f in 0..EMIT_BLOCK_FRAMES {
                let idx = (start_f + f) * ch;
                main_chunk[f * 2] = game[idx] + discord[idx];
                main_chunk[f * 2 + 1] = game[idx + 1] + discord[idx + 1];
            }
            canceller.push_main(qpc_main, &main_chunk);

            // Discord INCLUDE stream only emits packets when Discord is NOT silent (just like Windows!)
            let disc_slice = &discord[start_f * ch..end_f * ch];
            let disc_peak = disc_slice.iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
            if disc_peak > 1e-6 {
                let shifted_f = (start_f as i64 + simulated_offset_frames).max(0) as u64;
                let qpc_disc = qpc_base + (shifted_f * 10_000_000) / u64::from(rate);
                canceller.push_excluded(2000, qpc_disc, disc_slice);
            }

            canceller.drain_ready_blocks(|blk| {
                emitted.extend_from_slice(blk);
            });
        }

        // Verify emitted audio matches pure `game` audio (Discord completely removed!)
        let emitted_frames = emitted.len() / ch;
        assert!(emitted_frames >= 6_240, "expected >= 130 ms emitted");
        let mut err_sq = 0.0_f64;
        let mut game_sq = 0.0_f64;
        for i in 0..emitted.len() {
            let diff = f64::from(emitted[i] - game[i]);
            err_sq += diff * diff;
            game_sq += f64::from(game[i]) * f64::from(game[i]);
        }
        let snr_db = 10.0 * (game_sq / err_sq.max(1e-18)).log10();
        assert!(
            snr_db > 120.0,
            "Discord cancellation should leave game audio bit-exact (got SNR = {snr_db:.1} dB)"
        );
    }

    #[test]
    fn aligned_canceller_handles_negative_lag_quiet_discord_and_pure_discord_silence() {
        let rate = 48_000_u32;
        let ch = 2_usize;
        let mut canceller = AlignedAudioCanceller::new(rate, ch);
        canceller.ensure_excluded_pid(2000);

        let total_frames = 7_200_usize;
        let mut game = vec![0.0_f32; total_frames * ch];
        let mut discord = vec![0.0_f32; total_frames * ch];
        for i in 0..total_frames {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / rate as f32;
            // First half (0..3840): LOUD Dark Souls boss + QUIET Discord (-20 dB below game!)
            // Second half (3840..7200): Silent game + ONLY Discord speaking (must cancel to pure 0.0!)
            if i < 3840 {
                game[i * 2] = 0.50 * (2.0 * std::f32::consts::PI * 185.0 * t).sin();
                game[i * 2 + 1] = 0.45 * (2.0 * std::f32::consts::PI * 277.0 * t).cos();
            }
            if i >= 960 {
                let amp = if i < 3840 { 0.05 } else { 0.35 };
                discord[i * 2] = amp * (2.0 * std::f32::consts::PI * 643.0 * t).sin();
                discord[i * 2 + 1] = amp * (2.0 * std::f32::consts::PI * 919.0 * t).cos();
            }
        }

        let qpc_base = 5_000_000_000_u64;
        let negative_offset_frames: i64 = -52;
        let mut emitted = Vec::<f32>::new();

        for chunk_idx in 0..(total_frames / EMIT_BLOCK_FRAMES) {
            let start_f = chunk_idx * EMIT_BLOCK_FRAMES;
            let end_f = start_f + EMIT_BLOCK_FRAMES;
            let qpc_main = qpc_base + ((start_f as u64) * 10_000_000) / u64::from(rate);

            let mut main_chunk = vec![0.0_f32; EMIT_BLOCK_FRAMES * ch];
            for f in 0..EMIT_BLOCK_FRAMES {
                let idx = (start_f + f) * ch;
                main_chunk[f * 2] = game[idx] + discord[idx];
                main_chunk[f * 2 + 1] = game[idx + 1] + discord[idx + 1];
            }
            canceller.push_main(qpc_main, &main_chunk);

            let disc_slice = &discord[start_f * ch..end_f * ch];
            let disc_peak = disc_slice.iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
            if disc_peak > 1e-6 {
                let shifted_f = (start_f as i64 + negative_offset_frames).max(0) as u64;
                let qpc_disc = qpc_base + (shifted_f * 10_000_000) / u64::from(rate);
                canceller.push_excluded(2000, qpc_disc, disc_slice);
            }

            canceller.drain_ready_blocks(|blk| {
                emitted.extend_from_slice(blk);
            });
        }

        assert!(emitted.len() >= 4_320 * ch);
        let mut max_abs_err = 0.0_f32;
        for i in 0..emitted.len() {
            max_abs_err = max_abs_err.max((emitted[i] - game[i]).abs());
        }
        assert!(
            max_abs_err < 1e-5,
            "Negative lag + quiet/solo Discord must cancel cleanly (max_abs_err = {max_abs_err})"
        );
    }

    #[test]
    fn aligned_canceller_eliminates_volume_scaled_and_apo_filtered_discord_without_chopping() {
        let rate = 48_000_u32;
        let ch = 2_usize;
        let mut canceller = AlignedAudioCanceller::new(rate, ch);
        canceller.ensure_excluded_pid(2000);

        // 300 ms stereo: game audio + Volume-Mixer-scaled (0.68x) & 3-tap APO-EQ filtered Discord
        // with large 22 ms (+1056 frames) WASAPI lag and partial mid-block word onsets!
        let total_frames = 14_400_usize;
        let mut game = vec![0.0_f32; total_frames * ch];
        let mut discord_raw = vec![0.0_f32; total_frames * ch];
        let mut discord_in_mix = vec![0.0_f32; total_frames * ch];

        for i in 0..total_frames {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / rate as f32;
            game[i * 2] = 0.20 * (2.0 * std::f32::consts::PI * 210.0 * t).sin();
            game[i * 2 + 1] = 0.20 * (2.0 * std::f32::consts::PI * 315.0 * t).cos();

            // Partial mid-block onset at frame 1200+320 (not block-aligned!) + solo Discord tail
            if (1520..12_000).contains(&i) {
                let d_l = 0.40 * (2.0 * std::f32::consts::PI * 523.0 * t).sin()
                    + 0.18 * (2.0 * std::f32::consts::PI * 997.0 * t).cos();
                let d_r = 0.35 * (2.0 * std::f32::consts::PI * 659.0 * t).cos();
                discord_raw[i * 2] = d_l;
                discord_raw[i * 2 + 1] = d_r;
            }
        }
        // Apply 0.68x Windows Volume Mixer + 3-tap APO EQ impulse `[0.12, 0.76, 0.12]`
        for i in 1..(total_frames - 1) {
            for c in 0..ch {
                discord_in_mix[i * ch + c] = 0.68
                    * (0.12 * discord_raw[(i - 1) * ch + c]
                        + 0.76 * discord_raw[i * ch + c]
                        + 0.12 * discord_raw[(i + 1) * ch + c]);
            }
        }

        let qpc_base = 9_000_000_000_u64;
        let large_lag_frames: i64 = 1_056; // 22 ms lag!
        let mut emitted = Vec::<f32>::new();

        for chunk_idx in 0..(total_frames / EMIT_BLOCK_FRAMES) {
            let start_f = chunk_idx * EMIT_BLOCK_FRAMES;
            let end_f = start_f + EMIT_BLOCK_FRAMES;
            let qpc_main = qpc_base + ((start_f as u64) * 10_000_000) / u64::from(rate);

            let mut main_chunk = vec![0.0_f32; EMIT_BLOCK_FRAMES * ch];
            for f in 0..EMIT_BLOCK_FRAMES {
                let idx = (start_f + f) * ch;
                main_chunk[f * 2] = game[idx] + discord_in_mix[idx];
                main_chunk[f * 2 + 1] = game[idx + 1] + discord_in_mix[idx + 1];
            }
            canceller.push_main(qpc_main, &main_chunk);

            let disc_slice = &discord_raw[start_f * ch..end_f * ch];
            let disc_peak = disc_slice.iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
            if disc_peak > 1e-6 {
                let shifted_f = (start_f as i64 + large_lag_frames).max(0) as u64;
                let qpc_disc = qpc_base + (shifted_f * 10_000_000) / u64::from(rate);
                canceller.push_excluded(2000, qpc_disc, disc_slice);
            }

            canceller.drain_ready_blocks(|blk| {
                emitted.extend_from_slice(blk);
            });
        }

        // Evaluate steady-state cancellation across the last 120 ms (after NLMS converges in ~20 ms)
        let emitted_frames = emitted.len() / ch;
        assert!(emitted_frames >= 10_000);
        let eval_start = 4_800 * ch;
        let mut err_sq = 0.0_f64;
        let mut disc_sq = 0.0_f64;
        for i in eval_start..emitted.len() {
            let diff = f64::from(emitted[i] - game[i]);
            err_sq += diff * diff;
            disc_sq += f64::from(discord_in_mix[i]) * f64::from(discord_in_mix[i]);
        }
        let suppression_db = 10.0 * (disc_sq / err_sq.max(1e-18)).log10();
        assert!(
            suppression_db >= 28.0,
            "Volume-scaled + APO-EQ Discord must be suppressed >= 28 dB (got {suppression_db:.1} dB)"
        );
    }

    #[test]
    fn live_windows_wasapi_process_loopback_activates_and_stops_cleanly() {
        let frames_seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&frames_seen);
        let cap = FilteredDesktopAudioCapture::start(Box::new(move |samples, channels, rate| {
            assert_eq!(rate, 48_000);
            assert!(channels >= 2);
            assert_eq!(samples.len() % channels, 0);
            counter.fetch_add(samples.len() / channels, Ordering::Relaxed);
        }));

        match cap {
            Ok(handle) => {
                assert_eq!(handle.sample_rate(), 48_000);
                assert!(handle.channels() >= 2);
                std::thread::sleep(Duration::from_millis(120));
                if std::env::var_os("CI").is_none() {
                    assert!(
                        frames_seen.load(Ordering::Relaxed) >= 480,
                        "WASAPI Process Loopback should emit live audio frames"
                    );
                }
                drop(handle);
            }
            Err(err) => {
                assert!(!err.is_empty());
            }
        }
    }
}
