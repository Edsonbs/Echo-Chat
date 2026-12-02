//! # `echo-media`
//!
//! Native OS multimedia capture and audio DSP layer:
//! - Audio: `cpal` low-latency I/O, synthesized harmonic ringtones, microphone capture, and 2D/3D HRTF mixer.
//! - Video: Native OS webcam enumeration/capture (`nokhwa`) and monitor screen capture (`xcap`).

#![forbid(unsafe_code)]

pub mod audio;
pub mod capture;
pub mod spatial_codec;

use echo_domain::media::NativeCaptureBackend;

/// Returns the native zero-copy screen capture backend for the current target operating system.
#[must_use]
pub const fn platform_capture_backend() -> NativeCaptureBackend {
    #[cfg(target_os = "windows")]
    {
        NativeCaptureBackend::WindowsDxgiDuplication
    }
    #[cfg(target_os = "macos")]
    {
        NativeCaptureBackend::MacOsScreenCaptureKit
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        NativeCaptureBackend::LinuxPipeWireDmaBuf
    }
}
