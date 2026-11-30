//! Hi-Fi Opus audio profiles (up to 510 kbps, 48 kHz stereo) and adaptive `AV1` hardware-first
//! screen-sharing codec negotiation (`AV1` -> `HEVC` -> `VP9` -> `H.264`).

use serde::{Deserialize, Serialize};

use crate::error::{DomainError, DomainResult};

/// Canonical sample rate in Hz for the entire Echo DSP pipeline (`cpal` + `Opus` + `HRTF`).
pub const ECHO_AUDIO_SAMPLE_RATE_HZ: u32 = 48_000;

/// Maximum `Opus` stereo bitrate in bits per second for transparent studio-grade audio.
pub const OPUS_MAX_HIFI_BITRATE_BPS: u32 = 510_000;

/// Audio quality profile for voice and music rooms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioQualityProfile {
    /// Low-bandwidth voice mode (64 kbps mono, 48 kHz).
    VoiceLowBandwidth,
    /// Full-band crystal voice without aggressive noise suppression artifacts (128 kbps stereo).
    VoiceCrystalStereo,
    /// High-fidelity music and collaborative listening (320 kbps stereo, raw PCM path).
    MusicHiFiStereo,
    /// Uncompromised archival `Opus` ceiling (510 kbps, 48 kHz stereo, zero destructive DSP).
    StudioMaster510Kbps,
}

impl AudioQualityProfile {
    /// Target `Opus` encoder bitrate in bits per second.
    #[must_use]
    pub const fn target_bitrate_bps(self) -> u32 {
        match self {
            Self::VoiceLowBandwidth => 64_000,
            Self::VoiceCrystalStereo => 128_000,
            Self::MusicHiFiStereo => 320_000,
            Self::StudioMaster510Kbps => OPUS_MAX_HIFI_BITRATE_BPS,
        }
    }

    /// Number of audio channels (`1` = mono, `2` = stereo).
    #[must_use]
    pub const fn channels(self) -> u8 {
        match self {
            Self::VoiceLowBandwidth => 1,
            Self::VoiceCrystalStereo | Self::MusicHiFiStereo | Self::StudioMaster510Kbps => 2,
        }
    }

    /// Whether destructive voice-only DSP filters (AGC, aggressive `RNNoise`, high-pass cut) are bypassed.
    #[must_use]
    pub const fn bypass_destructive_voice_dsp(self) -> bool {
        matches!(self, Self::MusicHiFiStereo | Self::StudioMaster510Kbps)
    }
}

/// Video codec priority hierarchy for adaptive screen sharing.
///
/// Ordered from highest compression efficiency (`AV1`) to universal legacy fallback (`H.264`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum VideoCodec {
    /// Alliance for Open Media `AV1` (Primary hardware target: `NVENC`, `AMF`, `QuickSync`, `VideoToolbox`).
    Av1,
    /// High Efficiency Video Coding `HEVC` / `H.265` (First fallback).
    Hevc,
    /// `WebM` `VP9` (Second fallback).
    Vp9,
    /// Advanced Video Coding `AVC` / `H.264` (Universal compatibility fallback).
    H264,
}

impl VideoCodec {
    /// Preference order from highest priority (`AV1`) to lowest (`H.264`).
    pub const PRIORITY_ORDER: [Self; 4] = [Self::Av1, Self::Hevc, Self::Vp9, Self::H264];

    /// Canonical MIME subtype identifier used during `WebRTC` SDP/RTP negotiation.
    #[must_use]
    pub const fn rtp_mime_name(self) -> &'static str {
        match self {
            Self::Av1 => "video/AV1",
            Self::Hevc => "video/H265",
            Self::Vp9 => "video/VP9",
            Self::H264 => "video/H264",
        }
    }
}

/// Native OS zero-copy screen capture backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NativeCaptureBackend {
    /// Windows `DXGI Desktop Duplication` / `Windows.Graphics.Capture` direct `D3D11`/`D3D12` texture.
    WindowsDxgiDuplication,
    /// Linux `PipeWire` + `DMA-BUF` zero-copy descriptor.
    LinuxPipeWireDmaBuf,
    /// `macOS` `ScreenCaptureKit` `IOSurface` zero-copy buffer.
    MacOsScreenCaptureKit,
}

/// Hardware encoder and decoder capabilities reported by the GPU adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareCodecCapabilities {
    /// Video codecs supported by dedicated GPU hardware encoders (`NVENC`, `AMF`, `QSV`, `VT`).
    pub hardware_encode: Vec<VideoCodec>,
    /// Video codecs supported by fallback CPU software encoders.
    pub software_encode: Vec<VideoCodec>,
    /// Video codecs supported by the receiver's decoder pipeline.
    pub decode_supported: Vec<VideoCodec>,
}

/// Negotiated screen share codec result indicating whether hardware acceleration is engaged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NegotiatedVideoCodec {
    /// Selected video codec.
    pub codec: VideoCodec,
    /// `true` if encoded directly on the GPU hardware block without CPU readback.
    pub is_hardware_accelerated: bool,
}

/// Negotiates the optimal video codec prioritizing hardware `AV1`, dynamically falling back
/// to `HEVC (H.265)`, `VP9`, or `H.264` based on sender hardware and receiver decode support.
///
/// # Errors
///
/// Returns [`DomainError::CodecNegotiationFailed`] if no common codec exists between
/// the sender's encoders and the receiver's supported decoders.
pub fn negotiate_optimal_video_codec(
    sender: &HardwareCodecCapabilities,
    receiver_decode_supported: &[VideoCodec],
) -> DomainResult<NegotiatedVideoCodec> {
    // Pass 1: Prioritize hardware-accelerated encoders in strict [AV1, HEVC, VP9, H264] order.
    for candidate in VideoCodec::PRIORITY_ORDER {
        if sender.hardware_encode.contains(&candidate)
            && receiver_decode_supported.contains(&candidate)
        {
            return Ok(NegotiatedVideoCodec {
                codec: candidate,
                is_hardware_accelerated: true,
            });
        }
    }

    // Pass 2: Fallback to software encoders in [AV1, HEVC, VP9, H264] order if GPU lacks HW encode.
    for candidate in VideoCodec::PRIORITY_ORDER {
        if sender.software_encode.contains(&candidate)
            && receiver_decode_supported.contains(&candidate)
        {
            return Ok(NegotiatedVideoCodec {
                codec: candidate,
                is_hardware_accelerated: false,
            });
        }
    }

    Err(DomainError::CodecNegotiationFailed {
        reason: "no intersection between sender encoders and receiver decoders".to_owned(),
    })
}

/// Target frame rate tier for low-latency screen sharing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenShareFps {
    /// Cinema/desktop standard 30 FPS.
    Fps30 = 30,
    /// Smooth 60 FPS desktop and gameplay streaming.
    Fps60 = 60,
    /// Ultra-fluid high-refresh 120 FPS streaming.
    Fps120 = 120,
}

/// Configuration for a zero-copy native screen-sharing stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenShareConfig {
    /// Capture dimensions `(width, height)` in pixels.
    pub resolution_px: (u32, u32),
    /// Target refresh rate (`30`, `60`, or `120` FPS).
    pub target_fps: ScreenShareFps,
    /// Target maximum bitrate in bits per second.
    pub max_bitrate_bps: u32,
    /// Negotiated codec (`AV1` hardware-first).
    pub negotiated_codec: NegotiatedVideoCodec,
    /// Whether GPU `DMA-BUF` / `DXGI` / `IOSurface` zero-copy path is active.
    pub zero_copy_gpu_texture: bool,
}
