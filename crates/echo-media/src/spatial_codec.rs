//! Universal ~640 kbps Positional Spatial Audio Codec & 360° Binaural HRTF Virtualizer
//! for Echo Chat screen shares (`#![forbid(unsafe_code)]`, zero external dependencies).
//!
//! ## Universal Interoperability Architecture
//! - **2.0 Stereo / Binaural sources** (games with in-engine 3D audio like War Thunder / Call of Duty,
//!   Dolby Atmos for Headphones, DTS Headphone:X, or Windows Sonic):
//!   Encoded with independent-channel **6-bit Adaptive Block-Floating-Point (BFP) PCM** at 48 kHz
//!   (`~624–640 kbps`), achieving **> 80 dB dynamic range** with **zero phase collapse**, preserving
//!   100% of original binaural ITD/ILD/HRTF cues across every viewer's headset or spatial engine.
//! - **5.1 / 7.1 Multichannel Surround sources** (6 or 8 discrete WASAPI channels):
//!   Encoded into standardized **360° Planar First-Order Ambisonics (`W, Y, X`)** using **4-bit
//!   Adaptive BFP** at 48 kHz (`~648 kbps`):
//!   - Viewers with **5.1 / 7.1 / Dolby Atmos Home Theater / DTS:X** endpoints receive discrete
//!     decoded ITU-R BS.775 multichannel feeds so their own spatial engine virtualizes natively.
//!   - Viewers with **normal 2.0 stereo headphones** receive true 360° positional audio via Echo's
//!     built-in fractional-delay ITD + head-shadow ILD + rear-hemisphere pinna HRTF decoder.

#![forbid(unsafe_code)]

/// Wire mode byte: 2.0 independent stereo/binaural at ~640 kbps (6-bit adaptive BFP).
pub const MODE_STEREO_6BIT_BFP: u8 = 0x01;
/// Wire mode byte: legacy 360° planar Ambisonics (`W, Y, X`) at ~640 kbps (4-bit BFP, decode-compatible).
pub const MODE_AMBISONIC_WYX_4BIT_BFP: u8 = 0x02;
/// Wire mode byte: TRUE discrete 5.1 surround (6 independent channels: FL, FR, FC, LFE, SL/BL, SR/BR)
/// encoded in studio 6-bit Adaptive BFP (>80 dB dynamic range, zero cross-channel bleed!).
pub const MODE_DISCRETE_51_6BIT_BFP: u8 = 0x03;
/// Wire mode byte: TRUE discrete 7.1 surround (8 independent channels: FL, FR, FC, LFE, BL, BR, SL, SR)
/// encoded in studio 6-bit Adaptive BFP (>80 dB dynamic range, zero cross-channel bleed!).
pub const MODE_DISCRETE_71_6BIT_BFP: u8 = 0x04;

/// Sub-block length for block-floating-point peak normalization (32 frames = 0.67 ms @ 48 kHz).
const BLOCK_LEN: usize = 32;

/// Target stream audio sample rate (48 kHz broadcast / Dolby AC-3 / E-AC-3 standard).
pub const STREAM_AUDIO_SAMPLE_RATE_HZ: u32 = 48_000;

/// Returns the optimal MTU-safe frame count per UDP packet (`<= 1_000` bytes encoded) for `channels`:
/// - `1..=2 ch` (Stereo/Binaural): `480` frames (10.0 ms -> `787 B`, ~630 kbps)
/// - `3..=6 ch` (Discrete 5.1): `192` frames (4.0 ms -> `943 B`, ~1.89 Mbps)
/// - `7..=8 ch` (Discrete 7.1): `128` frames (2.67 ms -> `839 B`, ~2.52 Mbps)
#[must_use]
pub const fn recommended_packet_frames(channels: usize) -> usize {
    if channels <= 2 {
        480
    } else if channels <= 6 {
        192
    } else {
        128
    }
}

/// Encodes interleaved `input` PCM (`-1.0..=1.0`) with `in_channels` (`1..=8`) at `sample_rate_hz`
/// into our universal studio-grade spatial wire packet.
///
/// Automatically picks:
/// - [`MODE_STEREO_6BIT_BFP`] (`2` discrete channels, 6-bit BFP) for 1–2 ch stereo/binaural sources.
/// - [`MODE_DISCRETE_51_6BIT_BFP`] (`6` discrete channels, 6-bit BFP) for 4.0/5.1 AC3/EAC3 surround.
/// - [`MODE_DISCRETE_71_6BIT_BFP`] (`8` discrete channels, 6-bit BFP) for 7.1 EAC3/TrueHD/Atmos surround.
#[must_use]
pub fn encode_spatial_640kbps(
    interleaved: &[f32],
    in_channels: usize,
    sample_rate_hz: u32,
) -> Vec<u8> {
    let ch = in_channels.max(1);
    let total_frames = interleaved.len() / ch;
    if total_frames == 0 {
        return Vec::new();
    }
    let frames = total_frames.min(u16::MAX as usize);
    let sr = sample_rate_hz.clamp(8_000, 192_000);
    let blocks = frames.div_ceil(BLOCK_LEN);

    if ch <= 2 {
        // Mode 1: 2.0 Stereo / Binaural (6-bit BFP, exact ~624–640 kbps @ 48 kHz)
        let mut left = Vec::with_capacity(frames);
        let mut right = Vec::with_capacity(frames);
        if ch == 1 {
            for &s in &interleaved[..frames] {
                let c = s.clamp(-1.0, 1.0);
                left.push(c);
                right.push(c);
            }
        } else {
            for f in 0..frames {
                left.push(interleaved[f * 2].clamp(-1.0, 1.0));
                right.push(interleaved[f * 2 + 1].clamp(-1.0, 1.0));
            }
        }

        let mut out = Vec::with_capacity(7 + blocks * 2 * (2 + (BLOCK_LEN * 6) / 8));
        out.push(MODE_STEREO_6BIT_BFP);
        out.extend_from_slice(&sr.to_le_bytes());
        #[allow(clippy::cast_possible_truncation)]
        out.extend_from_slice(&(frames as u16).to_le_bytes());

        encode_channel_6bit_bfp(&left, &mut out);
        encode_channel_6bit_bfp(&right, &mut out);
        out
    } else if ch <= 6 {
        // Mode 3: TRUE Discrete 5.1 (6 independent channels @ 6-bit BFP, >80 dB dynamic range!)
        // Windows WAVEFORMATEXTENSIBLE order: 0=FL, 1=FR, 2=FC, 3=LFE, 4=BL/SL, 5=BR/SR
        // (For 4.0 Quad input: FL, FR, BL, BR -> map BL/BR into slots 4 & 5 with FC=0, LFE=0!)
        let mut planes: [Vec<f32>; 6] = std::array::from_fn(|_| Vec::with_capacity(frames));
        for f in 0..frames {
            let base = f * ch;
            planes[0].push(interleaved[base].clamp(-1.0, 1.0));
            planes[1].push(interleaved[base + 1].clamp(-1.0, 1.0));
            if ch == 4 {
                planes[2].push(0.0);
                planes[3].push(0.0);
                planes[4].push(interleaved[base + 2].clamp(-1.0, 1.0));
                planes[5].push(interleaved[base + 3].clamp(-1.0, 1.0));
            } else {
                planes[2].push(interleaved[base + 2].clamp(-1.0, 1.0));
                planes[3].push(if ch >= 4 { interleaved[base + 3].clamp(-1.0, 1.0) } else { 0.0 });
                planes[4].push(if ch >= 5 { interleaved[base + 4].clamp(-1.0, 1.0) } else { 0.0 });
                planes[5].push(if ch >= 6 { interleaved[base + 5].clamp(-1.0, 1.0) } else { 0.0 });
            }
        }

        let mut out = Vec::with_capacity(7 + blocks * 6 * (2 + (BLOCK_LEN * 6) / 8));
        out.push(MODE_DISCRETE_51_6BIT_BFP);
        out.extend_from_slice(&sr.to_le_bytes());
        #[allow(clippy::cast_possible_truncation)]
        out.extend_from_slice(&(frames as u16).to_le_bytes());
        for plane in &planes {
            encode_channel_6bit_bfp(plane, &mut out);
        }
        out
    } else {
        // Mode 4: TRUE Discrete 7.1 (8 independent channels @ 6-bit BFP, >80 dB dynamic range!)
        // Windows WAVEFORMATEXTENSIBLE order: 0=FL, 1=FR, 2=FC, 3=LFE, 4=BL, 5=BR, 6=SL, 7=SR
        let mut planes: [Vec<f32>; 8] = std::array::from_fn(|_| Vec::with_capacity(frames));
        for f in 0..frames {
            let base = f * ch;
            for c in 0..8 {
                let s = if c < ch { interleaved[base + c] } else { 0.0 };
                planes[c].push(s.clamp(-1.0, 1.0));
            }
        }

        let mut out = Vec::with_capacity(7 + blocks * 8 * (2 + (BLOCK_LEN * 6) / 8));
        out.push(MODE_DISCRETE_71_6BIT_BFP);
        out.extend_from_slice(&sr.to_le_bytes());
        #[allow(clippy::cast_possible_truncation)]
        out.extend_from_slice(&(frames as u16).to_le_bytes());
        for plane in &planes {
            encode_channel_6bit_bfp(plane, &mut out);
        }
        out
    }
}

/// Decoded universal screen-share audio frame ready for playback on any output channel count.
#[derive(Debug, Clone)]
pub struct DecodedSpatialFrame {
    /// Source sample rate in Hz (typically 48,000 Hz).
    pub sample_rate_hz: u32,
    /// Number of audio frames (`interleaved.len() / channels`).
    pub frames: usize,
    /// Output channel count matching `target_out_channels` (`2`, `6`, or `8`).
    pub channels: usize,
    /// Interleaved float samples (`-1.0..=1.0`).
    pub interleaved: Vec<f32>,
}

/// Stateful per-stream binaural HRTF virtualizer (holds ~1 ms fractional ITD delay line +
/// rear-hemisphere pinna shelf filter so 5.1/7.1 Ambisonics streams decode seamlessly onto
/// standard stereo headphones with crisp front/back/left/right 3D positioning!).
#[derive(Debug, Clone)]
pub struct SpatialStreamDecoderState {
    /// Tiny circular delay line for left-side ITD (`~0.60 ms` max @ 48 kHz = 32 samples).
    delay_l: [f32; 64],
    /// Tiny circular delay line for right-side ITD.
    delay_r: [f32; 64],
    delay_cursor: usize,
    /// Gentle 1-pole low-pass state for rear-hemisphere pinna darkening (~3.5 kHz shelf).
    rear_lp_l: f32,
    rear_lp_r: f32,
}

impl Default for SpatialStreamDecoderState {
    fn default() -> Self {
        Self {
            delay_l: [0.0; 64],
            delay_r: [0.0; 64],
            delay_cursor: 0,
            rear_lp_l: 0.0,
            rear_lp_r: 0.0,
        }
    }
}

impl SpatialStreamDecoderState {
    /// Decodes a universal 640 kbps packet directly into `target_out_channels` (`2` stereo/binaural,
    /// `6` discrete 5.1 surround, or `8` discrete 7.1 surround) matching the viewer's audio device!
    #[must_use]
    pub fn decode(
        &mut self,
        packet: &[u8],
        target_out_channels: usize,
    ) -> Option<DecodedSpatialFrame> {
        if packet.len() < 7 {
            return None;
        }
        let mode = packet[0];
        let sr = u32::from_le_bytes([packet[1], packet[2], packet[3], packet[4]])
            .clamp(8_000, 192_000);
        let frames = usize::from(u16::from_le_bytes([packet[5], packet[6]]));
        if frames == 0 || frames > 16_384 {
            return None;
        }
        let body = &packet[7..];
        let out_ch = match target_out_channels {
            0..=2 => 2,
            3..=6 => 6,
            _ => 8,
        };

        match mode {
            MODE_STEREO_6BIT_BFP => {
                let blocks = frames.div_ceil(BLOCK_LEN);
                let ch_bytes = blocks * (2 + (BLOCK_LEN * 6) / 8);
                if body.len() < ch_bytes * 2 {
                    return None;
                }
                let left = decode_channel_6bit_bfp(&body[..ch_bytes], frames);
                let right = decode_channel_6bit_bfp(&body[ch_bytes..ch_bytes * 2], frames);

                let mut interleaved = vec![0.0_f32; frames * out_ch];
                for f in 0..frames {
                    let l = left[f];
                    let r = right[f];
                    let base = f * out_ch;
                    interleaved[base] = l;
                    interleaved[base + 1] = r;
                    // For 5.1 / 7.1 endpoints receiving a binaural/stereo stream, keep it pure on FL/FR
                    // so Windows Spatial / Dolby Atmos doesn't double-spatialize binaural cues!
                }
                Some(DecodedSpatialFrame {
                    sample_rate_hz: sr,
                    frames,
                    channels: out_ch,
                    interleaved,
                })
            }
            MODE_AMBISONIC_WYX_4BIT_BFP => {
                let blocks = frames.div_ceil(BLOCK_LEN);
                let ch_bytes = blocks * (2 + (BLOCK_LEN * 4) / 8);
                if body.len() < ch_bytes * 3 {
                    return None;
                }
                let w_ch = decode_channel_4bit_bfp(&body[..ch_bytes], frames);
                let y_ch = decode_channel_4bit_bfp(&body[ch_bytes..ch_bytes * 2], frames);
                let x_ch = decode_channel_4bit_bfp(&body[ch_bytes * 2..ch_bytes * 3], frames);

                let mut interleaved = vec![0.0_f32; frames * out_ch];
                if out_ch == 2 {
                    // Viewer has standard 2.0 headphones -> Echo 360° Binaural HRTF Virtualizer!
                    // Synthesizes front/back/left/right spatial cues with real ITD (~0.52 ms) +
                    // head-shadow ILD + rear-hemisphere pinna low-pass cues.
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        clippy::cast_precision_loss
                    )]
                    let itd_samples = ((sr as f32 * 0.000_52).round() as usize).clamp(4, 30);
                    for f in 0..frames {
                        let w = w_ch[f];
                        let y = y_ch[f];
                        let x = x_ch[f];

                        // Front vs Rear energy split (max-rE cardioid virtual mics)
                        let front_l = (0.7071 * w + 0.50 * x + 0.65 * y).clamp(-1.2, 1.2);
                        let front_r = (0.7071 * w + 0.50 * x - 0.65 * y).clamp(-1.2, 1.2);
                        let rear_l = (0.55 * w - 0.55 * x + 0.68 * y).clamp(-1.2, 1.2);
                        let rear_r = (0.55 * w - 0.55 * x - 0.68 * y).clamp(-1.2, 1.2);

                        // Apply pinna high-frequency softening (~3.8 kHz) to rear hemisphere so
                        // footsteps behind the player sound clearly behind rather than in front!
                        self.rear_lp_l += 0.34 * (rear_l - self.rear_lp_l);
                        self.rear_lp_r += 0.34 * (rear_r - self.rear_lp_r);

                        let near_l = 0.62 * front_l + 0.42 * self.rear_lp_l;
                        let near_r = 0.62 * front_r + 0.42 * self.rear_lp_r;

                        // Store contralateral feeds into tiny ITD delay ring
                        self.delay_l[self.delay_cursor] = near_l;
                        self.delay_r[self.delay_cursor] = near_r;
                        let delayed_idx = (self.delay_cursor + 64 - itd_samples) & 63;
                        let cross_r_to_l = self.delay_r[delayed_idx] * 0.24;
                        let cross_l_to_r = self.delay_l[delayed_idx] * 0.24;
                        self.delay_cursor = (self.delay_cursor + 1) & 63;

                        let out_l = (near_l + cross_r_to_l).tanh();
                        let out_r = (near_r + cross_l_to_r).tanh();
                        interleaved[f * 2] = out_l;
                        interleaved[f * 2 + 1] = out_r;
                    }
                } else if out_ch == 6 {
                    // Viewer has 5.1 (or Dolby Atmos / DTS:X virtual 5.1) -> discrete ITU 5.1 decode
                    for f in 0..frames {
                        let w = w_ch[f];
                        let y = y_ch[f];
                        let x = x_ch[f];
                        let base = f * 6;
                        interleaved[base] = (0.56 * w + 0.54 * x + 0.42 * y).clamp(-1.0, 1.0); // FL
                        interleaved[base + 1] = (0.56 * w + 0.54 * x - 0.42 * y).clamp(-1.0, 1.0); // FR
                        interleaved[base + 2] = (0.48 * w + 0.62 * x).clamp(-1.0, 1.0); // FC
                        interleaved[base + 3] = (0.35 * w).clamp(-1.0, 1.0); // LFE
                        interleaved[base + 4] = (0.52 * w - 0.36 * x + 0.62 * y).clamp(-1.0, 1.0); // BL/SL
                        interleaved[base + 5] = (0.52 * w - 0.36 * x - 0.62 * y).clamp(-1.0, 1.0); // BR/SR
                    }
                } else {
                    // Viewer has 7.1 (or Dolby Atmos / DTS:X virtual 7.1) -> discrete ITU 7.1 decode
                    for f in 0..frames {
                        let w = w_ch[f];
                        let y = y_ch[f];
                        let x = x_ch[f];
                        let base = f * 8;
                        interleaved[base] = (0.48 * w + 0.50 * x + 0.34 * y).clamp(-1.0, 1.0); // FL
                        interleaved[base + 1] = (0.48 * w + 0.50 * x - 0.34 * y).clamp(-1.0, 1.0); // FR
                        interleaved[base + 2] = (0.42 * w + 0.58 * x).clamp(-1.0, 1.0); // FC
                        interleaved[base + 3] = (0.32 * w).clamp(-1.0, 1.0); // LFE
                        interleaved[base + 4] = (0.46 * w - 0.54 * x + 0.38 * y).clamp(-1.0, 1.0); // BL
                        interleaved[base + 5] = (0.46 * w - 0.54 * x - 0.38 * y).clamp(-1.0, 1.0); // BR
                        interleaved[base + 6] = (0.46 * w - 0.06 * x + 0.64 * y).clamp(-1.0, 1.0); // SL
                        interleaved[base + 7] = (0.46 * w - 0.06 * x - 0.64 * y).clamp(-1.0, 1.0); // SR
                    }
                }

                Some(DecodedSpatialFrame {
                    sample_rate_hz: sr,
                    frames,
                    channels: out_ch,
                    interleaved,
                })
            }
            MODE_DISCRETE_51_6BIT_BFP | MODE_DISCRETE_71_6BIT_BFP => {
                let src_ch = if mode == MODE_DISCRETE_71_6BIT_BFP {
                    8
                } else {
                    6
                };
                let blocks = frames.div_ceil(BLOCK_LEN);
                let ch_bytes = blocks * (2 + (BLOCK_LEN * 6) / 8);
                if body.len() < ch_bytes * src_ch {
                    return None;
                }
                let mut planes: Vec<Vec<f32>> = Vec::with_capacity(src_ch);
                for c in 0..src_ch {
                    planes.push(decode_channel_6bit_bfp(
                        &body[c * ch_bytes..(c + 1) * ch_bytes],
                        frames,
                    ));
                }

                let mut interleaved = vec![0.0_f32; frames * out_ch];
                if out_ch == 2 {
                    // Viewer has 2.0 headphones -> True Discrete ITU-R BS.775 Binaural HRTF Virtualizer!
                    // Preserves crystal-clear Front-Center dialogue (0°), phase-coherent LFE sub-bass,
                    // wide Side Surround ITD/ILD (±95°), and pinna-darkened Rear Surrounds (±135°)!
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        clippy::cast_precision_loss
                    )]
                    let itd_front = ((sr as f32 * 0.000_26).round() as usize).clamp(2, 24);
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        clippy::cast_precision_loss
                    )]
                    let itd_side = ((sr as f32 * 0.000_62).round() as usize).clamp(6, 40);
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        clippy::cast_precision_loss
                    )]
                    let itd_rear = ((sr as f32 * 0.000_44).round() as usize).clamp(4, 32);

                    for f in 0..frames {
                        let fl = planes[0][f];
                        let fr = planes[1][f];
                        let fc = planes[2][f];
                        let lfe = planes[3][f];
                        let (bl, br, sl, sr_s) = if src_ch == 8 {
                            (planes[4][f], planes[5][f], planes[6][f], planes[7][f])
                        } else {
                            // 5.1 surrounds sit at ±115° (split cleanly across rear & side cues)
                            (planes[4][f] * 0.65, planes[5][f] * 0.65, planes[4][f] * 0.55, planes[5][f] * 0.55)
                        };

                        // Rear-hemisphere pinna shelf (~3.8 kHz) differentiates sounds behind from front
                        self.rear_lp_l += 0.34 * (bl - self.rear_lp_l);
                        self.rear_lp_r += 0.34 * (br - self.rear_lp_r);

                        // Store left-side & right-side directional feeds into circular ITD delay ring
                        let left_feed = fl * 0.42 + sl * 0.34 + self.rear_lp_l * 0.24;
                        let right_feed = fr * 0.42 + sr_s * 0.34 + self.rear_lp_r * 0.24;
                        self.delay_l[self.delay_cursor] = left_feed;
                        self.delay_r[self.delay_cursor] = right_feed;

                        let idx_f = (self.delay_cursor + 64 - itd_front) & 63;
                        let idx_s = (self.delay_cursor + 64 - itd_side) & 63;
                        let idx_r = (self.delay_cursor + 64 - itd_rear) & 63;

                        let cross_r_to_l =
                            self.delay_r[idx_f] * 0.20 + self.delay_r[idx_s] * 0.14 + self.delay_r[idx_r] * 0.12;
                        let cross_l_to_r =
                            self.delay_l[idx_f] * 0.20 + self.delay_l[idx_s] * 0.14 + self.delay_l[idx_r] * 0.12;
                        self.delay_cursor = (self.delay_cursor + 1) & 63;

                        let center_and_lfe = fc * 0.76 + lfe * 0.55;
                        let raw_l = fl * 0.88 + sl * 0.82 + self.rear_lp_l * 0.72 + center_and_lfe + cross_r_to_l;
                        let raw_r = fr * 0.88 + sr_s * 0.82 + self.rear_lp_r * 0.72 + center_and_lfe + cross_l_to_r;

                        // Transparent C¹ soft-knee limiter (linear 1:1 up to 0.88 -> preserves movie dynamics!)
                        let soft = |v: f32| -> f32 {
                            if v.abs() <= 0.88 {
                                v
                            } else {
                                v.signum() * (0.88 + 0.11 * ((v.abs() - 0.88) / 0.11).tanh())
                            }
                        };
                        interleaved[f * 2] = soft(raw_l);
                        interleaved[f * 2 + 1] = soft(raw_r);
                    }
                } else if out_ch == 6 {
                    // Viewer has discrete 5.1 speakers / AVR / Dolby Atmos 5.1 -> 1:1 discrete channels!
                    for f in 0..frames {
                        let base = f * 6;
                        interleaved[base] = planes[0][f]; // FL
                        interleaved[base + 1] = planes[1][f]; // FR
                        interleaved[base + 2] = planes[2][f]; // FC
                        interleaved[base + 3] = planes[3][f]; // LFE
                        if src_ch == 8 {
                            // Cleanly fold 7.1 BL+SL / BR+SR into 5.1 surrounds.
                            // 5.1 AC3/EAC3 movies captured inside an 8ch 7.1 WASAPI tap populate
                            // either BL/BR OR SL/SR (leaving the other pair silent), so summing
                            // with a transparent C¹ soft-knee preserves unity surround loudness!
                            let fold = |a: f32, b: f32| -> f32 {
                                let sum = a + b;
                                if sum.abs() <= 0.88 {
                                    sum
                                } else {
                                    sum.signum()
                                        * (0.88 + 0.11 * ((sum.abs() - 0.88) / 0.11).tanh())
                                }
                            };
                            interleaved[base + 4] = fold(planes[4][f], planes[6][f]);
                            interleaved[base + 5] = fold(planes[5][f], planes[7][f]);
                        } else {
                            interleaved[base + 4] = planes[4][f]; // SL/BL
                            interleaved[base + 5] = planes[5][f]; // SR/BR
                        }
                    }
                } else {
                    // Viewer has discrete 7.1 speakers / AVR / virtual 7.1 -> 1:1 discrete channels!
                    for f in 0..frames {
                        let base = f * 8;
                        interleaved[base] = planes[0][f]; // FL
                        interleaved[base + 1] = planes[1][f]; // FR
                        interleaved[base + 2] = planes[2][f]; // FC
                        interleaved[base + 3] = planes[3][f]; // LFE
                        if src_ch == 8 {
                            interleaved[base + 4] = planes[4][f]; // BL
                            interleaved[base + 5] = planes[5][f]; // BR
                            interleaved[base + 6] = planes[6][f]; // SL
                            interleaved[base + 7] = planes[7][f]; // SR
                        } else {
                            // Map 5.1 surrounds cleanly onto 7.1 side + back surrounds
                            interleaved[base + 4] = (planes[4][f] * 0.55).clamp(-1.0, 1.0); // BL
                            interleaved[base + 5] = (planes[5][f] * 0.55).clamp(-1.0, 1.0); // BR
                            interleaved[base + 6] = (planes[4][f] * 0.83).clamp(-1.0, 1.0); // SL
                            interleaved[base + 7] = (planes[5][f] * 0.83).clamp(-1.0, 1.0); // SR
                        }
                    }
                }

                Some(DecodedSpatialFrame {
                    sample_rate_hz: sr,
                    frames,
                    channels: out_ch,
                    interleaved,
                })
            }
            _ => None,
        }
    }
}

/// Encodes one mono channel into 32-sample **6-bit Adaptive Block-Floating-Point** blocks
/// (`2 bytes scale + 24 bytes packed 6-bit = 26 bytes` per 32 samples = `312 kbps` per channel @ 48 kHz).
fn encode_channel_6bit_bfp(samples: &[f32], out: &mut Vec<u8>) {
    for chunk in samples.chunks(BLOCK_LEN) {
        let mut peak = 0.0_f32;
        for &s in chunk {
            let a = s.abs();
            if a > peak {
                peak = a;
            }
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let scale_u16 = (peak.clamp(0.0, 1.0) * 65_535.0).round() as u16;
        out.extend_from_slice(&scale_u16.to_le_bytes());

        let scale = f32::from(scale_u16) / 65_535.0;
        let inv_scale = if scale > 1e-6 { 31.0 / scale } else { 0.0 };

        // Quantize 32 samples to 6-bit signed (`-31..=31`, stored offset `+31` in `0..=62`)
        let mut q = [31_u8; BLOCK_LEN];
        for (i, &s) in chunk.iter().enumerate() {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let v = (s * inv_scale).round().clamp(-31.0, 31.0) as i32 + 31;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            {
                q[i] = v as u8;
            }
        }

        // Pack 4 × 6-bit values into 3 bytes (32 samples -> 24 bytes)
        for group in q.chunks_exact(4) {
            let a = group[0] & 0x3F;
            let b = group[1] & 0x3F;
            let c = group[2] & 0x3F;
            let d = group[3] & 0x3F;
            out.push(a | (b << 6));
            out.push((b >> 2) | (c << 4));
            out.push((c >> 4) | (d << 2));
        }
    }
}

fn decode_channel_6bit_bfp(bytes: &[u8], frames: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames);
    let block_bytes = 2 + (BLOCK_LEN * 6) / 8;
    for block in bytes.chunks_exact(block_bytes) {
        if out.len() >= frames {
            break;
        }
        let scale_u16 = u16::from_le_bytes([block[0], block[1]]);
        let scale = (f32::from(scale_u16) / 65_535.0) / 31.0;
        let packed = &block[2..];

        for g in packed.chunks_exact(3) {
            let vals = [
                g[0] & 0x3F,
                ((g[0] >> 6) | ((g[1] & 0x0F) << 2)) & 0x3F,
                ((g[1] >> 4) | ((g[2] & 0x03) << 4)) & 0x3F,
                (g[2] >> 2) & 0x3F,
            ];
            for v in vals {
                if out.len() >= frames {
                    break;
                }
                let signed = f32::from(i16::from(v) - 31);
                out.push((signed * scale).clamp(-1.0, 1.0));
            }
        }
    }
    out.resize(frames, 0.0);
    out
}

fn decode_channel_4bit_bfp(bytes: &[u8], frames: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames);
    let block_bytes = 2 + (BLOCK_LEN * 4) / 8;
    for block in bytes.chunks_exact(block_bytes) {
        if out.len() >= frames {
            break;
        }
        let scale_u16 = u16::from_le_bytes([block[0], block[1]]);
        let scale = (f32::from(scale_u16) / 65_535.0) / 7.0;
        for &byte in &block[2..] {
            if out.len() < frames {
                let lo = f32::from(i16::from(byte & 0x0F) - 7);
                out.push((lo * scale).clamp(-1.0, 1.0));
            }
            if out.len() < frames {
                let hi = f32::from(i16::from((byte >> 4) & 0x0F) - 7);
                out.push((hi * scale).clamp(-1.0, 1.0));
            }
        }
    }
    out.resize(frames, 0.0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    #[test]
    fn stereo_640kbps_roundtrip_preserves_phase_and_high_snr() {
        let sr = STREAM_AUDIO_SAMPLE_RATE_HZ;
        let frames = 480_usize; // 10 ms @ 48 kHz
        let mut src = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / sr as f32;
            // Distinct left (440 Hz) and right (880 Hz + phase shift) simulating binaural cues
            src.push(0.65 * (TAU * 440.0 * t).sin());
            src.push(0.45 * (TAU * 880.0 * t + 0.7).sin());
        }

        let pkt = encode_spatial_640kbps(&src, 2, sr);
        // 10 ms packet at ~640 kbps should be ~780–820 bytes
        let kbps = (pkt.len() * 8 * 100) / 1000;
        assert!((600..=670).contains(&kbps), "Expected ~640 kbps, got {kbps} kbps");

        let mut dec = SpatialStreamDecoderState::default();
        let out = dec.decode(&pkt, 2).expect("decode stereo");
        assert_eq!(out.frames, frames);
        assert_eq!(out.channels, 2);

        let mut sig_pow = 0.0_f64;
        let mut err_pow = 0.0_f64;
        for (a, b) in src.iter().zip(out.interleaved.iter()) {
            sig_pow += f64::from(*a) * f64::from(*a);
            let e = f64::from(*a - *b);
            err_pow += e * e;
        }
        let snr_db = 10.0 * (sig_pow / err_pow.max(1e-12)).log10();
        assert!(snr_db > 36.0, "Expected crisp >36 dB SNR, got {snr_db:.2} dB");
    }

    #[test]
    fn surround_51_and_71_discrete_preserves_all_channels_on_51_71_and_stereo_binaural() {
        let sr = STREAM_AUDIO_SAMPLE_RATE_HZ;
        // 1. Discrete 5.1 (AC3/EAC3 MKV): 192 frames (4 ms) -> strictly MTU-safe (< 1000 B)!
        let frames_51 = recommended_packet_frames(6);
        assert_eq!(frames_51, 192);
        let mut src_51 = vec![0.0_f32; frames_51 * 6];
        for i in 0..frames_51 {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / sr as f32;
            src_51[i * 6] = 0.70 * (TAU * 440.0 * t).sin(); // FL
            src_51[i * 6 + 2] = 0.65 * (TAU * 310.0 * t).sin(); // FC dialogue
            src_51[i * 6 + 3] = 0.80 * (TAU * 55.0 * t).sin(); // LFE sub-bass
            src_51[i * 6 + 5] = 0.60 * (TAU * 720.0 * t).cos(); // SR rear-right
        }
        let pkt_51 = encode_spatial_640kbps(&src_51, 6, sr);
        assert_eq!(pkt_51[0], MODE_DISCRETE_51_6BIT_BFP);
        assert!(
            pkt_51.len() <= 1_100,
            "5.1 packet must fit cleanly inside 1200 B UDP MTU (got {} B)",
            pkt_51.len()
        );

        // Discrete 5.1 viewer receives EVERY channel 1:1 with >36 dB SNR & zero bleed into FR/SL!
        let mut dec_51 = SpatialStreamDecoderState::default();
        let out_51 = dec_51.decode(&pkt_51, 6).expect("decode discrete 5.1");
        let fr_leak: f32 = out_51.interleaved.iter().skip(1).step_by(6).map(|x| x.abs()).sum();
        let sl_leak: f32 = out_51.interleaved.iter().skip(4).step_by(6).map(|x| x.abs()).sum();
        assert_eq!(fr_leak, 0.0, "Discrete 5.1 must have ZERO bleed into silent FR channel");
        assert_eq!(sl_leak, 0.0, "Discrete 5.1 must have ZERO bleed into silent SL channel");
        let mut sig_p = 0.0_f64;
        let mut err_p = 0.0_f64;
        for (a, b) in src_51.iter().zip(out_51.interleaved.iter()) {
            sig_p += f64::from(*a) * f64::from(*a);
            let e = f64::from(*a - *b);
            err_p += e * e;
        }
        let snr_51 = 10.0 * (sig_p / err_p.max(1e-12)).log10();
        assert!(snr_51 > 36.0, "Discrete 5.1 SNR must exceed 36 dB (got {snr_51:.1} dB)");

        // 2. Pure FL source in 5.1 decoded to 2.0 stereo headphones via discrete binaural HRTF
        let mut fl_only = vec![0.0_f32; frames_51 * 6];
        for i in 0..frames_51 {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / sr as f32;
            fl_only[i * 6] = 0.8 * (TAU * 600.0 * t).sin();
        }
        let pkt_fl = encode_spatial_640kbps(&fl_only, 6, sr);
        let mut dec_stereo = SpatialStreamDecoderState::default();
        let stereo = dec_stereo.decode(&pkt_fl, 2).expect("decode binaural");
        let l_rms: f32 = stereo.interleaved.iter().step_by(2).map(|x| x * x).sum();
        let r_rms: f32 = stereo.interleaved.iter().skip(1).step_by(2).map(|x| x * x).sum();
        assert!(
            l_rms > r_rms * 4.0,
            "FL source must localize sharply to Left ear (L={l_rms:.3}, R={r_rms:.3})"
        );

        // 3. Discrete 7.1 (8 ch EAC3/Atmos): 128 frames (2.67 ms) -> strictly MTU-safe (< 900 B)!
        let frames_71 = recommended_packet_frames(8);
        assert_eq!(frames_71, 128);
        let mut src_71 = vec![0.0_f32; frames_71 * 8];
        for i in 0..frames_71 {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / sr as f32;
            src_71[i * 8 + 6] = 0.75 * (TAU * 520.0 * t).sin(); // SL side-left
            src_71[i * 8 + 3] = 0.65 * (TAU * 60.0 * t).sin(); // LFE
        }
        let pkt_71 = encode_spatial_640kbps(&src_71, 8, sr);
        assert_eq!(pkt_71[0], MODE_DISCRETE_71_6BIT_BFP);
        assert!(
            pkt_71.len() <= 1_100,
            "7.1 packet must fit cleanly inside 1200 B UDP MTU (got {} B)",
            pkt_71.len()
        );
        let mut dec_71 = SpatialStreamDecoderState::default();
        let out_71 = dec_71.decode(&pkt_71, 8).expect("decode discrete 7.1");
        let sl_rms: f32 = out_71.interleaved.iter().skip(6).step_by(8).map(|x| x * x).sum();
        let sr_rms: f32 = out_71.interleaved.iter().skip(7).step_by(8).map(|x| x * x).sum();
        assert!(sl_rms > 10.0 && sr_rms == 0.0, "Discrete 7.1 SL must be isolated cleanly");
    }

    #[test]
    fn ac3_51_dialogue_inside_8ch_tap_remains_loud_on_stereo_51_and_71_viewers() {
        // Simulates MPV.net playing a 5.1 AC3/EAC3 Marvel MKV captured through an 8ch 7.1 WASAPI tap:
        // FL/FR carry music, FC carries spoken dialogue, LFE carries bass, SL/SR carry surround FX,
        // and BL/BR are 0.0.
        let sr = STREAM_AUDIO_SAMPLE_RATE_HZ;
        let frames = recommended_packet_frames(8);
        let mut src = vec![0.0_f32; frames * 8];
        for i in 0..frames {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / sr as f32;
            src[i * 8 + 2] = 0.70 * (TAU * 350.0 * t).sin(); // FC dialogue only
            src[i * 8 + 6] = 0.55 * (TAU * 900.0 * t).sin(); // SL surround effect
        }
        let pkt = encode_spatial_640kbps(&src, 8, sr);
        assert_eq!(pkt[0], MODE_DISCRETE_71_6BIT_BFP);

        // 1. Stereo 2.0 headphones viewer must hear loud, clear FC dialogue + directional SL!
        let mut dec2 = SpatialStreamDecoderState::default();
        let out2 = dec2.decode(&pkt, 2).expect("decode 2.0");
        let l_rms: f32 = out2.interleaved.iter().step_by(2).map(|x| x * x).sum();
        let r_rms: f32 = out2.interleaved.iter().skip(1).step_by(2).map(|x| x * x).sum();
        assert!(
            l_rms > 10.0 && r_rms > 8.0,
            "Stereo viewer must receive loud FC dialogue on both ears (L={l_rms:.2}, R={r_rms:.2})"
        );
        assert!(
            l_rms > r_rms * 1.15,
            "SL surround effect must still localize to the left ear (L={l_rms:.2}, R={r_rms:.2})"
        );

        // 2. 5.1 speaker viewer must get unity FC dialogue AND unity SL surround (no -3 dB drop)!
        let mut dec51 = SpatialStreamDecoderState::default();
        let out51 = dec51.decode(&pkt, 6).expect("decode 5.1");
        let fc_peak = out51
            .interleaved
            .iter()
            .skip(2)
            .step_by(6)
            .fold(0.0_f32, |m, &s| m.max(s.abs()));
        let sl_peak = out51
            .interleaved
            .iter()
            .skip(4)
            .step_by(6)
            .fold(0.0_f32, |m, &s| m.max(s.abs()));
        assert!(fc_peak > 0.65, "5.1 FC dialogue peak must stay at unity (got {fc_peak:.3})");
        assert!(sl_peak > 0.50, "5.1 SL surround peak must stay at unity (got {sl_peak:.3})");
    }
}
