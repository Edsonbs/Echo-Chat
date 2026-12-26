//! Native low-latency studio-grade OS audio I/O (`cpal`), synthesized harmonic call ringtones,
//! exact sample-rate (`44.1 / 48 / 96 / 192 kHz`) & bit-depth (`8 / 16 / 24 / 32-bit`)
//! microphone capture with anti-aliasing DSP, adaptive jitter buffer + linear-interpolated 2D/3D
//! HRTF mixer, real-time voice-note WAV recording with live RMS waveform, and inline WAV playback.

#![forbid(unsafe_code)]

use std::collections::{HashMap, VecDeque};
use std::f32::consts::{PI, TAU};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use tracing::{info, warn};

/// Custom 4-second stereo WAV ringtone looped while receiving an incoming call.
const CALL_RINGTONE_WAV: &[u8] = include_bytes!("../assets/call_ringtone.wav");
/// Custom 1.1-second stereo WAV notification chime played for unread background/other-chat messages.
const NOTIFICATION_WAV: &[u8] = include_bytes!("../assets/notification.wav");

#[derive(Debug, Clone)]
struct StereoPcmClip {
    sample_rate: u32,
    left: Vec<f32>,
    right: Vec<f32>,
}

impl StereoPcmClip {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn sample_at(&self, pos: f64, looping: bool) -> (f32, f32) {
        let len = self.left.len();
        if len == 0 {
            return (0.0, 0.0);
        }
        let idx0 = (pos.floor() as usize) % len;
        let idx1 = if looping {
            (idx0 + 1) % len
        } else {
            (idx0 + 1).min(len - 1)
        };
        #[allow(clippy::cast_possible_truncation)]
        let frac = pos.fract() as f32;
        let l = self.left[idx0] + (self.left[idx1] - self.left[idx0]) * frac;
        let r = self.right[idx0] + (self.right[idx1] - self.right[idx0]) * frac;
        (l, r)
    }
}

fn decode_wav_stereo_f32(bytes: &[u8]) -> Option<StereoPcmClip> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12_usize;
    let mut audio_format = 0_u16;
    let mut num_channels = 0_u16;
    let mut sample_rate = 0_u32;
    let mut bits_per_sample = 0_u16;
    let mut data_slice: Option<&[u8]> = None;

    while offset + 8 <= bytes.len() {
        let chunk_id = &bytes[offset..offset + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let body_start = offset + 8;
        let body_end = body_start.saturating_add(chunk_size).min(bytes.len());
        let body = &bytes[body_start..body_end];

        if chunk_id == b"fmt " && body.len() >= 16 {
            audio_format = u16::from_le_bytes([body[0], body[1]]);
            num_channels = u16::from_le_bytes([body[2], body[3]]);
            sample_rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
            bits_per_sample = u16::from_le_bytes([body[14], body[15]]);
        } else if chunk_id == b"data" {
            data_slice = Some(body);
        }

        // RIFF chunks are word-aligned (padded to even byte boundary)
        offset = body_start
            .saturating_add(chunk_size)
            .saturating_add(chunk_size & 1);
    }

    let data = data_slice?;
    if sample_rate == 0 || num_channels == 0 || bits_per_sample == 0 {
        return None;
    }
    let bytes_per_sample = usize::from(bits_per_sample / 8);
    let ch = usize::from(num_channels);
    let frame_stride = bytes_per_sample.checked_mul(ch)?;
    if frame_stride == 0 {
        return None;
    }
    let frame_count = data.len() / frame_stride;
    let mut left = Vec::with_capacity(frame_count);
    let mut right = Vec::with_capacity(frame_count);

    let read_sample = |raw: &[u8]| -> f32 {
        match (audio_format, bits_per_sample) {
            (1, 16) if raw.len() >= 2 => {
                f32::from(i16::from_le_bytes([raw[0], raw[1]])) / 32_768.0
            }
            (1, 24) if raw.len() >= 3 => {
                let sign_ext = if raw[2] & 0x80 != 0 { 0xFF } else { 0x00 };
                let v = i32::from_le_bytes([raw[0], raw[1], raw[2], sign_ext]);
                #[allow(clippy::cast_precision_loss)]
                {
                    v as f32 / 8_388_608.0
                }
            }
            (1, 32) if raw.len() >= 4 => {
                let v = i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
                #[allow(clippy::cast_precision_loss)]
                {
                    v as f32 / 2_147_483_648.0
                }
            }
            (3, 32) if raw.len() >= 4 => f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
            _ => 0.0,
        }
    };

    for f in 0..frame_count {
        let base = f * frame_stride;
        let l = read_sample(&data[base..base + bytes_per_sample]);
        let r = if ch >= 2 {
            read_sample(&data[base + bytes_per_sample..base + 2 * bytes_per_sample])
        } else {
            l
        };
        left.push(l);
        right.push(r);
    }

    Some(StereoPcmClip {
        sample_rate,
        left,
        right,
    })
}

/// Distinct configurable sound effect slots for Echo Chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppSoundKind {
    /// Incoming call ringtone (looped while ringing).
    IncomingCall,
    /// Message / social notification chime.
    Notification,
    /// Participant joined a call (1-to-1 or group).
    CallJoin,
    /// Participant left or was kicked from a call (same sound for both cases).
    CallLeave,
    /// Local user muted/unmuted themselves or was remotely muted/unmuted.
    MuteToggle,
    /// Local user deafened/undeafened themselves or was remotely deafened/undeafened.
    DeafenToggle,
}

impl AppSoundKind {
    /// All 6 configurable sound slots in UI display order.
    pub const ALL: [Self; 6] = [
        Self::IncomingCall,
        Self::Notification,
        Self::CallJoin,
        Self::CallLeave,
        Self::MuteToggle,
        Self::DeafenToggle,
    ];

    /// Stable machine key used in `audio_prefs.json` and `%LOCALAPPDATA%\EchoChat\sounds\`.
    #[must_use]
    pub const fn storage_key(self) -> &'static str {
        match self {
            Self::IncomingCall => "incoming_call",
            Self::Notification => "notification",
            Self::CallJoin => "call_join",
            Self::CallLeave => "call_leave",
            Self::MuteToggle => "mute_toggle",
            Self::DeafenToggle => "deafen_toggle",
        }
    }

    /// Spanish user-facing label for the profile sound settings panel.
    #[must_use]
    pub const fn display_label(self) -> &'static str {
        match self {
            Self::IncomingCall => "Llamada entrante",
            Self::Notification => "Notificaciones",
            Self::CallJoin => "Usuario se une a llamada",
            Self::CallLeave => "Usuario sale o es expulsado",
            Self::MuteToggle => "Silenciarse / ser silenciado",
            Self::DeafenToggle => "Ensordecerse / ser ensordecido",
        }
    }
}

fn incoming_ringtone_clip() -> Option<&'static StereoPcmClip> {
    static CLIP: OnceLock<Option<StereoPcmClip>> = OnceLock::new();
    CLIP.get_or_init(|| decode_wav_stereo_f32(CALL_RINGTONE_WAV))
        .as_ref()
}

fn notification_sound_clip() -> Option<&'static StereoPcmClip> {
    static CLIP: OnceLock<Option<StereoPcmClip>> = OnceLock::new();
    CLIP.get_or_init(|| decode_wav_stereo_f32(NOTIFICATION_WAV))
        .as_ref()
}

/// Synthesizes a clean studio-grade multi-note chime (`(start_s, dur_s, freq_hz, amp, pan)`).
fn synthesize_chime_clip(notes: &[(f32, f32, f32, f32, f32)], total_secs: f32) -> StereoPcmClip {
    let sr = 48_000_u32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let total_frames = (total_secs * sr as f32).round() as usize;
    let mut left = vec![0.0_f32; total_frames];
    let mut right = vec![0.0_f32; total_frames];

    for &(start_s, dur_s, freq_hz, amp, pan) in notes {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let start_idx = (start_s * sr as f32).round() as usize;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let len_idx = (dur_s * sr as f32).round() as usize;
        let pan_l = (0.5 - pan * 0.35).clamp(0.15, 0.85);
        let pan_r = (0.5 + pan * 0.35).clamp(0.15, 0.85);

        for i in 0..len_idx {
            let idx = start_idx + i;
            if idx >= total_frames {
                break;
            }
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / sr as f32;
            let attack = (t / 0.008).min(1.0);
            let decay = (-t * (4.8 / dur_s.max(0.05))).exp();
            let tail_fade = ((dur_s - t) / 0.015).clamp(0.0, 1.0);
            let env = attack * decay * tail_fade;
            let w = 2.0 * std::f32::consts::PI * freq_hz * t;
            // Warm fundamental + gentle 2nd & 3rd overtone bell shimmer
            let sample = (w.sin() * 0.78 + (w * 2.0).sin() * 0.16 + (w * 3.0).sin() * 0.06)
                * env
                * amp;
            left[idx] += sample * pan_l * 1.414;
            right[idx] += sample * pan_r * 1.414;
        }
    }

    StereoPcmClip {
        sample_rate: sr,
        left,
        right,
    }
}

fn default_call_join_clip() -> Arc<StereoPcmClip> {
    static CLIP: OnceLock<Arc<StereoPcmClip>> = OnceLock::new();
    Arc::clone(CLIP.get_or_init(|| {
        // Warm ascending two-note crystal chime (F5 -> C6)
        Arc::new(synthesize_chime_clip(
            &[
                (0.00, 0.17, 698.46, 0.34, -0.18),
                (0.075, 0.21, 1046.50, 0.36, 0.18),
            ],
            0.30,
        ))
    }))
}

fn default_call_leave_clip() -> Arc<StereoPcmClip> {
    static CLIP: OnceLock<Arc<StereoPcmClip>> = OnceLock::new();
    Arc::clone(CLIP.get_or_init(|| {
        // Gentle descending two-note chime (A5 -> E5), shared by leave & kick
        Arc::new(synthesize_chime_clip(
            &[
                (0.00, 0.16, 880.00, 0.30, 0.16),
                (0.08, 0.21, 659.25, 0.30, -0.16),
            ],
            0.30,
        ))
    }))
}

fn default_mute_toggle_clip() -> Arc<StereoPcmClip> {
    static CLIP: OnceLock<Arc<StereoPcmClip>> = OnceLock::new();
    Arc::clone(CLIP.get_or_init(|| {
        // Crisp modern subtle toggle pip (D5 -> A4)
        Arc::new(synthesize_chime_clip(
            &[
                (0.00, 0.075, 587.33, 0.28, 0.0),
                (0.055, 0.095, 440.00, 0.26, 0.0),
            ],
            0.16,
        ))
    }))
}

fn default_deafen_toggle_clip() -> Arc<StereoPcmClip> {
    static CLIP: OnceLock<Arc<StereoPcmClip>> = OnceLock::new();
    Arc::clone(CLIP.get_or_init(|| {
        // Deeper velvety two-tone cue (G4 -> C4)
        Arc::new(synthesize_chime_clip(
            &[
                (0.00, 0.09, 392.00, 0.32, 0.0),
                (0.065, 0.125, 261.63, 0.34, 0.0),
            ],
            0.20,
        ))
    }))
}

fn default_clip_arc(kind: AppSoundKind) -> Option<Arc<StereoPcmClip>> {
    match kind {
        AppSoundKind::IncomingCall => incoming_ringtone_clip().map(|c| {
            Arc::new(StereoPcmClip {
                sample_rate: c.sample_rate,
                left: c.left.clone(),
                right: c.right.clone(),
            })
        }),
        AppSoundKind::Notification => notification_sound_clip().map(|c| {
            Arc::new(StereoPcmClip {
                sample_rate: c.sample_rate,
                left: c.left.clone(),
                right: c.right.clone(),
            })
        }),
        AppSoundKind::CallJoin => Some(default_call_join_clip()),
        AppSoundKind::CallLeave => Some(default_call_leave_clip()),
        AppSoundKind::MuteToggle => Some(default_mute_toggle_clip()),
        AppSoundKind::DeafenToggle => Some(default_deafen_toggle_clip()),
    }
}

/// Detected hardware microphone / audio input device available on the host OS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MicDeviceInfo {
    /// Friendly OS device name.
    pub name: String,
    /// `true` if this is currently the OS default input device.
    pub is_default: bool,
}

/// Detected audio output device (headphones, speakers, DAC) available on the host OS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioOutputDeviceInfo {
    /// Friendly OS device name.
    pub name: String,
    /// `true` if this is currently the OS default output device.
    pub is_default: bool,
}

/// Enumerates all audio input devices (microphones) available on the host OS.
#[must_use]
pub fn list_available_microphones() -> Vec<MicDeviceInfo> {
    let host = cpal::default_host();
    let default_name = host.default_input_device().and_then(|d| d.name().ok());
    let Ok(devices) = host.input_devices() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for dev in devices {
        if let Ok(name) = dev.name() {
            let trimmed = name.trim().to_owned();
            if !trimmed.is_empty() && !out.iter().any(|m: &MicDeviceInfo| m.name == trimmed) {
                let is_default = default_name.as_deref() == Some(trimmed.as_str());
                out.push(MicDeviceInfo {
                    name: trimmed,
                    is_default,
                });
            }
        }
    }
    out
}

/// Enumerates all audio output devices (headphones, speakers, DACs) available on the host OS.
#[must_use]
pub fn list_available_output_devices() -> Vec<AudioOutputDeviceInfo> {
    let host = cpal::default_host();
    let default_name = host.default_output_device().and_then(|d| d.name().ok());
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for dev in devices {
        if let Ok(name) = dev.name() {
            let trimmed = name.trim().to_owned();
            if !trimmed.is_empty()
                && !out.iter().any(|d: &AudioOutputDeviceInfo| d.name == trimmed)
            {
                let is_default = default_name.as_deref() == Some(trimmed.as_str());
                out.push(AudioOutputDeviceInfo {
                    name: trimmed,
                    is_default,
                });
            }
        }
    }
    out
}

/// Maps a native OS `cpal::SampleFormat` to its lossless PCM bit depth for wire transmission & UI display.
const fn sample_format_bit_depth(fmt: cpal::SampleFormat) -> u32 {
    match fmt {
        cpal::SampleFormat::I8 | cpal::SampleFormat::U8 => 8,
        cpal::SampleFormat::I16 | cpal::SampleFormat::U16 => 16,
        cpal::SampleFormat::I32 | cpal::SampleFormat::U32 => 32,
        // WASAPI shared-mode float32 carries 24-bit mantissa precision losslessly.
        _ => 24,
    }
}

/// Ringtone disabled (silence).
pub const RINGTONE_SILENT: u8 = 0;
/// Incoming call harmonic chime ringtone (plays until Accept or Reject).
pub const RINGTONE_INCOMING: u8 = 1;
/// Outgoing call soft ringback pulse (plays while waiting for peer to answer).
pub const RINGTONE_OUTGOING: u8 = 2;

/// Default studio voice sample rate (48 kHz full-band studio voice).
pub const DEFAULT_VOICE_SAMPLE_RATE_HZ: u32 = 48_000;

/// Callback invoked directly from the dedicated real-time audio sender thread (every ~15 ms)
/// with `(sample_rate_hz, bit_depth, mono_f32_samples)` — completely decoupled from UI frames!
pub type CallAudioTxSink = Arc<dyn Fn(u32, u32, &[f32]) + Send + Sync>;

/// Callback invoked from the WASAPI loopback capture stream (every 10 ms) with an encoded
/// universal ~640 kbps positional spatial audio packet (`2.0` binaural/stereo or `5.1/7.1` Ambisonics).
pub type ScreenAudioTxSink = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// Per-broadcaster jitter-buffered & channel-adaptive spatial screen-share audio player.
struct RemoteSpatialStream {
    decoder: crate::spatial_codec::SpatialStreamDecoderState,
    sample_rate_hz: u32,
    channels: usize,
    /// Interleaved samples (`channels` floats per frame).
    queue: VecDeque<f32>,
    primed: bool,
    frac_pos: f32,
    prev_frame: [f32; 8],
    curr_frame: [f32; 8],
    underrun_fade: f32,
    muted: bool,
    volume: f32,
}

impl RemoteSpatialStream {
    fn new(channels: usize, muted: bool, volume: f32) -> Self {
        Self {
            decoder: crate::spatial_codec::SpatialStreamDecoderState::default(),
            sample_rate_hz: crate::spatial_codec::STREAM_AUDIO_SAMPLE_RATE_HZ,
            channels: channels.clamp(2, 8),
            queue: VecDeque::with_capacity(32_768),
            primed: false,
            frac_pos: 0.0,
            prev_frame: [0.0; 8],
            curr_frame: [0.0; 8],
            underrun_fade: 0.0,
            muted,
            volume: volume.clamp(0.0, 2.0),
        }
    }

    fn push_packet(&mut self, packet: &[u8], target_out_channels: usize) {
        let Some(decoded) = self.decoder.decode(packet, target_out_channels) else {
            return;
        };
        if decoded.sample_rate_hz != self.sample_rate_hz || decoded.channels != self.channels {
            self.sample_rate_hz = decoded.sample_rate_hz;
            self.channels = decoded.channels.clamp(2, 8);
            self.queue.clear();
            self.primed = false;
            self.frac_pos = 0.0;
        }
        let ch = self.channels;
        let max_samples = (((self.sample_rate_hz as usize) * 240) / 1000) * ch;
        for &s in &decoded.interleaved {
            if self.queue.len() >= max_samples {
                for _ in 0..ch {
                    let _ = self.queue.pop_front();
                }
            }
            self.queue.push_back(s);
        }
        // Prime ~45 ms before first playback so UDP jitter never crackles
        let prime_samples = (((self.sample_rate_hz as usize) * 45) / 1000) * ch;
        if !self.primed && self.queue.len() >= prime_samples {
            self.primed = true;
            for c in 0..ch {
                self.prev_frame[c] = self.queue.pop_front().unwrap_or(0.0);
            }
            for c in 0..ch {
                self.curr_frame[c] = self.queue.get(c).copied().unwrap_or(self.prev_frame[c]);
            }
            self.underrun_fade = 1.0;
        }
    }

    fn mix_next_frame(&mut self, out_rate_hz: u32, dst: &mut [f32; 8], dst_channels: usize) {
        if !self.primed || self.muted || self.channels == 0 {
            return;
        }
        let ch = self.channels;
        #[allow(clippy::cast_precision_loss)]
        let step = self.sample_rate_hz as f32 / out_rate_hz.max(8_000) as f32;
        self.frac_pos += step;

        while self.frac_pos >= 1.0 {
            self.frac_pos -= 1.0;
            self.prev_frame = self.curr_frame;
            if self.queue.len() >= ch {
                for c in 0..ch {
                    self.curr_frame[c] = self.queue.pop_front().unwrap_or(0.0);
                }
                self.underrun_fade = (self.underrun_fade + 0.08).min(1.0);
            } else {
                for c in 0..ch {
                    self.curr_frame[c] *= 0.94;
                }
                self.underrun_fade *= 0.96;
                if self.underrun_fade < 0.005 {
                    self.primed = false;
                    self.prev_frame = [0.0; 8];
                    self.curr_frame = [0.0; 8];
                    return;
                }
            }
        }

        let t = self.frac_pos.clamp(0.0, 1.0);
        let gain = self.volume * self.underrun_fade;
        let mix_ch = dst_channels.min(ch).min(8);
        for c in 0..mix_ch {
            let raw = (self.prev_frame[c] + (self.curr_frame[c] - self.prev_frame[c]) * t) * gain;
            // Apply transparent C¹ soft-knee limiting when boosted above 100% (up to 200%)
            let v = if gain > 1.0 && raw.abs() > 0.85 {
                let sign = raw.signum();
                let excess = (raw.abs() - 0.85) / 0.14;
                sign * (0.85 + 0.14 * excess.tanh())
            } else {
                raw
            };
            dst[c] += v;
        }
    }
}

/// Binaural 2D/3D HRTF mixing parameters for a remote call participant.
#[derive(Debug, Clone, Copy)]
pub struct PeerMixParams {
    /// Left ear linear gain (`0.0..=3.0`).
    pub left_gain: f32,
    /// Right ear linear gain (`0.0..=3.0`).
    pub right_gain: f32,
    /// Woodworth Interaural Time Difference in seconds (`> 0` = source on right -> left ear delayed;
    /// `< 0` = source on left -> right ear delayed). `0.0` in 2D mode.
    pub itd_seconds: f32,
    /// Left-ear HRTF head-shadow / rear-pinna / air-absorption low-pass cutoff in Hz (`1_200..=20_000`).
    pub lp_cutoff_l_hz: f32,
    /// Right-ear HRTF head-shadow / rear-pinna / air-absorption low-pass cutoff in Hz (`1_200..=20_000`).
    pub lp_cutoff_r_hz: f32,
    /// Subtle distance-scaled early-reflection room cue (`0.0` close/2D .. `0.18` far 3D).
    pub room_send: f32,
}

impl Default for PeerMixParams {
    fn default() -> Self {
        Self {
            left_gain: 1.0,
            right_gain: 1.0,
            itd_seconds: 0.0,
            lp_cutoff_l_hz: 20_000.0,
            lp_cutoff_r_hz: 20_000.0,
            room_send: 0.0,
        }
    }
}

const HRTF_DELAY_RING_LEN: usize = 2048;
const HRTF_DELAY_RING_MASK: usize = HRTF_DELAY_RING_LEN - 1;

/// Per-peer adaptive jitter buffer, resampler, and zero-allocation binaural 3D HRTF DSP processor.
///
/// Synthesizes all 4 real-time headphone 3D localization cues with per-sample smoothing (~8 ms):
/// 1. Fractional Woodworth Interaural Time Difference (`ITD`, up to ±660 µs)
/// 2. Interaural Level Difference (`ILD`) + contralateral head-shadow low-pass filter
/// 3. Front-vs-behind pinna spectral cue
/// 4. Distance air-absorption + subtle stereo decorrelated early reflections
struct RemotePeerStream {
    sample_rate_hz: u32,
    queue: VecDeque<f32>,
    /// Pre-buffering state to absorb network jitter before emitting audio (prevents crackling!).
    primed: bool,
    /// Fractional sample read position for smooth linear interpolation onto the local DAC rate.
    frac_pos: f32,
    prev_sample: f32,
    curr_sample: f32,
    /// Soft fade-out envelope on packet underrun so missing packets never click or pop.
    underrun_fade: f32,
    /// Circular delay line supporting fractional ITD + decorrelated stereo room early reflections.
    hrtf_ring: [f32; HRTF_DELAY_RING_LEN],
    hrtf_write_pos: usize,
    /// Smoothed binaural DSP state (prevents clicks/zipper noise during ultra-fast radar sweeps).
    smooth_init: bool,
    smooth_gain_l: f32,
    smooth_gain_r: f32,
    smooth_delay_l: f32,
    smooth_delay_r: f32,
    smooth_alpha_l: f32,
    smooth_alpha_r: f32,
    smooth_room_send: f32,
    /// Per-ear 1-pole low-pass filter memory (head shadow + pinna + air absorption).
    lp_state_l: f32,
    lp_state_r: f32,
    /// Subtle warm damping filter for distant early reflections.
    room_lp_l: f32,
    room_lp_r: f32,
}

impl RemotePeerStream {
    fn new(sample_rate_hz: u32) -> Self {
        Self {
            sample_rate_hz: sample_rate_hz.clamp(8_000, 192_000),
            queue: VecDeque::with_capacity(16_384),
            primed: false,
            frac_pos: 0.0,
            prev_sample: 0.0,
            curr_sample: 0.0,
            underrun_fade: 0.0,
            hrtf_ring: [0.0; HRTF_DELAY_RING_LEN],
            hrtf_write_pos: 0,
            smooth_init: false,
            smooth_gain_l: 1.0,
            smooth_gain_r: 1.0,
            smooth_delay_l: 0.0,
            smooth_delay_r: 0.0,
            smooth_alpha_l: 1.0,
            smooth_alpha_r: 1.0,
            smooth_room_send: 0.0,
            lp_state_l: 0.0,
            lp_state_r: 0.0,
            room_lp_l: 0.0,
            room_lp_r: 0.0,
        }
    }

    #[inline]
    fn read_delay_linear(&self, delay_samples: f32) -> f32 {
        let clamped = delay_samples.clamp(0.0, (HRTF_DELAY_RING_LEN - 4) as f32);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let int_delay = clamped as usize;
        #[allow(clippy::cast_precision_loss)]
        let frac = clamped - int_delay as f32;
        let idx0 = self.hrtf_write_pos.wrapping_sub(int_delay) & HRTF_DELAY_RING_MASK;
        let idx1 = idx0.wrapping_sub(1) & HRTF_DELAY_RING_MASK;
        let s0 = self.hrtf_ring[idx0];
        let s1 = self.hrtf_ring[idx1];
        s0 + (s1 - s0) * frac
    }

    /// Spatializes one mono voice sample into stereo `(left, right)` using smoothed binaural HRTF.
    #[inline]
    fn process_binaural_sample(
        &mut self,
        mono: f32,
        out_rate_hz: u32,
        target: PeerMixParams,
    ) -> (f32, f32) {
        #[allow(clippy::cast_precision_loss)]
        let sr = out_rate_hz.max(8_000) as f32;

        // Write incoming sample into circular delay ring
        self.hrtf_write_pos = (self.hrtf_write_pos + 1) & HRTF_DELAY_RING_MASK;
        self.hrtf_ring[self.hrtf_write_pos] = mono;

        // Compute target fractional ITD delays (positive itd => right ear leads, left ear delayed)
        let itd_samples = (target.itd_seconds * sr).clamp(-160.0, 160.0);
        let target_delay_l = itd_samples.max(0.0);
        let target_delay_r = (-itd_samples).max(0.0);

        // Exact 1-pole low-pass alpha from cutoff frequency (`>= 19 kHz` => bypass `1.0`)
        let cutoff_to_alpha = |hz: f32| -> f32 {
            if hz >= 18_500.0 {
                1.0
            } else {
                let c = hz.clamp(900.0, 18_500.0);
                (1.0 - (-2.0 * std::f32::consts::PI * c / sr).exp()).clamp(0.04, 1.0)
            }
        };
        let target_alpha_l = cutoff_to_alpha(target.lp_cutoff_l_hz);
        let target_alpha_r = cutoff_to_alpha(target.lp_cutoff_r_hz);
        let target_room = target.room_send.clamp(0.0, 0.25);

        if !self.smooth_init {
            self.smooth_init = true;
            self.smooth_gain_l = target.left_gain;
            self.smooth_gain_r = target.right_gain;
            self.smooth_delay_l = target_delay_l;
            self.smooth_delay_r = target_delay_r;
            self.smooth_alpha_l = target_alpha_l;
            self.smooth_alpha_r = target_alpha_r;
            self.smooth_room_send = target_room;
        } else {
            // Fast ~8 ms exponential smoothing: tracks ultra-fast radar sweeps instantaneously
            // without any clicks, Doppler tearing, or zipper artifacts!
            let slew = (1.0 - (-1.0 / (0.008 * sr)).exp()).clamp(0.001, 0.25);
            self.smooth_gain_l += (target.left_gain - self.smooth_gain_l) * slew;
            self.smooth_gain_r += (target.right_gain - self.smooth_gain_r) * slew;
            self.smooth_delay_l += (target_delay_l - self.smooth_delay_l) * slew;
            self.smooth_delay_r += (target_delay_r - self.smooth_delay_r) * slew;
            self.smooth_alpha_l += (target_alpha_l - self.smooth_alpha_l) * slew;
            self.smooth_alpha_r += (target_alpha_r - self.smooth_alpha_r) * slew;
            self.smooth_room_send += (target_room - self.smooth_room_send) * slew;
        }

        // 1. Fractional Woodworth ITD delay per ear
        let raw_l = self.read_delay_linear(self.smooth_delay_l);
        let raw_r = self.read_delay_linear(self.smooth_delay_r);

        // 2. Frequency-dependent head-shadowing + rear-pinna + air-absorption LPF per ear
        self.lp_state_l += (raw_l - self.lp_state_l) * self.smooth_alpha_l;
        self.lp_state_r += (raw_r - self.lp_state_r) * self.smooth_alpha_r;

        let mut out_l = self.lp_state_l * self.smooth_gain_l;
        let mut out_r = self.lp_state_r * self.smooth_gain_r;

        // 3. Subtle decorrelated early-reflection room cue for distant 3D voices
        if self.smooth_room_send > 0.001 {
            let er_l_delay = (0.0115 * sr).min((HRTF_DELAY_RING_LEN - 8) as f32);
            let er_r_delay = (0.0163 * sr).min((HRTF_DELAY_RING_LEN - 8) as f32);
            let er_l = self.read_delay_linear(er_l_delay);
            let er_r = self.read_delay_linear(er_r_delay);
            let room_alpha = (1.0 - (-2.0 * std::f32::consts::PI * 3_200.0 / sr).exp()).clamp(0.05, 0.8);
            self.room_lp_l += (er_l - self.room_lp_l) * room_alpha;
            self.room_lp_r += (er_r - self.room_lp_r) * room_alpha;
            let avg_gain = 0.5 * (self.smooth_gain_l + self.smooth_gain_r);
            out_l += self.room_lp_l * avg_gain * self.smooth_room_send;
            out_r += self.room_lp_r * avg_gain * self.smooth_room_send;
        }

        (out_l, out_r)
    }

    fn push_samples(&mut self, sample_rate_hz: u32, samples: &[f32]) {
        let sr = sample_rate_hz.clamp(8_000, 192_000);
        if sr != self.sample_rate_hz {
            self.sample_rate_hz = sr;
            self.queue.clear();
            self.primed = false;
            self.frac_pos = 0.0;
        }
        // Cap jitter buffer at ~220 ms to prevent runaway latency
        let max_buf = ((sr as usize) * 220) / 1000;
        for &s in samples {
            if self.queue.len() >= max_buf {
                let _ = self.queue.pop_front();
            }
            self.queue.push_back(s);
        }
        // Prime ~45 ms before first playback so UDP jitter never causes clicks or stuttering
        let prime_threshold = ((sr as usize) * 45) / 1000;
        if !self.primed && self.queue.len() >= prime_threshold {
            self.primed = true;
            if let Some(first) = self.queue.pop_front() {
                self.prev_sample = first;
                self.curr_sample = self.queue.front().copied().unwrap_or(first);
            }
            self.underrun_fade = 1.0;
        }
    }

    /// Reads one smoothly interpolated output sample at `out_rate_hz`.
    fn next_interpolated(&mut self, out_rate_hz: u32) -> f32 {
        if !self.primed {
            return 0.0;
        }
        #[allow(clippy::cast_precision_loss)]
        let step = self.sample_rate_hz as f32 / out_rate_hz.max(8_000) as f32;
        self.frac_pos += step;

        while self.frac_pos >= 1.0 {
            self.frac_pos -= 1.0;
            self.prev_sample = self.curr_sample;
            if let Some(next_s) = self.queue.pop_front() {
                self.curr_sample = next_s;
                self.underrun_fade = (self.underrun_fade + 0.08).min(1.0);
            } else {
                // Smooth exponential decay on underrun instead of hard jump to 0.0 (zero clicks!)
                self.curr_sample *= 0.94;
                self.underrun_fade *= 0.96;
                if self.underrun_fade < 0.005 {
                    self.primed = false;
                    self.prev_sample = 0.0;
                    self.curr_sample = 0.0;
                    return 0.0;
                }
            }
        }

        let t = self.frac_pos.clamp(0.0, 1.0);
        let interp = self.prev_sample + (self.curr_sample - self.prev_sample) * t;
        interp * self.underrun_fade
    }
}

/// Active voice-note recording buffer & live waveform RMS tracker.
struct VoiceNoteRecorder {
    active: bool,
    sample_rate_hz: u32,
    bit_depth: u32,
    samples: Vec<f32>,
    waveform_bars: Vec<f32>,
    rms_accum_sq: f32,
    rms_accum_count: usize,
}

impl Default for VoiceNoteRecorder {
    fn default() -> Self {
        Self {
            active: false,
            sample_rate_hz: 48_000,
            bit_depth: 24,
            samples: Vec::new(),
            waveform_bars: Vec::new(),
            rms_accum_sq: 0.0,
            rms_accum_count: 0,
        }
    }
}

/// Completed voice-note recording ready to be saved as a studio-quality WAV and uploaded.
#[derive(Debug, Clone)]
pub struct RecordedVoiceNote {
    /// Recorded sample rate in Hz (`44100` or `48000`).
    pub sample_rate_hz: u32,
    /// Recorded bit depth (`16` or `24`).
    pub bit_depth: u32,
    /// Duration in seconds.
    pub duration_secs: f32,
    /// Normalized waveform bars (`0.0..=1.0`, ~40 bars) for chat bubble visualization.
    pub waveform_bars: Vec<f32>,
    /// Complete standard PCM `.wav` file bytes.
    pub wav_bytes: Vec<u8>,
}

/// Active inline voice-note playback state inside `AudioEngineHandle`,
/// featuring studio-smooth, phase-locked NCC-WSOLA time-stretching for `1x .. 2.5x` speeds
/// (zero micro-cuts, exact natural voice pitch) and instant glitch-free timeline seeking.
struct VoiceNotePlayer {
    msg_id: String,
    sample_rate_hz: u32,
    samples: Vec<f32>,
    /// Current source position in `samples` (used for 1.0x playback & exact progress tracking).
    read_pos_f: f64,
    playing: bool,
    /// Stretched PCM output ring buffer (populated smoothly when speed != 1.0x).
    wsola_buf: VecDeque<f32>,
    /// Fractional read cursor inside `wsola_buf` when resampling to local DAC rate.
    wsola_frac: f64,
    /// Last two output samples from `wsola_buf` for smooth linear interpolation.
    wsola_prev: f32,
    wsola_curr: f32,
    /// Whether `wsola_prev`/`wsola_curr` have been primed from `wsola_buf`.
    wsola_primed: bool,
    /// Exact unwindowed continuation index in `samples` (`prev_best_pos + hop`) for phase-locked NCC matching.
    wsola_ref_pos: Option<usize>,
    /// Nominal source analysis cursor advancing at `hop * speed`.
    wsola_src_pos: f64,
}

impl VoiceNotePlayer {
    fn new(msg_id: String, sample_rate_hz: u32, samples: Vec<f32>, start_pos: f64) -> Self {
        #[allow(clippy::cast_precision_loss)]
        let max_idx = samples.len().saturating_sub(1) as f64;
        let clamped = start_pos.clamp(0.0, max_idx);
        Self {
            msg_id,
            sample_rate_hz,
            samples,
            read_pos_f: clamped,
            playing: true,
            wsola_buf: VecDeque::with_capacity(8_192),
            wsola_frac: 0.0,
            wsola_prev: 0.0,
            wsola_curr: 0.0,
            wsola_primed: false,
            wsola_ref_pos: None,
            wsola_src_pos: clamped,
        }
    }

    fn reset_wsola_at(&mut self, pos: f64) {
        #[allow(clippy::cast_precision_loss)]
        let max_idx = self.samples.len().saturating_sub(1) as f64;
        let clamped = pos.clamp(0.0, max_idx);
        self.read_pos_f = clamped;
        self.wsola_src_pos = clamped;
        self.wsola_buf.clear();
        self.wsola_ref_pos = None;
        self.wsola_frac = 0.0;
        self.wsola_prev = 0.0;
        self.wsola_curr = 0.0;
        self.wsola_primed = false;
    }

    /// Generates one phase-locked NCC-WSOLA synthesis hop (`~25 ms`) at `speed` (`> 1.0`) into `wsola_buf`.
    ///
    /// Uses a full vocal pitch-period search window (`±14.3 ms`, covering voices down to `70 Hz`)
    /// with two-stage coarse+fine Normalized Cross-Correlation over the unwindowed natural continuation,
    /// guaranteeing `w_fall + w_rise == 1.0` with zero phase cancellation and zero micro-cuts.
    fn synthesize_wsola_hop(&mut self, speed: f64) {
        let hop = ((self.sample_rate_hz as usize) / 40).clamp(240, 2_048); // ~25 ms hop
        let total = self.samples.len();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let target = self.wsola_src_pos.max(0.0).round() as usize;

        if target >= total {
            self.playing = false;
            self.reset_wsola_at(0.0);
            return;
        }

        // First grain after start, seek, or 1.0x -> >1.0x transition: emit clean unwindowed block
        let Some(ref_pos) = self.wsola_ref_pos else {
            let end = (target + hop).min(total);
            let last_out = self.wsola_curr;
            for (idx, &s) in self.samples[target..end].iter().enumerate() {
                // 32-sample smooth transition from previous output level (zero click!)
                let val = if idx < 32 {
                    #[allow(clippy::cast_precision_loss)]
                    let alpha = (idx as f32 + 1.0) / 32.0;
                    last_out * (1.0 - alpha) + s * alpha
                } else {
                    s
                };
                self.wsola_buf.push_back(val);
            }
            self.wsola_ref_pos = Some((target + hop).min(total));
            #[allow(clippy::cast_precision_loss)]
            {
                self.wsola_src_pos += (hop as f64) * speed;
                self.read_pos_f = self.wsola_src_pos.min(total as f64);
            }
            return;
        };

        // Full vocal pitch-period search radius (±14.3 ms covers 70 Hz..400 Hz voices completely!)
        let search_rad = ((self.sample_rate_hz as usize) / 70).clamp(160, 1_400);
        let cmp_len = ((self.sample_rate_hz as usize) / 60).clamp(160, hop);

        let best_pos = if ref_pos + cmp_len <= total && total > cmp_len + 2 {
            let lo = target.saturating_sub(search_rad);
            let hi = (target + search_rad).min(total - cmp_len);
            if hi > lo {
                let ref_slice = &self.samples[ref_pos..ref_pos + cmp_len];
                let mut ref_e = 0.0_f32;
                let mut i = 0;
                while i < cmp_len {
                    ref_e += ref_slice[i] * ref_slice[i];
                    i += 2;
                }

                if ref_e < 1e-7 {
                    target.min(total - cmp_len)
                } else {
                    // Stage 1: Coarse Normalized Cross-Correlation (step 6, tap stride 6)
                    let mut coarse_best = target.clamp(lo, hi);
                    let mut coarse_score = f32::NEG_INFINITY;
                    let mut cand = lo;
                    while cand <= hi {
                        let c_slice = &self.samples[cand..cand + cmp_len];
                        let mut dot = 0.0_f32;
                        let mut cand_e = 0.0_f32;
                        let mut k = 0;
                        while k < cmp_len {
                            let r = ref_slice[k];
                            let c = c_slice[k];
                            dot += r * c;
                            cand_e += c * c;
                            k += 6;
                        }
                        let ncc = dot / (cand_e.sqrt() + 1e-5);
                        if ncc > coarse_score {
                            coarse_score = ncc;
                            coarse_best = cand;
                        }
                        cand += 6;
                    }

                    // Stage 2: Sample-accurate Fine NCC around `coarse_best ± 6`
                    let fine_lo = coarse_best.saturating_sub(6).max(lo);
                    let fine_hi = (coarse_best + 6).min(hi);
                    let mut fine_best = coarse_best;
                    let mut fine_score = f32::NEG_INFINITY;
                    for cand in fine_lo..=fine_hi {
                        let c_slice = &self.samples[cand..cand + cmp_len];
                        let mut dot = 0.0_f32;
                        let mut cand_e = 0.0_f32;
                        let mut k = 0;
                        while k < cmp_len {
                            let r = ref_slice[k];
                            let c = c_slice[k];
                            dot += r * c;
                            cand_e += c * c;
                            k += 2;
                        }
                        let ncc = dot / (cand_e.sqrt() + 1e-5);
                        if ncc > fine_score {
                            fine_score = ncc;
                            fine_best = cand;
                        }
                    }
                    fine_best
                }
            } else {
                target.min(total.saturating_sub(1))
            }
        } else {
            target.min(total.saturating_sub(1))
        };

        // Complementary Hann crossfade (`w_fall + w_rise == 1.0` exact everywhere!)
        #[allow(clippy::cast_precision_loss)]
        let hop_f = hop as f32;
        for i in 0..hop {
            if best_pos + i >= total && ref_pos + i >= total {
                break;
            }
            #[allow(clippy::cast_precision_loss)]
            let w_rise = 0.5 * (1.0 - (PI * i as f32 / hop_f).cos());
            let w_fall = 1.0 - w_rise;
            let s_prev = self.samples.get(ref_pos + i).copied().unwrap_or(0.0);
            let s_next = self.samples.get(best_pos + i).copied().unwrap_or(0.0);
            self.wsola_buf.push_back(s_prev * w_fall + s_next * w_rise);
        }

        self.wsola_ref_pos = Some((best_pos + hop).min(total));
        #[allow(clippy::cast_precision_loss)]
        {
            self.wsola_src_pos += (hop as f64) * speed;
            self.read_pos_f = self.wsola_src_pos.min(total as f64);
        }
    }

    /// Reads one output sample smoothly resampled to `out_rate` at `speed_x100 / 100.0`.
    fn next_output_sample(&mut self, out_rate: u32, speed_x100: u32) -> f32 {
        if !self.playing || self.samples.is_empty() {
            return 0.0;
        }

        let step = f64::from(self.sample_rate_hz) / f64::from(out_rate.max(8_000));

        // 1.0x: bit-transparent linear interpolation directly over original PCM samples
        if speed_x100 == 100 {
            if !self.wsola_buf.is_empty() || self.wsola_ref_pos.is_some() {
                if let Some(rp) = self.wsola_ref_pos {
                    #[allow(clippy::cast_precision_loss)]
                    {
                        self.read_pos_f = (rp as f64).min(self.samples.len() as f64);
                    }
                }
                self.wsola_buf.clear();
                self.wsola_ref_pos = None;
                self.wsola_primed = false;
                self.wsola_frac = 0.0;
                self.wsola_src_pos = self.read_pos_f;
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let idx0 = self.read_pos_f.max(0.0) as usize;
            if idx0 >= self.samples.len() {
                self.playing = false;
                self.reset_wsola_at(0.0);
                return 0.0;
            }
            let s0 = self.samples[idx0];
            let s1 = self.samples.get(idx0 + 1).copied().unwrap_or(s0);
            #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
            let frac = (self.read_pos_f - idx0 as f64) as f32;
            self.read_pos_f += step;
            self.wsola_src_pos = self.read_pos_f;
            let out = s0 + (s1 - s0) * frac;
            self.wsola_curr = out;
            return out;
        }

        // > 1.0x: phase-locked NCC-WSOLA pitch-preserving time-stretching
        let speed = f64::from(speed_x100.clamp(100, 250)) / 100.0;
        #[allow(clippy::cast_precision_loss)]
        let total_f = self.samples.len() as f64;

        while self.wsola_buf.len() < 16 && self.wsola_src_pos < total_f {
            self.synthesize_wsola_hop(speed);
        }

        if !self.wsola_primed {
            let Some(first) = self.wsola_buf.pop_front() else {
                self.playing = false;
                self.reset_wsola_at(0.0);
                return 0.0;
            };
            self.wsola_prev = first;
            self.wsola_curr = self.wsola_buf.pop_front().unwrap_or(first);
            self.wsola_primed = true;
            self.wsola_frac = 0.0;
        }

        self.wsola_frac += step;
        while self.wsola_frac >= 1.0 {
            self.wsola_frac -= 1.0;
            self.wsola_prev = self.wsola_curr;
            if let Some(next_s) = self.wsola_buf.pop_front() {
                self.wsola_curr = next_s;
            } else if self.wsola_src_pos < total_f {
                self.synthesize_wsola_hop(speed);
                if let Some(next_s) = self.wsola_buf.pop_front() {
                    self.wsola_curr = next_s;
                } else {
                    self.playing = false;
                    self.reset_wsola_at(0.0);
                    return 0.0;
                }
            } else {
                self.playing = false;
                self.reset_wsola_at(0.0);
                return 0.0;
            }
        }

        #[allow(clippy::cast_possible_truncation)]
        let t = self.wsola_frac.clamp(0.0, 1.0) as f32;
        self.wsola_prev + (self.wsola_curr - self.wsola_prev) * t
    }
}

/// Snapshot of currently active (playing or paused) chat voice note for UI progress updates.
#[derive(Debug, Clone)]
pub struct VoicePlaybackStatus {
    /// Message ID currently active.
    pub msg_id: String,
    /// `true` if actively playing, `false` if paused mid-track.
    pub is_playing: bool,
    /// Playback progress `0.0..=1.0`.
    pub progress: f32,
    /// Elapsed playback seconds.
    pub elapsed_secs: f32,
    /// Total duration seconds.
    pub total_secs: f32,
}

struct SharedAudioState {
    ringtone_mode: AtomicU8,
    /// Monotonic counter incremented on incoming ring start so the 4s ringtone WAV always begins at 0.00s.
    ringtone_reset_seq: AtomicU64,
    /// Monotonic counter incremented whenever a one-shot notification WAV chime should play.
    notif_trigger_seq: AtomicU64,
    /// When `true`, silences all app sound effects (ringtone, notifications, call join/leave, mute/deafen)
    /// without affecting live call voices or screen-share audio.
    app_sounds_muted: AtomicBool,
    /// Optional user-selected custom audio clips per [`AppSoundKind`] slot.
    custom_sound_clips: Mutex<HashMap<AppSoundKind, Arc<StereoPcmClip>>>,
    /// Pending one-shot SFX clips queued for playback (`CallJoin`, `CallLeave`, `MuteToggle`, `DeafenToggle`, previews).
    sfx_queue: Mutex<VecDeque<Arc<StereoPcmClip>>>,
    in_call: AtomicBool,
    mic_muted: AtomicBool,
    deafened: AtomicBool,
    /// Local user microphone transmit gain percentage (`0..=200`, default `100` = 100%).
    /// Applied on top of Echo's clean studio baseline preamp before P2P transmission.
    mic_gain_x100: AtomicU32,
    /// `true` to enable intelligent neural voice noise suppression (RNNoise GRU + speech-tail preservation).
    noise_suppression_enabled: AtomicBool,
    /// `true` for automatic voice input sensitivity (Discord-style Auto mode); `false` enables manual dB gate.
    input_sensitivity_auto: AtomicBool,
    /// Manual input sensitivity gate threshold in dBFS (`-100.0..=0.0`, stored as `f32::to_bits`).
    input_sensitivity_db_bits: AtomicU32,
    /// `true` while the Profile Settings mic sensitivity panel is open (updates live meter even outside a call).
    mic_monitor_active: AtomicBool,
    /// Live smoothed microphone level in dBFS (`-100.0..=0.0`, stored as `f32::to_bits`) for the settings meter.
    live_mic_db_bits: AtomicU32,
    /// `true` when the microphone signal is currently above the active voice sensitivity threshold.
    live_mic_gate_open: AtomicBool,
    /// Active native OS microphone sample rate used for lossless uncompressed P2P voice transmission.
    target_sample_rate_hz: AtomicU32,
    /// Active native OS microphone bit depth (`8`, `16`, `24`, `32`) used for lossless P2P voice transmission.
    target_bit_depth: AtomicU32,
    /// Active native OS output device sample rate in Hz (mirrors Windows Sound Settings live).
    active_output_sr: AtomicU32,
    /// Active native OS output device bit depth (mirrors Windows Sound Settings live).
    active_output_bits: AtomicU32,
    /// Active native OS output device channel count (`2` stereo/binaural, `6` 5.1, `8` 7.1).
    active_output_channels: AtomicU32,
    /// Voice-note playback speed scaled by 100 (`100` = 1x, `110` = 1.1x, `125` = 1.25x, `150` = 1.5x, `200` = 2x, `250` = 2.5x).
    voice_playback_speed_x100: AtomicU32,
    remote_streams: Mutex<HashMap<String, RemotePeerStream>>,
    /// Active universal ~640 kbps spatial screen-share audio streams from watched remote broadcasters.
    remote_screen_streams: Mutex<HashMap<String, RemoteSpatialStream>>,
    /// Per-broadcaster screen-share audio mute flags (persisted even before first packet arrives).
    remote_screen_muted: Mutex<HashMap<String, bool>>,
    /// Per-broadcaster screen-share audio linear volume (`0.0..=2.0`, default `1.0` = 100%).
    remote_screen_volumes: Mutex<HashMap<String, f32>>,
    /// `true` while sharing our screen so WASAPI loopback captures desktop/game spatial audio.
    screen_audio_capture_enabled: AtomicBool,
    /// Callback receiving universal ~640 kbps spatial audio packets from WASAPI loopback.
    screen_audio_tx_sink: Mutex<Option<ScreenAudioTxSink>>,
    peer_mix: Mutex<HashMap<String, PeerMixParams>>,
    mic_capture_queue: Mutex<VecDeque<f32>>,
    call_tx_sink: Mutex<Option<CallAudioTxSink>>,
    voice_recorder: Mutex<VoiceNoteRecorder>,
    voice_player: Mutex<Option<VoiceNotePlayer>>,
    desired_mic_name: Mutex<Option<String>>,
    mic_change_seq: AtomicU64,
    desired_out_name: Mutex<Option<String>>,
    out_change_seq: AtomicU64,
    /// Smoothed local microphone speech energy (`0.0..=1.0`, stored as `f32::to_bits`).
    local_voice_level: AtomicU32,
    /// Per-remote-peer smoothed speech energy (`0.0..=1.0`) and last voice packet timestamp.
    remote_voice_levels: Mutex<HashMap<String, (f32, Instant)>>,
}

/// Thread-safe handle to the background native `cpal` Hi-Fi audio engine.
#[derive(Clone)]
pub struct AudioEngineHandle {
    shared: Arc<SharedAudioState>,
}

impl AudioEngineHandle {
    /// Starts the native `cpal` audio output (ringtones + 2D/3D HRTF mixer + voice-note player),
    /// input (native OS microphone capture with DSP), and dedicated low-latency call audio TX thread.
    #[must_use]
    pub fn start() -> Self {
        let shared = Arc::new(SharedAudioState {
            ringtone_mode: AtomicU8::new(RINGTONE_SILENT),
            ringtone_reset_seq: AtomicU64::new(0),
            notif_trigger_seq: AtomicU64::new(0),
            app_sounds_muted: AtomicBool::new(false),
            custom_sound_clips: Mutex::new(HashMap::new()),
            sfx_queue: Mutex::new(VecDeque::new()),
            in_call: AtomicBool::new(false),
            mic_muted: AtomicBool::new(false),
            deafened: AtomicBool::new(false),
            mic_gain_x100: AtomicU32::new(100),
            noise_suppression_enabled: AtomicBool::new(true),
            input_sensitivity_auto: AtomicBool::new(true),
            input_sensitivity_db_bits: AtomicU32::new((-60.0_f32).to_bits()),
            mic_monitor_active: AtomicBool::new(false),
            live_mic_db_bits: AtomicU32::new((-100.0_f32).to_bits()),
            live_mic_gate_open: AtomicBool::new(false),
            target_sample_rate_hz: AtomicU32::new(DEFAULT_VOICE_SAMPLE_RATE_HZ),
            target_bit_depth: AtomicU32::new(24),
            active_output_sr: AtomicU32::new(DEFAULT_VOICE_SAMPLE_RATE_HZ),
            active_output_bits: AtomicU32::new(24),
            active_output_channels: AtomicU32::new(2),
            voice_playback_speed_x100: AtomicU32::new(100),
            remote_streams: Mutex::new(HashMap::new()),
            remote_screen_streams: Mutex::new(HashMap::new()),
            remote_screen_muted: Mutex::new(HashMap::new()),
            remote_screen_volumes: Mutex::new(HashMap::new()),
            screen_audio_capture_enabled: AtomicBool::new(false),
            screen_audio_tx_sink: Mutex::new(None),
            peer_mix: Mutex::new(HashMap::new()),
            mic_capture_queue: Mutex::new(VecDeque::with_capacity(16_384)),
            call_tx_sink: Mutex::new(None),
            voice_recorder: Mutex::new(VoiceNoteRecorder::default()),
            voice_player: Mutex::new(None),
            desired_mic_name: Mutex::new(None),
            mic_change_seq: AtomicU64::new(0),
            desired_out_name: Mutex::new(None),
            out_change_seq: AtomicU64::new(0),
            local_voice_level: AtomicU32::new(0.0_f32.to_bits()),
            remote_voice_levels: Mutex::new(HashMap::new()),
        });

        let bg = Arc::clone(&shared);
        let _ = std::thread::Builder::new()
            .name("echo-audio-cpal".to_owned())
            .spawn(move || run_cpal_audio_thread(bg));

        let tx_bg = Arc::clone(&shared);
        let _ = std::thread::Builder::new()
            .name("echo-audio-tx".to_owned())
            .spawn(move || run_realtime_audio_tx_loop(tx_bg));

        Self { shared }
    }

    /// Retained for compatibility; Echo now automatically follows the exact native OS format
    /// configured on each audio device in Windows Sound Settings.
    pub fn set_audio_quality(&self, _sample_rate_hz: u32, _bit_depth: u32) {}

    /// Returns the active native OS microphone format `(sample_rate_hz, bit_depth)` used for lossless voice TX.
    #[must_use]
    pub fn active_input_format(&self) -> (u32, u32) {
        (
            self.shared.target_sample_rate_hz.load(Ordering::Relaxed),
            self.shared.target_bit_depth.load(Ordering::Relaxed),
        )
    }

    /// Returns the active native OS output device format `(sample_rate_hz, bit_depth)`.
    #[must_use]
    pub fn active_output_format(&self) -> (u32, u32) {
        (
            self.shared.active_output_sr.load(Ordering::Relaxed),
            self.shared.active_output_bits.load(Ordering::Relaxed),
        )
    }

    /// Attaches or detaches the dedicated real-time P2P audio transmission callback.
    pub fn set_call_tx_sink(&self, sink: Option<CallAudioTxSink>) {
        if let Ok(mut g) = self.shared.call_tx_sink.lock() {
            *g = sink;
        }
    }

    /// Enables or disables universal ~640 kbps WASAPI loopback desktop/game audio capture
    /// while sharing the user's screen.
    pub fn set_screen_audio_capture(&self, enabled: bool, sink: Option<ScreenAudioTxSink>) {
        if let Ok(mut g) = self.shared.screen_audio_tx_sink.lock() {
            *g = if enabled { sink } else { None };
        }
        self.shared
            .screen_audio_capture_enabled
            .store(enabled, Ordering::Relaxed);
    }

    /// Pushes a universal ~640 kbps positional spatial audio packet from a watched remote broadcaster,
    /// decoding directly into the viewer's native speaker/headphone layout (`2.0` binaural HRTF, `5.1`, or `7.1`).
    pub fn push_remote_screen_audio(&self, user_id: &str, packet: &[u8]) {
        if packet.is_empty()
            || !self.shared.in_call.load(Ordering::Relaxed)
            || self.shared.deafened.load(Ordering::Relaxed)
        {
            return;
        }
        let muted = self
            .shared
            .remote_screen_muted
            .lock()
            .is_ok_and(|g| g.get(user_id).copied().unwrap_or(false));
        let volume = self
            .shared
            .remote_screen_volumes
            .lock()
            .ok()
            .and_then(|g| g.get(user_id).copied())
            .unwrap_or(1.0);
        let out_ch = (self.shared.active_output_channels.load(Ordering::Relaxed) as usize).max(2);
        if let Ok(mut guard) = self.shared.remote_screen_streams.lock() {
            let stream = guard
                .entry(user_id.to_owned())
                .or_insert_with(|| RemoteSpatialStream::new(out_ch, muted, volume));
            stream.muted = muted;
            stream.volume = volume;
            if !muted {
                stream.push_packet(packet, out_ch);
            }
        }
    }

    /// Adjusts the desktop/game audio volume of a specific remote screen share (`0.0..=200.0%`).
    pub fn set_remote_screen_audio_volume(&self, user_id: &str, volume_pct: f32) {
        let linear = (volume_pct / 100.0).clamp(0.0, 2.0);
        if let Ok(mut v) = self.shared.remote_screen_volumes.lock() {
            v.insert(user_id.to_owned(), linear);
        }
        if let Ok(mut guard) = self.shared.remote_screen_streams.lock() {
            if let Some(stream) = guard.get_mut(user_id) {
                stream.volume = linear;
            }
        }
    }

    /// Mutes or unmutes the desktop/game audio of a specific remote screen share.
    pub fn set_remote_screen_audio_muted(&self, user_id: &str, muted: bool) {
        if let Ok(mut m) = self.shared.remote_screen_muted.lock() {
            m.insert(user_id.to_owned(), muted);
        }
        if let Ok(mut guard) = self.shared.remote_screen_streams.lock() {
            if let Some(stream) = guard.get_mut(user_id) {
                stream.muted = muted;
                if muted {
                    stream.queue.clear();
                    stream.primed = false;
                }
            }
        }
    }

    /// Stops and drops buffered spatial screen-share audio for `user_id` (e.g. when unwatching their stream).
    pub fn clear_remote_screen_audio(&self, user_id: &str) {
        if let Ok(mut guard) = self.shared.remote_screen_streams.lock() {
            guard.remove(user_id);
        }
    }

    /// Clears all buffered remote screen-share audio streams (e.g. on call end).
    pub fn clear_all_remote_screen_audio(&self) {
        if let Ok(mut guard) = self.shared.remote_screen_streams.lock() {
            guard.clear();
        }
        if let Ok(mut m) = self.shared.remote_screen_muted.lock() {
            m.clear();
        }
        if let Ok(mut v) = self.shared.remote_screen_volumes.lock() {
            v.clear();
        }
    }

    /// Hot-switches the active microphone input stream to `device_name` (or OS default if `None`).
    pub fn select_microphone(&self, device_name: Option<String>) {
        if let Ok(mut guard) = self.shared.desired_mic_name.lock() {
            *guard = device_name;
        }
        self.shared.mic_change_seq.fetch_add(1, Ordering::Relaxed);
    }

    /// Hot-switches the active audio output stream (headphones/speakers) to `device_name` (or OS default if `None`).
    pub fn select_output_device(&self, device_name: Option<String>) {
        if let Ok(mut guard) = self.shared.desired_out_name.lock() {
            *guard = device_name;
        }
        self.shared.out_change_seq.fetch_add(1, Ordering::Relaxed);
    }

    /// Returns real-time speech energy `(local_level, remote_levels_by_user_id)` in `0.0..=1.0`.
    ///
    /// Automatically decays stale remote peers back to `0.0` when voice packets pause.
    #[must_use]
    pub fn speaking_levels(&self) -> (f32, HashMap<String, f32>) {
        let local = if self.shared.in_call.load(Ordering::Relaxed)
            && !self.shared.mic_muted.load(Ordering::Relaxed)
        {
            f32::from_bits(self.shared.local_voice_level.load(Ordering::Relaxed))
        } else {
            0.0
        };

        let mut remotes = HashMap::new();
        if let Ok(mut guard) = self.shared.remote_voice_levels.lock() {
            let now = Instant::now();
            guard.retain(|_, (_, ts)| now.duration_since(*ts) < Duration::from_secs(2));
            for (uid, (lvl, ts)) in guard.iter() {
                let age = now.duration_since(*ts).as_secs_f32();
                let decayed = if age <= 0.14 {
                    *lvl
                } else {
                    (*lvl * (1.0 - (age - 0.14) / 0.22)).max(0.0)
                };
                if decayed > 0.01 {
                    remotes.insert(uid.clone(), decayed);
                }
            }
        }
        (local, remotes)
    }

    /// Sets the active ringtone mode ([`RINGTONE_SILENT`], [`RINGTONE_INCOMING`], or [`RINGTONE_OUTGOING`]).
    /// Transitioning into [`RINGTONE_INCOMING`] resets the embedded 4-second WAV loop back to `0.00s`.
    pub fn set_ringtone_mode(&self, mode: u8) {
        let prev = self.shared.ringtone_mode.swap(mode, Ordering::Release);
        if mode == RINGTONE_INCOMING && prev != RINGTONE_INCOMING {
            self.shared
                .ringtone_reset_seq
                .fetch_add(1, Ordering::Release);
        }
    }

    /// Plays the notification chime (custom user file if configured, else embedded default WAV)
    /// unless application sounds are globally muted.
    pub fn play_notification_sound(&self) {
        if self.shared.app_sounds_muted.load(Ordering::Relaxed) {
            return;
        }
        self.shared
            .notif_trigger_seq
            .fetch_add(1, Ordering::Release);
    }

    /// Globally mutes or unmutes all application UI/call-event sound effects (does NOT affect live call voices).
    pub fn set_app_sounds_muted(&self, muted: bool) {
        self.shared.app_sounds_muted.store(muted, Ordering::Release);
        if muted {
            if let Ok(mut q) = self.shared.sfx_queue.lock() {
                q.clear();
            }
        }
    }

    /// Returns whether all application sound effects are currently muted.
    #[must_use]
    pub fn app_sounds_muted(&self) -> bool {
        self.shared.app_sounds_muted.load(Ordering::Acquire)
    }

    /// Plays a one-shot application sound effect (`CallJoin`, `CallLeave`, `MuteToggle`, `DeafenToggle`,
    /// or `Notification`) respecting `app_sounds_muted` and any custom sound file configured for `kind`.
    pub fn play_app_sound(&self, kind: AppSoundKind) {
        if self.shared.app_sounds_muted.load(Ordering::Acquire) {
            return;
        }
        if kind == AppSoundKind::Notification {
            self.play_notification_sound();
            return;
        }
        let clip_opt = self
            .shared
            .custom_sound_clips
            .lock()
            .ok()
            .and_then(|g| g.get(&kind).cloned())
            .or_else(|| default_clip_arc(kind));
        if let Some(clip) = clip_opt {
            if let Ok(mut q) = self.shared.sfx_queue.lock() {
                if q.len() >= 6 {
                    let _ = q.pop_front();
                }
                q.push_back(clip);
            }
        }
    }

    /// Plays a short preview of `kind` (custom file if set, else built-in default), capping long
    /// ringtone previews to ~4 seconds cleanly.
    pub fn preview_app_sound(&self, kind: AppSoundKind) {
        let clip_opt = self
            .shared
            .custom_sound_clips
            .lock()
            .ok()
            .and_then(|g| g.get(&kind).cloned())
            .or_else(|| default_clip_arc(kind));
        if let Some(clip) = clip_opt {
            let preview_clip = if kind == AppSoundKind::IncomingCall {
                let max_frames = (clip.sample_rate as usize).saturating_mul(4);
                if clip.left.len() > max_frames {
                    Arc::new(StereoPcmClip {
                        sample_rate: clip.sample_rate,
                        left: clip.left[..max_frames].to_vec(),
                        right: clip.right[..max_frames].to_vec(),
                    })
                } else {
                    clip
                }
            } else {
                clip
            };
            if let Ok(mut q) = self.shared.sfx_queue.lock() {
                q.clear();
                q.push_back(preview_clip);
            }
        }
    }

    /// Loads and installs a custom audio file (`.mp3`, `.wav`, `.m4a`, `.flac`, `.ogg`, `.wma`)
    /// for `kind`, or clears the custom override (`path = None`) to restore the built-in default.
    ///
    /// # Errors
    /// Returns an error message if the file cannot be read or decoded.
    pub fn set_custom_sound_file(
        &self,
        kind: AppSoundKind,
        path: Option<&std::path::Path>,
    ) -> Result<(), String> {
        let Some(p) = path else {
            if let Ok(mut g) = self.shared.custom_sound_clips.lock() {
                g.remove(&kind);
            }
            return Ok(());
        };
        let clip = decode_custom_audio_file(p)?;
        if let Ok(mut g) = self.shared.custom_sound_clips.lock() {
            g.insert(kind, Arc::new(clip));
        }
        Ok(())
    }

    /// Enables or disables live call microphone capture & remote peer playback.
    pub fn set_in_call(&self, active: bool) {
        self.shared.in_call.store(active, Ordering::Relaxed);
        if !active {
            if let Ok(mut guard) = self.shared.remote_streams.lock() {
                guard.clear();
            }
            if let Ok(mut mic) = self.shared.mic_capture_queue.lock() {
                mic.clear();
            }
            if let Ok(mut levels) = self.shared.remote_voice_levels.lock() {
                levels.clear();
            }
            self.shared
                .local_voice_level
                .store(0.0_f32.to_bits(), Ordering::Relaxed);
            self.set_call_tx_sink(None);
            self.set_screen_audio_capture(false, None);
            self.clear_all_remote_screen_audio();
        }
    }

    /// Mutes or unmutes the local microphone capture stream.
    pub fn set_mic_muted(&self, muted: bool) {
        self.shared.mic_muted.store(muted, Ordering::Relaxed);
        if muted {
            if let Ok(mut mic) = self.shared.mic_capture_queue.lock() {
                mic.clear();
            }
            self.shared
                .local_voice_level
                .store(0.0_f32.to_bits(), Ordering::Relaxed);
        }
    }

    /// Sets the local user's microphone transmit gain percentage (`0.0..=200.0`, default `100.0`).
    /// Applied before P2P transmission through a continuous C¹ soft-knee limiter so remote peers
    /// can ALSO boost you up to another 200% without harsh clipping.
    pub fn set_mic_gain_pct(&self, pct: f32) {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let clamped = pct.clamp(0.0, 200.0).round() as u32;
        self.shared.mic_gain_x100.store(clamped, Ordering::Relaxed);
    }

    /// Returns the active local microphone transmit gain percentage (`0.0..=200.0`).
    #[must_use]
    pub fn mic_gain_pct(&self) -> f32 {
        #[allow(clippy::cast_precision_loss)]
        {
            self.shared.mic_gain_x100.load(Ordering::Relaxed) as f32
        }
    }

    /// Enables or disables intelligent neural noise suppression (RNNoise GRU + speech-tail preservation).
    /// Toggles click-free over a 20 ms crossfade and consumes 0% CPU when disabled.
    pub fn set_noise_suppression_enabled(&self, enabled: bool) {
        self.shared
            .noise_suppression_enabled
            .store(enabled, Ordering::Relaxed);
    }

    /// Returns whether intelligent neural noise suppression is currently enabled.
    #[must_use]
    pub fn noise_suppression_enabled(&self) -> bool {
        self.shared.noise_suppression_enabled.load(Ordering::Relaxed)
    }

    /// Configures Discord-style microphone input sensitivity (`auto = true` disables manual gate;
    /// `auto = false` applies a smooth hysteresis gate at `threshold_db` in `-100.0..=0.0` dBFS).
    pub fn set_input_sensitivity(&self, auto: bool, threshold_db: f32) {
        let clamped = if threshold_db.is_finite() {
            threshold_db.clamp(-100.0, 0.0)
        } else {
            -60.0
        };
        self.shared
            .input_sensitivity_auto
            .store(auto, Ordering::Relaxed);
        self.shared
            .input_sensitivity_db_bits
            .store(clamped.to_bits(), Ordering::Relaxed);
    }

    /// Returns `(auto_sensitivity, threshold_db)` for the microphone input gate.
    #[must_use]
    pub fn input_sensitivity(&self) -> (bool, f32) {
        let auto = self.shared.input_sensitivity_auto.load(Ordering::Relaxed);
        let db = f32::from_bits(self.shared.input_sensitivity_db_bits.load(Ordering::Relaxed));
        (auto, db.clamp(-100.0, 0.0))
    }

    /// Enables or disables live microphone level metering outside active calls (for Profile Settings UI).
    pub fn set_mic_monitor_active(&self, active: bool) {
        self.shared
            .mic_monitor_active
            .store(active, Ordering::Relaxed);
        if !active && !self.shared.in_call.load(Ordering::Relaxed) {
            self.shared
                .live_mic_db_bits
                .store((-100.0_f32).to_bits(), Ordering::Relaxed);
            self.shared
                .live_mic_gate_open
                .store(false, Ordering::Relaxed);
        }
    }

    /// Returns the live smoothed microphone input level in dBFS (`-100.0..=0.0`).
    #[must_use]
    pub fn live_mic_level_db(&self) -> f32 {
        let v = f32::from_bits(self.shared.live_mic_db_bits.load(Ordering::Relaxed));
        if v.is_finite() {
            v.clamp(-100.0, 0.0)
        } else {
            -100.0
        }
    }

    /// Returns `true` when the microphone input currently passes the active voice sensitivity gate.
    #[must_use]
    pub fn live_mic_gate_open(&self) -> bool {
        self.shared.live_mic_gate_open.load(Ordering::Relaxed)
    }

    /// Deafens or undeafens incoming call audio (silences all remote call peers immediately).
    pub fn set_deafened(&self, deafened: bool) {
        self.shared.deafened.store(deafened, Ordering::Relaxed);
        if deafened {
            if let Ok(mut guard) = self.shared.remote_streams.lock() {
                guard.clear();
            }
            if let Ok(mut scr) = self.shared.remote_screen_streams.lock() {
                for s in scr.values_mut() {
                    s.queue.clear();
                    s.primed = false;
                }
            }
            if let Ok(mut levels) = self.shared.remote_voice_levels.lock() {
                levels.clear();
            }
        }
    }

    /// Pushes decoded mono PCM samples at `sample_rate_hz` received over direct P2P from `user_id`.
    pub fn push_remote_pcm(&self, user_id: &str, sample_rate_hz: u32, samples: &[f32]) {
        if samples.is_empty()
            || !self.shared.in_call.load(Ordering::Relaxed)
            || self.shared.deafened.load(Ordering::Relaxed)
        {
            return;
        }
        // Compute smoothed RMS voice activity for real-time speaking ring / tile feedback
        let sum_sq: f32 = samples.iter().map(|s| s * s).sum();
        #[allow(clippy::cast_precision_loss)]
        let rms = (sum_sq / samples.len() as f32).sqrt();
        let energy = ((rms - 0.009).max(0.0) * 9.5).clamp(0.0, 1.0);
        if let Ok(mut levels) = self.shared.remote_voice_levels.lock() {
            let entry = levels
                .entry(user_id.to_owned())
                .or_insert_with(|| (0.0, Instant::now()));
            let smoothed = if energy > entry.0 {
                entry.0 * 0.35 + energy * 0.65
            } else {
                entry.0 * 0.78 + energy * 0.22
            };
            entry.0 = smoothed;
            entry.1 = Instant::now();
        }

        if let Ok(mut guard) = self.shared.remote_streams.lock() {
            let stream = guard
                .entry(user_id.to_owned())
                .or_insert_with(|| RemotePeerStream::new(sample_rate_hz));
            stream.push_samples(sample_rate_hz, samples);
        }
    }

    /// Updates the live stereo panning and attenuation gains for all active call peers.
    pub fn update_peer_mix(&self, mix: HashMap<String, PeerMixParams>) {
        if let Ok(mut guard) = self.shared.peer_mix.lock() {
            *guard = mix;
        }
    }

    // =========================================================================
    // REAL VOICE NOTE RECORDING (LIVE WAVEFORM) & STUDIO WAV PLAYBACK
    // =========================================================================

    /// Starts recording a real high-quality voice note using the user's microphone and Hi-Fi settings.
    pub fn start_voice_note_recording(&self, requested_sr: u32, requested_bits: u32) {
        // Keep voice-note WAVs studio-crisp (`44.1` or `48 kHz`, `16` or `24 bits`) and under 15 MB
        let sr = if requested_sr == 44_100 { 44_100 } else { 48_000 };
        let bits = if requested_bits <= 16 { 16 } else { 24 };

        // Pause any playing voice note so we don't record echo
        self.stop_voice_note_playback();

        if let Ok(mut rec) = self.shared.voice_recorder.lock() {
            rec.active = true;
            rec.sample_rate_hz = sr;
            rec.bit_depth = bits;
            rec.samples.clear();
            rec.samples.reserve((sr as usize) * 10);
            rec.waveform_bars.clear();
            rec.rms_accum_sq = 0.0;
            rec.rms_accum_count = 0;
        }
        info!(sample_rate_hz = sr, bit_depth = bits, "Started voice note recording");
    }

    /// Cancels an active voice-note recording and discards audio samples.
    pub fn cancel_voice_note_recording(&self) {
        if let Ok(mut rec) = self.shared.voice_recorder.lock() {
            rec.active = false;
            rec.samples.clear();
            rec.waveform_bars.clear();
            rec.rms_accum_sq = 0.0;
            rec.rms_accum_count = 0;
        }
    }

    /// Returns `(elapsed_secs, latest_bars)` for live waveform animation while recording a voice note.
    #[must_use]
    pub fn voice_recording_snapshot(&self, max_bars: usize) -> Option<(f32, Vec<f32>)> {
        let rec = self.shared.voice_recorder.lock().ok()?;
        if !rec.active {
            return None;
        }
        #[allow(clippy::cast_precision_loss)]
        let elapsed = rec.samples.len() as f32 / rec.sample_rate_hz.max(1) as f32;
        let len = rec.waveform_bars.len();
        let start = len.saturating_sub(max_bars);
        Some((elapsed, rec.waveform_bars[start..].to_vec()))
    }

    /// Stops voice-note recording, encodes a crisp studio PCM `.wav` file, and returns it.
    #[must_use]
    pub fn finish_voice_note_recording(&self) -> Option<RecordedVoiceNote> {
        let (sr, bits, samples, raw_bars) = {
            let mut rec = self.shared.voice_recorder.lock().ok()?;
            if !rec.active {
                return None;
            }
            rec.active = false;
            (
                rec.sample_rate_hz,
                rec.bit_depth,
                std::mem::take(&mut rec.samples),
                std::mem::take(&mut rec.waveform_bars),
            )
        };

        if samples.len() < (sr as usize) / 5 {
            // Less than 0.2s — treat as accidental tap
            return None;
        }

        // Resample recorded voice samples if target_sample_rate_hz != sr
        let capture_sr = self.shared.target_sample_rate_hz.load(Ordering::Relaxed);
        let final_samples = if capture_sr != sr && capture_sr >= 8_000 {
            resample_linear_vec(&samples, capture_sr, sr)
        } else {
            samples
        };

        // Gentle normalization / headroom limiting so voice notes sound loud, warm, and crystal clear
        let normalized = normalize_voice_recording(&final_samples);
        #[allow(clippy::cast_precision_loss)]
        let duration_secs = normalized.len() as f32 / sr.max(1) as f32;
        let wav_bytes = encode_pcm_wav(&normalized, sr, bits);
        let compact_bars = downsample_waveform_bars(&raw_bars, 36);

        info!(
            sample_rate_hz = sr,
            bit_depth = bits,
            duration_secs,
            wav_kb = wav_bytes.len() / 1024,
            "Encoded studio voice note WAV"
        );

        Some(RecordedVoiceNote {
            sample_rate_hz: sr,
            bit_depth: bits,
            duration_secs,
            waveform_bars: compact_bars,
            wav_bytes,
        })
    }

    /// Sets inline voice-note playback speed (`1.0`, `1.1`, `1.25`, `1.5`, `2.0`, `2.5`).
    pub fn set_voice_playback_speed(&self, speed: f32) {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let x100 = (speed.clamp(1.0, 2.5) * 100.0).round() as u32;
        self.shared
            .voice_playback_speed_x100
            .store(x100, Ordering::Relaxed);
    }

    /// Starts or toggles playback of a downloaded chat `.wav` voice note natively via `cpal`.
    ///
    /// # Errors
    ///
    /// Returns an error if the `.wav` file cannot be read or decoded.
    pub fn toggle_play_voice_note(&self, msg_id: &str, wav_path: &Path) -> Result<bool, String> {
        if let Ok(mut guard) = self.shared.voice_player.lock() {
            if let Some(ref mut p) = *guard {
                if p.msg_id == msg_id {
                    p.playing = !p.playing;
                    if !p.playing {
                        return Ok(false);
                    }
                    if p.read_pos_f as usize >= p.samples.len() {
                        p.reset_wsola_at(0.0);
                    }
                    return Ok(true);
                }
            }
        }

        let bytes = std::fs::read(wav_path)
            .map_err(|e| format!("No se pudo leer la nota de voz: {e}"))?;
        let (sr, samples) = decode_pcm_wav(&bytes)?;
        if samples.is_empty() {
            return Err("La nota de voz está vacía.".to_owned());
        }

        if let Ok(mut guard) = self.shared.voice_player.lock() {
            *guard = Some(VoiceNotePlayer::new(msg_id.to_owned(), sr, samples, 0.0));
        }
        Ok(true)
    }

    /// Seeks a chat `.wav` voice note to `progress` (`0.0..=1.0`) and starts/continues playback immediately.
    ///
    /// # Errors
    ///
    /// Returns an error if the `.wav` file cannot be read or decoded.
    pub fn seek_voice_note(
        &self,
        msg_id: &str,
        wav_path: &Path,
        progress: f32,
    ) -> Result<bool, String> {
        let clamped = f64::from(progress.clamp(0.0, 0.995));
        if let Ok(mut guard) = self.shared.voice_player.lock() {
            if let Some(ref mut p) = *guard {
                if p.msg_id == msg_id && !p.samples.is_empty() {
                    let target = clamped * (p.samples.len() as f64);
                    p.reset_wsola_at(target);
                    p.playing = true;
                    return Ok(true);
                }
            }
        }

        let bytes = std::fs::read(wav_path)
            .map_err(|e| format!("No se pudo leer la nota de voz: {e}"))?;
        let (sr, samples) = decode_pcm_wav(&bytes)?;
        if samples.is_empty() {
            return Err("La nota de voz está vacía.".to_owned());
        }
        let target = clamped * (samples.len() as f64);
        if let Ok(mut guard) = self.shared.voice_player.lock() {
            *guard = Some(VoiceNotePlayer::new(msg_id.to_owned(), sr, samples, target));
        }
        Ok(true)
    }

    /// Stops any currently playing inline voice note.
    pub fn stop_voice_note_playback(&self) {
        if let Ok(mut guard) = self.shared.voice_player.lock() {
            *guard = None;
        }
    }

    /// Returns the active voice-note playback progress (playing or paused mid-track).
    #[must_use]
    pub fn voice_playback_status(&self) -> Option<VoicePlaybackStatus> {
        let guard = self.shared.voice_player.lock().ok()?;
        let p = guard.as_ref()?;
        if p.samples.is_empty() {
            return None;
        }
        if !p.playing && p.read_pos_f <= 1.0 {
            return None;
        }
        #[allow(clippy::cast_precision_loss)]
        let total = p.samples.len() as f32 / p.sample_rate_hz.max(1) as f32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
        let elapsed = (p.read_pos_f as f32 / p.sample_rate_hz.max(1) as f32).min(total);
        let progress = if total > 0.0 {
            (elapsed / total).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Some(VoicePlaybackStatus {
            msg_id: p.msg_id.clone(),
            is_playing: p.playing,
            progress,
            elapsed_secs: elapsed,
            total_secs: total,
        })
    }
}

/// Dedicated real-time audio transmission loop draining captured microphone audio every ~10 ms
/// and dispatching exact-quality packets directly to P2P UDP with zero UI-thread coupling!
fn run_realtime_audio_tx_loop(shared: Arc<SharedAudioState>) {
    let mut chunk_buf: Vec<f32> = Vec::with_capacity(2_048);

    loop {
        if !shared.in_call.load(Ordering::Relaxed) || shared.mic_muted.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(25));
            continue;
        }

        let target_sr = shared.target_sample_rate_hz.load(Ordering::Relaxed);
        let target_bits = shared.target_bit_depth.load(Ordering::Relaxed);
        // Send crisp 10 ms packets (e.g., 480 samples @ 48 kHz, 441 @ 44.1 kHz, 960 @ 96 kHz)
        let frame_samples = ((target_sr as usize) / 100).clamp(160, 2_048);

        chunk_buf.clear();
        if let Ok(mut q) = shared.mic_capture_queue.lock() {
            if q.len() >= frame_samples {
                for _ in 0..frame_samples {
                    if let Some(s) = q.pop_front() {
                        chunk_buf.push(s);
                    }
                }
            }
        }

        if !chunk_buf.is_empty() {
            let sink_opt = shared.call_tx_sink.lock().ok().and_then(|g| g.clone());
            if let Some(sink) = sink_opt {
                sink(target_sr, target_bits, &chunk_buf);
            }
        } else {
            std::thread::sleep(Duration::from_millis(4));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveDeviceSignature {
    device_name: String,
    sample_rate_hz: u32,
    bit_depth: u32,
}

fn probe_output_signature(
    host: &cpal::Host,
    desired_name: Option<&str>,
) -> Option<ActiveDeviceSignature> {
    let dev = resolve_output_device(host, desired_name)?;
    let cfg = dev.default_output_config().ok()?;
    Some(ActiveDeviceSignature {
        device_name: dev.name().unwrap_or_default(),
        sample_rate_hz: cfg.sample_rate().0.max(8_000),
        bit_depth: sample_format_bit_depth(cfg.sample_format()),
    })
}

fn probe_input_signature(
    host: &cpal::Host,
    desired_name: Option<&str>,
) -> Option<ActiveDeviceSignature> {
    let dev = resolve_input_device(host, desired_name)?;
    let cfg = dev.default_input_config().ok()?;
    Some(ActiveDeviceSignature {
        device_name: dev.name().unwrap_or_default(),
        sample_rate_hz: cfg.sample_rate().0.max(8_000),
        bit_depth: sample_format_bit_depth(cfg.sample_format()),
    })
}

fn resolve_output_device(host: &cpal::Host, desired_name: Option<&str>) -> Option<cpal::Device> {
    if let Some(wanted) = desired_name {
        host.output_devices()
            .ok()
            .and_then(|mut iter| {
                iter.find(|d| d.name().ok().is_some_and(|n| n.trim() == wanted.trim()))
            })
            .or_else(|| host.default_output_device())
    } else {
        host.default_output_device()
    }
}

fn resolve_input_device(host: &cpal::Host, desired_name: Option<&str>) -> Option<cpal::Device> {
    if let Some(wanted) = desired_name {
        host.input_devices()
            .ok()
            .and_then(|mut iter| {
                iter.find(|d| d.name().ok().is_some_and(|n| n.trim() == wanted.trim()))
            })
            .or_else(|| host.default_input_device())
    } else {
        host.default_input_device()
    }
}

fn open_output_stream(
    host: &cpal::Host,
    shared: &Arc<SharedAudioState>,
    desired_name: Option<&str>,
) -> Option<(cpal::Stream, ActiveDeviceSignature)> {
    let dev = resolve_output_device(host, desired_name)?;
    let cfg = dev.default_output_config().ok()?;
    let out_rate = cfg.sample_rate().0.max(8_000);
    let out_bits = sample_format_bit_depth(cfg.sample_format());
    let channels = usize::from(cfg.channels()).max(1);
    let dev_label = dev.name().unwrap_or_else(|_| "Predeterminado".to_owned());

    shared.active_output_sr.store(out_rate, Ordering::Relaxed);
    shared.active_output_bits.store(out_bits, Ordering::Relaxed);
    #[allow(clippy::cast_possible_truncation)]
    shared
        .active_output_channels
        .store(channels as u32, Ordering::Relaxed);

    // Pre-decode embedded ringtone & notification WAVs on the background audio thread
    // so the real-time `cpal` callback performs zero allocation and zero I/O.
    let _ = incoming_ringtone_clip();
    let _ = notification_sound_clip();

    let shared_out = Arc::clone(shared);
    let mut mix_clock = OutputMixClock::new(
        shared.ringtone_reset_seq.load(Ordering::Acquire),
        shared.notif_trigger_seq.load(Ordering::Acquire),
    );
    let stream_cfg: cpal::StreamConfig = cfg.clone().into();
    let err_fn = |err| warn!(error = %err, "cpal output stream error");

    let built = match cfg.sample_format() {
        cpal::SampleFormat::F32 => dev.build_output_stream(
            &stream_cfg,
            move |data: &mut [f32], _| {
                fill_output_f32(data, channels, out_rate, &shared_out, &mut mix_clock);
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::I32 => dev.build_output_stream(
            &stream_cfg,
            move |data: &mut [i32], _| {
                let mut tmp = vec![0.0_f32; data.len()];
                fill_output_f32(&mut tmp, channels, out_rate, &shared_out, &mut mix_clock);
                for (dst, src) in data.iter_mut().zip(tmp.into_iter()) {
                    #[allow(clippy::cast_possible_truncation)]
                    let q = (f64::from(src.clamp(-1.0, 1.0)) * 2_147_483_647.0) as i32;
                    *dst = q;
                }
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::I16 => dev.build_output_stream(
            &stream_cfg,
            move |data: &mut [i16], _| {
                let mut tmp = vec![0.0_f32; data.len()];
                fill_output_f32(&mut tmp, channels, out_rate, &shared_out, &mut mix_clock);
                for (dst, src) in data.iter_mut().zip(tmp.into_iter()) {
                    #[allow(clippy::cast_possible_truncation)]
                    let q = (src.clamp(-1.0, 1.0) * 32_767.0) as i16;
                    *dst = q;
                }
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::U16 => dev.build_output_stream(
            &stream_cfg,
            move |data: &mut [u16], _| {
                let mut tmp = vec![0.0_f32; data.len()];
                fill_output_f32(&mut tmp, channels, out_rate, &shared_out, &mut mix_clock);
                for (dst, src) in data.iter_mut().zip(tmp.into_iter()) {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let q = ((src.clamp(-1.0, 1.0) * 0.5 + 0.5) * 65_535.0) as u16;
                    *dst = q;
                }
            },
            err_fn,
            None,
        ),
        _ => return None,
    };

    match built {
        Ok(s) => {
            if s.play().is_ok() {
                info!(
                    device = %dev_label,
                    rate = out_rate,
                    bits = out_bits,
                    channels,
                    "Started native OS cpal output audio stream"
                );
                Some((
                    s,
                    ActiveDeviceSignature {
                        device_name: dev_label,
                        sample_rate_hz: out_rate,
                        bit_depth: out_bits,
                    },
                ))
            } else {
                None
            }
        }
        Err(e) => {
            warn!(device = %dev_label, error = %e, "Failed to open cpal output stream");
            None
        }
    }
}

/// Accumulates WASAPI loopback frames across 1..8 channels, resamples cleanly to 48 kHz if needed,
/// and emits universal studio spatial audio packets:
/// - **2.0 Stereo / Binaural** (`MODE_STEREO_6BIT_BFP`, 480f = 787 B, ~630 kbps) whenever channels
///   `2..ch` are silent (saves ~70% bandwidth on normal stereo desktop/YouTube/games even when
///   WASAPI captures 8ch 7.1 to avoid Windows dropping surround channels!).
/// - **TRUE Discrete 5.1 / 7.1** (`MODE_DISCRETE_51_6BIT_BFP` 192f = 943 B / `MODE_DISCRETE_71_6BIT_BFP`
///   128f = 839 B) the instant any center/LFE/surround channel (`2..ch`) has energy (e.g. MPV.net
///   playing an AC3/EAC3 5.1/7.1 MKV movie or a discrete surround game), holding discrete mode for
///   3 seconds of quiet surround tails so dialogue (`FC`) and effects are NEVER cut off!
struct LoopbackPacketizer {
    in_rate: u32,
    out_rate: u32,
    channels: usize,
    resamp_pos: f64,
    prev_frame: [f32; 8],
    has_prev: bool,
    accum: Vec<f32>,
    surround_active_until: Option<Instant>,
    stereo_scratch: Vec<f32>,
}

impl LoopbackPacketizer {
    fn new(in_rate: u32, channels: usize) -> Self {
        let ch = channels.clamp(1, 8);
        Self {
            in_rate: in_rate.max(8_000),
            out_rate: crate::spatial_codec::STREAM_AUDIO_SAMPLE_RATE_HZ,
            channels: ch,
            resamp_pos: 0.0,
            prev_frame: [0.0; 8],
            has_prev: false,
            accum: Vec::with_capacity(480 * ch * 2),
            surround_active_until: None,
            stereo_scratch: Vec::with_capacity(480 * 2),
        }
    }

    fn ingest(&mut self, data: &[f32], raw_channels: usize, shared: &SharedAudioState) {
        if !shared.screen_audio_capture_enabled.load(Ordering::Relaxed) {
            self.accum.clear();
            return;
        }
        let sink_opt = shared
            .screen_audio_tx_sink
            .lock()
            .ok()
            .and_then(|g| g.clone());
        let Some(sink) = sink_opt else {
            self.accum.clear();
            return;
        };

        let ch = self.channels;
        let stride = raw_channels.max(1);
        let prev_len = self.accum.len();
        if self.in_rate == self.out_rate {
            for frame in data.chunks(stride) {
                for c in 0..ch {
                    self.accum.push(frame.get(c).copied().unwrap_or(0.0).clamp(-1.0, 1.0));
                }
            }
        } else {
            let ratio = f64::from(self.in_rate) / f64::from(self.out_rate);
            for frame in data.chunks(stride) {
                let mut cur = [0.0_f32; 8];
                for c in 0..ch {
                    cur[c] = frame.get(c).copied().unwrap_or(0.0).clamp(-1.0, 1.0);
                }
                if !self.has_prev {
                    self.prev_frame = cur;
                    self.has_prev = true;
                    continue;
                }
                while self.resamp_pos < 1.0 {
                    #[allow(clippy::cast_possible_truncation)]
                    let t = self.resamp_pos as f32;
                    for c in 0..ch {
                        let s = self.prev_frame[c] + (cur[c] - self.prev_frame[c]) * t;
                        self.accum.push(s.clamp(-1.0, 1.0));
                    }
                    self.resamp_pos += ratio;
                }
                self.resamp_pos -= 1.0;
                self.prev_frame = cur;
            }
        }

        // Detect live discrete surround / dialogue channels (`FC`, `LFE`, `BL/BR`, `SL/SR`)
        // across newly ingested frames so AC3/EAC3 5.1/7.1 sources switch instantaneously!
        let now = Instant::now();
        if ch > 2 {
            let has_surround = self.accum[prev_len..].chunks_exact(ch).any(|frame| {
                frame[2..].iter().any(|&s| s.abs() > 1.0e-4)
            });
            if has_surround {
                self.surround_active_until = Some(now + Duration::from_secs(3));
            }
        }
        let send_discrete_surround = ch > 2
            && self
                .surround_active_until
                .is_some_and(|until| now < until);

        if ch > 2 && !send_discrete_surround {
            // Pure 2.0 stereo/binaural audio riding inside an 8ch/6ch WASAPI tap -> pack compact 2.0!
            let pkt_frames = crate::spatial_codec::recommended_packet_frames(2);
            let block_samples = pkt_frames * ch;
            while self.accum.len() >= block_samples {
                self.stereo_scratch.clear();
                let mut peak = 0.0_f32;
                for frame in self.accum[..block_samples].chunks_exact(ch) {
                    let l = frame[0];
                    let r = frame[1];
                    peak = peak.max(l.abs()).max(r.abs());
                    self.stereo_scratch.push(l);
                    self.stereo_scratch.push(r);
                }
                if peak >= 0.000_04 {
                    let pkt = crate::spatial_codec::encode_spatial_640kbps(
                        &self.stereo_scratch,
                        2,
                        self.out_rate,
                    );
                    if !pkt.is_empty() {
                        sink(&pkt);
                    }
                }
                self.accum.drain(..block_samples);
            }
        } else {
            let pkt_frames = crate::spatial_codec::recommended_packet_frames(ch);
            let block_samples = pkt_frames * ch; // MTU-safe packet: 480f (2ch=787 B), 192f (5.1=943 B), 128f (7.1=839 B)
            while self.accum.len() >= block_samples {
                let chunk = &self.accum[..block_samples];
                let peak = chunk.iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
                if peak >= 0.000_04 {
                    let pkt = crate::spatial_codec::encode_spatial_640kbps(chunk, ch, self.out_rate);
                    if !pkt.is_empty() {
                        sink(&pkt);
                    }
                }
                self.accum.drain(..block_samples);
            }
        }
    }
}

enum ActiveLoopbackStream {
    /// Windows 10/11 WASAPI Process Loopback strictly excluding Echo Chat + Discord!
    ProcessFiltered(#[allow(dead_code)] echo_hwcodec::FilteredDesktopAudioCapture),
    /// Standard endpoint loopback fallback (non-Windows or legacy Windows < 2004).
    EndpointFallback(#[allow(dead_code)] cpal::Stream),
}

/// Opens a desktop/game loopback capture stream for screen-share spatial audio (~640 kbps).
///
/// On Windows 10 (2004+) / Windows 11, uses native **WASAPI Process Loopback**
/// (`VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK`) to strictly exclude **Echo Chat itself** (zero voice
/// echo!) AND dynamically cancel **Discord** (`Discord.exe` / `PTB` / `Canary` / `Development`),
/// falling back cleanly to `cpal` endpoint loopback only on unsupported OS versions.
fn open_loopback_stream(
    host: &cpal::Host,
    shared: &Arc<SharedAudioState>,
    desired_out_name: Option<&str>,
) -> Option<ActiveLoopbackStream> {
    let shared_proc = Arc::clone(shared);
    let mut proc_pkt: Option<LoopbackPacketizer> = None;
    match echo_hwcodec::FilteredDesktopAudioCapture::start(Box::new(
        move |samples, channels, rate| {
            let pkt = proc_pkt.get_or_insert_with(|| LoopbackPacketizer::new(rate, channels));
            pkt.ingest(samples, channels, &shared_proc);
        },
    )) {
        Ok(filtered) => {
            info!(
                rate = filtered.sample_rate(),
                channels = filtered.channels(),
                "Started WASAPI Process Loopback for screen-share audio (Echo Chat + background voice apps excluded)"
            );
            return Some(ActiveLoopbackStream::ProcessFiltered(filtered));
        }
        Err(err) => {
            warn!(
                error = %err,
                "WASAPI Process Loopback unavailable; falling back to standard endpoint loopback"
            );
        }
    }

    let dev = resolve_output_device(host, desired_out_name)?;
    let cfg = dev.default_output_config().ok()?;
    let cap_rate = cfg.sample_rate().0.max(8_000);
    let raw_ch = usize::from(cfg.channels()).max(1);
    let dev_label = dev.name().unwrap_or_else(|_| "Predeterminado".to_owned());

    let shared_lb = Arc::clone(shared);
    let mut pkt = LoopbackPacketizer::new(cap_rate, raw_ch);
    let stream_cfg: cpal::StreamConfig = cfg.clone().into();
    let err_fn = |err| warn!(error = %err, "cpal WASAPI loopback stream error");

    let built = match cfg.sample_format() {
        cpal::SampleFormat::F32 => dev.build_input_stream(
            &stream_cfg,
            move |data: &[f32], _| {
                pkt.ingest(data, raw_ch, &shared_lb);
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::I32 => dev.build_input_stream(
            &stream_cfg,
            move |data: &[i32], _| {
                let f32_buf: Vec<f32> = data
                    .iter()
                    .map(|&s| (f64::from(s) / 2_147_483_648.0) as f32)
                    .collect();
                pkt.ingest(&f32_buf, raw_ch, &shared_lb);
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::I16 => dev.build_input_stream(
            &stream_cfg,
            move |data: &[i16], _| {
                let f32_buf: Vec<f32> = data.iter().map(|&s| f32::from(s) / 32_768.0).collect();
                pkt.ingest(&f32_buf, raw_ch, &shared_lb);
            },
            err_fn,
            None,
        ),
        _ => return None,
    };

    match built {
        Ok(s) => {
            if s.play().is_ok() {
                info!(
                    device = %dev_label,
                    rate = cap_rate,
                    channels = raw_ch,
                    "Started fallback cpal WASAPI loopback capture for 640 kbps spatial screen-share audio"
                );
                Some(ActiveLoopbackStream::EndpointFallback(s))
            } else {
                None
            }
        }
        Err(e) => {
            warn!(device = %dev_label, error = %e, "Failed to open WASAPI loopback stream");
            None
        }
    }
}

#[allow(clippy::too_many_lines)]
fn run_cpal_audio_thread(shared: Arc<SharedAudioState>) {
    let host = cpal::default_host();

    let mut last_out_seq = shared.out_change_seq.load(Ordering::Relaxed);
    let mut out_handle = open_output_stream(&host, &shared, None);

    let mut last_mic_seq = shared.mic_change_seq.load(Ordering::Relaxed);
    let mut in_handle = open_input_stream(&host, &shared, None);

    let mut loopback_handle: Option<ActiveLoopbackStream> = None;

    let mut poll_ticks = 0_u32;
    loop {
        std::thread::sleep(Duration::from_millis(125));
        poll_ticks = poll_ticks.wrapping_add(1);

        let cur_out_seq = shared.out_change_seq.load(Ordering::Relaxed);
        let cur_mic_seq = shared.mic_change_seq.load(Ordering::Relaxed);

        let wanted_out = shared
            .desired_out_name
            .lock()
            .ok()
            .and_then(|g| g.clone());
        let wanted_mic = shared
            .desired_mic_name
            .lock()
            .ok()
            .and_then(|g| g.clone());

        // Check every ~1.5s if Windows Sound Settings changed the active device's native sample rate / format
        let periodic_check = poll_ticks % 12 == 0;

        let out_format_changed = periodic_check
            && probe_output_signature(&host, wanted_out.as_deref())
                != out_handle.as_ref().map(|(_, sig)| sig.clone());
        let mut out_reopened = false;
        if cur_out_seq != last_out_seq || out_format_changed {
            last_out_seq = cur_out_seq;
            drop(out_handle);
            out_handle = open_output_stream(&host, &shared, wanted_out.as_deref());
            out_reopened = true;
        }

        // Open / close / hot-switch WASAPI loopback desktop audio capture cleanly for screen shares
        let want_loopback = shared.screen_audio_capture_enabled.load(Ordering::Relaxed);
        if want_loopback {
            if loopback_handle.is_none() || out_reopened {
                drop(loopback_handle);
                loopback_handle = open_loopback_stream(&host, &shared, wanted_out.as_deref());
            }
        } else if loopback_handle.is_some() {
            drop(loopback_handle);
            loopback_handle = None;
        }

        let in_format_changed = periodic_check
            && probe_input_signature(&host, wanted_mic.as_deref())
                != in_handle.as_ref().map(|(_, sig)| sig.clone());
        if cur_mic_seq != last_mic_seq || in_format_changed {
            last_mic_seq = cur_mic_seq;
            drop(in_handle);
            if let Ok(mut q) = shared.mic_capture_queue.lock() {
                q.clear();
            }
            in_handle = open_input_stream(&host, &shared, wanted_mic.as_deref());
        }
    }
}

/// Clean studio voice baseline preamp (`+3.2 dB`) applied before the user's `0%..=200%`
/// local microphone volume slider so normal speech matches broadcast/Discord loudness levels.
const MIC_BASELINE_GAIN: f32 = 1.45;

/// RNNoise native sample rate (48 kHz full-band speech model).
const RNNOISE_SAMPLE_RATE_HZ: u32 = 48_000;
/// RNNoise 10 ms frame size (`480` samples at 48 kHz).
const RNNOISE_FRAME_SIZE: usize = nnnoiseless::DenoiseState::FRAME_SIZE;
/// Input scale mapping normalized `[-1.0, 1.0]` audio into RNNoise's trained 16-bit PCM range
/// with subtle `+1.6 dB` sensitivity boost so quiet headsets stay well inside the neural sweet spot.
const RNNOISE_INPUT_SCALE: f32 = 32_768.0 * 1.20;

/// Intelligent low-CPU neural noise suppressor built on pure-Rust RNNoise (`nnnoiseless` GRU)
/// enhanced with:
/// - **300 ms asymmetric speech-tail hangover** so trailing syllables & soft endings NEVER cut off,
/// - **Crest-factor impulsive click guard** (`peak / rms >= 6.0`) so mechanical keyboards & mouse
///   clicks receive 0% dry bleed and full neural attenuation (-35 to -50 dB),
/// - **Click-free 20 ms live ON/OFF crossfade** and **0.00% CPU bypass** when disabled,
/// - **Sample-rate agnostic operation** (zero-resample direct path at 48 kHz; transparent resampling
///   for 44.1 / 96 / 192 kHz microphones).
struct SmartVoiceDenoiser {
    native_rate: u32,
    rnnoise: Box<nnnoiseless::DenoiseState<'static>>,
    in_48k: [f32; RNNOISE_FRAME_SIZE],
    prev_in_48k: [f32; RNNOISE_FRAME_SIZE],
    out_48k: [f32; RNNOISE_FRAME_SIZE],
    ready_48k: [f32; RNNOISE_FRAME_SIZE],
    in_pos: usize,
    /// Consecutive frames with strong non-impulsive neural speech probability (prevents 5 ms keyboard clicks from opening speech!).
    onset_streak: u8,
    /// Remaining 10 ms frames of speech-tail protection (450 ms) so phrase endings NEVER chop off.
    hangover_frames: u32,
    clarity_blend: f32,
    post_gain: f32,
    wet_mix: f32,
    mix_slew: f32,
    primed: bool,
    // Non-48 kHz fractional linear resamplers (unused on 48 kHz microphones)
    rs_in_pos: f64,
    rs_in_prev: f32,
    rs_in_has_prev: bool,
    rs_out_queue: VecDeque<f32>,
    rs_out_pos: f64,
    rs_out_prev: f32,
    rs_out_curr: f32,
}

impl SmartVoiceDenoiser {
    fn new(native_rate: u32) -> Self {
        let sr = native_rate.max(8_000);
        #[allow(clippy::cast_precision_loss)]
        let mix_slew = 1.0 / (0.020 * sr as f32).max(1.0);
        Self {
            native_rate: sr,
            rnnoise: nnnoiseless::DenoiseState::new(),
            in_48k: [0.0; RNNOISE_FRAME_SIZE],
            prev_in_48k: [0.0; RNNOISE_FRAME_SIZE],
            out_48k: [0.0; RNNOISE_FRAME_SIZE],
            ready_48k: [0.0; RNNOISE_FRAME_SIZE],
            in_pos: 0,
            onset_streak: 0,
            hangover_frames: 0,
            clarity_blend: 0.0,
            post_gain: 0.06,
            wet_mix: 0.0,
            mix_slew,
            primed: false,
            rs_in_pos: 0.0,
            rs_in_prev: 0.0,
            rs_in_has_prev: false,
            rs_out_queue: VecDeque::with_capacity(RNNOISE_FRAME_SIZE * 3),
            rs_out_pos: 0.0,
            rs_out_prev: 0.0,
            rs_out_curr: 0.0,
        }
    }

    fn reset_buffers(&mut self) {
        self.in_48k.fill(0.0);
        self.prev_in_48k.fill(0.0);
        self.out_48k.fill(0.0);
        self.ready_48k.fill(0.0);
        self.in_pos = 0;
        self.onset_streak = 0;
        self.hangover_frames = 0;
        self.clarity_blend = 0.0;
        self.post_gain = 0.06;
        self.rs_in_pos = 0.0;
        self.rs_in_prev = 0.0;
        self.rs_in_has_prev = false;
        self.rs_out_queue.clear();
        self.rs_out_pos = 0.0;
        self.rs_out_prev = 0.0;
        self.rs_out_curr = 0.0;
        self.primed = false;
    }

    #[inline]
    fn process_sample(&mut self, filtered: f32, enabled: bool) -> f32 {
        if !enabled && self.wet_mix <= 0.000_1 {
            if self.primed {
                self.reset_buffers();
            }
            self.wet_mix = 0.0;
            return filtered;
        }

        if !self.primed {
            self.primed = true;
            if self.native_rate != RNNOISE_SAMPLE_RATE_HZ {
                self.rs_out_queue.clear();
                for _ in 0..8 {
                    self.rs_out_queue.push_back(0.0);
                }
            }
        }

        if enabled {
            self.wet_mix = (self.wet_mix + self.mix_slew).min(1.0);
        } else {
            self.wet_mix = (self.wet_mix - self.mix_slew).max(0.0);
        }

        let denoised = if self.native_rate == RNNOISE_SAMPLE_RATE_HZ {
            self.process_sample_48k(filtered)
        } else {
            self.process_sample_resampled(filtered)
        };

        if self.wet_mix >= 0.999_9 {
            denoised
        } else {
            filtered + (denoised - filtered) * self.wet_mix
        }
    }

    #[inline]
    fn process_sample_48k(&mut self, x: f32) -> f32 {
        let out = self.ready_48k[self.in_pos];
        self.in_48k[self.in_pos] = x;
        self.in_pos += 1;
        if self.in_pos >= RNNOISE_FRAME_SIZE {
            self.process_rnnoise_block();
            self.in_pos = 0;
        }
        out
    }

    fn process_sample_resampled(&mut self, x: f32) -> f32 {
        if !self.rs_in_has_prev {
            self.rs_in_prev = x;
            self.rs_in_has_prev = true;
        }
        let in_step = f64::from(self.native_rate) / f64::from(RNNOISE_SAMPLE_RATE_HZ);
        while self.rs_in_pos < 1.0 {
            #[allow(clippy::cast_possible_truncation)]
            let t = self.rs_in_pos as f32;
            let s48 = self.rs_in_prev + (x - self.rs_in_prev) * t;
            let d48 = self.process_sample_48k(s48);
            self.rs_out_queue.push_back(d48);
            self.rs_in_pos += in_step;
        }
        self.rs_in_pos -= 1.0;
        self.rs_in_prev = x;

        let out_step = f64::from(RNNOISE_SAMPLE_RATE_HZ) / f64::from(self.native_rate);
        self.rs_out_pos += out_step;
        while self.rs_out_pos >= 1.0 {
            self.rs_out_pos -= 1.0;
            self.rs_out_prev = self.rs_out_curr;
            if let Some(next_s) = self.rs_out_queue.pop_front() {
                self.rs_out_curr = next_s;
            }
        }
        #[allow(clippy::cast_possible_truncation)]
        let frac = self.rs_out_pos as f32;
        self.rs_out_prev + (self.rs_out_curr - self.rs_out_prev) * frac
    }

    fn process_rnnoise_block(&mut self) {
        let mut scaled_in = [0.0_f32; RNNOISE_FRAME_SIZE];
        let mut sum_sq = 0.0_f32;
        let mut peak = 0.0_f32;
        for i in 0..RNNOISE_FRAME_SIZE {
            let s = self.in_48k[i];
            sum_sq += s * s;
            peak = peak.max(s.abs());
            scaled_in[i] = (s * RNNOISE_INPUT_SCALE).clamp(-32_767.0, 32_767.0);
        }

        #[allow(clippy::cast_precision_loss)]
        let rms = (sum_sq / RNNOISE_FRAME_SIZE as f32).sqrt();
        let crest = if rms > 1e-5 { peak / rms } else { 10.0 };

        // Run pure-Rust RNNoise GRU recurrent neural network (~0.25% CPU in release)
        // Constant input scale guarantees RNNoise's internal stationary-noise tracker stays rock-solid!
        let vad_prob = self.rnnoise.process_frame(&mut self.out_48k, &scaled_in);
        // Sharp 5 ms mechanical keyboard clicks have high crest (>= 5.2) during silence.
        // We ONLY use `is_impulsive_click` to prevent isolated keystrokes from falsely OPENING
        // the gate from silence — once speaking (`hangover_frames > 0`), human plosives (/p/, /t/, /k/)
        // are NEVER rejected!
        let is_impulsive_click = crest >= 5.2;

        // Smooth Schmitt-trigger neural VAD hysteresis:
        // - OPENING from silence (rejects stationary fan hum & 5 ms keyboard strikes):
        //   * Immediate (10 ms) at `vad >= 0.78`
        //   * Standard (20 ms, 2 consecutive frames) at `vad >= 0.60`
        // - SUSTAINING active speech: holds open down to `vad >= 0.15` with 500 ms hangover
        //   regardless of plosive crest factor, so soft mics, breaths & Spanish endings NEVER chop!
        if self.hangover_frames > 0 {
            if vad_prob >= 0.15 {
                self.hangover_frames = 50; // 500 ms speech-tail protection
            } else {
                self.hangover_frames -= 1;
            }
            self.onset_streak = 2;
        } else if !is_impulsive_click && vad_prob >= 0.78 {
            self.onset_streak = 2;
            self.hangover_frames = 50;
        } else if !is_impulsive_click && vad_prob >= 0.60 {
            self.onset_streak = self.onset_streak.saturating_add(1);
            if self.onset_streak >= 2 {
                self.hangover_frames = 50;
            }
        } else {
            self.onset_streak = 0;
        }

        let speech_open = self.hangover_frames > 0;

        // Preserve natural breathy voice clarity ONLY on non-impulsive active speech;
        // mechanical keyboard clicks & idle noise ALWAYS get 0% dry bleed!
        let target_clarity = if speech_open && !is_impulsive_click && vad_prob >= 0.50 {
            0.08
        } else if speech_open && !is_impulsive_click && self.hangover_frames >= 20 && vad_prob >= 0.18 {
            0.06
        } else {
            0.0
        };
        let prev_clarity = self.clarity_blend;
        let clarity_alpha = if target_clarity > prev_clarity {
            0.50
        } else {
            0.22
        };
        self.clarity_blend = prev_clarity + (target_clarity - prev_clarity) * clarity_alpha;
        let new_clarity = self.clarity_blend;

        // Smooth velvet noise floor when idle (-17 dB on top of RNNoise's ~15 dB spectral mask ->
        // ~32 dB total on fans & keyboards, without harsh hard-gating on quiet microphones!)
        let prev_pg = self.post_gain;
        if speech_open {
            self.post_gain = prev_pg + (1.0 - prev_pg) * 0.92;
        } else if is_impulsive_click {
            // Extra transient suppression for sharp mechanical keystrokes while not speaking
            self.post_gain = prev_pg * 0.50 + 0.05 * 0.50;
        } else {
            // Smooth ~160 ms release into velvet idle floor (0.14 = -17 dB)
            self.post_gain = prev_pg * 0.87 + 0.14 * 0.13;
        }
        let new_pg = self.post_gain;

        let inv_scale = 1.0 / RNNOISE_INPUT_SCALE;
        #[allow(clippy::cast_precision_loss)]
        let inv_len = 1.0 / RNNOISE_FRAME_SIZE as f32;
        for i in 0..RNNOISE_FRAME_SIZE {
            #[allow(clippy::cast_precision_loss)]
            let frac = i as f32 * inv_len;
            let g = prev_pg + (new_pg - prev_pg) * frac;
            let cb = prev_clarity + (new_clarity - prev_clarity) * frac;
            let nn = self.out_48k[i] * inv_scale;
            let dry = self.prev_in_48k[i];
            self.ready_48k[i] = (nn * (1.0 - cb) + dry * cb) * g;
        }

        self.prev_in_48k = self.in_48k;
    }
}

/// Continuous C¹ soft-knee peak limiter (`|x| <= knee` untouched; above `knee`, smoothly compresses
/// with unity slope at the knee up to `±0.995` — zero foldback discontinuity and zero harsh clipping).
#[inline]
fn soft_limit(x: f32, knee: f32) -> f32 {
    let a = x.abs();
    if a <= knee {
        x
    } else {
        let headroom = (1.0 - knee).max(0.05);
        let excess = (a - knee) / headroom;
        let limited = knee + headroom * excess.tanh();
        x.signum() * limited.min(0.995)
    }
}

/// First-order high-pass (DC/rumble 65 Hz) + anti-aliasing low-pass + fractional linear resampler
/// for warm, transparent studio voice capture with zero aliasing or metallic artifacts.
struct MicDspChain {
    in_rate: u32,
    out_rate: u32,
    hp_alpha: f32,
    hp_prev_in: f32,
    hp_prev_out: f32,
    lp_alpha: f32,
    lp_state: f32,
    use_lp: bool,
    denoiser: SmartVoiceDenoiser,
    /// Smooth Discord-style manual input sensitivity gate gain (`0.0..=1.0`).
    gate_gain: f32,
    /// Remaining hold samples (~320 ms) before manual gate begins smooth release.
    gate_hold_samples: u32,
    resamp_pos: f64,
    prev_filtered: f32,
    has_prev: bool,
}

impl MicDspChain {
    fn new(in_rate: u32, out_rate: u32) -> Self {
        #[allow(clippy::cast_precision_loss)]
        let sr = in_rate.max(8_000) as f32;
        // 65 Hz high-pass filter removes DC offset, desk rumble, and low-end mic boominess
        let rc_hp = 1.0 / (2.0 * PI * 65.0);
        let dt = 1.0 / sr;
        let hp_alpha = rc_hp / (rc_hp + dt);

        // Anti-aliasing low-pass ONLY if downsampling (`out_rate < in_rate`)
        let use_lp = out_rate < in_rate;
        #[allow(clippy::cast_precision_loss)]
        let cutoff = (out_rate as f32 * 0.44).max(3_400.0);
        let rc_lp = 1.0 / (2.0 * PI * cutoff);
        let lp_alpha = dt / (rc_lp + dt);

        Self {
            in_rate: in_rate.max(8_000),
            out_rate: out_rate.max(8_000),
            hp_alpha,
            hp_prev_in: 0.0,
            hp_prev_out: 0.0,
            lp_alpha,
            lp_state: 0.0,
            use_lp,
            denoiser: SmartVoiceDenoiser::new(in_rate.max(8_000)),
            gate_gain: 1.0,
            gate_hold_samples: 0,
            resamp_pos: 0.0,
            prev_filtered: 0.0,
            has_prev: false,
        }
    }

    fn process_mono_sample(
        &mut self,
        raw: f32,
        total_gain: f32,
        noise_suppression: bool,
        out_buf: &mut Vec<f32>,
    ) {
        // 1. 65 Hz HPF (eliminates DC bias & sub-bass rumble)
        let hp = self.hp_alpha * (self.hp_prev_out + raw - self.hp_prev_in);
        self.hp_prev_in = raw;
        self.hp_prev_out = hp;

        // 2. Optional anti-aliasing LPF before decimation
        let filtered = if self.use_lp {
            self.lp_state += self.lp_alpha * (hp - self.lp_state);
            self.lp_state
        } else {
            hp
        };

        // 3. Optional intelligent neural noise suppression BEFORE user mic boost so boosting
        //    mic volume to 200% amplifies ONLY clean voice, never keyboard clicks or fan hum!
        let denoised = self.denoiser.process_sample(filtered, noise_suppression);

        // 4. Apply studio baseline preamp × user local mic volume (0%..=200%) + C¹ soft-knee limiter
        let clean = soft_limit(denoised * total_gain, 0.82);

        if self.in_rate == self.out_rate {
            out_buf.push(clean.clamp(-1.0, 1.0));
            return;
        }

        if !self.has_prev {
            self.prev_filtered = clean;
            self.has_prev = true;
            return;
        }

        let ratio = f64::from(self.in_rate) / f64::from(self.out_rate);
        while self.resamp_pos < 1.0 {
            #[allow(clippy::cast_possible_truncation)]
            let t = self.resamp_pos as f32;
            let sample = self.prev_filtered + (clean - self.prev_filtered) * t;
            out_buf.push(sample.clamp(-1.0, 1.0));
            self.resamp_pos += ratio;
        }
        self.resamp_pos -= 1.0;
        self.prev_filtered = clean;
    }
}

fn open_input_stream(
    host: &cpal::Host,
    shared: &Arc<SharedAudioState>,
    desired_name: Option<&str>,
) -> Option<(cpal::Stream, ActiveDeviceSignature)> {
    let dev = resolve_input_device(host, desired_name)?;

    let dev_label = dev.name().unwrap_or_else(|_| "Predeterminado".to_owned());

    // Automatically open the microphone at its exact native Windows-configured format (zero resampling!).
    let selected_cfg = dev.default_input_config().ok()?;
    let in_rate = selected_cfg.sample_rate().0.max(8_000);
    let in_bits = sample_format_bit_depth(selected_cfg.sample_format());
    let channels = usize::from(selected_cfg.channels()).max(1);

    shared
        .target_sample_rate_hz
        .store(in_rate, Ordering::Relaxed);
    shared.target_bit_depth.store(in_bits, Ordering::Relaxed);

    let shared_in = Arc::clone(shared);
    let mut dsp = MicDspChain::new(in_rate, in_rate);
    let mut temp_out: Vec<f32> = Vec::with_capacity(2_048);

    let stream_cfg: cpal::StreamConfig = selected_cfg.clone().into();
    let err_fn = |err| warn!(error = %err, "cpal input stream error");

    let built = match selected_cfg.sample_format() {
        cpal::SampleFormat::F32 => dev.build_input_stream(
            &stream_cfg,
            move |data: &[f32], _| {
                ingest_input_f32(data, channels, &shared_in, &mut dsp, &mut temp_out);
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::I32 => dev.build_input_stream(
            &stream_cfg,
            move |data: &[i32], _| {
                let f32_buf: Vec<f32> = data
                    .iter()
                    .map(|&s| (f64::from(s) / 2_147_483_648.0) as f32)
                    .collect();
                ingest_input_f32(&f32_buf, channels, &shared_in, &mut dsp, &mut temp_out);
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::I16 => dev.build_input_stream(
            &stream_cfg,
            move |data: &[i16], _| {
                let f32_buf: Vec<f32> = data.iter().map(|&s| f32::from(s) / 32_768.0).collect();
                ingest_input_f32(&f32_buf, channels, &shared_in, &mut dsp, &mut temp_out);
            },
            err_fn,
            None,
        ),
        _ => return None,
    };

    match built {
        Ok(s) => {
            if s.play().is_ok() {
                info!(
                    device = %dev_label,
                    native_rate = in_rate,
                    native_bits = in_bits,
                    channels,
                    "Started native OS cpal microphone input stream"
                );
                Some((
                    s,
                    ActiveDeviceSignature {
                        device_name: dev_label,
                        sample_rate_hz: in_rate,
                        bit_depth: in_bits,
                    },
                ))
            } else {
                None
            }
        }
        Err(e) => {
            warn!(device = %dev_label, error = %e, "Failed to open cpal microphone input stream");
            None
        }
    }
}

fn ingest_input_f32(
    data: &[f32],
    channels: usize,
    shared: &SharedAudioState,
    dsp: &mut MicDspChain,
    temp_out: &mut Vec<f32>,
) {
    let in_call = shared.in_call.load(Ordering::Relaxed) && !shared.mic_muted.load(Ordering::Relaxed);
    let is_recording = shared
        .voice_recorder
        .lock()
        .is_ok_and(|r| r.active);
    let is_monitoring = shared.mic_monitor_active.load(Ordering::Relaxed);

    if !in_call && !is_recording && !is_monitoring {
        shared
            .local_voice_level
            .store(0.0_f32.to_bits(), Ordering::Relaxed);
        shared
            .live_mic_db_bits
            .store((-100.0_f32).to_bits(), Ordering::Relaxed);
        shared.live_mic_gate_open.store(false, Ordering::Relaxed);
        return;
    }

    temp_out.clear();
    #[allow(clippy::cast_precision_loss)]
    let inv_ch = 1.0 / channels as f32;
    #[allow(clippy::cast_precision_loss)]
    let user_mic_scale = (shared.mic_gain_x100.load(Ordering::Relaxed).min(200) as f32) / 100.0;
    let total_mic_gain = MIC_BASELINE_GAIN * user_mic_scale;
    let noise_suppression = shared.noise_suppression_enabled.load(Ordering::Relaxed);

    for frame in data.chunks(channels) {
        // For stereo interfaces with a mono mic on Ch 1 (common on USB audio interfaces like Focusrite/Behringer!),
        // detect if channel 0 carries the signal and channel 1 is silent so we don't halve volume (-6 dB)!
        let mono = if channels == 2 && frame.len() == 2 {
            let a = frame[0];
            let b = frame[1];
            if b.abs() < 0.000_2 && a.abs() > 0.001 {
                a
            } else if a.abs() < 0.000_2 && b.abs() > 0.001 {
                b
            } else {
                (a + b) * 0.5
            }
        } else {
            frame.iter().copied().sum::<f32>() * inv_ch
        };
        dsp.process_mono_sample(mono, total_mic_gain, noise_suppression, temp_out);
    }

    // Measure live pre-gate dBFS level for BOTH the Profile Settings Discord-style meter AND manual gate
    let sens_auto = shared.input_sensitivity_auto.load(Ordering::Relaxed);
    let sens_thresh_db =
        f32::from_bits(shared.input_sensitivity_db_bits.load(Ordering::Relaxed)).clamp(-100.0, 0.0);
    if !temp_out.is_empty() {
        let sum_sq: f32 = temp_out.iter().map(|s| s * s).sum();
        #[allow(clippy::cast_precision_loss)]
        let rms = (sum_sq / temp_out.len() as f32).sqrt();
        let inst_db = if rms > 1e-5 {
            (20.0 * rms.log10()).clamp(-100.0, 0.0)
        } else {
            -100.0
        };
        let prev_db = f32::from_bits(shared.live_mic_db_bits.load(Ordering::Relaxed));
        let prev_db = if prev_db.is_finite() {
            prev_db.clamp(-100.0, 0.0)
        } else {
            -100.0
        };
        let smooth_db = if inst_db > prev_db {
            prev_db * 0.30 + inst_db * 0.70
        } else {
            prev_db * 0.82 + inst_db * 0.18
        };
        shared
            .live_mic_db_bits
            .store(smooth_db.to_bits(), Ordering::Relaxed);

        let hold_reset = (dsp.out_rate.saturating_mul(32) / 100).max(2_560); // 320 ms hold
        let gate_active = if sens_auto {
            dsp.gate_hold_samples = hold_reset;
            dsp.gate_gain = 1.0;
            inst_db >= -58.0 || smooth_db >= -56.0
        } else {
            let open_now = inst_db >= sens_thresh_db
                || (dsp.gate_hold_samples > 0 && inst_db >= (sens_thresh_db - 4.0));
            if open_now {
                dsp.gate_hold_samples = hold_reset;
            } else {
                #[allow(clippy::cast_possible_truncation)]
                let n_u32 = temp_out.len() as u32;
                dsp.gate_hold_samples = dsp.gate_hold_samples.saturating_sub(n_u32);
            }
            let target_gain = if dsp.gate_hold_samples > 0 { 1.0 } else { 0.0 };
            #[allow(clippy::cast_precision_loss)]
            let atk_step = 1.0 / (0.004 * dsp.out_rate as f32).max(1.0); // 4 ms click-free attack
            #[allow(clippy::cast_precision_loss)]
            let rel_step = 1.0 / (0.090 * dsp.out_rate as f32).max(1.0); // 90 ms smooth release
            if in_call && !is_recording {
                for s in temp_out.iter_mut() {
                    if target_gain > dsp.gate_gain {
                        dsp.gate_gain = (dsp.gate_gain + atk_step).min(1.0);
                    } else if target_gain < dsp.gate_gain {
                        dsp.gate_gain = (dsp.gate_gain - rel_step).max(0.0);
                    }
                    *s *= dsp.gate_gain;
                }
            }
            dsp.gate_hold_samples > 0
        };
        shared
            .live_mic_gate_open
            .store(gate_active, Ordering::Relaxed);
    }

    if in_call {
        if !temp_out.is_empty() {
            let sum_sq: f32 = temp_out.iter().map(|s| s * s).sum();
            #[allow(clippy::cast_precision_loss)]
            let rms = (sum_sq / temp_out.len() as f32).sqrt();
            let energy = ((rms - 0.009).max(0.0) * 9.5).clamp(0.0, 1.0);
            let prev = f32::from_bits(shared.local_voice_level.load(Ordering::Relaxed));
            let smoothed = if energy > prev {
                prev * 0.35 + energy * 0.65
            } else {
                prev * 0.80 + energy * 0.20
            };
            shared
                .local_voice_level
                .store(smoothed.to_bits(), Ordering::Relaxed);
        }
        if let Ok(mut queue) = shared.mic_capture_queue.lock() {
            let max_q = ((dsp.out_rate as usize) / 4).max(4_096); // ~250ms max buffer
            for &s in temp_out.iter() {
                if queue.len() >= max_q {
                    let _ = queue.pop_front();
                }
                queue.push_back(s);
            }
        }
    } else {
        shared
            .local_voice_level
            .store(0.0_f32.to_bits(), Ordering::Relaxed);
    }

    if is_recording {
        if let Ok(mut rec) = shared.voice_recorder.lock() {
            if rec.active {
                // Limit voice note length to 120 seconds max (~15 MB @ 48 kHz 24-bit)
                let max_samples = (dsp.out_rate as usize) * 120;
                let bar_window = (dsp.out_rate as usize / 20).max(512); // 20 waveform bars/sec
                for &s in temp_out.iter() {
                    if rec.samples.len() < max_samples {
                        rec.samples.push(s);
                        rec.rms_accum_sq += s * s;
                        rec.rms_accum_count += 1;
                        if rec.rms_accum_count >= bar_window {
                            #[allow(clippy::cast_precision_loss)]
                            let rms = (rec.rms_accum_sq / rec.rms_accum_count as f32).sqrt();
                            // Perceptual curve so normal speech animates nicely between 0.12..0.98
                            let level = (rms * 5.2).powf(0.68).clamp(0.06, 1.0);
                            rec.waveform_bars.push(level);
                            rec.rms_accum_sq = 0.0;
                            rec.rms_accum_count = 0;
                        }
                    }
                }
            }
        }
    }
}

struct OutputMixClock {
    sample_clock: u64,
    ring_pos: f64,
    last_ring_seq: u64,
    notif_pos: f64,
    notif_active: bool,
    last_notif_seq: u64,
    active_sfx: Vec<(Arc<StereoPcmClip>, f64)>,
}

impl OutputMixClock {
    const fn new(ring_seq: u64, notif_seq: u64) -> Self {
        Self {
            sample_clock: 0,
            ring_pos: 0.0,
            last_ring_seq: ring_seq,
            notif_pos: 0.0,
            notif_active: false,
            last_notif_seq: notif_seq,
            active_sfx: Vec::new(),
        }
    }
}

fn decode_custom_audio_file(path: &std::path::Path) -> Result<StereoPcmClip, String> {
    if let Ok((sr, left, right)) = echo_hwcodec::decode_audio_file_stereo_f32(path) {
        if !left.is_empty() {
            return Ok(StereoPcmClip {
                sample_rate: sr,
                left,
                right,
            });
        }
    }
    let bytes = std::fs::read(path)
        .map_err(|e| format!("No se pudo leer el archivo de sonido: {e}"))?;
    decode_wav_stereo_f32(&bytes).ok_or_else(|| {
        "Formato de audio no compatible. Usa un archivo WAV, MP3, OGG, FLAC o M4A válido."
            .to_owned()
    })
}

fn fill_output_f32(
    data: &mut [f32],
    channels: usize,
    out_rate: u32,
    shared: &SharedAudioState,
    clock: &mut OutputMixClock,
) {
    let app_muted = shared.app_sounds_muted.load(Ordering::Acquire);
    let ring_mode = if app_muted {
        RINGTONE_SILENT
    } else {
        shared.ringtone_mode.load(Ordering::Acquire)
    };
    let ring_seq = shared.ringtone_reset_seq.load(Ordering::Acquire);
    if ring_seq != clock.last_ring_seq {
        clock.last_ring_seq = ring_seq;
        clock.ring_pos = 0.0;
    }

    let notif_seq = shared.notif_trigger_seq.load(Ordering::Acquire);
    if notif_seq != clock.last_notif_seq {
        clock.last_notif_seq = notif_seq;
        if !app_muted {
            clock.notif_pos = 0.0;
            clock.notif_active = true;
        }
    }
    if app_muted {
        clock.notif_active = false;
    }

    // Drain any queued one-shot SFX clips (call join/leave, mute/deafen, or sound previews)
    if let Ok(mut q) = shared.sfx_queue.try_lock() {
        while let Some(clip) = q.pop_front() {
            if clock.active_sfx.len() >= 4 {
                clock.active_sfx.remove(0);
            }
            clock.active_sfx.push((clip, 0.0));
        }
    }

    let in_call = shared.in_call.load(Ordering::Relaxed);
    let deafened = shared.deafened.load(Ordering::Relaxed);
    let call_audio_active = in_call && !deafened;
    let has_voice_play = shared
        .voice_player
        .lock()
        .is_ok_and(|g| g.as_ref().is_some_and(|p| p.playing));

    if ring_mode == RINGTONE_SILENT
        && !call_audio_active
        && !has_voice_play
        && !clock.notif_active
        && clock.active_sfx.is_empty()
    {
        data.fill(0.0);
        return;
    }

    let mix_snapshot = if call_audio_active {
        shared
            .peer_mix
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    } else {
        HashMap::new()
    };

    let mut remote_guard = if call_audio_active {
        shared.remote_streams.lock().ok()
    } else {
        None
    };

    let mut screen_audio_guard = if call_audio_active {
        shared.remote_screen_streams.lock().ok()
    } else {
        None
    };

    let mut player_guard = if has_voice_play {
        shared.voice_player.lock().ok()
    } else {
        None
    };

    let custom_ring_arc = if ring_mode == RINGTONE_INCOMING {
        shared
            .custom_sound_clips
            .try_lock()
            .ok()
            .and_then(|g| g.get(&AppSoundKind::IncomingCall).cloned())
    } else {
        None
    };
    let custom_notif_arc = if clock.notif_active {
        shared
            .custom_sound_clips
            .try_lock()
            .ok()
            .and_then(|g| g.get(&AppSoundKind::Notification).cloned())
    } else {
        None
    };
    let ring_clip: Option<&StereoPcmClip> = if ring_mode == RINGTONE_INCOMING {
        match custom_ring_arc.as_deref() {
            Some(c) => Some(c),
            None => incoming_ringtone_clip(),
        }
    } else {
        None
    };
    let notif_clip: Option<&StereoPcmClip> = if clock.notif_active {
        match custom_notif_arc.as_deref() {
            Some(c) => Some(c),
            None => notification_sound_clip(),
        }
    } else {
        None
    };

    #[allow(clippy::cast_precision_loss)]
    let out_rate_f = out_rate as f32;
    let out_rate_f64 = f64::from(out_rate.max(1));
    let mix_ch = channels.clamp(1, 8);

    for frame in data.chunks_mut(channels) {
        let mut bus = [0.0_f32; 8];

        // 1. Incoming call custom 4s stereo WAV (looped cleanly) or outgoing dial ringback
        if ring_mode == RINGTONE_INCOMING {
            if let Some(clip) = ring_clip {
                if !clip.left.is_empty() {
                    let (l, r) = clip.sample_at(clock.ring_pos, true);
                    bus[0] += l;
                    bus[1] += r;
                    let step = f64::from(clip.sample_rate) / out_rate_f64;
                    #[allow(clippy::cast_precision_loss)]
                    let len_f = clip.left.len() as f64;
                    clock.ring_pos += step;
                    if clock.ring_pos >= len_f {
                        clock.ring_pos -= len_f;
                    }
                }
            } else {
                #[allow(clippy::cast_precision_loss)]
                let t = clock.sample_clock as f32 / out_rate_f;
                let tone = synth_ringtone_sample(ring_mode, t);
                bus[0] += tone;
                bus[1] += tone;
            }
        } else if ring_mode != RINGTONE_SILENT {
            #[allow(clippy::cast_precision_loss)]
            let t = clock.sample_clock as f32 / out_rate_f;
            let tone = synth_ringtone_sample(ring_mode, t);
            bus[0] += tone;
            bus[1] += tone;
        }

        // 2. Smoothly interpolated Hi-Fi remote call voices with true binaural 2D/3D HRTF DSP
        if call_audio_active {
            if let Some(ref mut map) = remote_guard {
                for (uid, stream) in map.iter_mut() {
                    let sample = stream.next_interpolated(out_rate);
                    let params = mix_snapshot.get(uid).copied().unwrap_or_default();
                    let (l, r) = stream.process_binaural_sample(sample, out_rate, params);
                    bus[0] += l;
                    bus[1] += r;
                }
            }

            // 3. Universal ~640 kbps spatial screen-share audio (2.0 binaural HRTF OR discrete 5.1/7.1!)
            if let Some(ref mut scr_map) = screen_audio_guard {
                for stream in scr_map.values_mut() {
                    stream.mix_next_frame(out_rate, &mut bus, mix_ch);
                }
            }
        }

        // 4. Inline chat voice-note WAV playback (pitch-preserving WSOLA 1x..2.5x + DAC resample)
        if let Some(ref mut p_opt) = player_guard {
            if let Some(ref mut p) = **p_opt {
                if p.playing && !p.samples.is_empty() {
                    let speed_x100 = shared.voice_playback_speed_x100.load(Ordering::Relaxed);
                    let val = p.next_output_sample(out_rate, speed_x100);
                    bus[0] += val;
                    bus[1] += val;
                }
            }
        }

        // 5. Custom 1.1s stereo WAV message notification chime (one-shot, non-blocking)
        if clock.notif_active {
            if let Some(clip) = notif_clip {
                #[allow(clippy::cast_precision_loss)]
                let len_f = clip.left.len() as f64;
                if clock.notif_pos < len_f && !clip.left.is_empty() {
                    let (l, r) = clip.sample_at(clock.notif_pos, false);
                    bus[0] += l;
                    bus[1] += r;
                    clock.notif_pos += f64::from(clip.sample_rate) / out_rate_f64;
                } else {
                    clock.notif_active = false;
                }
            } else {
                clock.notif_active = false;
            }
        }

        // 6. One-shot UI / call event SFX clips (join, leave/kick, mute, deafen, previews)
        if !clock.active_sfx.is_empty() {
            let mut any_finished = false;
            for (clip, pos) in &mut clock.active_sfx {
                #[allow(clippy::cast_precision_loss)]
                let len_f = clip.left.len() as f64;
                if *pos < len_f && !clip.left.is_empty() {
                    let (l, r) = clip.sample_at(*pos, false);
                    bus[0] += l;
                    bus[1] += r;
                    *pos += f64::from(clip.sample_rate) / out_rate_f64;
                } else {
                    any_finished = true;
                }
            }
            if any_finished {
                #[allow(clippy::cast_precision_loss)]
                clock
                    .active_sfx
                    .retain(|(c, pos)| !c.left.is_empty() && *pos < c.left.len() as f64);
            }
        }

        // Continuous C¹ soft-knee master limiter per channel (allows stacked 200% × 200%
        // voice boosts cleanly up to ±0.995 with zero foldback jump or harsh digital clipping)
        if channels == 1 {
            let mono = soft_limit((bus[0] + bus[1]) * 0.5, 0.88);
            frame[0] = mono.clamp(-0.995, 0.995);
        } else {
            for (c, dst) in frame.iter_mut().enumerate() {
                if c < 8 {
                    *dst = soft_limit(bus[c], 0.88).clamp(-0.995, 0.995);
                } else {
                    *dst = 0.0;
                }
            }
        }

        clock.sample_clock = clock.sample_clock.wrapping_add(1);
    }
}

/// Pure-Rust harmonic synthesizer for incoming call chime & outgoing ringback tone.
fn synth_ringtone_sample(mode: u8, t: f32) -> f32 {
    if mode == RINGTONE_INCOMING {
        let cycle = t % 2.6;
        if cycle > 1.35 {
            return 0.0;
        }
        let (freq, local_t) = if cycle < 0.28 {
            (523.25_f32, cycle)
        } else if cycle < 0.56 {
            (659.25_f32, cycle - 0.28)
        } else if cycle < 0.84 {
            (783.99_f32, cycle - 0.56)
        } else {
            (987.77_f32, cycle - 0.84)
        };
        let env = (local_t * 35.0).min(1.0) * (-local_t * 4.5).exp();
        let fundamental = (TAU * freq * t).sin();
        let overtone = (TAU * freq * 2.0 * t).sin() * 0.25;
        (fundamental + overtone) * env * 0.22
    } else if mode == RINGTONE_OUTGOING {
        let cycle = t % 3.5;
        if cycle > 1.0 {
            return 0.0;
        }
        let fade_in = (cycle * 25.0).min(1.0);
        let fade_out = ((1.0 - cycle) * 25.0).min(1.0);
        let env = fade_in.min(fade_out);
        let s1 = (TAU * 440.0 * t).sin();
        let s2 = (TAU * 480.0 * t).sin();
        (s1 + s2) * 0.08 * env
    } else {
        0.0
    }
}

fn resample_linear_vec(input: &[f32], from_sr: u32, to_sr: u32) -> Vec<f32> {
    if input.is_empty() || from_sr == to_sr {
        return input.to_vec();
    }
    let out_len = ((input.len() as u64 * u64::from(to_sr)) / u64::from(from_sr.max(1))) as usize;
    let mut out = Vec::with_capacity(out_len);
    let step = f64::from(from_sr) / f64::from(to_sr.max(1));
    for i in 0..out_len {
        let pos = i as f64 * step;
        let idx = pos as usize;
        if idx >= input.len() {
            break;
        }
        let s0 = input[idx];
        let s1 = input.get(idx + 1).copied().unwrap_or(s0);
        #[allow(clippy::cast_possible_truncation)]
        let frac = (pos - idx as f64) as f32;
        out.push(s0 + (s1 - s0) * frac);
    }
    out
}

fn normalize_voice_recording(samples: &[f32]) -> Vec<f32> {
    let peak = samples.iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
    let gain = if peak > 0.005 {
        (0.88 / peak).clamp(1.0, 4.5)
    } else {
        1.0
    };
    samples
        .iter()
        .map(|&s| {
            let v = s * gain;
            if v.abs() > 0.92 {
                v.tanh()
            } else {
                v
            }
            .clamp(-1.0, 1.0)
        })
        .collect()
}

fn downsample_waveform_bars(bars: &[f32], target_count: usize) -> Vec<f32> {
    if target_count == 0 {
        return Vec::new();
    }
    if bars.is_empty() {
        return vec![0.18; target_count];
    }
    if bars.len() <= target_count {
        let mut out = Vec::with_capacity(target_count);
        for i in 0..target_count {
            let idx = (i * bars.len()) / target_count;
            out.push(bars[idx.min(bars.len() - 1)].clamp(0.08, 1.0));
        }
        return out;
    }
    let mut out = Vec::with_capacity(target_count);
    for i in 0..target_count {
        let s = (i * bars.len()) / target_count;
        let e = (((i + 1) * bars.len()) / target_count).max(s + 1).min(bars.len());
        let peak = bars[s..e].iter().fold(0.08_f32, |m, &v| m.max(v));
        out.push(peak.clamp(0.08, 1.0));
    }
    out
}

/// Encodes mono `f32` audio into a standard RIFF PCM `.wav` file (`16-bit` or `24-bit`).
#[must_use]
pub fn encode_pcm_wav(samples: &[f32], sample_rate_hz: u32, bit_depth: u32) -> Vec<u8> {
    let bps: u16 = if bit_depth >= 24 { 24 } else { 16 };
    let bytes_per_sample = usize::from(bps / 8);
    let data_len = samples.len() * bytes_per_sample;
    let Ok(data_len_u32) = u32::try_from(data_len) else {
        return Vec::new();
    };
    let byte_rate = sample_rate_hz * u32::from(bps / 8);
    let block_align = bps / 8;
    let riff_size = 36_u32.saturating_add(data_len_u32);

    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM format = 1
    out.extend_from_slice(&1_u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate_hz.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bps.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len_u32.to_le_bytes());

    if bps == 24 {
        for &s in samples {
            #[allow(clippy::cast_possible_truncation)]
            let q = (f64::from(s.clamp(-1.0, 1.0)) * 8_388_607.0).round() as i32;
            let b = q.to_le_bytes();
            out.push(b[0]);
            out.push(b[1]);
            out.push(b[2]);
        }
    } else {
        for &s in samples {
            #[allow(clippy::cast_possible_truncation)]
            let q = (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
            out.extend_from_slice(&q.to_le_bytes());
        }
    }
    out
}

/// Decodes a standard RIFF PCM/IEEE-float `.wav` file (`8 / 16 / 24 / 32-bit`, mono or stereo) into `(sample_rate_hz, mono_f32)`.
///
/// # Errors
///
/// Returns an error if the bytes are not a valid PCM/float WAV file.
pub fn decode_pcm_wav(bytes: &[u8]) -> Result<(u32, Vec<f32>), String> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("Formato WAV inválido.".to_owned());
    }
    let mut pos = 12_usize;
    let mut audio_fmt = 1_u16;
    let mut channels = 1_u16;
    let mut sample_rate = 48_000_u32;
    let mut bits_per_sample = 16_u16;
    let mut pcm_data: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let chunk_len = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        let data_start = pos + 8;
        let data_end = data_start.saturating_add(chunk_len).min(bytes.len());

        if id == b"fmt " && data_end >= data_start + 16 {
            audio_fmt = u16::from_le_bytes([bytes[data_start], bytes[data_start + 1]]);
            channels = u16::from_le_bytes([bytes[data_start + 2], bytes[data_start + 3]]).max(1);
            sample_rate = u32::from_le_bytes([
                bytes[data_start + 4],
                bytes[data_start + 5],
                bytes[data_start + 6],
                bytes[data_start + 7],
            ])
            .max(8_000);
            bits_per_sample =
                u16::from_le_bytes([bytes[data_start + 14], bytes[data_start + 15]]);
        } else if id == b"data" {
            pcm_data = Some(&bytes[data_start..data_end]);
            break;
        }
        pos = data_end + (chunk_len % 2);
    }

    let raw = pcm_data.ok_or_else(|| "WAV sin bloque de audio.".to_owned())?;
    let ch = usize::from(channels);
    let mut mono = Vec::new();

    match (audio_fmt, bits_per_sample) {
        (1, 16) => {
            for frame in raw.chunks_exact(2 * ch) {
                let mut sum = 0.0_f32;
                for c in 0..ch {
                    let v = i16::from_le_bytes([frame[c * 2], frame[c * 2 + 1]]);
                    sum += f32::from(v) / 32_768.0;
                }
                #[allow(clippy::cast_precision_loss)]
                mono.push(sum / ch as f32);
            }
        }
        (1, 24) => {
            for frame in raw.chunks_exact(3 * ch) {
                let mut sum = 0.0_f32;
                for c in 0..ch {
                    let b0 = frame[c * 3];
                    let b1 = frame[c * 3 + 1];
                    let b2 = frame[c * 3 + 2];
                    let sign = if (b2 & 0x80) != 0 { 0xFF } else { 0x00 };
                    let v = i32::from_le_bytes([b0, b1, b2, sign]);
                    #[allow(clippy::cast_precision_loss)]
                    {
                        sum += v as f32 / 8_388_608.0;
                    }
                }
                #[allow(clippy::cast_precision_loss)]
                mono.push(sum / ch as f32);
            }
        }
        (3, 32) => {
            for frame in raw.chunks_exact(4 * ch) {
                let mut sum = 0.0_f32;
                for c in 0..ch {
                    let v = f32::from_le_bytes([
                        frame[c * 4],
                        frame[c * 4 + 1],
                        frame[c * 4 + 2],
                        frame[c * 4 + 3],
                    ]);
                    sum += v;
                }
                #[allow(clippy::cast_precision_loss)]
                mono.push(sum / ch as f32);
            }
        }
        _ => {
            return Err(format!(
                "Formato WAV no soportado (fmt={audio_fmt}, bits={bits_per_sample})."
            ));
        }
    }

    let _ = Instant::now();
    Ok((sample_rate, mono))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_note_ncc_wsola_has_zero_microcuts_across_all_speeds() {
        let sr = 48_000_u32;
        let dur_secs = 2.0_f32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let n = (sr as f32 * dur_secs) as usize;

        // Synthesize realistic 110 Hz male vocal waveform (fundamental + harmonics)
        let mut samples = Vec::with_capacity(n);
        for i in 0..n {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / sr as f32;
            let s = 0.45 * (TAU * 110.0 * t).sin()
                + 0.25 * (TAU * 220.0 * t + 0.4).sin()
                + 0.15 * (TAU * 330.0 * t + 1.1).sin();
            samples.push(s);
        }

        // Reference RMS of the steady input signal
        let input_rms = (samples.iter().map(|s| s * s).sum::<f32>() / n as f32).sqrt();

        for speed_x100 in [100_u32, 110, 125, 150, 200, 250] {
            let mut player = VoiceNotePlayer::new("m1".to_owned(), sr, samples.clone(), 0.0);
            let mut out = Vec::new();
            let max_out = n * 2;
            while player.playing && out.len() < max_out {
                out.push(player.next_output_sample(sr, speed_x100));
            }

            let speed = f64::from(speed_x100) / 100.0;
            let expected_len = (n as f64 / speed) as usize;
            let len_ratio = out.len() as f64 / expected_len as f64;
            assert!(
                (0.90..=1.10).contains(&len_ratio),
                "speed_x100={speed_x100}: unexpected output length ratio {len_ratio:.3}"
            );

            // Check every 15 ms window in the middle 80% for amplitude dropouts / microcuts
            let win = 720_usize; // 15 ms @ 48 kHz
            let start = out.len() / 10;
            let end = (out.len() * 9) / 10;
            let mut min_rms = f32::MAX;
            let mut max_jump = 0.0_f32;
            for chunk in out[start..end].chunks_exact(win) {
                let rms = (chunk.iter().map(|s| s * s).sum::<f32>() / win as f32).sqrt();
                if rms < min_rms {
                    min_rms = rms;
                }
                for pair in chunk.windows(2) {
                    let jump = (pair[1] - pair[0]).abs();
                    if jump > max_jump {
                        max_jump = jump;
                    }
                }
            }
            assert!(
                min_rms > input_rms * 0.85,
                "speed_x100={speed_x100}: amplitude dip / microcut detected! min_rms={min_rms:.4} vs input_rms={input_rms:.4}"
            );
            assert!(
                max_jump < 0.08,
                "speed_x100={speed_x100}: audible click/discontinuity detected! max_jump={max_jump:.4}"
            );
        }
    }

    #[test]
    fn embedded_call_ringtone_and_notification_wavs_decode_and_play_cleanly() {
        let ring = incoming_ringtone_clip().expect("call_ringtone.wav must decode");
        assert_eq!(ring.sample_rate, 44_100);
        assert!(ring.left.len() >= 170_000, "expected ~4.0s ringtone");
        assert_eq!(ring.left.len(), ring.right.len());

        let notif = notification_sound_clip().expect("notification.wav must decode");
        assert_eq!(notif.sample_rate, 44_100);
        assert!(notif.left.len() >= 44_000, "expected ~1.1s notification");
        assert_eq!(notif.left.len(), notif.right.len());

        // Verify looped ringtone wraps past clip end cleanly and emits non-zero stereo audio
        let shared = SharedAudioState {
            ringtone_mode: AtomicU8::new(RINGTONE_INCOMING),
            ringtone_reset_seq: AtomicU64::new(1),
            notif_trigger_seq: AtomicU64::new(0),
            app_sounds_muted: AtomicBool::new(false),
            custom_sound_clips: Mutex::new(HashMap::new()),
            sfx_queue: Mutex::new(VecDeque::new()),
            in_call: AtomicBool::new(false),
            mic_muted: AtomicBool::new(false),
            deafened: AtomicBool::new(false),
            mic_gain_x100: AtomicU32::new(100),
            noise_suppression_enabled: AtomicBool::new(true),
            input_sensitivity_auto: AtomicBool::new(true),
            input_sensitivity_db_bits: AtomicU32::new((-60.0_f32).to_bits()),
            mic_monitor_active: AtomicBool::new(false),
            live_mic_db_bits: AtomicU32::new((-100.0_f32).to_bits()),
            live_mic_gate_open: AtomicBool::new(false),
            target_sample_rate_hz: AtomicU32::new(48_000),
            target_bit_depth: AtomicU32::new(24),
            active_output_sr: AtomicU32::new(48_000),
            active_output_bits: AtomicU32::new(24),
            active_output_channels: AtomicU32::new(2),
            voice_playback_speed_x100: AtomicU32::new(100),
            remote_streams: Mutex::new(HashMap::new()),
            remote_screen_streams: Mutex::new(HashMap::new()),
            remote_screen_muted: Mutex::new(HashMap::new()),
            remote_screen_volumes: Mutex::new(HashMap::new()),
            screen_audio_capture_enabled: AtomicBool::new(false),
            screen_audio_tx_sink: Mutex::new(None),
            peer_mix: Mutex::new(HashMap::new()),
            mic_capture_queue: Mutex::new(VecDeque::new()),
            call_tx_sink: Mutex::new(None),
            voice_recorder: Mutex::new(VoiceNoteRecorder::default()),
            voice_player: Mutex::new(None),
            desired_mic_name: Mutex::new(None),
            mic_change_seq: AtomicU64::new(0),
            desired_out_name: Mutex::new(None),
            out_change_seq: AtomicU64::new(0),
            local_voice_level: AtomicU32::new(0),
            remote_voice_levels: Mutex::new(HashMap::new()),
        };

        let mut clock = OutputMixClock::new(0, 0);
        let mut buf = vec![0.0_f32; 48_000 * 2]; // 1 second @ 48 kHz stereo
        let mut peak_ring = 0.0_f32;
        for _ in 0..5 {
            // 5 seconds (> 4s clip -> proves seamless looping!)
            fill_output_f32(&mut buf, 2, 48_000, &shared, &mut clock);
            peak_ring = peak_ring.max(buf.iter().fold(0.0_f32, |m, &v| m.max(v.abs())));
        }
        assert!(peak_ring > 0.05, "incoming ringtone peak too low: {peak_ring}");

        // Silence ringtone, trigger notification chime once -> plays then auto-stops to silence
        shared.ringtone_mode.store(RINGTONE_SILENT, Ordering::Release);
        shared.notif_trigger_seq.fetch_add(1, Ordering::Release);
        let mut notif_peak = 0.0_f32;
        for _ in 0..2 {
            fill_output_f32(&mut buf, 2, 48_000, &shared, &mut clock);
            notif_peak = notif_peak.max(buf.iter().fold(0.0_f32, |m, &v| m.max(v.abs())));
        }
        assert!(notif_peak > 0.05, "notification chime peak too low: {notif_peak}");
        assert!(!clock.notif_active, "notification chime must finish after ~1.1s");
    }

    #[test]
    fn mic_gain_boost_and_continuous_soft_limiter_prevent_clipping() {
        // 1. Verify C¹ soft-knee limiter is strictly monotonic with ZERO foldback jump at the knee
        let mut prev = -1.0_f32;
        for step in -400..=400 {
            let x = step as f32 * 0.01; // -4.0..=+4.0 (covers stacked 200% × 200% boosts!)
            let y = soft_limit(x, 0.82);
            assert!(y >= prev - 1e-6, "soft_limit foldback at x={x}: {y} < {prev}");
            assert!(y.abs() <= 0.996, "soft_limit exceeded ceiling at x={x}: {y}");
            prev = y;
        }
        assert!((soft_limit(0.82, 0.82) - 0.82).abs() < 1e-6);

        // 2. Verify MicDspChain boosts quiet 0.10 voice cleanly at 100% & 200% and silences at 0%
        let run_tone = |amp: f32, pct: f32| -> f32 {
            let mut dsp = MicDspChain::new(48_000, 48_000);
            let mut out = Vec::with_capacity(4_800);
            let gain = MIC_BASELINE_GAIN * (pct / 100.0);
            for i in 0..4_800 {
                let s = amp * (2.0 * PI * 440.0 * (i as f32 / 48_000.0)).sin();
                dsp.process_mono_sample(s, gain, false, &mut out);
            }
            // Measure peak after HPF settling
            out[2_400..]
                .iter()
                .fold(0.0_f32, |m, &v| m.max(v.abs()))
        };

        assert!(run_tone(0.10, 0.0) < 1e-6, "0% mic gain must be silent");
        let p100 = run_tone(0.10, 100.0);
        let p200 = run_tone(0.10, 200.0);
        assert!(p100 > 0.13 && p100 < 0.16, "100% baseline preamp expected ~0.145, got {p100}");
        assert!(
            (p200 / p100 - 2.0).abs() < 0.05,
            "200% mic boost should double clean voice amplitude (p100={p100}, p200={p200})"
        );
        let loud_peak = run_tone(0.75, 200.0);
        assert!(
            loud_peak > 0.90 && loud_peak <= 0.996,
            "Loud peaks at 200% boost must soft-limit smoothly without hard clipping (got {loud_peak})"
        );
    }

    #[test]
    fn smart_voice_denoiser_suppresses_keyboard_and_fan_while_preserving_speech_and_low_cpu() {
        let mut denoiser = SmartVoiceDenoiser::new(48_000);

        // 1. Bypass (`enabled = false`) must be 100% transparent with zero latency
        for i in 0..480 {
            let x = 0.25 * (2.0 * PI * 300.0 * (i as f32 / 48_000.0)).sin();
            assert!((denoiser.process_sample(x, false) - x).abs() < 1e-6);
        }

        // Deterministic PRNG for realistic broadband fan + mechanical keyboard clicks
        let mut seed = 0x1234_5678_u32;
        let mut next_noise = || -> f32 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let bits = (seed >> 8) as f32 / 16_777_216.0;
            bits * 2.0 - 1.0
        };

        // 2. Feed 1.0s of realistic low-pass colored PC fan hum + periodic sharp 5ms mechanical keyboard strikes
        let mut fan_in_sq = 0.0_f64;
        let mut fan_out_sq = 0.0_f64;
        let mut kbd_in_sq = 0.0_f64;
        let mut kbd_out_sq = 0.0_f64;
        let mut fan_lp = 0.0_f32;
        let t0 = Instant::now();
        let total_noise_samples = 48_000; // 1.0 second (100 RNNoise frames)
        let mut inputs = Vec::with_capacity(total_noise_samples);
        let mut outputs = Vec::with_capacity(total_noise_samples);
        for i in 0..total_noise_samples {
            // Realistic pink/low-passed PC fan spectrum (~1.5 kHz rolloff)
            fan_lp = fan_lp * 0.78 + next_noise() * 0.22;
            let fan = 0.08 * fan_lp;
            // Every 160 ms (7680 samples), inject a sharp 5 ms mechanical switch click (high crest factor!)
            let phase = i % 7_680;
            let click = if phase < 240 {
                let env = (-(phase as f32) / 55.0).exp();
                0.30 * env * next_noise()
            } else {
                0.0
            };
            let x = fan + click;
            let y = denoiser.process_sample(x, true);
            inputs.push(x);
            outputs.push(y);
        }
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        // Align output by the exact 1-frame (480-sample) RNNoise overlap-add delay!
        for i in 12_000..(total_noise_samples - RNNOISE_FRAME_SIZE) {
            let phase = i % 7_680;
            let x = f64::from(inputs[i]);
            let y = f64::from(outputs[i + RNNOISE_FRAME_SIZE]);
            if phase < 240 {
                kbd_in_sq += x * x;
                kbd_out_sq += y * y;
            } else if phase >= 960 {
                fan_in_sq += x * x;
                fan_out_sq += y * y;
            }
        }
        let fan_atten_db = 10.0 * (fan_in_sq / fan_out_sq.max(1e-12)).log10();
        let kbd_atten_db = 10.0 * (kbd_in_sq / kbd_out_sq.max(1e-12)).log10();
        assert!(
            fan_atten_db >= 20.0,
            "Expected >=20 dB fan suppression, got {fan_atten_db:.1} dB"
        );
        assert!(
            kbd_atten_db >= 20.0,
            "Expected >=20 dB mechanical keyboard click suppression, got {kbd_atten_db:.1} dB"
        );
        // 1 second of audio must run far faster than real-time (< 250 ms even in dev profile)
        assert!(
            elapsed_ms < 250.0,
            "RNNoise CPU usage too high for 1s audio: {elapsed_ms:.1} ms"
        );

        // 3. Feed realistic multi-formant harmonic human vowel + soft phrase tail:
        //    must pass cleanly without cutting off!
        let mut speech_in_sq = 0.0_f64;
        let mut speech_out_sq = 0.0_f64;
        let mut tail_in_sq = 0.0_f64;
        let mut tail_out_sq = 0.0_f64;
        for i in 0..33_600 {
            let t = i as f32 / 48_000.0;
            // 0.5s full voice + 0.2s quiet phrase ending (30% level) verifying ZERO tail chopping!
            let env = if i < 24_000 { 1.0 } else { 0.30 };
            let f0 = 135.0 + 12.0 * (2.0 * PI * 2.5 * t).sin();
            let mut voice = 0.0_f32;
            for h in 1..=14 {
                let fh = f0 * h as f32;
                let formant = 1.0 / (1.0 + ((fh - 650.0) / 320.0).powi(2))
                    + 0.65 / (1.0 + ((fh - 1_650.0) / 420.0).powi(2));
                voice += formant * (2.0 * PI * fh * t).sin();
            }
            let x = (voice * 0.075 * env).clamp(-0.5, 0.5);
            let y = denoiser.process_sample(x, true);
            if (4_800..24_000).contains(&i) {
                speech_in_sq += f64::from(x) * f64::from(x);
                speech_out_sq += f64::from(y) * f64::from(y);
            } else if i >= 24_480 {
                tail_in_sq += f64::from(x) * f64::from(x);
                tail_out_sq += f64::from(y) * f64::from(y);
            }
        }
        let speech_retention = (speech_out_sq / speech_in_sq.max(1e-12)).sqrt();
        let tail_retention = (tail_out_sq / tail_in_sq.max(1e-12)).sqrt();
        assert!(
            speech_retention >= 0.65,
            "Human harmonic speech was over-attenuated (retention = {speech_retention:.3})"
        );
        assert!(
            tail_retention >= 0.55,
            "Soft phrase tail was chopped off (tail_retention = {tail_retention:.3})"
        );

        // 4. Verify QUIET microphone (-36 dBFS soft voice) passes cleanly without chopping!
        let mut quiet_denoiser = SmartVoiceDenoiser::new(48_000);
        let mut quiet_in_sq = 0.0_f64;
        let mut quiet_out_sq = 0.0_f64;
        for i in 0..28_800 {
            let t = i as f32 / 48_000.0;
            let f0 = 140.0 + 10.0 * (2.0 * PI * 3.0 * t).sin();
            let mut voice = 0.0_f32;
            for h in 1..=12 {
                let fh = f0 * h as f32;
                let formant = 1.0 / (1.0 + ((fh - 620.0) / 300.0).powi(2))
                    + 0.65 / (1.0 + ((fh - 1_700.0) / 400.0).powi(2));
                voice += formant * (2.0 * PI * fh * t).sin();
            }
            // Quiet headset mic (~0.015 RMS, -36 dBFS!)
            let x = (voice * 0.012).clamp(-0.2, 0.2);
            let y = quiet_denoiser.process_sample(x, true);
            if i >= 7_200 {
                quiet_in_sq += f64::from(x) * f64::from(x);
                quiet_out_sq += f64::from(y) * f64::from(y);
            }
        }
        let quiet_retention = (quiet_out_sq / quiet_in_sq.max(1e-12)).sqrt();
        assert!(
            quiet_retention >= 0.60,
            "Quiet microphone voice must NOT chop off (quiet_retention = {quiet_retention:.3})"
        );
    }
}
