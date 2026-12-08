//! Native Windows Media Foundation (`IMFSourceReader`) universal audio file decoder.
//!
//! Decodes `.mp3`, `.wav`, `.m4a`, `.aac`, `.flac`, `.ogg`, and `.wma` custom notification &
//! ringtone sound files into clean stereo `f32` PCM (48 kHz max 15 seconds) with zero external
//! dependencies.

use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Media::MediaFoundation::{
    MFAudioFormat_Float, MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Audio,
    MFStartup, MFSTARTUP_NOSOCKET, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

/// Maximum custom sound clip duration (15 seconds at 48 kHz = 720,000 stereo frames).
const MAX_DECODED_SECONDS: usize = 15;

/// Decodes an audio file (`mp3`, `wav`, `m4a`, `flac`, `ogg`, `aac`, `wma`) into
/// `(sample_rate_hz, left_f32, right_f32)` using Windows Media Foundation `IMFSourceReader`.
pub fn decode_audio_file_stereo_f32(path: &Path) -> Result<(u32, Vec<f32>, Vec<f32>), String> {
    if !path.exists() {
        return Err("El archivo de audio seleccionado no existe.".to_owned());
    }

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
            .map_err(|e| format!("No se pudo inicializar Media Foundation: {e}"))?;

        let wide_path: Vec<u16> = path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let reader = MFCreateSourceReaderFromURL(PCWSTR(wide_path.as_ptr()), None)
            .map_err(|e| format!("No se pudo abrir el archivo de audio: {e}"))?;

        let out_type = MFCreateMediaType()
            .map_err(|e| format!("Error creando tipo de audio MF: {e}"))?;
        out_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .map_err(|e| format!("Error configurando tipo mayor de audio: {e}"))?;
        out_type
            .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)
            .map_err(|e| format!("Error configurando formato Float PCM: {e}"))?;
        out_type
            .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)
            .map_err(|e| format!("Error configurando estéreo: {e}"))?;
        out_type
            .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)
            .map_err(|e| format!("Error configurando 48 kHz: {e}"))?;
        out_type
            .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 32)
            .map_err(|e| format!("Error configurando 32-bit float: {e}"))?;

        reader
            .SetCurrentMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, None, &out_type)
            .map_err(|e| format!("Formato de audio no compatible: {e}"))?;

        let actual_type = reader
            .GetCurrentMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32)
            .map_err(|e| format!("Error consultando formato decodificado: {e}"))?;
        let sr = actual_type
            .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
            .unwrap_or(48_000)
            .clamp(8_000, 192_000);
        let ch = actual_type
            .GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)
            .unwrap_or(2)
            .clamp(1, 8) as usize;

        let max_frames = (sr as usize).saturating_mul(MAX_DECODED_SECONDS);
        let mut left = Vec::with_capacity((sr as usize).min(48_000 * 4));
        let mut right = Vec::with_capacity((sr as usize).min(48_000 * 4));

        while left.len() < max_frames {
            let mut stream_flags = 0_u32;
            let mut sample_opt = None;
            reader
                .ReadSample(
                    MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                    0,
                    None,
                    Some(&mut stream_flags),
                    None,
                    Some(&mut sample_opt),
                )
                .map_err(|e| format!("Error leyendo muestras de audio: {e}"))?;

            if let Some(sample) = sample_opt {
                if let Ok(buffer) = sample.ConvertToContiguousBuffer() {
                    let mut ptr = std::ptr::null_mut();
                    let mut cur_len = 0_u32;
                    if buffer.Lock(&mut ptr, None, Some(&mut cur_len)).is_ok() {
                        if !ptr.is_null() && cur_len >= 4 {
                            let bytes = std::slice::from_raw_parts(ptr, cur_len as usize);
                            let float_count = bytes.len() / 4;
                            let frame_count = float_count / ch;
                            for f in 0..frame_count {
                                if left.len() >= max_frames {
                                    break;
                                }
                                let b0 = f * ch * 4;
                                let s_l = f32::from_le_bytes([
                                    bytes[b0],
                                    bytes[b0 + 1],
                                    bytes[b0 + 2],
                                    bytes[b0 + 3],
                                ])
                                .clamp(-1.0, 1.0);
                                let s_r = if ch >= 2 {
                                    let b1 = b0 + 4;
                                    f32::from_le_bytes([
                                        bytes[b1],
                                        bytes[b1 + 1],
                                        bytes[b1 + 2],
                                        bytes[b1 + 3],
                                    ])
                                    .clamp(-1.0, 1.0)
                                } else {
                                    s_l
                                };
                                left.push(s_l);
                                right.push(s_r);
                            }
                        }
                        let _ = buffer.Unlock();
                    }
                }
            }

            if (stream_flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32)) != 0 {
                break;
            }
        }

        if left.is_empty() {
            return Err("El archivo de audio no contiene muestras reproducibles.".to_owned());
        }

        // Normalize gently if peak is excessive so custom sounds never blast ears
        let peak = left
            .iter()
            .chain(right.iter())
            .fold(0.0_f32, |m, &s| m.max(s.abs()));
        if peak > 0.88 {
            let scale = 0.85 / peak;
            for s in &mut left {
                *s *= scale;
            }
            for s in &mut right {
                *s *= scale;
            }
        }

        Ok((sr, left, right))
    }
}
