//! 3D Spatial Audio Room (`Habitación Virtual 3D`) and `HRTF` binaural acoustic mathematics.
//!
//! Computes relative spherical coordinates (azimuth, elevation, distance), inverse-distance
//! acoustic attenuation, and Woodworth interaural time difference (`ITD`) cues from
//! participant $(x, y, z)$ coordinates in real time.

use std::f32::consts::PI;

use serde::{Deserialize, Serialize};

use crate::error::{DomainError, DomainResult};
use crate::ids::{RoomId, UserId};

/// Speed of sound in dry air at $20^\circ\text{C}$ in meters per second.
pub const SPEED_OF_SOUND_MPS: f32 = 343.0;

/// Average human head radius in meters for Woodworth `ITD` (Interaural Time Difference) calculation.
pub const AVERAGE_HEAD_RADIUS_M: f32 = 0.0875;

/// Default half-extent bound (in meters) of a 3D spatial room along each axis.
pub const MAX_ROOM_EXTENT_M: f32 = 50.0;

/// 3D Cartesian coordinate $(x, y, z)$ in meters inside a spatial room.
///
/// Coordinate convention (right-handed acoustic space):
/// - $+X$: Right
/// - $+Y$: Up (elevation)
/// - $-Z$: Forward
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Position3D {
    /// Horizontal axis in meters ($-X$ left, $+X$ right).
    pub x: f32,
    /// Vertical axis in meters ($-Y$ down, $+Y$ up).
    pub y: f32,
    /// Depth axis in meters ($-Z$ forward, $+Z$ backward).
    pub z: f32,
}

impl Position3D {
    /// Origin point $(0, 0, 0)$ at the center of the spatial room.
    pub const ORIGIN: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    /// Creates and validates a 3D coordinate within room bounds.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::InvalidSpatialCoordinates`] if any component is `NaN`, infinite,
    /// or outside `[-MAX_ROOM_EXTENT_M, MAX_ROOM_EXTENT_M]`.
    pub fn try_new(room_id: RoomId, x: f32, y: f32, z: f32) -> DomainResult<Self> {
        if !x.is_finite() || !y.is_finite() || !z.is_finite() {
            return Err(DomainError::InvalidSpatialCoordinates {
                room_id,
                reason: "coordinates must be finite real numbers".to_owned(),
            });
        }
        if x.abs() > MAX_ROOM_EXTENT_M || y.abs() > MAX_ROOM_EXTENT_M || z.abs() > MAX_ROOM_EXTENT_M
        {
            return Err(DomainError::InvalidSpatialCoordinates {
                room_id,
                reason: format!("coordinates exceed room extent of ±{MAX_ROOM_EXTENT_M}m"),
            });
        }
        Ok(Self { x, y, z })
    }

    /// Computes the Euclidean distance in meters between `self` and `other`.
    #[must_use]
    pub fn distance_to(self, other: Self) -> f32 {
        let dx = other.x - self.x;
        let dy = other.y - self.y;
        let dz = other.z - self.z;
        dx.hypot(dy).hypot(dz)
    }
}

impl Default for Position3D {
    fn default() -> Self {
        Self::ORIGIN
    }
}

/// Listener head orientation in radians for binaural `HRTF` transformation.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct ListenerOrientation {
    /// Horizontal head rotation in radians ($0$ = looking along $-Z$, $+\pi/2$ = looking right).
    pub yaw_radians: f32,
    /// Vertical head tilt in radians ($0$ = level horizon).
    pub pitch_radians: f32,
}

/// Acoustic reflection preset of a 3D spatial room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AcousticPreset {
    /// Near-zero early reflections for studio-grade voice and music mastering.
    StudioAnechoic,
    /// Intimate damped room with warm early reflections.
    ObsidianLounge,
    /// Wide spatial stage with natural acoustic decay.
    ResonanceHall,
}

/// Acoustic attenuation parameters governing distance roll-off in a 3D room.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RoomAcoustics {
    /// Reflection preset of the room.
    pub preset: AcousticPreset,
    /// Distance in meters within which gain remains at unity ($1.0$).
    pub reference_distance_m: f32,
    /// Distance in meters beyond which audio attenuates to near silence.
    pub max_distance_m: f32,
    /// Inverse-distance roll-off exponent ($\ge 0.1$).
    pub rolloff_factor: f32,
}

impl Default for RoomAcoustics {
    fn default() -> Self {
        Self {
            preset: AcousticPreset::ObsidianLounge,
            reference_distance_m: 1.8,
            max_distance_m: 26.0,
            rolloff_factor: 0.85,
        }
    }
}

/// Real-time binaural `HRTF` parameters computed for a single emitter relative to the listener.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BinauralCue {
    /// Relative horizontal angle in radians ($-\pi$ to $+\pi$; negative = left ear, positive = right ear).
    pub azimuth_radians: f32,
    /// Relative vertical angle in radians ($-\pi/2$ to $+\pi/2$).
    pub elevation_radians: f32,
    /// Euclidean distance in meters between listener and emitter.
    pub distance_m: f32,
    /// Linear amplitude attenuation factor in $[0.0, 1.0]$.
    pub gain_attenuation: f32,
    /// Woodworth Interaural Time Difference (`ITD`) in seconds (positive = arrives at right ear first).
    pub itd_seconds: f32,
    /// Air-absorption low-pass cutoff frequency in Hz based on distance.
    pub air_absorption_cutoff_hz: f32,
}

/// Computes the binaural `HRTF` cue for an emitter at `source_pos` heard by a listener at `listener_pos`.
#[must_use]
pub fn compute_binaural_cue(
    listener_pos: Position3D,
    listener_orientation: ListenerOrientation,
    source_pos: Position3D,
    acoustics: RoomAcoustics,
) -> BinauralCue {
    let dx = source_pos.x - listener_pos.x;
    let dy = source_pos.y - listener_pos.y;
    let dz = source_pos.z - listener_pos.z;
    let distance_m = dx.hypot(dy).hypot(dz);

    if distance_m < 1e-4 {
        return BinauralCue {
            azimuth_radians: 0.0,
            elevation_radians: 0.0,
            distance_m: 0.0,
            gain_attenuation: 1.0,
            itd_seconds: 0.0,
            air_absorption_cutoff_hz: 20_000.0,
        };
    }

    // Rotate horizontal vector by inverse listener yaw so -Z is straight ahead
    let cos_yaw = listener_orientation.yaw_radians.cos();
    let sin_yaw = listener_orientation.yaw_radians.sin();
    let local_x = dz.mul_add(sin_yaw, dx * cos_yaw);
    let local_z = dz.mul_add(cos_yaw, -dx * sin_yaw);

    // Azimuth: 0 straight ahead (-Z), +PI/2 right (+X), -PI/2 left (-X)
    let azimuth_radians = local_x.atan2(-local_z);
    let horizontal_dist = local_x.hypot(local_z);
    let elevation_radians =
        (dy.atan2(horizontal_dist) - listener_orientation.pitch_radians).clamp(-PI * 0.5, PI * 0.5);

    // Clamped inverse distance attenuation model (WebAudio / OpenAL standard curve)
    let ref_d = acoustics.reference_distance_m.max(0.1);
    let max_d = acoustics.max_distance_m.max(ref_d + 0.1);
    let clamped_d = distance_m.clamp(ref_d, max_d);
    let denominator = acoustics.rolloff_factor.mul_add(clamped_d - ref_d, ref_d);
    let raw_gain = if distance_m >= max_d {
        0.0
    } else {
        (ref_d / denominator).clamp(0.0, 1.0)
    };

    // Woodworth spherical-head Interaural Time Difference (ITD) formula:
    // ITD = (r / c) * (sin(theta) + theta) for |theta| <= PI/2
    let abs_azi = azimuth_radians.abs();
    let effective_theta = if abs_azi > PI * 0.5 {
        PI - abs_azi
    } else {
        abs_azi
    };
    let itd_magnitude =
        (AVERAGE_HEAD_RADIUS_M / SPEED_OF_SOUND_MPS) * (effective_theta.sin() + effective_theta);
    let itd_seconds = itd_magnitude.copysign(azimuth_radians);

    // High-frequency air absorption damping with distance (20 kHz near -> 3.5 kHz at max distance)
    let normalized_dist = ((distance_m - ref_d) / (max_d - ref_d)).clamp(0.0, 1.0);
    let air_absorption_cutoff_hz = 16_500.0f32.mul_add(-normalized_dist, 20_000.0);

    BinauralCue {
        azimuth_radians,
        elevation_radians,
        distance_m,
        gain_attenuation: raw_gain,
        itd_seconds,
        air_absorption_cutoff_hz,
    }
}

/// Real-time state of a participant inside a 3D spatial room.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpatialParticipant {
    /// Participant user identifier.
    pub user_id: UserId,
    /// Current 3D coordinate $(x, y, z)$ in meters.
    pub position: Position3D,
    /// Head orientation for listener-relative `HRTF`.
    pub orientation: ListenerOrientation,
    /// Instantaneous voice/music RMS energy in $[0.0, 1.0]$ for driving UI resonance rings.
    pub voice_energy_rms: f32,
    /// Whether the participant's microphone is muted.
    pub is_muted: bool,
    /// Whether the participant is currently streaming a screen share.
    pub is_sharing_screen: bool,
}

/// Complete state snapshot of a 3D spatial audio room (`Habitación Virtual 3D`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpatialRoomState {
    /// Unique identifier of the 3D room.
    pub room_id: RoomId,
    /// Human-readable room title.
    pub name: String,
    /// Acoustic propagation and reflection configuration.
    pub acoustics: RoomAcoustics,
    /// Connected participants positioned in 3D space.
    pub participants: Vec<SpatialParticipant>,
}
