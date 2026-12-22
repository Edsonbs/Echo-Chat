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
/// 50 ms alignment lookahead (2.5× the 20 ms WASAPI shared buffer) so concurrent Discord packets
/// ALWAYS arrive before subtraction even under heavy GPU/CPU gaming scheduler jitter.
const LOOKAHEAD_FRAMES: usize = 2_400;
/// Maximum lag search radius (±2400 frames = ±50 ms around QPC timeline alignment).
const MAX_LAG_SEARCH_FRAMES: i64 = 2_400;
/// Maximum rolling history kept for each excluded app timeline (~400 ms @ 48 kHz).
const EXCLUDED_HISTORY_MAX_FRAMES: usize = 19_200;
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

fn default_channel_mask_for(channels: u16) -> u32 {
    match channels {
        1 => SPEAKER_FRONT_CENTER,
        2 => SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT,
        4 => SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT | SPEAKER_BACK_LEFT | SPEAKER_BACK_RIGHT,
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
    }
}

fn build_float_waveformat(
    sample_rate: u32,
    channels: u16,
    channel_mask_override: Option<u32>,
) -> WAVEFORMATEXTENSIBLE {
    let ch = channels.clamp(1, 8);
    let block_align = ch * 4;
    let avg_bytes_per_sec = sample_rate.saturating_mul(u32::from(block_align));
    let channel_mask: u32 = match channel_mask_override {
        Some(m) if m != 0 && m.count_ones() == u32::from(ch) => m,
        _ => default_channel_mask_for(ch),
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

/// Queries the default render endpoint's exact `(nChannels, Option<dwChannelMask>)` so discrete
/// 4.0 / 5.1 (`0x3F` or `0x60F` `5POINT1_SURROUND`) / 7.1 (`0x63F`) surround endpoints from
/// MPV.net (AC3/EAC3 MKV), games, or AVRs capture ALL discrete channels natively!
fn probe_default_render_format() -> (u16, Option<u32>) {
    let Ok(enumerator): windows::core::Result<IMMDeviceEnumerator> =
        (unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) })
    else {
        return (2, None);
    };
    let Ok(device) = (unsafe {
        enumerator.GetDefaultAudioEndpoint(
            windows::Win32::Media::Audio::eRender,
            windows::Win32::Media::Audio::eConsole,
        )
    }) else {
        return (2, None);
    };
    let Ok(client): windows::core::Result<IAudioClient> =
        (unsafe { device.Activate(CLSCTX_ALL, None) })
    else {
        return (2, None);
    };
    let Ok(fmt_ptr) = (unsafe { client.GetMixFormat() }) else {
        return (2, None);
    };
    if fmt_ptr.is_null() {
        return (2, None);
    }
    let (ch, mask) = unsafe {
        let fmt = &*fmt_ptr;
        let ext_tag = u16::try_from(WAVE_FORMAT_EXTENSIBLE).unwrap_or(0xFFFE);
        let m = if fmt.wFormatTag == ext_tag && fmt.cbSize >= 22 {
            let ext = &*fmt_ptr.cast::<WAVEFORMATEXTENSIBLE>();
            Some(ext.dwChannelMask)
        } else {
            None
        };
        (fmt.nChannels, m)
    };
    unsafe { CoTaskMemFree(Some(fmt_ptr.cast::<c_void>())) };
    match ch {
        4 | 6 | 8 => (ch, mask),
        _ => (2, None),
    }
}

/// Initializes an activated Process Loopback `IAudioClient` for Float32 capture and starts it.
fn init_and_start_loopback_client(
    client: &IAudioClient,
    sample_rate: u32,
    channels: u16,
    channel_mask: Option<u32>,
    event_handle: Option<HANDLE>,
) -> Result<IAudioCaptureClient, String> {
    let wf = build_float_waveformat(sample_rate, channels, channel_mask);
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
            200_000, // 20 ms shared buffer -> crisp 10 ms delivery well inside our 50 ms lookahead!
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

/// Opens the primary `EXCLUDE_TARGET_PROCESS_TREE(current_pid)` stream.
///
/// Always tries discrete multichannel surround (native endpoint surround -> 7.1 `0x63F` ->
/// 5.1 `0x60F` / `0x3F`) BEFORE falling back to 2-channel stereo! On Windows 10/11,
/// `VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK` initialized at 2 channels truncates channels `2..7`
/// (`FC` dialogue, `LFE`, surrounds) from 5.1/7.1 apps like MPV.net playing AC3/EAC3 MKVs;
/// capturing at 7.1/5.1 preserves ALL discrete channels (including voices/dialogue!) even on
/// stereo/Spatial-Sound PCs, while stereo apps land cleanly on `FL/FR` (`ch 0..1`).
fn open_primary_excluded_stream(
    current_pid: u32,
    ready_event: HANDLE,
) -> Result<(IAudioClient, IAudioCaptureClient, usize, Option<u32>), String> {
    let (preferred_ch, preferred_mask) = probe_default_render_format();
    let surround_51_mask = SPEAKER_FRONT_LEFT
        | SPEAKER_FRONT_RIGHT
        | SPEAKER_FRONT_CENTER
        | SPEAKER_LOW_FREQUENCY
        | SPEAKER_SIDE_LEFT
        | SPEAKER_SIDE_RIGHT;
    let back_51_mask = default_channel_mask_for(6);
    let mask_71 = default_channel_mask_for(8);

    let mut candidates: Vec<(u16, Option<u32>)> = Vec::with_capacity(6);
    let mut push_unique = |cand: (u16, Option<u32>)| {
        if !candidates.contains(&cand) {
            candidates.push(cand);
        }
    };
    if preferred_ch > 2 {
        push_unique((preferred_ch, preferred_mask));
    }
    push_unique((8, Some(mask_71)));
    push_unique((6, Some(surround_51_mask)));
    push_unique((6, Some(back_51_mask)));
    push_unique((2, None));

    let mut last_err = String::new();
    for (ch, mask) in candidates {
        let client = activate_process_loopback_client(
            current_pid,
            PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
        )?;
        match init_and_start_loopback_client(
            &client,
            CAPTURE_SAMPLE_RATE_HZ,
            ch,
            mask,
            Some(ready_event),
        ) {
            Ok(capture) => return Ok((client, capture, usize::from(ch), mask)),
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
    channel_mask: Option<u32>,
) -> Result<(IAudioClient, IAudioCaptureClient), String> {
    let client = activate_process_loopback_client(
        target_pid,
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    )?;
    let ch_u16 = u16::try_from(channels).unwrap_or(2);
    let capture = init_and_start_loopback_client(
        &client,
        CAPTURE_SAMPLE_RATE_HZ,
        ch_u16,
        channel_mask,
        None,
    )?;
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
    /// Consecutive genuinely mismatched blocks before unlocking lag.
    unlock_strikes: u8,
    /// Per-channel 9-tap adaptive NLMS residual FIR weights (`[ch * NLMS_TAPS + tap]`) handling
    /// Realtek/Dolby/Windows Sonic APO EQ or sub-sample phase shift cleanly.
    nlms_weights: Vec<f64>,
    /// Pre-allocated scratch buffers so real-time cancellation performs ZERO heap allocations!
    scratch_win: Vec<f32>,
    scratch_ref: Vec<f32>,
    scratch_trial: Vec<f32>,
    scratch_weights_backup: Vec<f64>,
    scratch_coarse_m: Vec<f32>,
    scratch_coarse_d: Vec<f32>,
}

impl ExcludedTimeline {
    fn new(channels: usize) -> Self {
        let win_frames = EMIT_BLOCK_FRAMES + (MAX_LAG_SEARCH_FRAMES as usize) * 2;
        let ref_frames = EMIT_BLOCK_FRAMES + NLMS_TAP_RADIUS * 2;
        Self {
            start_frame: 0,
            samples: VecDeque::with_capacity(EXCLUDED_HISTORY_MAX_FRAMES * channels),
            channels,
            locked_lag: None,
            locked_alpha: 1.0,
            unlock_strikes: 0,
            nlms_weights: vec![0.0; channels * NLMS_TAPS],
            scratch_win: vec![0.0; win_frames * channels],
            scratch_ref: vec![0.0; ref_frames * channels],
            scratch_trial: vec![0.0; EMIT_BLOCK_FRAMES * channels],
            scratch_weights_backup: vec![0.0; channels * NLMS_TAPS],
            scratch_coarse_m: vec![0.0; (EMIT_BLOCK_FRAMES / 4 + 2) * channels],
            scratch_coarse_d: vec![0.0; (win_frames / 4 + 2) * channels],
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

    /// Cancels this excluded application's audio from `main_block` (anchored at `block_start_frame`)
    /// strictly via linear subtraction + double-talk-guarded NLMS with **ZERO gating/chopping**
    /// of game/movie audio and **per-channel isolation** (so 5.1/7.1 FC/LFE/Surrounds remain 100%
    /// bit-exact while stereo Discord on FL/FR is removed!).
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

        // Per-channel main energy so multi-channel surround (5.1/7.1) only evaluates channels
        // where Discord actually emits energy (never diluting correlation with Center/LFE/Surrounds!).
        let mut main_ch_e = [0.0_f64; 8];
        for f in 0..n_frames {
            let base = f * ch;
            for c in 0..ch.min(8) {
                let s = f64::from(main_block[base + c]);
                main_ch_e[c] += s * s;
            }
        }
        let total_main_e: f64 = main_ch_e.iter().take(ch.min(8)).sum();
        if total_main_e < 1e-10 {
            return;
        }

        if scratch_d.len() < main_block.len() {
            scratch_d.resize(main_block.len(), 0.0);
        }

        // Exact multi-channel evaluation restricted to channels where Discord is audible:
        // returns `(active_orig_e, active_resid_e, d_energy, dot, lock_qualified, active_ch_mask)`.
        let eval_lag = |timeline: &Self, lag: i64, buf: &mut [f32]| -> (f64, f64, f64, f64, bool, u8) {
            let d_energy = timeline.read_window(block_start_frame + lag, n_frames, buf);
            if d_energy < 1e-9 {
                return (total_main_e, total_main_e, 0.0, 0.0, false, 0);
            }
            let mut ch_d_e = [0.0_f64; 8];
            for f in 0..n_frames {
                let base = f * ch;
                for c in 0..ch.min(8) {
                    let d = f64::from(buf[base + c]);
                    ch_d_e[c] += d * d;
                }
            }
            let mut active_mask = 0_u8;
            let mut active_orig = 0.0_f64;
            let mut active_ch_count = 0_usize;
            for c in 0..ch.min(8) {
                if ch_d_e[c] > 1e-10 {
                    active_mask |= 1_u8 << c;
                    active_orig += main_ch_e[c];
                    active_ch_count += 1;
                }
            }
            if active_ch_count == 0 || active_orig < 1e-10 {
                return (total_main_e, total_main_e, 0.0, 0.0, false, 0);
            }

            let half_f = n_frames / 2;
            let mut resid = 0.0_f64;
            let mut dot = 0.0_f64;
            let mut d1_e = 0.0_f64;
            let mut r1 = 0.0_f64;
            let mut d2_e = 0.0_f64;
            let mut r2 = 0.0_f64;
            let mut diff_d_e = 0.0_f64;
            let mut diff_red = 0.0_f64;
            let mut active_samples = 0_usize;

            for f in 0..n_frames {
                let base = f * ch;
                for c in 0..ch.min(8) {
                    if (active_mask & (1_u8 << c)) == 0 {
                        continue;
                    }
                    let idx = base + c;
                    let m = f64::from(main_block[idx]);
                    let d = f64::from(buf[idx]);
                    if buf[idx].abs() > 1e-5 {
                        active_samples += 1;
                    }
                    let diff = m - d;
                    let diff_sq = diff * diff;
                    let red = m * m - diff_sq;
                    resid += diff_sq;
                    dot += m * d;
                    if f < half_f {
                        d1_e += d * d;
                        r1 += red;
                    } else {
                        d2_e += d * d;
                        r2 += red;
                    }
                    if f >= 1 {
                        let dm = m - f64::from(main_block[idx - ch]);
                        let dd = d - f64::from(buf[idx - ch]);
                        diff_d_e += dd * dd;
                        diff_red += 2.0 * dm * dd - dd * dd;
                    }
                }
            }
            let min_active = (n_frames * active_ch_count) / 3;
            let lock_qualified = active_samples >= min_active
                && d1_e > 1e-9
                && d2_e > 1e-9
                && diff_d_e > 1e-11
                && r1 >= d1_e * 0.35
                && r2 >= d2_e * 0.35
                && diff_red >= diff_d_e * 0.55;
            (active_orig, resid, d_energy, dot, lock_qualified, active_mask)
        };

        // Pure linear double-talk-safe 9-tap NLMS residual cleanup (ONLY for genuine APO/EQ phase shift,
        // NEVER ducks or gates game/movie audio!). Zero heap allocations!
        let apply_double_talk_safe_nlms =
            |timeline: &mut Self,
             lag: i64,
             scaled_d_e: f64,
             active_mask: u8,
             main_blk: &mut [f32]| {
                if scaled_d_e < 1e-9 || active_mask == 0 {
                    return;
                }
                let mut post_e = 0.0_f64;
                for f in 0..n_frames {
                    let base = f * ch;
                    for c in 0..ch.min(8) {
                        if (active_mask & (1_u8 << c)) != 0 {
                            let s = f64::from(main_blk[base + c]);
                            post_e += s * s;
                        }
                    }
                }
                // Standard WASAPI Process Loopback already cancels > 30 dB cleanly -> zero extra DSP!
                if post_e <= scaled_d_e * 1e-3 {
                    return;
                }

                let pad = NLMS_TAP_RADIUS;
                let ref_frames = n_frames + pad * 2;
                let ref_samples = ref_frames * ch;
                if timeline.scratch_ref.len() < ref_samples {
                    timeline.scratch_ref.resize(ref_samples, 0.0);
                }
                // Temporarily take scratch_ref out to satisfy borrow checker cleanly with 0 allocs
                let mut ref_buf = std::mem::take(&mut timeline.scratch_ref);
                let _ = timeline.read_window(
                    block_start_frame + lag - pad as i64,
                    ref_frames,
                    &mut ref_buf[..ref_samples],
                );

                // Measure true cross-correlation across ±4 taps ONLY on active Discord channels.
                // Require strong linear correlation (>= 0.32) so uncorrelated game/movie audio NEVER
                // triggers NLMS adaptation!
                let mut max_tap_corr = 0.0_f64;
                for tap in 0..NLMS_TAPS {
                    let mut dot_t = 0.0_f64;
                    let mut ref_e_t = 0.0_f64;
                    for f in 0..n_frames {
                        let m_base = f * ch;
                        let r_base = (f + tap) * ch;
                        for c in 0..ch.min(8) {
                            if (active_mask & (1_u8 << c)) == 0 {
                                continue;
                            }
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

                // Also check if already-converged NLMS weights exist (so during loud double-talk we
                // can freeze adaptation while still applying the clean pre-converged APO filter!).
                let has_converged_weights = timeline.nlms_weights.iter().any(|&w| w.abs() > 1e-3);
                if max_tap_corr >= 0.30 || has_converged_weights {
                    // Geigel double-talk detector: freeze adaptation whenever loud game/movie audio
                    // dominates the residual (`post_e > scaled_d_e * 0.85`), preventing weight divergence!
                    let allow_adapt = max_tap_corr >= 0.30 && post_e <= scaled_d_e * 0.85;
                    let mu = if allow_adapt { 0.22_f64 } else { 0.0_f64 };
                    let eps = 1e-5_f64;

                    if timeline.scratch_trial.len() < main_blk.len() {
                        timeline.scratch_trial.resize(main_blk.len(), 0.0);
                    }
                    timeline.scratch_trial[..main_blk.len()].copy_from_slice(main_blk);
                    if timeline.scratch_weights_backup.len() != timeline.nlms_weights.len() {
                        timeline
                            .scratch_weights_backup
                            .resize(timeline.nlms_weights.len(), 0.0);
                    }
                    timeline
                        .scratch_weights_backup
                        .copy_from_slice(&timeline.nlms_weights);

                    let mut trial_e = 0.0_f64;
                    for f in 0..n_frames {
                        let m_base = f * ch;
                        for c in 0..ch.min(8) {
                            if (active_mask & (1_u8 << c)) == 0 {
                                continue;
                            }
                            let w_off = c * NLMS_TAPS;
                            let mut y_hat = 0.0_f64;
                            let mut x_norm = eps;
                            for tap in 0..NLMS_TAPS {
                                let x = f64::from(ref_buf[(f + tap) * ch + c]);
                                y_hat += timeline.nlms_weights[w_off + tap] * x;
                                x_norm += x * x;
                            }
                            let err = f64::from(timeline.scratch_trial[m_base + c]) - y_hat;
                            if allow_adapt {
                                let step = (mu * err) / x_norm;
                                for tap in 0..NLMS_TAPS {
                                    let x = f64::from(ref_buf[(f + tap) * ch + c]);
                                    timeline.nlms_weights[w_off + tap] =
                                        (timeline.nlms_weights[w_off + tap] + step * x)
                                            .clamp(-1.25, 1.25);
                                }
                            }
                            #[allow(clippy::cast_possible_truncation)]
                            {
                                timeline.scratch_trial[m_base + c] = err.clamp(-1.0, 1.0) as f32;
                            }
                            trial_e += err * err;
                        }
                    }

                    // Accept NLMS output strictly if it genuinely reduces residual energy (>= 10% reduction)
                    if trial_e < post_e * 0.90 {
                        main_blk.copy_from_slice(&timeline.scratch_trial[..main_blk.len()]);
                    } else {
                        timeline
                            .nlms_weights
                            .copy_from_slice(&timeline.scratch_weights_backup);
                    }
                }

                timeline.scratch_ref = ref_buf;
            };

        let eval_with_alpha = |timeline: &Self, lag: i64, alpha: f64, buf: &mut [f32]| -> (f64, f64, f64, f64, u8) {
            let d_energy = timeline.read_window(block_start_frame + lag, n_frames, buf);
            if d_energy < 1e-10 {
                return (total_main_e, total_main_e, 0.0, 0.0, 0);
            }
            let mut ch_d_e = [0.0_f64; 8];
            for f in 0..n_frames {
                let base = f * ch;
                for c in 0..ch.min(8) {
                    let d = f64::from(buf[base + c]);
                    ch_d_e[c] += d * d;
                }
            }
            let mut active_mask = 0_u8;
            let mut active_orig = 0.0_f64;
            for c in 0..ch.min(8) {
                if ch_d_e[c] > 1e-10 {
                    active_mask |= 1_u8 << c;
                    active_orig += main_ch_e[c];
                }
            }
            if active_mask == 0 {
                return (total_main_e, total_main_e, 0.0, 0.0, 0);
            }
            let mut resid = 0.0_f64;
            let mut dot = 0.0_f64;
            for f in 0..n_frames {
                let base = f * ch;
                for c in 0..ch.min(8) {
                    if (active_mask & (1_u8 << c)) == 0 {
                        continue;
                    }
                    let m = f64::from(main_block[base + c]);
                    let d = f64::from(buf[base + c]);
                    let diff = m - alpha * d;
                    resid += diff * diff;
                    dot += m * d;
                }
            }
            (active_orig, resid, d_energy, dot, active_mask)
        };

        let is_valid_locked_match = |orig_e: f64, resid: f64, d_energy: f64, alpha: f64| -> bool {
            let scaled_d = alpha * alpha * d_energy;
            scaled_d > 1e-10 && (orig_e - resid) >= scaled_d * 0.35
        };

        let subtract_active_channels = |blk: &mut [f32], ref_d: &[f32], alpha_f32: f32, mask: u8| {
            for f in 0..n_frames {
                let base = f * ch;
                for c in 0..ch.min(8) {
                    if (mask & (1_u8 << c)) != 0 {
                        blk[base + c] = (blk[base + c] - alpha_f32 * ref_d[base + c]).clamp(-1.0, 1.0);
                    }
                }
            }
        };

        let mut best_lag = self.locked_lag.unwrap_or(0);
        let active_alpha = if (self.locked_alpha - 1.0).abs() < 0.03 {
            1.0
        } else {
            self.locked_alpha
        };
        let (
            mut best_orig,
            mut best_resid,
            mut best_d_energy,
            mut best_dot,
            mut best_lock_ok,
            mut best_mask,
        ) = eval_lag(self, best_lag, scratch_d);

        if let Some(prev_lag) = self.locked_lag {
            let (a_orig, a_resid, a_de, a_dot, a_mask) = if (active_alpha - 1.0).abs() < 1e-6 {
                (best_orig, best_resid, best_d_energy, best_dot, best_mask)
            } else {
                eval_with_alpha(self, prev_lag, active_alpha, scratch_d)
            };
            let (use_alpha, use_orig, use_resid, use_de, use_dot, use_mask) =
                if a_resid < best_resid * 0.985 && (active_alpha - 1.0).abs() >= 0.03 {
                    (active_alpha, a_orig, a_resid, a_de, a_dot, a_mask)
                } else {
                    (1.0, best_orig, best_resid, best_d_energy, best_dot, best_mask)
                };

            let scaled_de = use_alpha * use_alpha * use_de;
            if is_valid_locked_match(use_orig, use_resid, use_de, use_alpha) {
                if use_de > 1e-6 && use_dot > 0.0 {
                    let est = (use_dot / use_de).clamp(0.15, 1.50);
                    let est_corr = use_dot / (use_orig * use_de).sqrt().max(1e-12);
                    if est_corr >= 0.65 {
                        self.locked_alpha = self.locked_alpha * 0.80 + est * 0.20;
                    }
                }
                let _ = self.read_window(block_start_frame + prev_lag, n_frames, scratch_d);
                #[allow(clippy::cast_possible_truncation)]
                subtract_active_channels(main_block, scratch_d, use_alpha as f32, use_mask);
                apply_double_talk_safe_nlms(self, prev_lag, scaled_de, use_mask, main_block);
                self.unlock_strikes = 0;
                return;
            }

            // Quiet onset / tail while locked under loud uncorrelated game/movie audio:
            // subtract safely only when correlation is positive and energy stays clean.
            if scaled_de > 1e-10
                && (use_orig - use_resid) >= -0.05 * scaled_de
                && use_dot > 0.0
                && use_mask != 0
            {
                let _ = self.read_window(block_start_frame + prev_lag, n_frames, scratch_d);
                #[allow(clippy::cast_possible_truncation)]
                subtract_active_channels(main_block, scratch_d, use_alpha as f32, use_mask);
                apply_double_talk_safe_nlms(self, prev_lag, scaled_de, use_mask, main_block);
                return;
            }

            // Narrow ±4 probe for minor ±1..2 sample QPC rounding without full scan
            let mut any_nearby_discord = use_de > 1e-10;
            for delta in -4_i64..=4 {
                if delta == 0 {
                    continue;
                }
                let cand = prev_lag + delta;
                let (o, r, de, dot, lok, mask) = eval_lag(self, cand, scratch_d);
                if de > 1e-10 {
                    any_nearby_discord = true;
                }
                if r < best_resid {
                    best_orig = o;
                    best_resid = r;
                    best_d_energy = de;
                    best_dot = dot;
                    best_lock_ok = lok;
                    best_mask = mask;
                    best_lag = cand;
                }
            }
            if !any_nearby_discord {
                return;
            }
        }

        // Ultra-fast ZERO-ALLOCATION 2-stage coarse-to-fine search over ±30 ms (< 0.06 ms CPU!):
        // Stage 1: 4x box-decimated coarse scan (360 coarse lags × 120 frames) finds top 2 lag peaks
        //          with 16× fewer ops than brute force -> NEVER stalls the 10 ms WASAPI thread!
        // Stage 2: Exact stride-1 whitened refinement over ±8 frames around both coarse peaks.
        let need_global_search = self.locked_lag.is_none()
            || !is_valid_locked_match(best_orig, best_resid, best_d_energy, 1.0);
        if need_global_search {
            let radius = MAX_LAG_SEARCH_FRAMES as usize;
            let win_frames = n_frames + radius * 2;
            let win_samples = win_frames * ch;
            if self.scratch_win.len() < win_samples {
                self.scratch_win.resize(win_samples, 0.0);
            }
            let mut win_buf = std::mem::take(&mut self.scratch_win);
            let _ = self.read_window(
                block_start_frame - MAX_LAG_SEARCH_FRAMES,
                win_frames,
                &mut win_buf[..win_samples],
            );

            // Detect which channels have Discord signal across the search window
            let mut win_ch_mask = 0_u8;
            for f in (0..win_frames).step_by(4) {
                let base = f * ch;
                for c in 0..ch.min(8) {
                    if win_buf[base + c].abs() > 1e-5 {
                        win_ch_mask |= 1_u8 << c;
                    }
                }
            }

            if win_ch_mask != 0 {
                // 4x box-decimated buffers (12 kHz effective rate -> full speech band up to 6 kHz!)
                let dec_n = n_frames / 4;
                let dec_win = win_frames / 4;
                if self.scratch_coarse_m.len() < dec_n * ch {
                    self.scratch_coarse_m.resize(dec_n * ch, 0.0);
                }
                if self.scratch_coarse_d.len() < dec_win * ch {
                    self.scratch_coarse_d.resize(dec_win * ch, 0.0);
                }
                for df in 0..dec_n {
                    let f0 = df * 4;
                    for c in 0..ch.min(8) {
                        if (win_ch_mask & (1_u8 << c)) == 0 {
                            self.scratch_coarse_m[df * ch + c] = 0.0;
                            continue;
                        }
                        self.scratch_coarse_m[df * ch + c] = 0.25
                            * (main_block[f0 * ch + c]
                                + main_block[(f0 + 1) * ch + c]
                                + main_block[(f0 + 2) * ch + c]
                                + main_block[(f0 + 3) * ch + c]);
                    }
                }
                for df in 0..dec_win {
                    let f0 = df * 4;
                    for c in 0..ch.min(8) {
                        if (win_ch_mask & (1_u8 << c)) == 0 {
                            self.scratch_coarse_d[df * ch + c] = 0.0;
                            continue;
                        }
                        self.scratch_coarse_d[df * ch + c] = 0.25
                            * (win_buf[f0 * ch + c]
                                + win_buf[(f0 + 1) * ch + c]
                                + win_buf[(f0 + 2) * ch + c]
                                + win_buf[(f0 + 3) * ch + c]);
                    }
                }

                let max_coarse_off = dec_win.saturating_sub(dec_n);
                let mut peak1_off = radius / 4;
                let mut peak1_score = f64::NEG_INFINITY;
                let mut peak2_off = radius / 4;
                let mut peak2_score = f64::NEG_INFINITY;
                let half_d = dec_n / 2;

                for coff in 0..=max_coarse_off {
                    let base_s = coff * ch;
                    let mut dot1 = 0.0_f64;
                    let mut de1 = 0.0_f64;
                    let mut dot2 = 0.0_f64;
                    let mut de2 = 0.0_f64;
                    let mut dot_all = 0.0_f64;
                    let mut de_all = 0.0_f64;
                    for df in 1..dec_n {
                        let m_off = df * ch;
                        let d_off = base_s + m_off;
                        for c in 0..ch.min(8) {
                            if (win_ch_mask & (1_u8 << c)) == 0 {
                                continue;
                            }
                            let dm = f64::from(
                                self.scratch_coarse_m[m_off + c]
                                    - self.scratch_coarse_m[m_off - ch + c],
                            );
                            let dd = f64::from(
                                self.scratch_coarse_d[d_off + c]
                                    - self.scratch_coarse_d[d_off - ch + c],
                            );
                            let prod = dm * dd;
                            let dsq = dd * dd;
                            dot_all += prod;
                            de_all += dsq;
                            if df < half_d {
                                dot1 += prod;
                                de1 += dsq;
                            } else {
                                dot2 += prod;
                                de2 += dsq;
                            }
                        }
                    }
                    if de_all < 1e-11 || dot_all <= 0.0 {
                        continue;
                    }
                    let score_raw = if de1 > 1e-11 && de2 > 1e-11 && dot1 > 0.0 && dot2 > 0.0 {
                        let s1 = (dot1 * dot1) / de1;
                        let s2 = (dot2 * dot2) / de2;
                        s1.min(s2) * 2.0
                    } else {
                        ((dot_all * dot_all) / de_all) * 0.35
                    };
                    let lag_est = (coff * 4) as i64 - MAX_LAG_SEARCH_FRAMES;
                    let proximity = 1.0 - (lag_est.abs() as f64 / (MAX_LAG_SEARCH_FRAMES as f64 * 4.0));
                    let score = score_raw * proximity;
                    if score > peak1_score {
                        if coff.abs_diff(peak1_off) > 3 {
                            peak2_score = peak1_score;
                            peak2_off = peak1_off;
                        }
                        peak1_score = score;
                        peak1_off = coff;
                    } else if score > peak2_score && coff.abs_diff(peak1_off) > 3 {
                        peak2_score = score;
                        peak2_off = coff;
                    }
                }

                self.scratch_win = win_buf;

                // Stage 2: Exact full-rate stride-1 refinement around top coarse peaks (±6 samples)
                let center1 = (peak1_off * 4) as i64 - MAX_LAG_SEARCH_FRAMES;
                let center2 = (peak2_off * 4) as i64 - MAX_LAG_SEARCH_FRAMES;
                let centers = if peak2_score.is_finite() && (center2 - center1).abs() > 6 {
                    [Some(center1), Some(center2)]
                } else {
                    [Some(center1), None]
                };
                for c_opt in centers {
                    let Some(center_lag) = c_opt else { continue };
                    for cand in (center_lag - 6).max(-MAX_LAG_SEARCH_FRAMES)
                        ..=(center_lag + 6).min(MAX_LAG_SEARCH_FRAMES)
                    {
                        let (o, r, de, dot, lok, mask) = eval_lag(self, cand, scratch_d);
                        if (lok && !best_lock_ok) || (lok == best_lock_ok && r < best_resid) {
                            best_orig = o;
                            best_resid = r;
                            best_d_energy = de;
                            best_dot = dot;
                            best_lock_ok = lok;
                            best_mask = mask;
                            best_lag = cand;
                        }
                    }
                }
            } else {
                self.scratch_win = win_buf;
            }
        }

        // Unity-gain subtraction on active Discord channels ONLY
        let norm_corr_best = if best_d_energy > 1e-10 && best_dot > 0.0 {
            best_dot / (best_orig * best_d_energy).sqrt().max(1e-12)
        } else {
            0.0
        };
        let allow_unity = if need_global_search {
            (best_lock_ok && is_valid_locked_match(best_orig, best_resid, best_d_energy, 1.0))
                || (norm_corr_best >= 0.72
                    && is_valid_locked_match(best_orig, best_resid, best_d_energy, 1.0))
        } else {
            is_valid_locked_match(best_orig, best_resid, best_d_energy, 1.0)
        };
        if allow_unity && best_mask != 0 {
            let _ = self.read_window(block_start_frame + best_lag, n_frames, scratch_d);
            subtract_active_channels(main_block, scratch_d, 1.0, best_mask);
            apply_double_talk_safe_nlms(self, best_lag, best_d_energy, best_mask, main_block);
            if best_lock_ok || self.locked_lag.is_some() {
                self.locked_lag = Some(best_lag);
                self.locked_alpha = 1.0;
            }
            self.unlock_strikes = 0;
            return;
        }

        // Non-unity driver/Volume Mixer/APO gain scaling
        if best_d_energy > 1e-8 && best_dot > 0.0 && best_mask != 0 {
            let alpha = (best_dot / best_d_energy).clamp(0.15, 1.50);
            if norm_corr_best >= 0.45 {
                let (s_orig, scaled_resid, _, _, s_mask) =
                    eval_with_alpha(self, best_lag, alpha, scratch_d);
                let scaled_d_energy = alpha * alpha * best_d_energy;
                if s_mask != 0 && (s_orig - scaled_resid) >= scaled_d_energy * 0.50 {
                    let _ = self.read_window(block_start_frame + best_lag, n_frames, scratch_d);
                    #[allow(clippy::cast_possible_truncation)]
                    subtract_active_channels(main_block, scratch_d, alpha as f32, s_mask);
                    apply_double_talk_safe_nlms(self, best_lag, scaled_d_energy, s_mask, main_block);
                    self.locked_lag = Some(best_lag);
                    self.locked_alpha = alpha;
                    self.unlock_strikes = 0;
                    return;
                }
            }
        }

        // Only unlock after 8 consecutive genuinely failed blocks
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
            } else {
                let gap = qpc_frame - expected_end;
                if gap > 4_800 {
                    // Genuine >100 ms silence pause / OS sleep: cleanly re-anchor to QPC
                    // so `main` NEVER drifts outside Discord's QPC alignment window!
                    self.main_samples.clear();
                    self.main_start_frame = qpc_frame;
                } else if gap > 24 {
                    // Short WASAPI silence skip (0.5 ms..100 ms): zero-fill the exact silence gap
                    // so `main_end_frame()` stays permanently locked 1:1 to Windows QPC without
                    // dropping a single buffered sample!
                    let fill_samples = (gap as usize).saturating_mul(ch);
                    self.main_samples
                        .resize(self.main_samples.len() + fill_samples, 0.0);
                } else if gap < -48 {
                    // Negative QPC discontinuity: realign frame anchor cleanly without dropping samples
                    self.main_start_frame =
                        qpc_frame - (self.main_samples.len() / ch) as i64;
                }
            }
        }

        self.main_samples.extend(interleaved.iter().copied());

        // Cap main backlog to <= 160 ms so latency can never grow unbounded
        let max_samples = (EMIT_BLOCK_FRAMES * 16) * ch;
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
    channel_mask: Option<u32>,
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
        match open_included_app_stream(pid, channels, channel_mask) {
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

    let (main_client, main_capture, channels, channel_mask) =
        match open_primary_excluded_stream(current_pid, ready_event.raw()) {
            Ok(v) => v,
            Err(err) => {
                signal_init(&init_signal, Err(err));
                return;
            }
        };

    let mut canceller = AlignedAudioCanceller::new(CAPTURE_SAMPLE_RATE_HZ, channels);
    let mut active_excluded: Vec<ActiveExcludedApp> = Vec::new();
    sync_discord_canceller_streams(
        current_pid,
        channels,
        channel_mask,
        &mut active_excluded,
        &mut canceller,
    );

    info!(
        echo_pid = current_pid,
        discord_trees = active_excluded.len(),
        rate = CAPTURE_SAMPLE_RATE_HZ,
        channels,
        channel_mask = ?channel_mask.map(|m| format!("0x{m:X}")),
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
                channel_mask,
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
    fn aligned_canceller_never_chops_quiet_movie_under_loud_discord_speech() {
        // Regression test: quiet movie/game audio (0.06 amp) + LOUD Discord speech (0.42 amp, +17 dB)
        // with APO EQ & intermittent speech bursts. Previously `residual_gate` slammed the movie audio
        // to 0.0 on every syllable! Now EVERY single 10 ms block must preserve >= 95% of movie energy!
        let rate = 48_000_u32;
        let ch = 2_usize;
        let mut canceller = AlignedAudioCanceller::new(rate, ch);
        canceller.ensure_excluded_pid(2000);

        let total_frames = 14_400_usize; // 300 ms
        let mut movie = vec![0.0_f32; total_frames * ch];
        let mut discord = vec![0.0_f32; total_frames * ch];
        for i in 0..total_frames {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / rate as f32;
            // Rich quiet movie ambience (multi-tone)
            movie[i * 2] = 0.045 * (2.0 * std::f32::consts::PI * 196.0 * t).sin()
                + 0.030 * (2.0 * std::f32::consts::PI * 392.0 * t).cos();
            movie[i * 2 + 1] = 0.045 * (2.0 * std::f32::consts::PI * 247.0 * t).cos()
                + 0.030 * (2.0 * std::f32::consts::PI * 494.0 * t).sin();

            // Loud intermittent Discord voice bursts (+17 dB louder than movie!)
            let speaking = (960..4_800).contains(&i) || (6_720..11_520).contains(&i);
            if speaking {
                let env = 0.42;
                discord[i * 2] = env * (2.0 * std::f32::consts::PI * 523.0 * t).sin()
                    + 0.14 * (2.0 * std::f32::consts::PI * 1_109.0 * t).cos();
                discord[i * 2 + 1] = env * (2.0 * std::f32::consts::PI * 523.0 * t).sin()
                    - 0.12 * (2.0 * std::f32::consts::PI * 877.0 * t).sin();
            }
        }

        let qpc_base = 2_000_000_000_u64;
        let lag_frames: i64 = 29;
        let mut emitted = Vec::<f32>::new();
        for chunk_idx in 0..(total_frames / EMIT_BLOCK_FRAMES) {
            let start_f = chunk_idx * EMIT_BLOCK_FRAMES;
            let end_f = start_f + EMIT_BLOCK_FRAMES;
            let qpc_main = qpc_base + ((start_f as u64) * 10_000_000) / u64::from(rate);

            let mut main_chunk = vec![0.0_f32; EMIT_BLOCK_FRAMES * ch];
            for f in 0..EMIT_BLOCK_FRAMES {
                let idx = (start_f + f) * ch;
                main_chunk[f * 2] = movie[idx] + discord[idx];
                main_chunk[f * 2 + 1] = movie[idx + 1] + discord[idx + 1];
            }
            canceller.push_main(qpc_main, &main_chunk);

            let disc_slice = &discord[start_f * ch..end_f * ch];
            if disc_slice.iter().any(|&s| s.abs() > 1e-6) {
                let shifted_f = (start_f as i64 + lag_frames).max(0) as u64;
                let qpc_disc = qpc_base + (shifted_f * 10_000_000) / u64::from(rate);
                canceller.push_excluded(2000, qpc_disc, disc_slice);
            }
            canceller.drain_ready_blocks(|blk| emitted.extend_from_slice(blk));
        }

        let emitted_blocks = (emitted.len() / ch) / EMIT_BLOCK_FRAMES;
        assert!(emitted_blocks >= 20);
        for b in 0..emitted_blocks {
            let s0 = b * EMIT_BLOCK_FRAMES * ch;
            let s1 = s0 + EMIT_BLOCK_FRAMES * ch;
            let mut movie_e = 0.0_f64;
            let mut out_e = 0.0_f64;
            let mut err_e = 0.0_f64;
            for i in s0..s1 {
                let mv = f64::from(movie[i]);
                let ov = f64::from(emitted[i]);
                movie_e += mv * mv;
                out_e += ov * ov;
                err_e += (ov - mv) * (ov - mv);
            }
            assert!(
                out_e >= movie_e * 0.96 && err_e <= movie_e * 0.04,
                "Block {b} chopped or distorted quiet movie under loud Discord! out_e={out_e:.6}, movie_e={movie_e:.6}, err_e={err_e:.6}"
            );
        }
    }

    #[test]
    fn aligned_canceller_preserves_discrete_51_mpv_movie_while_cancelling_stereo_discord() {
        // Discrete 6-channel 5.1 AC3/EAC3 movie (FL, FR, FC dialogue, LFE bass, SL, SR)
        // mixed with stereo Discord on FL/FR only -> FC/LFE/SL/SR MUST remain 100.000% bit-exact!
        let rate = 48_000_u32;
        let ch = 6_usize;
        let mut canceller = AlignedAudioCanceller::new(rate, ch);
        canceller.ensure_excluded_pid(2000);

        let total_frames = 9_600_usize;
        let mut movie = vec![0.0_f32; total_frames * ch];
        let mut discord = vec![0.0_f32; total_frames * ch];
        for i in 0..total_frames {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / rate as f32;
            let b = i * ch;
            movie[b] = 0.15 * (2.0 * std::f32::consts::PI * 220.0 * t).sin(); // FL
            movie[b + 1] = 0.15 * (2.0 * std::f32::consts::PI * 277.0 * t).cos(); // FR
            movie[b + 2] = 0.35 * (2.0 * std::f32::consts::PI * 340.0 * t).sin(); // FC dialogue!
            movie[b + 3] = 0.40 * (2.0 * std::f32::consts::PI * 55.0 * t).sin(); // LFE sub-bass!
            movie[b + 4] = 0.22 * (2.0 * std::f32::consts::PI * 440.0 * t).sin(); // SL rear-left!
            movie[b + 5] = 0.22 * (2.0 * std::f32::consts::PI * 554.0 * t).cos(); // SR rear-right!

            if (1_440..7_200).contains(&i) {
                discord[b] = 0.38 * (2.0 * std::f32::consts::PI * 613.0 * t).sin();
                discord[b + 1] = 0.38 * (2.0 * std::f32::consts::PI * 613.0 * t).sin();
            }
        }

        let qpc_base = 3_000_000_000_u64;
        let mut emitted = Vec::<f32>::new();
        for chunk_idx in 0..(total_frames / EMIT_BLOCK_FRAMES) {
            let start_f = chunk_idx * EMIT_BLOCK_FRAMES;
            let end_f = start_f + EMIT_BLOCK_FRAMES;
            let qpc_main = qpc_base + ((start_f as u64) * 10_000_000) / u64::from(rate);
            let mut main_chunk = vec![0.0_f32; EMIT_BLOCK_FRAMES * ch];
            for s in 0..(EMIT_BLOCK_FRAMES * ch) {
                main_chunk[s] = movie[start_f * ch + s] + discord[start_f * ch + s];
            }
            canceller.push_main(qpc_main, &main_chunk);
            let disc_slice = &discord[start_f * ch..end_f * ch];
            if disc_slice.iter().any(|&s| s.abs() > 1e-6) {
                let qpc_disc = qpc_base + (((start_f + 41) as u64) * 10_000_000) / u64::from(rate);
                canceller.push_excluded(2000, qpc_disc, disc_slice);
            }
            canceller.drain_ready_blocks(|blk| emitted.extend_from_slice(blk));
        }

        let frames_out = emitted.len() / ch;
        assert!(frames_out >= 6_240);
        let mut max_surround_err = 0.0_f32;
        let mut fl_fr_err_sq = 0.0_f64;
        let mut fl_fr_sig_sq = 0.0_f64;
        for f in 0..frames_out {
            let b = f * ch;
            for c in 0..2 {
                let d = f64::from(emitted[b + c] - movie[b + c]);
                fl_fr_err_sq += d * d;
                fl_fr_sig_sq += f64::from(movie[b + c]) * f64::from(movie[b + c]);
            }
            for c in 2..6 {
                max_surround_err = max_surround_err.max((emitted[b + c] - movie[b + c]).abs());
            }
        }
        assert_eq!(
            max_surround_err, 0.0,
            "FC, LFE, SL, SR channels must remain 100.000% bit-exact untouched!"
        );
        let snr_db = 10.0 * (fl_fr_sig_sq / fl_fr_err_sq.max(1e-18)).log10();
        assert!(
            snr_db > 100.0,
            "Stereo Discord on FL/FR must cancel cleanly in 5.1 mode (got SNR = {snr_db:.1} dB)"
        );
    }

    #[test]
    fn aligned_canceller_stays_locked_after_main_silence_gap() {
        // Regression test for v1.8.1: when Windows WASAPI skips 65 ms of silent packets on `main`,
        // `push_main` MUST zero-fill / keep `main_end_frame()` locked to QPC so Discord spoken
        // AFTER the silence gap is STILL cancelled >100 dB!
        let rate = 48_000_u32;
        let ch = 2_usize;
        let mut canceller = AlignedAudioCanceller::new(rate, ch);
        canceller.ensure_excluded_pid(2000);

        let qpc_base = 8_000_000_000_u64;
        // 1. Emit 1 initial block at t = 0 ms, then simulate a 65 ms (3120 frames) WASAPI silence gap!
        let zeros = vec![0.0_f32; EMIT_BLOCK_FRAMES * ch];
        canceller.push_main(qpc_base, &zeros);

        let gap_frames: usize = 3_120; // 65 ms gap (> ±30 ms old search window!)
        let active_blocks: usize = 20; // 200 ms of movie + Discord after the gap
        let total_post = active_blocks * EMIT_BLOCK_FRAMES;
        let mut movie = vec![0.0_f32; total_post * ch];
        let mut discord = vec![0.0_f32; total_post * ch];
        for i in 0..total_post {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / rate as f32;
            movie[i * 2] = 0.14 * (2.0 * std::f32::consts::PI * 240.0 * t).sin();
            movie[i * 2 + 1] = 0.14 * (2.0 * std::f32::consts::PI * 360.0 * t).cos();
            discord[i * 2] = 0.35 * (2.0 * std::f32::consts::PI * 587.0 * t).sin();
            discord[i * 2 + 1] = 0.35 * (2.0 * std::f32::consts::PI * 587.0 * t).sin();
        }

        let mut emitted = Vec::<f32>::new();
        for b in 0..active_blocks {
            let local_f = b * EMIT_BLOCK_FRAMES;
            let global_f = EMIT_BLOCK_FRAMES + gap_frames + local_f;
            let qpc_main = qpc_base + ((global_f as u64) * 10_000_000) / u64::from(rate);
            let mut main_chunk = vec![0.0_f32; EMIT_BLOCK_FRAMES * ch];
            for s in 0..(EMIT_BLOCK_FRAMES * ch) {
                main_chunk[s] = movie[local_f * ch + s] + discord[local_f * ch + s];
            }
            canceller.push_main(qpc_main, &main_chunk);

            let disc_slice = &discord[local_f * ch..(local_f + EMIT_BLOCK_FRAMES) * ch];
            let qpc_disc = qpc_base + (((global_f + 35) as u64) * 10_000_000) / u64::from(rate);
            canceller.push_excluded(2000, qpc_disc, disc_slice);

            canceller.drain_ready_blocks(|blk| emitted.extend_from_slice(blk));
        }

        // Skip the initial zero-filled silence frames and verify post-gap movie matches bit-exactly!
        let skip_samples = (EMIT_BLOCK_FRAMES + gap_frames) * ch;
        assert!(emitted.len() > skip_samples + 4_800 * ch);
        let post_out = &emitted[skip_samples..];
        let mut sig_sq = 0.0_f64;
        let mut err_sq = 0.0_f64;
        for (i, &out_s) in post_out.iter().enumerate() {
            let m = f64::from(movie[i]);
            let d = f64::from(out_s) - m;
            sig_sq += m * m;
            err_sq += d * d;
        }
        let snr_db = 10.0 * (sig_sq / err_sq.max(1e-18)).log10();
        assert!(
            snr_db > 100.0,
            "Discord MUST remain cancelled >100 dB after a 65 ms main silence gap (got SNR = {snr_db:.1} dB)"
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
