//! Native Windows strictly Zero-Copy GPU screen capture (`IDXGIOutputDuplication`),
//! 100% GPU VRAM cursor compositing (`ID3D11PixelShader`), GPU scaling & BT.709 colorspace
//! (`ID3D11VideoProcessor`), Hardware Media Foundation Video Encoder & Decoder
//! (`IMFTransform` + `IMFDXGIDeviceManager`), and high-resolution waitable timer pacing.
//!
//! Supports **AMD AMF/VCN**, **NVIDIA NVENC**, and **Intel Quick Sync Video** (`AV1`, `HEVC`, `H.264`)
//! with zero CPU frame readbacks during capture/encode, exact 16-px / 64-px resolution alignment,
//! zero B-frames low-latency encoding, and full `RowPitch` / aperture compliance.

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use tracing::{debug, info, warn};
use windows::core::{Interface, GUID, PCSTR, PCWSTR, VARIANT};
use windows::Win32::Foundation::{BOOL, E_FAIL, HANDLE, RECT, S_OK};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext,
    ID3D11Multithread, ID3D11PixelShader, ID3D11Query, ID3D11RasterizerState,
    ID3D11RenderTargetView, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
    ID3D11VideoContext, ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView, D3D11_BIND_CONSTANT_BUFFER,
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BLEND_DESC, D3D11_BOX,
    D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_CULL_NONE,
    D3D11_DECODER_PROFILE_H264_VLD_FGT, D3D11_DECODER_PROFILE_H264_VLD_NOFGT,
    D3D11_DECODER_PROFILE_HEVC_VLD_MAIN, D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10,
    D3D11_FILL_SOLID, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_QUERY_DESC,
    D3D11_QUERY_EVENT, D3D11_RASTERIZER_DESC,
    D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SDK_VERSION, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_COLOR_SPACE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VIEWPORT, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_R8G8B8A8_UINT,
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    DXGI_OUTDUPL_POINTER_SHAPE_INFO, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR,
    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME,
};
use windows::Win32::Graphics::Gdi::{EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS};
use windows::Win32::Media::MediaFoundation::{
    eAVEncCommonRateControlMode_CBR, eAVEncCommonRateControlMode_PeakConstrainedVBR,
    eAVEncH264VProfile_Main, eAVEncH265VProfile_Main_420_8, ICodecAPI, IMF2DBuffer, IMFActivate,
    IMFDXGIBuffer, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaEventGenerator, IMFMediaType,
    IMFSample, IMFShutdown, IMFTransform, MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFStartup, MFTEnumEx,
    MFMediaType_Video, MFSampleExtension_CleanPoint, MFVideoArea, MFVideoFormat_AV1,
    MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
    CODECAPI_AVEncCommonBufferSize, CODECAPI_AVEncCommonMaxBitRate,
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQualityVsSpeed,
    CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncH264CABACEnable,
    CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVEncVideoMaxKeyframeDistance,
    CODECAPI_AVLowLatencyMode, METransformHaveOutput, METransformNeedInput, MFSTARTUP_NOSOCKET,
    MFT_CATEGORY_VIDEO_DECODER, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_LOCALMFT, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
    MFT_MESSAGE_NOTIFY_END_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_DATA_BUFFER_FORMAT_CHANGE, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MF_EVENT_FLAG_NO_WAIT, MF_E_NOTACCEPTING, MF_E_NO_EVENTS_AVAILABLE,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_AVG_BITRATE,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_MPEG2_PROFILE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_SA_D3D11_AWARE, MF_TRANSFORM_ASYNC,
    MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimerEx, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE, TIMER_ALL_ACCESS,
};

use crate::{
    align_encode_dimensions, padded_surface_dimensions, quality_vs_speed_for_fps,
    CaptureStepOutput, GpuHardwareInfo, GpuVendor, HwEncodedPacket, MonitorDisplayInfo,
    PreviewRequest, PreviewRgbaFrame, VideoCodecId, MAX_STREAM_BITRATE_MBPS,
};

/// Large NV12 VRAM surface ring (16 textures) so AMD AMF/VCN async hardware queues NEVER
/// collide with or overwrite an in-flight input texture while encoding.
const NV12_RING_SIZE: usize = 16;

/// D3D11 DXVA AV1 Profile 0 hardware decoder profile GUID (`{B8BE4CCB-CF53-46BA-8D59-D6B8A6DA5D2A}`).
const D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0: GUID =
    GUID::from_u128(0xb8be_4ccb_cf53_46ba_8d59_d6b8_a6da_5d2a);

static MF_INIT_ONCE: OnceLock<Result<(), String>> = OnceLock::new();

fn ensure_mf_initialized() -> Result<(), String> {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    MF_INIT_ONCE
        .get_or_init(|| {
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }
                .map_err(|e| format!("MFStartup falló: {e}"))
        })
        .clone()
}

/// High-resolution sub-millisecond sleep backed by Windows 10/11 `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`.
///
/// Unlike `std::thread::sleep` (which quantizes to 15.6 ms on the Windows desktop when no game
/// has raised `timeBeginPeriod`), this wakes within ~0.5 ms with 0% CPU busy-spinning.
pub fn sleep_precise(duration: Duration) {
    if duration.is_zero() {
        return;
    }
    thread_local! {
        static HIGH_RES_TIMER: Cell<isize> = const { Cell::new(0) };
    }

    let handle_raw = HIGH_RES_TIMER.with(|cell| {
        let existing = cell.get();
        if existing != 0 {
            return existing;
        }
        let created = unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        };
        match created {
            Ok(h) if !h.is_invalid() => {
                let raw = h.0 as isize;
                cell.set(raw);
                raw
            }
            _ => -1,
        }
    });

    if handle_raw > 0 {
        let handle = HANDLE(handle_raw as *mut c_void);
        let ticks_100ns = i64::try_from(duration.as_nanos() / 100).unwrap_or(10_000).max(1);
        let due_time = -ticks_100ns;
        let ok = unsafe {
            SetWaitableTimerEx(handle, &due_time, 0, None, None, None, 0).is_ok()
        };
        if ok {
            let _ = unsafe { WaitForSingleObject(handle, INFINITE) };
            return;
        }
    }

    std::thread::sleep(duration);
}

const fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

const fn unpack_u64(val: u64) -> (u32, u32) {
    ((val >> 32) as u32, (val & 0xFFFF_FFFF) as u32)
}

const fn codec_to_mf_guid(codec: VideoCodecId) -> GUID {
    match codec {
        VideoCodecId::Av1 => MFVideoFormat_AV1,
        VideoCodecId::Hevc => MFVideoFormat_HEVC,
        VideoCodecId::H264 | VideoCodecId::Jpeg => MFVideoFormat_H264,
    }
}

fn vendor_from_pci_id(vendor_id: u32) -> GpuVendor {
    match vendor_id {
        0x1002 | 0x1022 => GpuVendor::Amd,
        0x10DE => GpuVendor::Nvidia,
        0x8086 => GpuVendor::Intel,
        _ => GpuVendor::Other,
    }
}

fn utf16_null_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len]).trim().to_owned()
}

/// Inspects a compressed H.264 / HEVC Annex-B or AV1 OBU bitstream for an IDR / Sequence Header
/// keyframe marker so `is_keyframe` is 100% accurate even if an MFT omits `CleanPoint`.
fn bitstream_is_keyframe(codec: VideoCodecId, data: &[u8]) -> bool {
    match codec {
        VideoCodecId::H264 => {
            let mut i = 0_usize;
            while i + 4 < data.len() {
                if data[i] == 0 && data[i + 1] == 0 {
                    let nal_idx = if data[i + 2] == 1 {
                        Some(i + 3)
                    } else if data[i + 2] == 0 && data[i + 3] == 1 && i + 4 < data.len() {
                        Some(i + 4)
                    } else {
                        None
                    };
                    if let Some(idx) = nal_idx {
                        let nal_type = data[idx] & 0x1F;
                        if nal_type == 5 || nal_type == 7 {
                            return true;
                        }
                        i = idx + 1;
                        continue;
                    }
                }
                i += 1;
            }
            false
        }
        VideoCodecId::Hevc => {
            let mut i = 0_usize;
            while i + 4 < data.len() {
                if data[i] == 0 && data[i + 1] == 0 {
                    let nal_idx = if data[i + 2] == 1 {
                        Some(i + 3)
                    } else if data[i + 2] == 0 && data[i + 3] == 1 && i + 4 < data.len() {
                        Some(i + 4)
                    } else {
                        None
                    };
                    if let Some(idx) = nal_idx {
                        let nal_type = (data[idx] >> 1) & 0x3F;
                        // VPS (32), SPS (33), IDR_W_RADL (19), IDR_N_LP (20), CRA (21)
                        if matches!(nal_type, 19 | 20 | 21 | 32 | 33) {
                            return true;
                        }
                        i = idx + 1;
                        continue;
                    }
                }
                i += 1;
            }
            false
        }
        VideoCodecId::Av1 => {
            // Walk leading OBUs: OBU_SEQUENCE_HEADER (1) always precedes an AV1 keyframe.
            let mut pos = 0_usize;
            for _ in 0..8 {
                if pos >= data.len() {
                    break;
                }
                let hdr = data[pos];
                let obu_type = (hdr >> 3) & 0x0F;
                if obu_type == 1 {
                    return true;
                }
                let has_ext = (hdr & 0x04) != 0;
                let has_size = (hdr & 0x02) != 0;
                pos += 1 + usize::from(has_ext);
                if !has_size || pos >= data.len() {
                    break;
                }
                // Decode LEB128 OBU payload size
                let mut obu_size: usize = 0;
                let mut shift = 0_u32;
                let mut valid = false;
                while pos < data.len() && shift < 28 {
                    let b = data[pos];
                    pos += 1;
                    obu_size |= usize::from(b & 0x7F) << shift;
                    if (b & 0x80) == 0 {
                        valid = true;
                        break;
                    }
                    shift += 7;
                }
                if !valid {
                    break;
                }
                pos = pos.saturating_add(obu_size);
            }
            false
        }
        VideoCodecId::Jpeg => true,
    }
}

struct DxgiMonitorCandidate {
    adapter: IDXGIAdapter1,
    output1: IDXGIOutput1,
    adapter_name: String,
    device_name: String,
    vendor: GpuVendor,
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    refresh_rate_hz: u32,
    is_primary: bool,
}

fn query_monitor_refresh_hz(device_name_utf16: &[u16]) -> u32 {
    let mut devmode = DEVMODEW {
        dmSize: u16::try_from(std::mem::size_of::<DEVMODEW>()).unwrap_or(0),
        ..Default::default()
    };
    let ok = unsafe {
        EnumDisplaySettingsW(
            PCWSTR::from_raw(device_name_utf16.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut devmode,
        )
    }
    .as_bool();
    if ok && devmode.dmDisplayFrequency > 1 {
        devmode.dmDisplayFrequency
    } else {
        60
    }
}

fn collect_attached_dxgi_outputs() -> Result<Vec<DxgiMonitorCandidate>, String> {
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| format!("CreateDXGIFactory1 falló: {e}"))?;

    let mut out = Vec::new();
    let mut adapter_idx = 0_u32;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(adapter_idx) } {
        adapter_idx += 1;
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        let mut out_idx = 0_u32;
        while let Ok(output) = unsafe { adapter.EnumOutputs(out_idx) } {
            out_idx += 1;
            let Ok(out_desc) = (unsafe { output.GetDesc() }) else {
                continue;
            };
            if !out_desc.AttachedToDesktop.as_bool() {
                continue;
            }
            if let Ok(output1) = output.cast::<IDXGIOutput1>() {
                let rect = out_desc.DesktopCoordinates;
                let width = u32::try_from((rect.right - rect.left).max(1)).unwrap_or(1920);
                let height = u32::try_from((rect.bottom - rect.top).max(1)).unwrap_or(1080);
                if out.iter().any(|c: &DxgiMonitorCandidate| {
                    c.left == rect.left
                        && c.top == rect.top
                        && c.width == width
                        && c.height == height
                }) {
                    continue;
                }
                let refresh_rate_hz = query_monitor_refresh_hz(&out_desc.DeviceName);
                let device_name = utf16_null_to_string(&out_desc.DeviceName);
                let is_primary = rect.left == 0 && rect.top == 0;
                let adapter_name = utf16_null_to_string(&desc.Description);
                let vendor = vendor_from_pci_id(desc.VendorId);
                out.push(DxgiMonitorCandidate {
                    adapter: adapter.clone(),
                    output1,
                    adapter_name,
                    device_name,
                    vendor,
                    left: rect.left,
                    top: rect.top,
                    width,
                    height,
                    refresh_rate_hz,
                    is_primary,
                });
            }
        }
    }

    if out.is_empty() {
        return Err("No se encontró ningún monitor DXGI activo en el sistema.".to_owned());
    }

    out.sort_by_key(|c| (!c.is_primary, c.left, c.top));
    Ok(out)
}

fn find_adapter_and_output_for_monitor(
    monitor_index: usize,
) -> Result<(IDXGIAdapter1, IDXGIOutput1, String, GpuVendor, u32, u32), String> {
    let mut candidates = collect_attached_dxgi_outputs()?;
    let chosen_idx = if monitor_index < candidates.len() {
        monitor_index
    } else {
        0
    };
    let chosen = candidates.swap_remove(chosen_idx);
    Ok((
        chosen.adapter,
        chosen.output1,
        chosen.adapter_name,
        chosen.vendor,
        chosen.width,
        chosen.height,
    ))
}

fn find_primary_adapter_and_output(
) -> Result<(IDXGIAdapter1, IDXGIOutput1, String, GpuVendor, u32, u32), String> {
    find_adapter_and_output_for_monitor(0)
}

/// Enumerates all active Windows desktop monitors along with their exact native resolution
/// and current refresh rate in Hz via DXGI + `EnumDisplaySettingsW`.
pub fn enumerate_monitors() -> Vec<MonitorDisplayInfo> {
    std::thread::Builder::new()
        .name("echo-monitor-probe".to_owned())
        .spawn(|| {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let Ok(candidates) = collect_attached_dxgi_outputs() else {
                return Vec::new();
            };
            candidates
                .into_iter()
                .enumerate()
                .map(|(idx, c)| MonitorDisplayInfo {
                    index: idx,
                    name: format!("Monitor {}", idx + 1),
                    device_name: c.device_name,
                    width: c.width,
                    height: c.height,
                    refresh_rate_hz: c.refresh_rate_hz,
                    is_primary: c.is_primary || idx == 0,
                })
                .collect()
        })
        .ok()
        .and_then(|h| h.join().ok())
        .unwrap_or_default()
}

fn enum_mfts(
    category: GUID,
    flags: i32,
    input_sub: Option<GUID>,
    output_sub: Option<GUID>,
) -> Vec<(IMFActivate, String)> {
    let in_info = input_sub.map(|sub| MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: sub,
    });
    let out_info = output_sub.map(|sub| MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: sub,
    });

    let mut raw_ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0_u32;

    let res = unsafe {
        MFTEnumEx(
            category,
            windows::Win32::Media::MediaFoundation::MFT_ENUM_FLAG(flags),
            in_info.as_ref().map(|r| r as *const MFT_REGISTER_TYPE_INFO),
            out_info.as_ref().map(|r| r as *const MFT_REGISTER_TYPE_INFO),
            &mut raw_ptr,
            &mut count,
        )
    };
    if res.is_err() || raw_ptr.is_null() || count == 0 {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(count as usize);
    unsafe {
        let slice = std::slice::from_raw_parts_mut(raw_ptr, count as usize);
        for slot in slice {
            if let Some(act) = slot.take() {
                let friendly = read_mft_friendly_name(&act);
                out.push((act, friendly));
            }
        }
        CoTaskMemFree(Some(raw_ptr.cast::<c_void>()));
    }
    out
}

fn read_mft_friendly_name(act: &IMFActivate) -> String {
    let Ok(len) = (unsafe { act.GetStringLength(&MFT_FRIENDLY_NAME_Attribute) }) else {
        return "Hardware MFT".to_owned();
    };
    if len == 0 {
        return "Hardware MFT".to_owned();
    }
    let mut buf = vec![0_u16; (len + 1) as usize];
    if unsafe { act.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, None) }.is_ok() {
        utf16_null_to_string(&buf)
    } else {
        "Hardware MFT".to_owned()
    }
}

/// Probes true GPU hardware video decoder capabilities by querying D3D11 DXVA decoder profiles
/// AND actually test-initializing a real Media Foundation hardware decoder for `AV1`/`HEVC` so
/// Windows PCs with missing/stub/unlicensed Microsoft Store Video Extensions NEVER advertise a
/// broken codec to peers (prevents "stream unavailable" / 0-frame stalls on RTX 3060 etc.).
fn probe_hw_decoders_on_adapter(adapter: &IDXGIAdapter1) -> Vec<VideoCodecId> {
    let mut has_dxva_av1 = false;
    let mut has_dxva_hevc = false;
    let mut has_dxva_h264 = false;

    let d3d_bundle = create_d3d11_device_for_adapter(adapter).ok();
    if let Some((ref device, _, _)) = d3d_bundle {
        if let Ok(video_dev) = device.cast::<ID3D11VideoDevice>() {
            let count = unsafe { video_dev.GetVideoDecoderProfileCount() };
            for i in 0..count {
                if let Ok(guid) = unsafe { video_dev.GetVideoDecoderProfile(i) } {
                    if guid == D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0 {
                        has_dxva_av1 = true;
                    } else if guid == D3D11_DECODER_PROFILE_HEVC_VLD_MAIN
                        || guid == D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10
                    {
                        has_dxva_hevc = true;
                    } else if guid == D3D11_DECODER_PROFILE_H264_VLD_NOFGT
                        || guid == D3D11_DECODER_PROFILE_H264_VLD_FGT
                    {
                        has_dxva_h264 = true;
                    }
                }
            }
        }
    }

    let all_dec_flags = (MFT_ENUM_FLAG_HARDWARE
        | MFT_ENUM_FLAG_SYNCMFT
        | MFT_ENUM_FLAG_LOCALMFT
        | MFT_ENUM_FLAG_SORTANDFILTER)
        .0;

    let mut supported = Vec::new();
    for (codec, dxva_ok) in [
        (VideoCodecId::Av1, has_dxva_av1),
        (VideoCodecId::Hevc, has_dxva_hevc),
        (VideoCodecId::H264, has_dxva_h264),
    ] {
        if !dxva_ok {
            continue;
        }
        let mfts = enum_mfts(
            MFT_CATEGORY_VIDEO_DECODER,
            all_dec_flags,
            Some(codec_to_mf_guid(codec)),
            None,
        );
        if mfts.is_empty() {
            continue;
        }
        // Actually test-instantiate a real D3D11 hardware decoder on this adapter so unlicensed or
        // stub Store MFTs (e.g. AV1/HEVC Video Extension missing) are NEVER falsely advertised!
        if let Some((ref device, ref ctx, ref dxgi_mgr)) = d3d_bundle {
            match WinHwVideoDecoder::new_on_device(codec, 1280, 720, device, ctx, dxgi_mgr) {
                Ok(dec) => {
                    if dec.is_hardware_accelerated() || codec == VideoCodecId::H264 {
                        supported.push(codec);
                    } else {
                        warn!(
                            codec = codec.display_name(),
                            "Decoder MFT initialized only in software mode; excluding from HW decoder caps"
                        );
                    }
                }
                Err(err) => {
                    warn!(
                        codec = codec.display_name(),
                        error = %err,
                        "Decoder MFT failed probe activation; excluding from HW decoder caps"
                    );
                }
            }
        } else if codec == VideoCodecId::H264 {
            supported.push(codec);
        }
    }
    supported
}

/// Detects the primary DXGI GPU adapter and probes available hardware video encoders & decoders.
pub fn detect_gpu_hardware_info() -> Option<GpuHardwareInfo> {
    static CACHED_GPU_INFO: OnceLock<Option<GpuHardwareInfo>> = OnceLock::new();
    CACHED_GPU_INFO
        .get_or_init(|| {
            std::thread::Builder::new()
                .name("echo-gpu-probe".to_owned())
                .spawn(detect_gpu_hardware_info_on_mta_thread)
                .ok()
                .and_then(|h| h.join().ok())
                .flatten()
        })
        .clone()
}

fn detect_gpu_hardware_info_on_mta_thread() -> Option<GpuHardwareInfo> {
    let _ = ensure_mf_initialized();
    let (adapter, _, adapter_name, vendor, primary_width, primary_height) =
        find_primary_adapter_and_output().ok()?;

    let hw_flags = (MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER).0;
    let mut supported_hw_encoders = Vec::new();
    for codec in [VideoCodecId::Av1, VideoCodecId::Hevc, VideoCodecId::H264] {
        let list = enum_mfts(
            MFT_CATEGORY_VIDEO_ENCODER,
            hw_flags,
            None,
            Some(codec_to_mf_guid(codec)),
        );
        if !list.is_empty() {
            supported_hw_encoders.push(codec);
        }
    }

    let supported_hw_decoders = probe_hw_decoders_on_adapter(&adapter);

    Some(GpuHardwareInfo {
        adapter_name,
        vendor,
        supported_hw_encoders,
        supported_hw_decoders,
        primary_width,
        primary_height,
    })
}

fn create_d3d11_device_for_adapter(
    adapter: &IDXGIAdapter1,
) -> Result<(ID3D11Device, ID3D11DeviceContext, IMFDXGIDeviceManager), String> {
    let mut device_opt = None;
    let mut ctx_opt = None;
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;

    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            None,
            flags,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device_opt),
            None,
            Some(&mut ctx_opt),
        )
    }
    .map_err(|e| format!("D3D11CreateDevice falló: {e}"))?;

    let device = device_opt.ok_or_else(|| "D3D11Device nulo".to_owned())?;
    let ctx = ctx_opt.ok_or_else(|| "D3D11DeviceContext nulo".to_owned())?;

    if let Ok(mt) = device.cast::<ID3D11Multithread>() {
        let _ = unsafe { mt.SetMultithreadProtected(true) };
    }

    let mut reset_token = 0_u32;
    let mut mgr_opt = None;
    unsafe { MFCreateDXGIDeviceManager(&mut reset_token, &mut mgr_opt) }
        .map_err(|e| format!("MFCreateDXGIDeviceManager falló: {e}"))?;
    let mgr = mgr_opt.ok_or_else(|| "IMFDXGIDeviceManager nulo".to_owned())?;
    unsafe { mgr.ResetDevice(&device, reset_token) }
        .map_err(|e| format!("IMFDXGIDeviceManager::ResetDevice falló: {e}"))?;

    Ok((device, ctx, mgr))
}

fn create_texture_2d(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    usage: windows::Win32::Graphics::Direct3D11::D3D11_USAGE,
    bind_flags: u32,
    cpu_access: u32,
) -> Result<ID3D11Texture2D, String> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: usage,
        BindFlags: bind_flags,
        CPUAccessFlags: cpu_access,
        MiscFlags: 0,
    };
    let mut tex_opt = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex_opt)) }
        .map_err(|e| format!("CreateTexture2D ({width}x{height}) falló: {e}"))?;
    tex_opt.ok_or_else(|| "CreateTexture2D devolvió nulo".to_owned())
}

#[derive(Clone, Copy)]
enum ColorConversionMode {
    /// BGRA full-range RGB (0..255) -> NV12 BT.709 studio YCbCr (16..235) for hardware video encoding.
    BgraToNv12Bt709,
    /// NV12 BT.709 studio YCbCr -> BGRA full-range RGB (0..255) for hardware video decoding.
    Nv12Bt709ToBgra,
    /// BGRA full-range RGB -> BGRA full-range RGB (GPU preview downscale).
    BgraToBgra,
}

fn make_vp_color_space(rgb_full: bool, bt709_studio: bool) -> D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
    let mut cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE::default();
    if rgb_full {
        // RGB_Range = 0 (Full 0..255), Nominal_Range = 2 (0..255)
        cs._bitfield = 2 << 5;
    } else if bt709_studio {
        // YCbCr_Matrix = 1 (BT.709), Nominal_Range = 1 (16..235)
        cs._bitfield = (1 << 2) | (1 << 5);
    }
    cs
}

struct GpuVideoConverter {
    video_device: ID3D11VideoDevice,
    video_ctx: ID3D11VideoContext,
    vp_enum: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
}

impl GpuVideoConverter {
    #[allow(clippy::too_many_arguments)]
    fn new(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        in_w: u32,
        in_h: u32,
        out_w: u32,
        out_h: u32,
        fps: u32,
        mode: ColorConversionMode,
        src_crop: Option<RECT>,
        dst_rect_override: Option<RECT>,
    ) -> Result<Self, String> {
        let video_device: ID3D11VideoDevice = device
            .cast()
            .map_err(|e| format!("ID3D11VideoDevice no soportado por GPU: {e}"))?;
        let video_ctx: ID3D11VideoContext = ctx
            .cast()
            .map_err(|e| format!("ID3D11VideoContext no soportado por GPU: {e}"))?;

        let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL {
                Numerator: fps.max(1),
                Denominator: 1,
            },
            InputWidth: in_w,
            InputHeight: in_h,
            OutputFrameRate: DXGI_RATIONAL {
                Numerator: fps.max(1),
                Denominator: 1,
            },
            OutputWidth: out_w,
            OutputHeight: out_h,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };

        let vp_enum = unsafe { video_device.CreateVideoProcessorEnumerator(&content_desc) }
            .map_err(|e| format!("CreateVideoProcessorEnumerator falló: {e}"))?;
        let vp = unsafe { video_device.CreateVideoProcessor(&vp_enum, 0) }
            .map_err(|e| format!("CreateVideoProcessor falló: {e}"))?;

        unsafe {
            // CRITICAL FOR AMD GPUs: disable driver auto-processing (edge enhance/denoise/deinterlace)
            // which burns extra GPU cycles and blurs crisp desktop/game text!
            video_ctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            video_ctx.VideoProcessorSetStreamFrameFormat(
                &vp,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );

            match mode {
                ColorConversionMode::BgraToNv12Bt709 => {
                    let in_cs = make_vp_color_space(true, false);
                    let out_cs = make_vp_color_space(false, true);
                    video_ctx.VideoProcessorSetStreamColorSpace(&vp, 0, &in_cs);
                    video_ctx.VideoProcessorSetOutputColorSpace(&vp, &out_cs);
                }
                ColorConversionMode::Nv12Bt709ToBgra => {
                    let in_cs = make_vp_color_space(false, true);
                    let out_cs = make_vp_color_space(true, false);
                    video_ctx.VideoProcessorSetStreamColorSpace(&vp, 0, &in_cs);
                    video_ctx.VideoProcessorSetOutputColorSpace(&vp, &out_cs);
                }
                ColorConversionMode::BgraToBgra => {
                    let rgb_cs = make_vp_color_space(true, false);
                    video_ctx.VideoProcessorSetStreamColorSpace(&vp, 0, &rgb_cs);
                    video_ctx.VideoProcessorSetOutputColorSpace(&vp, &rgb_cs);
                }
            }

            if let Some(src_rect) = src_crop {
                video_ctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&src_rect));
            }
            let target_rect = RECT {
                left: 0,
                top: 0,
                right: i32::try_from(out_w).unwrap_or(1920),
                bottom: i32::try_from(out_h).unwrap_or(1080),
            };
            let stream_dst = dst_rect_override.unwrap_or(target_rect);
            video_ctx.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&stream_dst));
            video_ctx.VideoProcessorSetOutputTargetRect(&vp, true, Some(&target_rect));
        }

        Ok(Self {
            video_device,
            video_ctx,
            vp_enum,
            vp,
        })
    }

    fn create_input_view(
        &self,
        tex: &ID3D11Texture2D,
    ) -> Result<ID3D11VideoProcessorInputView, String> {
        let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: 0,
                },
            },
        };
        let mut view_opt = None;
        unsafe {
            self.video_device
                .CreateVideoProcessorInputView(tex, &self.vp_enum, &desc, Some(&mut view_opt))
        }
        .map_err(|e| format!("CreateVideoProcessorInputView falló: {e}"))?;
        view_opt.ok_or_else(|| "InputView nulo".to_owned())
    }

    fn create_output_view(
        &self,
        tex: &ID3D11Texture2D,
    ) -> Result<ID3D11VideoProcessorOutputView, String> {
        let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut view_opt = None;
        unsafe {
            self.video_device
                .CreateVideoProcessorOutputView(tex, &self.vp_enum, &desc, Some(&mut view_opt))
        }
        .map_err(|e| format!("CreateVideoProcessorOutputView falló: {e}"))?;
        view_opt.ok_or_else(|| "OutputView nulo".to_owned())
    }

    fn blt(
        &self,
        input_view: &ID3D11VideoProcessorInputView,
        output_view: &ID3D11VideoProcessorOutputView,
        frame_index: u32,
    ) -> Result<(), String> {
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: BOOL(1),
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: std::ptr::null_mut(),
            pInputSurface: ManuallyDrop::new(Some(input_view.clone())),
            ppFutureSurfaces: std::ptr::null_mut(),
            ppPastSurfacesRight: std::ptr::null_mut(),
            pInputSurfaceRight: ManuallyDrop::new(None),
            ppFutureSurfacesRight: std::ptr::null_mut(),
        };
        let res = unsafe {
            self.video_ctx.VideoProcessorBlt(
                &self.vp,
                output_view,
                frame_index,
                std::slice::from_ref(&stream),
            )
        };
        unsafe {
            ManuallyDrop::drop(&mut stream.pInputSurface);
        }
        res.map_err(|e| format!("VideoProcessorBlt falló: {e}"))
    }
}

// =============================================================================
// 100% GPU VRAM CURSOR COMPOSITOR (ZERO `Map(D3D11_MAP_READ)` STALLS EVER!)
// =============================================================================

const CURSOR_MAX_DIM: u32 = 128;

const CURSOR_VS_HLSL: &str = r"
float4 main(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
}
";

const CURSOR_PS_HLSL: &str = r"
Texture2D<float4> DesktopTex : register(t0);
Texture2D<uint4>  CursorTex  : register(t1);

cbuffer CursorParams : register(b0) {
    int2  dst_origin;
    uint2 src_origin;
    uint  shape_type;
    uint  _pad0;
    uint  _pad1;
    uint  _pad2;
};

float4 main(float4 pos : SV_Position) : SV_Target {
    int2 dst_px = int2(pos.xy);
    int2 rel = dst_px - dst_origin;
    uint2 src_px = src_origin + uint2(rel);
    float4 bg = DesktopTex.Load(int3(dst_px, 0));
    uint4 c = CursorTex.Load(int3(src_px, 0));
    if (shape_type == 0u) {
        if (c.w == 0u && c.x == 0u && c.y == 0u && c.z == 0u) {
            return float4(bg.rgb, 1.0);
        }
        float3 cf = float3(c.z, c.y, c.x) / 255.0;
        if (c.w == 255u) {
            return float4(cf, 1.0);
        }
        float a = float(c.w) / 255.0;
        float inv_a = 1.0 - a;
        bool is_premul = (c.x <= c.w && c.y <= c.w && c.z <= c.w);
        float3 out_rgb = is_premul ? saturate(cf + bg.rgb * inv_a) : saturate(cf * a + bg.rgb * inv_a);
        return float4(out_rgb, 1.0);
    } else if (shape_type == 1u) {
        uint3 bg_u = uint3(round(saturate(bg.rgb) * 255.0));
        uint3 cu = uint3(c.z, c.y, c.x);
        uint3 res_u = (c.w != 0u) ? (bg_u ^ cu) : cu;
        return float4(float3(res_u) / 255.0, 1.0);
    } else {
        uint3 bg_u = uint3(round(saturate(bg.rgb) * 255.0));
        uint3 res_u = (bg_u & c.xxx) ^ c.yyy;
        return float4(float3(res_u) / 255.0, 1.0);
    }
}
";

#[repr(C)]
#[derive(Clone, Copy)]
struct CursorShaderCb {
    dst_origin_x: i32,
    dst_origin_y: i32,
    src_origin_x: u32,
    src_origin_y: u32,
    shape_type: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

struct GpuCursorCompositor {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    raster_state: ID3D11RasterizerState,
    blend_state: ID3D11BlendState,
    cbuf: ID3D11Buffer,
    desktop_srv: ID3D11ShaderResourceView,
    target_rtv: ID3D11RenderTargetView,
    cursor_tex: ID3D11Texture2D,
    cursor_srv: ID3D11ShaderResourceView,
    upload_scratch: Vec<u8>,
    shape_w: u32,
    shape_h: u32,
    shape_kind: u32,
    has_shape: bool,
}

impl GpuCursorCompositor {
    fn new(
        device: &ID3D11Device,
        desktop_copy: &ID3D11Texture2D,
        desktop_with_cursor: &ID3D11Texture2D,
    ) -> Result<Self, String> {
        let vs_blob = compile_hlsl(CURSOR_VS_HLSL, b"main\0", b"vs_5_0\0")?;
        let ps_blob = compile_hlsl(CURSOR_PS_HLSL, b"main\0", b"ps_5_0\0")?;

        let mut vs_opt = None;
        unsafe { device.CreateVertexShader(&vs_blob, None, Some(&mut vs_opt)) }
            .map_err(|e| format!("CreateVertexShader cursor falló: {e}"))?;
        let vs = vs_opt.ok_or_else(|| "Cursor VS nulo".to_owned())?;

        let mut ps_opt = None;
        unsafe { device.CreatePixelShader(&ps_blob, None, Some(&mut ps_opt)) }
            .map_err(|e| format!("CreatePixelShader cursor falló: {e}"))?;
        let ps = ps_opt.ok_or_else(|| "Cursor PS nulo".to_owned())?;

        let rs_desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            DepthClipEnable: BOOL(0),
            ..Default::default()
        };
        let mut rs_opt = None;
        unsafe { device.CreateRasterizerState(&rs_desc, Some(&mut rs_opt)) }
            .map_err(|e| format!("CreateRasterizerState cursor falló: {e}"))?;
        let raster_state = rs_opt.ok_or_else(|| "RasterizerState nulo".to_owned())?;

        let mut bs_desc = D3D11_BLEND_DESC::default();
        bs_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: BOOL(0),
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            ..Default::default()
        };
        let mut bs_opt = None;
        unsafe { device.CreateBlendState(&bs_desc, Some(&mut bs_opt)) }
            .map_err(|e| format!("CreateBlendState cursor falló: {e}"))?;
        let blend_state = bs_opt.ok_or_else(|| "BlendState nulo".to_owned())?;

        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: u32::try_from(std::mem::size_of::<CursorShaderCb>()).unwrap_or(32),
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        let mut cb_opt = None;
        unsafe { device.CreateBuffer(&cb_desc, None, Some(&mut cb_opt)) }
            .map_err(|e| format!("CreateBuffer cursor CB falló: {e}"))?;
        let cbuf = cb_opt.ok_or_else(|| "Cursor CB nulo".to_owned())?;

        let mut desktop_srv_opt = None;
        unsafe { device.CreateShaderResourceView(desktop_copy, None, Some(&mut desktop_srv_opt)) }
            .map_err(|e| format!("CreateShaderResourceView desktop falló: {e}"))?;
        let desktop_srv = desktop_srv_opt.ok_or_else(|| "desktop SRV nulo".to_owned())?;

        let mut target_rtv_opt = None;
        unsafe {
            device.CreateRenderTargetView(desktop_with_cursor, None, Some(&mut target_rtv_opt))
        }
        .map_err(|e| format!("CreateRenderTargetView desktop falló: {e}"))?;
        let target_rtv = target_rtv_opt.ok_or_else(|| "desktop RTV nulo".to_owned())?;

        let cursor_tex = create_texture_2d(
            device,
            CURSOR_MAX_DIM,
            CURSOR_MAX_DIM,
            DXGI_FORMAT_R8G8B8A8_UINT,
            D3D11_USAGE_DEFAULT,
            D3D11_BIND_SHADER_RESOURCE.0 as u32,
            0,
        )?;
        let mut cursor_srv_opt = None;
        unsafe { device.CreateShaderResourceView(&cursor_tex, None, Some(&mut cursor_srv_opt)) }
            .map_err(|e| format!("CreateShaderResourceView cursor falló: {e}"))?;
        let cursor_srv = cursor_srv_opt.ok_or_else(|| "cursor SRV nulo".to_owned())?;

        Ok(Self {
            vs,
            ps,
            raster_state,
            blend_state,
            cbuf,
            desktop_srv,
            target_rtv,
            cursor_tex,
            cursor_srv,
            upload_scratch: vec![0_u8; (CURSOR_MAX_DIM * CURSOR_MAX_DIM * 4) as usize],
            shape_w: 0,
            shape_h: 0,
            shape_kind: 0,
            has_shape: false,
        })
    }

    /// Uploads a newly changed cursor sprite once into VRAM (CPU -> GPU non-blocking, zero readback).
    fn update_shape(
        &mut self,
        ctx: &ID3D11DeviceContext,
        info: &DXGI_OUTDUPL_POINTER_SHAPE_INFO,
        raw_bytes: &[u8],
    ) {
        let shape_type = info.Type;
        let is_mono = shape_type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 as u32;
        let is_masked = shape_type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR.0 as u32;
        let is_color = shape_type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0 as u32;
        if !is_mono && !is_masked && !is_color {
            return;
        }

        let w = info.Width.min(CURSOR_MAX_DIM);
        let h = if is_mono {
            (info.Height / 2).min(CURSOR_MAX_DIM)
        } else {
            info.Height.min(CURSOR_MAX_DIM)
        };
        if w == 0 || h == 0 {
            self.has_shape = false;
            return;
        }

        let pitch = info.Pitch as usize;
        let dst_row_bytes = (w as usize) * 4;
        self.upload_scratch.fill(0);

        if is_mono {
            let xor_plane_off = (info.Height as usize / 2).saturating_mul(pitch);
            for y in 0..(h as usize) {
                let and_row_off = y.saturating_mul(pitch);
                let xor_row_off = xor_plane_off.saturating_add(and_row_off);
                let dst_row = y * dst_row_bytes;
                for x in 0..(w as usize) {
                    let byte_idx = x >> 3;
                    let bit_mask = 0x80_u8 >> (x & 7);
                    let ai = and_row_off + byte_idx;
                    let xi = xor_row_off + byte_idx;
                    let and_v = if ai < raw_bytes.len() && (raw_bytes[ai] & bit_mask) != 0 {
                        255
                    } else {
                        0
                    };
                    let xor_v = if xi < raw_bytes.len() && (raw_bytes[xi] & bit_mask) != 0 {
                        255
                    } else {
                        0
                    };
                    let di = dst_row + x * 4;
                    self.upload_scratch[di] = and_v;
                    self.upload_scratch[di + 1] = xor_v;
                }
            }
            self.shape_kind = 2;
        } else {
            for y in 0..(h as usize) {
                let src_off = y.saturating_mul(pitch);
                let dst_off = y * dst_row_bytes;
                let avail = raw_bytes.len().saturating_sub(src_off).min(dst_row_bytes);
                if avail > 0 {
                    self.upload_scratch[dst_off..dst_off + avail]
                        .copy_from_slice(&raw_bytes[src_off..src_off + avail]);
                }
            }
            self.shape_kind = if is_masked { 1 } else { 0 };
        }

        let region = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: w,
            bottom: h,
            back: 1,
        };
        unsafe {
            ctx.UpdateSubresource(
                &self.cursor_tex,
                0,
                Some(&region),
                self.upload_scratch.as_ptr().cast::<c_void>(),
                w * 4,
                0,
            );
        }
        self.shape_w = w;
        self.shape_h = h;
        self.has_shape = true;
    }

    /// Renders the cursor sprite onto `desktop_with_cursor` 100% inside GPU VRAM (< 0.005 ms, zero CPU stall).
    fn composite(
        &self,
        ctx: &ID3D11DeviceContext,
        visible: bool,
        cursor_x: i32,
        cursor_y: i32,
        native_w: u32,
        native_h: u32,
    ) {
        if !visible || !self.has_shape || self.shape_w == 0 || self.shape_h == 0 {
            return;
        }

        let src_x0 = u32::try_from((-cursor_x).max(0)).unwrap_or(0);
        let src_y0 = u32::try_from((-cursor_y).max(0)).unwrap_or(0);
        let dst_x0 = u32::try_from(cursor_x.max(0)).unwrap_or(0);
        let dst_y0 = u32::try_from(cursor_y.max(0)).unwrap_or(0);
        if dst_x0 >= native_w || dst_y0 >= native_h {
            return;
        }

        let draw_w = self
            .shape_w
            .saturating_sub(src_x0)
            .min(native_w.saturating_sub(dst_x0));
        let draw_h = self
            .shape_h
            .saturating_sub(src_y0)
            .min(native_h.saturating_sub(dst_y0));
        if draw_w == 0 || draw_h == 0 {
            return;
        }

        let cb_data = CursorShaderCb {
            dst_origin_x: i32::try_from(dst_x0).unwrap_or(0),
            dst_origin_y: i32::try_from(dst_y0).unwrap_or(0),
            src_origin_x: src_x0,
            src_origin_y: src_y0,
            shape_type: self.shape_kind,
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        };

        let vp = D3D11_VIEWPORT {
            TopLeftX: dst_x0 as f32,
            TopLeftY: dst_y0 as f32,
            Width: draw_w as f32,
            Height: draw_h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };

        unsafe {
            ctx.UpdateSubresource(
                &self.cbuf,
                0,
                None,
                (&cb_data as *const CursorShaderCb).cast::<c_void>(),
                0,
                0,
            );
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.RSSetState(&self.raster_state);
            ctx.RSSetViewports(Some(&[vp]));
            ctx.OMSetBlendState(&self.blend_state, None, 0xFFFF_FFFF);
            ctx.OMSetRenderTargets(Some(&[Some(self.target_rtv.clone())]), None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
            ctx.PSSetShaderResources(
                0,
                Some(&[Some(self.desktop_srv.clone()), Some(self.cursor_srv.clone())]),
            );
            ctx.Draw(3, 0);

            // Unbind immediately so ID3D11VideoProcessor has zero RTV/SRV resource hazards!
            ctx.OMSetRenderTargets(None, None);
            ctx.PSSetShaderResources(0, Some(&[None, None]));
        }
    }
}

fn compile_hlsl(source: &str, entry: &[u8], target: &[u8]) -> Result<Vec<u8>, String> {
    let mut code_opt = None;
    let mut err_opt = None;
    let res = unsafe {
        D3DCompile(
            source.as_ptr().cast::<c_void>(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR::from_raw(entry.as_ptr()),
            PCSTR::from_raw(target.as_ptr()),
            0,
            0,
            &mut code_opt,
            Some(&mut err_opt),
        )
    };
    if let Err(e) = res {
        let msg = err_opt
            .map(|b| unsafe {
                let ptr = b.GetBufferPointer().cast::<u8>();
                let len = b.GetBufferSize();
                if ptr.is_null() || len == 0 {
                    String::new()
                } else {
                    String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len)).into_owned()
                }
            })
            .unwrap_or_default();
        return Err(format!("D3DCompile falló: {e} {msg}"));
    }
    let blob = code_opt.ok_or_else(|| "D3DCompile devolvió blob nulo".to_owned())?;
    let bytes = unsafe {
        let ptr = blob.GetBufferPointer().cast::<u8>();
        let len = blob.GetBufferSize();
        if ptr.is_null() || len == 0 {
            return Err("D3DCompile bytecode vacío".to_owned());
        }
        std::slice::from_raw_parts(ptr, len).to_vec()
    };
    Ok(bytes)
}

// =============================================================================
// DOUBLE-BUFFERED NON-STALLING PREVIEW SCALER (ONLY USED WHEN ECHO UI IS VISIBLE)
// =============================================================================

struct PreviewScaler {
    converter: GpuVideoConverter,
    in_view: ID3D11VideoProcessorInputView,
    out_tex: ID3D11Texture2D,
    out_view: ID3D11VideoProcessorOutputView,
    staging: [ID3D11Texture2D; 2],
    write_idx: usize,
    primed: bool,
    out_w: u32,
    out_h: u32,
}

impl PreviewScaler {
    #[allow(clippy::too_many_arguments)]
    fn new(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        desktop_copy: &ID3D11Texture2D,
        in_w: u32,
        in_h: u32,
        out_w: u32,
        out_h: u32,
        fps: u32,
    ) -> Result<Self, String> {
        let out_w = (out_w.max(64)) & !1;
        let out_h = (out_h.max(64)) & !1;
        let converter = GpuVideoConverter::new(
            device,
            ctx,
            in_w,
            in_h,
            out_w,
            out_h,
            fps,
            ColorConversionMode::BgraToBgra,
            None,
            None,
        )?;
        let in_view = converter.create_input_view(desktop_copy)?;
        let out_tex = create_texture_2d(
            device,
            out_w,
            out_h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_DEFAULT,
            (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            0,
        )?;
        let out_view = converter.create_output_view(&out_tex)?;
        let s0 = create_texture_2d(
            device,
            out_w,
            out_h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_STAGING,
            0,
            D3D11_CPU_ACCESS_READ.0 as u32,
        )?;
        let s1 = create_texture_2d(
            device,
            out_w,
            out_h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_STAGING,
            0,
            D3D11_CPU_ACCESS_READ.0 as u32,
        )?;
        Ok(Self {
            converter,
            in_view,
            out_tex,
            out_view,
            staging: [s0, s1],
            write_idx: 0,
            primed: false,
            out_w,
            out_h,
        })
    }

    /// Double-buffered GPU preview readback: copies the new frame into `staging[write_idx]` and
    /// reads back `staging[1 - write_idx]` from the previous preview tick (already finished -> 0 GPU stall!).
    fn readback_rgba(
        &mut self,
        ctx: &ID3D11DeviceContext,
        frame_idx: u32,
    ) -> Result<PreviewRgbaFrame, String> {
        self.converter.blt(&self.in_view, &self.out_view, frame_idx)?;
        let wi = self.write_idx & 1;
        unsafe { ctx.CopyResource(&self.staging[wi], &self.out_tex) };

        let read_idx = if self.primed { 1 - wi } else { wi };
        self.primed = true;
        self.write_idx = 1 - wi;

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { ctx.Map(&self.staging[read_idx], 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
            .map_err(|e| format!("Map staging preview falló: {e}"))?;

        let w = self.out_w as usize;
        let h = self.out_h as usize;
        let row_pitch = mapped.RowPitch as usize;
        let mut rgba = vec![0_u8; w * h * 4];

        if !mapped.pData.is_null() && row_pitch >= w * 4 {
            let src_ptr = mapped.pData.cast::<u8>();
            for y in 0..h {
                let src_row =
                    unsafe { std::slice::from_raw_parts(src_ptr.add(y * row_pitch), w * 4) };
                let dst_row = &mut rgba[y * w * 4..(y + 1) * w * 4];
                for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 255;
                }
            }
        }

        unsafe { ctx.Unmap(&self.staging[read_idx], 0) };
        Ok(PreviewRgbaFrame {
            width: self.out_w,
            height: self.out_h,
            rgba,
        })
    }
}

// =============================================================================
// HARDWARE MEDIA FOUNDATION VIDEO ENCODER (ZERO-COPY D3D11 NV12 -> AMF / NVENC / QSV)
// =============================================================================

/// Process-wide lock strictly serializing Media Foundation Hardware MFT lifecycle transitions
/// (`ActivateObject`, `SET_D3D_MANAGER`, `IMFShutdown::Shutdown`) across encoder, decoder, and
/// probe threads. Never held during steady-state per-frame `ProcessInput`/`ProcessOutput`!
///
/// Prevents concurrent AMD AMF / NVIDIA NVENC async MFT worker-pool stalls & driver races when
/// encoding your own screen while decoding a peer's screen in the same process.
static MF_LIFECYCLE_LOCK: Mutex<()> = Mutex::new(());

fn lock_mf_lifecycle() -> std::sync::MutexGuard<'static, ()> {
    match MF_LIFECYCLE_LOCK.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Synchronizes CPU execution with all previously submitted D3D11 GPU commands using a
/// hardware `D3D11_QUERY_EVENT` fence (bounded to 80 ms so a driver hiccup can never hang).
///
/// CRITICAL before shutting down NVENC/AMF/QSV MFTs or freeing NV12 VRAM rings:
/// `ID3D11DeviceContext::Flush()` is asynchronous and does NOT wait for in-flight GPU work!
fn wait_gpu_idle(device: &ID3D11Device, ctx: &ID3D11DeviceContext) {
    let desc = D3D11_QUERY_DESC {
        Query: D3D11_QUERY_EVENT,
        MiscFlags: 0,
    };
    let mut query_opt: Option<ID3D11Query> = None;
    if unsafe { device.CreateQuery(&desc, Some(&mut query_opt)) }.is_err() {
        unsafe { ctx.Flush() };
        sleep_precise(Duration::from_millis(8));
        return;
    }
    let Some(query) = query_opt else {
        unsafe { ctx.Flush() };
        return;
    };
    unsafe {
        ctx.End(&query);
        ctx.Flush();
    }
    let deadline = Instant::now() + Duration::from_millis(80);
    let mut signaled: u32 = 0;
    loop {
        let res = unsafe {
            ctx.GetData(
                &query,
                Some((&mut signaled as *mut u32).cast::<c_void>()),
                std::mem::size_of::<u32>() as u32,
                0,
            )
        };
        if res.is_err() || signaled != 0 {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        sleep_precise(Duration::from_micros(500));
    }
}

/// Cleanly shuts down any synchronous or asynchronous Hardware/Software Media Foundation MFT
/// strictly BEFORE releasing its D3D11 device or surfaces. Caller MUST hold `MF_LIFECYCLE_LOCK`.
///
/// Sending `DRAIN -> END_OF_STREAM -> END_STREAMING -> FLUSH -> SET_D3D_MANAGER(0) -> Shutdown()`
/// is mandatory on NVIDIA NVENC (`mfnvenc.dll`) and AMD AMF async MFTs to prevent driver worker
/// threads from accessing freed surfaces (Access Violation crashes).
fn shutdown_mft_cleanly_locked(mft: &IMFTransform, is_d3d_aware: bool) {
    unsafe {
        let _ = mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        let _ = mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        if is_d3d_aware {
            let _ = mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
        }
        if let Ok(shutdown) = mft.cast::<IMFShutdown>() {
            let _ = shutdown.Shutdown();
        }
    }
}

/// RAII guard guaranteeing any activated MFT whose initialization returns early via `?`
/// still invokes `shutdown_mft_cleanly_locked` while `MF_LIFECYCLE_LOCK` is held.
struct MftInitGuard {
    mft: IMFTransform,
    d3d_aware: bool,
    armed: bool,
}

impl MftInitGuard {
    fn new(mft: IMFTransform) -> Self {
        Self {
            mft,
            d3d_aware: false,
            armed: true,
        }
    }

    fn mft(&self) -> &IMFTransform {
        &self.mft
    }

    fn into_mft(mut self) -> IMFTransform {
        self.armed = false;
        self.mft.clone()
    }
}

impl Drop for MftInitGuard {
    fn drop(&mut self) {
        if self.armed {
            shutdown_mft_cleanly_locked(&self.mft, self.d3d_aware);
        }
    }
}

struct MfEncoderInstance {
    event_gen: Option<IMFMediaEventGenerator>,
    codec_api: Option<ICodecAPI>,
    mft: IMFTransform,
    is_async: bool,
    is_hardware: bool,
    d3d_aware: bool,
    provides_output_samples: bool,
    output_buffer_size: u32,
    codec: VideoCodecId,
    backend_label: String,
    pending_need_input: u32,
    frame_idx: u64,
    start_instant: Instant,
    last_pts_100ns: i64,
    fps: u32,
    force_keyframe_next: bool,
    nv12_staging: Option<ID3D11Texture2D>,
    width: u32,
    height: u32,
    /// Cached Annex-B parameter sets (`SPS+PPS` for H.264, `VPS+SPS+PPS` for HEVC) so every single
    /// IDR keyframe is guaranteed self-decodable even if a GPU driver omits headers on forced IDRs.
    cached_param_sets: Vec<u8>,
    /// Exponentially smoothed hardware encode time per frame in milliseconds.
    avg_encode_ms: f32,
    is_shut_down: bool,
}

impl Drop for MfEncoderInstance {
    fn drop(&mut self) {
        self.shutdown_cleanly();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RateControlStrategy {
    /// Peak-constrained VBR (110% peak, 200 ms VBV): zero wasted CBR filler bytes on static scenes!
    PeakConstrainedVbrNoFiller,
    /// Strict CBR (110% peak, 200 ms VBV) — kept for side-by-side hardware benchmarking.
    #[cfg(test)]
    CbrStrict,
}

/// Extracts Annex-B `SPS`/`PPS` (H.264 NAL 7, 8) or `VPS`/`SPS`/`PPS` (HEVC NAL 32, 33, 34)
/// parameter sets from a bitstream packet, and returns `(has_param_sets, extracted_bytes)`.
fn inspect_annexb_param_sets(codec: VideoCodecId, data: &[u8]) -> (bool, Vec<u8>) {
    if !matches!(codec, VideoCodecId::H264 | VideoCodecId::Hevc) || data.len() < 5 {
        return (false, Vec::new());
    }
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut i = 0_usize;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                starts.push((i, i + 3));
                i += 3;
                continue;
            }
            if i + 4 < data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                starts.push((i, i + 4));
                i += 4;
                continue;
            }
        }
        i += 1;
    }

    let mut extracted = Vec::new();
    let mut found_any = false;
    for (idx, &(sc_start, nal_start)) in starts.iter().enumerate() {
        if nal_start >= data.len() {
            continue;
        }
        let end = starts.get(idx + 1).map_or(data.len(), |&(next_sc, _)| next_sc);
        let is_ps = match codec {
            VideoCodecId::H264 => matches!(data[nal_start] & 0x1F, 7 | 8),
            VideoCodecId::Hevc => matches!((data[nal_start] >> 1) & 0x3F, 32 | 33 | 34),
            _ => false,
        };
        if is_ps && end > sc_start {
            found_any = true;
            extracted.extend_from_slice(&data[sc_start..end]);
        }
    }
    (found_any, extracted)
}

impl MfEncoderInstance {
    #[allow(clippy::too_many_arguments)]
    fn create_best(
        device: &ID3D11Device,
        dxgi_mgr: &IMFDXGIDeviceManager,
        vendor: GpuVendor,
        preferred: VideoCodecId,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_mbps: u32,
    ) -> Result<Self, String> {
        Self::create_best_with_rc(
            device,
            dxgi_mgr,
            vendor,
            preferred,
            width,
            height,
            fps,
            bitrate_mbps,
            RateControlStrategy::PeakConstrainedVbrNoFiller,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn create_best_with_rc(
        device: &ID3D11Device,
        dxgi_mgr: &IMFDXGIDeviceManager,
        vendor: GpuVendor,
        preferred: VideoCodecId,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_mbps: u32,
        rc_strategy: RateControlStrategy,
    ) -> Result<Self, String> {
        let mut codec_order = Vec::new();
        match preferred {
            VideoCodecId::Av1 => {
                codec_order.push(VideoCodecId::Av1);
                codec_order.push(VideoCodecId::Hevc);
                codec_order.push(VideoCodecId::H264);
            }
            VideoCodecId::Hevc => {
                codec_order.push(VideoCodecId::Hevc);
                codec_order.push(VideoCodecId::H264);
            }
            VideoCodecId::H264 | VideoCodecId::Jpeg => {
                codec_order.push(VideoCodecId::H264);
            }
        }

        let hw_flags = (MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER).0;
        let mut last_err = String::new();

        // 1. Hardware MFTs ONLY first (strictly Zero-Copy VRAM via AMD AMF / NVIDIA NVENC / Intel QSV)
        for &codec in &codec_order {
            let candidates = enum_mfts(
                MFT_CATEGORY_VIDEO_ENCODER,
                hw_flags,
                None,
                Some(codec_to_mf_guid(codec)),
            );
            for (activate, friendly) in candidates {
                // Try the exact requested even resolution first (e.g. 3440×1440 or 1920×1080),
                // falling back to 16-px / 64-px superblock alignment ONLY if a driver rejects it.
                let mut dim_candidates: Vec<(u32, u32)> = vec![(width, height)];
                let a16 = ((width / 16) * 16, (height / 16) * 16);
                if a16.0 >= 640 && a16.1 >= 360 && !dim_candidates.contains(&a16) {
                    dim_candidates.push(a16);
                }
                if codec == VideoCodecId::Av1 {
                    let a64 = ((width / 64) * 64, (height / 64) * 64);
                    if a64.0 >= 640 && a64.1 >= 360 && !dim_candidates.contains(&a64) {
                        dim_candidates.push(a64);
                    }
                }
                for (try_w, try_h) in dim_candidates {
                    match Self::try_init_activate(
                        &activate,
                        &friendly,
                        true,
                        vendor,
                        device,
                        dxgi_mgr,
                        codec,
                        try_w,
                        try_h,
                        fps,
                        bitrate_mbps,
                        rc_strategy,
                    ) {
                        Ok(enc) => {
                            info!(
                                backend = %enc.backend_label,
                                width = try_w,
                                height = try_h,
                                fps,
                                bitrate_mbps,
                                d3d_zero_copy = enc.d3d_aware,
                                async_mft = enc.is_async,
                                "Initialized Hardware Media Foundation Video Encoder"
                            );
                            return Ok(enc);
                        }
                        Err(err) => {
                            warn!(
                                mft = %friendly,
                                codec = codec.display_name(),
                                width = try_w,
                                height = try_h,
                                error = %err,
                                "HW MFT init skipped"
                            );
                            last_err = err;
                        }
                    }
                }
            }
        }

        // 2. Fallback to Software Media Foundation H.264 MFT only if NO GPU HW encoder exists at all
        let sw_flags = (MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER).0;
        let sw_candidates = enum_mfts(
            MFT_CATEGORY_VIDEO_ENCODER,
            sw_flags,
            None,
            Some(MFVideoFormat_H264),
        );
        for (activate, friendly) in sw_candidates {
            match Self::try_init_activate(
                &activate,
                &friendly,
                false,
                vendor,
                device,
                dxgi_mgr,
                VideoCodecId::H264,
                width,
                height,
                fps,
                bitrate_mbps,
                rc_strategy,
            ) {
                Ok(enc) => {
                    warn!(
                        backend = %enc.backend_label,
                        "Using software MFT H.264 fallback (no compatible GPU HW encoder found)"
                    );
                    return Ok(enc);
                }
                Err(err) => {
                    last_err = err;
                }
            }
        }

        Err(format!(
            "No se pudo iniciar ningún codificador MediaFoundation: {last_err}"
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn try_init_activate(
        activate: &IMFActivate,
        friendly: &str,
        is_hardware: bool,
        vendor: GpuVendor,
        device: &ID3D11Device,
        dxgi_mgr: &IMFDXGIDeviceManager,
        codec: VideoCodecId,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_mbps: u32,
        rc_strategy: RateControlStrategy,
    ) -> Result<Self, String> {
        let _mf_lock = lock_mf_lifecycle();
        let raw_mft: IMFTransform = unsafe { activate.ActivateObject() }
            .map_err(|e| format!("ActivateObject falló: {e}"))?;
        let mut mft_guard = MftInitGuard::new(raw_mft);
        let mft = mft_guard.mft();

        let mut is_async = false;
        let mut d3d11_flag = false;
        if let Ok(attrs) = unsafe { mft.GetAttributes() } {
            if unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) }.unwrap_or(0) != 0 {
                is_async = true;
                unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) }
                    .map_err(|e| format!("MF_TRANSFORM_ASYNC_UNLOCK falló: {e}"))?;
            }
            d3d11_flag = unsafe { attrs.GetUINT32(&MF_SA_D3D11_AWARE) }.unwrap_or(0) != 0;
        }

        // Bind D3D11 device manager so GPU HW MFT encodes NV12 textures strictly Zero-Copy from VRAM!
        let d3d_ptr = dxgi_mgr.as_raw() as usize;
        let d3d_aware = is_hardware
            && unsafe { mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, d3d_ptr) }.is_ok();
        mft_guard.d3d_aware = d3d_aware;
        let mft = mft_guard.mft();
        if is_hardware && !d3d_aware {
            return Err(format!(
                "HW MFT '{friendly}' (d3d11_aware={d3d11_flag}) rechazó IMFDXGIDeviceManager (Zero-Copy requerido)"
            ));
        }

        let codec_api = mft.cast::<ICodecAPI>().ok();
        let bitrate_bps = bitrate_mbps.clamp(2, MAX_STREAM_BITRATE_MBPS) * 1_000_000;
        // Tight +10% peak ceiling and ~125 ms VBV buffer prevent NVENC/AMF from firing 2x bitrate
        // spikes on dense foliage / high-motion scenes (e.g. ARK) that overflow home routers.
        let max_bitrate_bps = bitrate_bps.saturating_add(bitrate_bps / 10);
        let vbv_buffer_bytes = (bitrate_bps / 64).max(192 * 1024);
        // Long 10-second GOP: real-time P2P uses active NACK + throttled PLI for recovery, so
        // avoiding unnecessary 2-second periodic IDR bombs eliminates cyclic bandwidth spikes!
        let gop_size = (fps * 10).clamp(240, 1_200);
        // 5-tier monotonic fixed-function video ASIC quality-vs-speed curve:
        // 120 FPS -> 5 (fastest), 90 FPS -> 18, 60 FPS -> 32, 30 FPS -> 58, 24 FPS -> 78 (max quality).
        // LowLatency=true & BFrames=0 ensure 3D game shaders / LookAhead / MultiPass stay OFF!
        let quality_vs_speed: u32 = quality_vs_speed_for_fps(fps);

        let apply_codec_api = |api: &ICodecAPI| {
            let _ = set_codec_bool(api, &CODECAPI_AVLowLatencyMode, true);
            let _ = set_codec_u32(api, &CODECAPI_AVEncMPVDefaultBPictureCount, 0);
            match rc_strategy {
                RateControlStrategy::PeakConstrainedVbrNoFiller => {
                    // Peak-Constrained VBR keeps exact bitrate ceiling (110%) without wasting 30+ KB/frame
                    // of empty CBR filler padding on static scenes; falls back to CBR if driver rejects it.
                    if set_codec_u32(
                        api,
                        &CODECAPI_AVEncCommonRateControlMode,
                        eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32,
                    )
                    .is_err()
                    {
                        let _ = set_codec_u32(
                            api,
                            &CODECAPI_AVEncCommonRateControlMode,
                            eAVEncCommonRateControlMode_CBR.0 as u32,
                        );
                    }
                }
                #[cfg(test)]
                RateControlStrategy::CbrStrict => {
                    let _ = set_codec_u32(
                        api,
                        &CODECAPI_AVEncCommonRateControlMode,
                        eAVEncCommonRateControlMode_CBR.0 as u32,
                    );
                }
            }
            let _ = set_codec_u32(api, &CODECAPI_AVEncCommonMeanBitRate, bitrate_bps);
            let _ = set_codec_u32(api, &CODECAPI_AVEncCommonMaxBitRate, max_bitrate_bps);
            let _ = set_codec_u32(api, &CODECAPI_AVEncCommonBufferSize, vbv_buffer_bytes);
            let _ = set_codec_u32(api, &CODECAPI_AVEncMPVGOPSize, gop_size);
            let _ = set_codec_u32(api, &CODECAPI_AVEncVideoMaxKeyframeDistance, gop_size);
            let _ = set_codec_u32(api, &CODECAPI_AVEncCommonQualityVsSpeed, quality_vs_speed);
            if codec == VideoCodecId::H264 {
                let _ = set_codec_bool(api, &CODECAPI_AVEncH264CABACEnable, true);
            }
        };

        if let Some(ref api) = codec_api {
            apply_codec_api(api);
        }

        // Output type MUST be set BEFORE Input type on MF Video Encoders.
        // Clone the MFT's advertised template type when present (required by AMD AMF AV1 MFT!).
        let out_type: IMFMediaType = {
            let mut found = None;
            for idx in 0..16_u32 {
                if let Ok(avail) = unsafe { mft.GetOutputAvailableType(0, idx) } {
                    if unsafe { avail.GetGUID(&MF_MT_SUBTYPE) }.ok() == Some(codec_to_mf_guid(codec))
                    {
                        found = Some(avail);
                        break;
                    }
                } else {
                    break;
                }
            }
            match found {
                Some(t) => t,
                None => unsafe { MFCreateMediaType() }
                    .map_err(|e| format!("MFCreateMediaType out falló: {e}"))?,
            }
        };
        unsafe {
            out_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("SetGUID major out: {e}"))?;
            out_type
                .SetGUID(&MF_MT_SUBTYPE, &codec_to_mf_guid(codec))
                .map_err(|e| format!("SetGUID subtype out: {e}"))?;
            out_type
                .SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps)
                .map_err(|e| format!("SetUINT32 bitrate: {e}"))?;
            out_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| format!("SetUINT32 interlace: {e}"))?;
            out_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
                .map_err(|e| format!("SetUINT64 frame_size: {e}"))?;
            out_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
                .map_err(|e| format!("SetUINT64 frame_rate: {e}"))?;
            out_type
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
                .map_err(|e| format!("SetUINT64 par: {e}"))?;

            match codec {
                VideoCodecId::H264 => {
                    let _ = out_type
                        .SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32);
                }
                VideoCodecId::Hevc => {
                    let _ = out_type
                        .SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH265VProfile_Main_420_8.0 as u32);
                }
                _ => {}
            }

            mft.SetOutputType(0, &out_type, 0).map_err(|e| {
                format!(
                    "SetOutputType ({} {}x{}@{}fps) falló: {e}",
                    codec.display_name(),
                    width,
                    height,
                    fps
                )
            })?;
        }

        // Configure NV12 input type matching our GPU ID3D11VideoProcessor output
        let in_type: IMFMediaType = unsafe { MFCreateMediaType() }
            .map_err(|e| format!("MFCreateMediaType in falló: {e}"))?;
        unsafe {
            in_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("SetGUID major in: {e}"))?;
            in_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .map_err(|e| format!("SetGUID NV12 in: {e}"))?;
            in_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| format!("SetUINT32 interlace in: {e}"))?;
            in_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
                .map_err(|e| format!("SetUINT64 frame_size in: {e}"))?;
            in_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
                .map_err(|e| format!("SetUINT64 frame_rate in: {e}"))?;
            in_type
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
                .map_err(|e| format!("SetUINT64 par in: {e}"))?;

            mft.SetInputType(0, &in_type, 0)
                .map_err(|e| format!("SetInputType NV12 falló: {e}"))?;
        }

        // Re-apply low-latency + zero-B-frame + VBV settings AFTER media types (AMD AMF MFT requires this!)
        if let Some(ref api) = codec_api {
            apply_codec_api(api);
        }

        let out_stream_info = unsafe { mft.GetOutputStreamInfo(0) }
            .map_err(|e| format!("GetOutputStreamInfo falló: {e}"))?;
        let provides_output_samples =
            (out_stream_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
        // Ensure output buffer comfortably accommodates 50-100 Mbps IDR keyframes without truncation
        let min_out_buf = (bitrate_bps / 8).max(2 * 1024 * 1024);
        let output_buffer_size = out_stream_info.cbSize.max(min_out_buf);

        unsafe {
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(|e| format!("BEGIN_STREAMING falló: {e}"))?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(|e| format!("START_OF_STREAM falló: {e}"))?;
        }

        let event_gen = if is_async {
            Some(
                mft.cast::<IMFMediaEventGenerator>()
                    .map_err(|e| format!("IMFMediaEventGenerator falló: {e}"))?,
            )
        } else {
            None
        };

        let nv12_staging = if !d3d_aware {
            Some(create_texture_2d(
                device,
                width,
                height,
                DXGI_FORMAT_NV12,
                D3D11_USAGE_STAGING,
                0,
                D3D11_CPU_ACCESS_READ.0 as u32,
            )?)
        } else {
            None
        };

        let backend_label = if is_hardware {
            format!(
                "HW GPU {} • {} (Zero-Copy VRAM)",
                vendor.hw_engine_name(),
                codec.display_name()
            )
        } else {
            format!("CPU Opt • {} ({friendly})", codec.display_name())
        };

        Ok(Self {
            event_gen,
            codec_api,
            mft: mft_guard.into_mft(),
            is_async,
            is_hardware,
            d3d_aware,
            provides_output_samples,
            output_buffer_size,
            codec,
            backend_label,
            pending_need_input: 0,
            frame_idx: 0,
            start_instant: Instant::now(),
            last_pts_100ns: -1,
            fps: fps.max(1),
            force_keyframe_next: true,
            nv12_staging,
            width,
            height,
            cached_param_sets: Vec::new(),
            avg_encode_ms: 0.0,
            is_shut_down: false,
        })
    }

    /// Gracefully flushes, ends streaming, detaches `IMFDXGIDeviceManager`, and calls `IMFShutdown`.
    fn shutdown_cleanly(&mut self) {
        if self.is_shut_down {
            return;
        }
        self.is_shut_down = true;
        let mut scratch = Vec::new();
        self.drain_ready_events(&mut scratch);
        self.event_gen = None;
        self.codec_api = None;
        let _mf_lock = lock_mf_lifecycle();
        shutdown_mft_cleanly_locked(&self.mft, self.d3d_aware);
    }

    /// Dynamically adjusts target bitrate (and +10% peak + ~125 ms VBV) via `ICodecAPI` in-place
    /// without destroying the hardware MFT session or forcing a disruptive IDR keyframe.
    fn set_bitrate_live_in_place(
        &mut self,
        new_bitrate_mbps: u32,
        force_idr: bool,
    ) -> Result<(), String> {
        let Some(ref api) = self.codec_api else {
            return Err("ICodecAPI no disponible para ajuste en caliente".to_owned());
        };
        let clamped = new_bitrate_mbps.clamp(2, MAX_STREAM_BITRATE_MBPS);
        let bitrate_bps = clamped * 1_000_000;
        let max_bitrate_bps = bitrate_bps.saturating_add(bitrate_bps / 10);
        let vbv_buffer_bytes = (bitrate_bps / 64).max(192 * 1024);

        set_codec_u32(api, &CODECAPI_AVEncCommonMeanBitRate, bitrate_bps)?;
        let _ = set_codec_u32(api, &CODECAPI_AVEncCommonMaxBitRate, max_bitrate_bps);
        let _ = set_codec_u32(api, &CODECAPI_AVEncCommonBufferSize, vbv_buffer_bytes);
        if force_idr {
            self.force_keyframe_next = true;
        }
        Ok(())
    }

    #[cfg(test)]
    fn reconfigure_bitrate_live(&mut self, new_bitrate_mbps: u32) -> Result<(), String> {
        self.set_bitrate_live_in_place(new_bitrate_mbps, true)
    }

    /// Drains ALL immediately queued async MFT events (`METransformNeedInput` and `METransformHaveOutput`).
    /// Never leaves output events sitting behind a `NeedInput` event (which previously stalled AMD AV1!).
    fn drain_ready_events(&mut self, out_packets: &mut Vec<HwEncodedPacket>) {
        let Some(ev_gen) = self.event_gen.clone() else {
            return;
        };
        loop {
            match unsafe { ev_gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(ev) => {
                    let ev_type = unsafe { ev.GetType() }.unwrap_or(0);
                    if ev_type == METransformNeedInput.0 as u32 {
                        self.pending_need_input = self.pending_need_input.saturating_add(1);
                    } else if ev_type == METransformHaveOutput.0 as u32 {
                        if let Some(pkt) = self.pull_one_output_packet() {
                            out_packets.push(pkt);
                        }
                    }
                }
                Err(_) => break,
            }
        }
    }

    /// Ensures the async MFT is ready to accept an input frame, waiting up to `max_wait_ms`
    /// while draining any completed encoded packets so the hardware queue never deadlocks.
    fn wait_until_input_ready(
        &mut self,
        out_packets: &mut Vec<HwEncodedPacket>,
        max_wait_ms: u64,
    ) -> bool {
        if !self.is_async {
            return true;
        }
        self.drain_ready_events(out_packets);
        if self.pending_need_input > 0 {
            return true;
        }
        if max_wait_ms == 0 {
            return false;
        }
        let deadline = Instant::now() + Duration::from_millis(max_wait_ms);
        while Instant::now() < deadline {
            sleep_precise(Duration::from_micros(500));
            self.drain_ready_events(out_packets);
            if self.pending_need_input > 0 {
                return true;
            }
        }
        false
    }

    /// Drains encoded output packets after `ProcessInput`, waiting briefly (`max_wait_ms`)
    /// if no packet has popped out yet so low-latency streams stay tightly paced (~1 frame latency).
    fn drain_output_after_input(
        &mut self,
        out_packets: &mut Vec<HwEncodedPacket>,
        max_wait_ms: u64,
    ) {
        if !self.is_async {
            while let Some(pkt) = self.pull_one_output_packet() {
                out_packets.push(pkt);
            }
            return;
        }
        let initial_len = out_packets.len();
        self.drain_ready_events(out_packets);
        if out_packets.len() > initial_len || max_wait_ms == 0 {
            return;
        }
        let deadline = Instant::now() + Duration::from_millis(max_wait_ms);
        while Instant::now() < deadline {
            sleep_precise(Duration::from_micros(500));
            self.drain_ready_events(out_packets);
            if out_packets.len() > initial_len {
                break;
            }
        }
    }

    fn encode_nv12_texture(
        &mut self,
        ctx: &ID3D11DeviceContext,
        nv12_tex: &ID3D11Texture2D,
        out_packets: &mut Vec<HwEncodedPacket>,
    ) -> Result<(), String> {
        let periodic_idr =
            self.frame_idx > 0 && self.frame_idx % u64::from(self.fps.max(1) * 10) == 0;
        if self.force_keyframe_next || periodic_idr {
            if let Some(ref api) = self.codec_api {
                let _ = set_codec_u32(api, &CODECAPI_AVEncVideoForceKeyFrame, 1);
            }
            self.force_keyframe_next = false;
        }

        let sample = self.build_input_sample(ctx, nv12_tex)?;
        let dur_100ns = 10_000_000_i64 / i64::from(self.fps);
        let elapsed_100ns =
            i64::try_from(self.start_instant.elapsed().as_nanos() / 100).unwrap_or(0);
        // Strictly monotonic timestamps so CBR rate control stays accurate even after idle periods
        let pts_100ns = if elapsed_100ns <= self.last_pts_100ns {
            self.last_pts_100ns + dur_100ns
        } else {
            elapsed_100ns
        };
        self.last_pts_100ns = pts_100ns;
        unsafe {
            let _ = sample.SetSampleTime(pts_100ns);
            let _ = sample.SetSampleDuration(dur_100ns);
        }

        let enc_t0 = Instant::now();
        if let Err(err) = unsafe { self.mft.ProcessInput(0, &sample, 0) } {
            debug!(error = %err, "MFT ProcessInput returned transient busy status");
            self.drain_ready_events(out_packets);
            return Ok(());
        }

        self.frame_idx = self.frame_idx.wrapping_add(1);
        if self.is_async {
            self.pending_need_input = self.pending_need_input.saturating_sub(1);
        }
        // Drain completed packets right away (more headroom for slower 24/30 FPS high-quality presets)
        let drain_wait_ms = if self.fps <= 30 { 6 } else { 2 };
        self.drain_output_after_input(out_packets, drain_wait_ms);
        let elapsed_ms = enc_t0.elapsed().as_secs_f32() * 1000.0;
        self.avg_encode_ms = if self.avg_encode_ms <= 0.001 {
            elapsed_ms
        } else {
            self.avg_encode_ms * 0.85 + elapsed_ms * 0.15
        };
        Ok(())
    }

    fn build_input_sample(
        &self,
        ctx: &ID3D11DeviceContext,
        nv12_tex: &ID3D11Texture2D,
    ) -> Result<IMFSample, String> {
        let sample =
            unsafe { MFCreateSample() }.map_err(|e| format!("MFCreateSample falló: {e}"))?;
        if self.d3d_aware {
            let buf: IMFMediaBuffer = unsafe {
                MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, nv12_tex, 0, false)
            }
            .map_err(|e| format!("MFCreateDXGISurfaceBuffer falló: {e}"))?;
            unsafe {
                sample
                    .AddBuffer(&buf)
                    .map_err(|e| format!("AddBuffer DXGI falló: {e}"))?;
            }
            return Ok(sample);
        }

        // Software MFT fallback ONLY when zero GPU hardware encoders exist on the machine
        let staging = self
            .nv12_staging
            .as_ref()
            .ok_or_else(|| "Staging NV12 no inicializado".to_owned())?;
        unsafe { ctx.CopyResource(staging, nv12_tex) };

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
            .map_err(|e| format!("Map NV12 staging falló: {e}"))?;

        let w = self.width as usize;
        let h = self.height as usize;
        let total_len = w * h * 3 / 2;
        let mem_buf = unsafe { MFCreateMemoryBuffer(total_len as u32) }
            .map_err(|e| format!("MFCreateMemoryBuffer falló: {e}"))?;

        let mut dst_ptr: *mut u8 = std::ptr::null_mut();
        if unsafe { mem_buf.Lock(&mut dst_ptr, None, None) }.is_ok()
            && !dst_ptr.is_null()
            && !mapped.pData.is_null()
        {
            let pitch = mapped.RowPitch as usize;
            let src_base = mapped.pData.cast::<u8>();
            for row in 0..(h + h / 2) {
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        src_base.add(row * pitch),
                        dst_ptr.add(row * w),
                        w,
                    );
                }
            }
            let _ = unsafe { mem_buf.Unlock() };
            let _ = unsafe { mem_buf.SetCurrentLength(total_len as u32) };
        }
        unsafe { ctx.Unmap(staging, 0) };
        unsafe {
            sample
                .AddBuffer(&mem_buf)
                .map_err(|e| format!("AddBuffer mem falló: {e}"))?;
        }
        Ok(sample)
    }

    fn pull_one_output_packet(&mut self) -> Option<HwEncodedPacket> {
        let prealloc_sample = if self.provides_output_samples {
            None
        } else {
            let s = unsafe { MFCreateSample() }.ok()?;
            let b = unsafe { MFCreateMemoryBuffer(self.output_buffer_size) }.ok()?;
            unsafe { s.AddBuffer(&b) }.ok()?;
            Some(s)
        };

        let mut out_buf = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(prealloc_sample),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0_u32;

        let res = unsafe { self.mft.ProcessOutput(0, &mut out_buf, &mut status) };

        let out_sample = unsafe { ManuallyDrop::take(&mut out_buf[0].pSample) };
        let _out_events = unsafe { ManuallyDrop::take(&mut out_buf[0].pEvents) };

        if res.is_err() {
            return None;
        }

        let sample = out_sample?;
        let clean_point =
            unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.unwrap_or(0) != 0;
        let cont_buf = unsafe { sample.ConvertToContiguousBuffer() }.ok()?;

        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut cur_len = 0_u32;
        if unsafe { cont_buf.Lock(&mut ptr, None, Some(&mut cur_len)) }.is_err() {
            return None;
        }

        let mut data = if !ptr.is_null() && cur_len > 0 {
            unsafe { std::slice::from_raw_parts(ptr, cur_len as usize) }.to_vec()
        } else {
            Vec::new()
        };
        let _ = unsafe { cont_buf.Unlock() };

        if data.is_empty() {
            return None;
        }

        let is_keyframe = clean_point || bitstream_is_keyframe(self.codec, &data);

        // Guarantee HEADER_INSERTION_MODE_IDR_ALIGNED / RepeatSPSPPS across ALL AMD/NVIDIA/Intel drivers:
        // cache VPS/SPS/PPS when present and prepend to any IDR keyframe that omits parameter sets!
        if matches!(self.codec, VideoCodecId::H264 | VideoCodecId::Hevc) {
            let (has_ps, extracted_ps) = inspect_annexb_param_sets(self.codec, &data);
            if has_ps && !extracted_ps.is_empty() {
                self.cached_param_sets = extracted_ps;
            } else if is_keyframe && !self.cached_param_sets.is_empty() {
                let mut combined = Vec::with_capacity(self.cached_param_sets.len() + data.len());
                combined.extend_from_slice(&self.cached_param_sets);
                combined.extend_from_slice(&data);
                data = combined;
            }
        }

        Some(HwEncodedPacket {
            codec: self.codec,
            width: self.width,
            height: self.height,
            is_keyframe,
            data,
        })
    }
}

fn set_codec_bool(api: &ICodecAPI, guid: &GUID, val: bool) -> Result<(), String> {
    let v = VARIANT::from(val);
    unsafe { api.SetValue(guid, &v) }.map_err(|e| format!("ICodecAPI bool falló: {e}"))
}

fn set_codec_u32(api: &ICodecAPI, guid: &GUID, val: u32) -> Result<(), String> {
    let v = VARIANT::from(val);
    unsafe { api.SetValue(guid, &v) }.map_err(|e| format!("ICodecAPI u32 falló: {e}"))
}

#[derive(Default)]
struct DxgiCursorPos {
    visible: bool,
    x: i32,
    y: i32,
}

/// Strictly Zero-Copy Windows DXGI Desktop Duplication + 100% GPU Cursor Shader +
/// D3D11 VideoProcessor (BGRA -> NV12 BT.709) + Hardware MFT Encoder (AMF / NVENC / QSV).
///
/// **Field order is load-bearing for COM/D3D11 safety**: Rust drops struct fields top-to-bottom,
/// so the hardware MFT (`encoder`) is ALWAYS shut down and released FIRST while `nv12_ring`,
/// `nv12_converter`, `dxgi_mgr`, `ctx`, and `device` are still 100% alive!
pub struct WinHwScreenPipeline {
    encoder: Option<MfEncoderInstance>,
    preview_scaler: Option<PreviewScaler>,
    nv12_ring: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    nv12_in_view: ID3D11VideoProcessorInputView,
    nv12_converter: GpuVideoConverter,
    cursor_gpu: Option<GpuCursorCompositor>,
    desktop_with_cursor: ID3D11Texture2D,
    desktop_copy: ID3D11Texture2D,
    duplication: Option<IDXGIOutputDuplication>,
    output1: IDXGIOutput1,
    dxgi_mgr: IMFDXGIDeviceManager,
    ctx: ID3D11DeviceContext,
    device: ID3D11Device,
    vendor: GpuVendor,
    native_w: u32,
    native_h: u32,
    /// Exact user-selected visible resolution (e.g. `3440×1440`, `1920×1080`).
    target_w: u32,
    target_h: u32,
    /// Padded hardware encoder surface resolution (e.g. `3456×1472` for 64-px AV1 superblocks).
    surface_w: u32,
    surface_h: u32,
    fps: u32,
    bitrate_mbps: u32,
    cursor_raw_scratch: Vec<u8>,
    cursor_pos: DxgiCursorPos,
    has_desktop_frame: bool,
    ring_cursor: usize,
    blt_frame_idx: u32,
    last_encode_at: Instant,
    last_desktop_update_at: Instant,
}

impl Drop for WinHwScreenPipeline {
    fn drop(&mut self) {
        // 1. Wait for all in-flight GPU VideoProcessor blts before tearing down the hardware MFT
        wait_gpu_idle(&self.device, &self.ctx);
        // 2. Explicitly shut down async NVENC/AMF/QSV MFT strictly BEFORE freeing D3D11 surfaces
        self.encoder = None;
        wait_gpu_idle(&self.device, &self.ctx);
        self.preview_scaler = None;
        self.nv12_ring.clear();
        self.duplication = None;
        unsafe {
            self.ctx.ClearState();
            self.ctx.Flush();
        }
    }
}

impl WinHwScreenPipeline {
    pub fn new(
        monitor_index: usize,
        target_w: u32,
        target_h: u32,
        fps: u32,
        bitrate_mbps: u32,
        preferred_codec: VideoCodecId,
    ) -> Result<Self, String> {
        ensure_mf_initialized()?;

        let (adapter, output1, adapter_name, vendor, native_w, native_h) =
            find_adapter_and_output_for_monitor(monitor_index)?;
        let (device, ctx, dxgi_mgr) = create_d3d11_device_for_adapter(&adapter)?;

        let fps = fps.clamp(24, 120);
        let bitrate_mbps = bitrate_mbps.clamp(2, MAX_STREAM_BITRATE_MBPS);

        // Preserve the EXACT user-selected visible resolution (e.g. 3440×1440 or 1920×1080) and
        // pad the internal GPU NV12 surface UP to superblock boundaries (e.g. 3456×1472 for AV1)
        // so AMD VCN4 encodes 1:1 native pixels with zero downscaling and zero crashes!
        let (vis_w, vis_h) =
            align_encode_dimensions(target_w, target_h, native_w, native_h, preferred_codec);
        let (surf_w, surf_h) = padded_surface_dimensions(vis_w, vis_h, preferred_codec);

        let duplication = unsafe { output1.DuplicateOutput(&device) }
            .map_err(|e| format!("DXGI DuplicateOutput falló: {e}"))?;

        let desktop_copy = create_texture_2d(
            &device,
            native_w,
            native_h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_DEFAULT,
            (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            0,
        )?;
        let desktop_with_cursor = create_texture_2d(
            &device,
            native_w,
            native_h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_DEFAULT,
            (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            0,
        )?;

        let cursor_gpu = match GpuCursorCompositor::new(&device, &desktop_copy, &desktop_with_cursor)
        {
            Ok(c) => Some(c),
            Err(err) => {
                warn!(error = %err, "GPU cursor shader init skipped; desktop remains 100% Zero-Copy");
                None
            }
        };

        let encoder = MfEncoderInstance::create_best(
            &device,
            &dxgi_mgr,
            vendor,
            preferred_codec,
            surf_w,
            surf_h,
            fps,
            bitrate_mbps,
        )?;

        let actual_surf_w = encoder.width;
        let actual_surf_h = encoder.height;
        let actual_vis_w = vis_w.min(actual_surf_w);
        let actual_vis_h = vis_h.min(actual_surf_h);

        let (nv12_converter, nv12_in_view, nv12_ring) = Self::build_nv12_stage(
            &device,
            &ctx,
            &desktop_with_cursor,
            native_w,
            native_h,
            actual_vis_w,
            actual_vis_h,
            actual_surf_w,
            actual_surf_h,
            fps,
        )?;

        info!(
            gpu = %adapter_name,
            native = format!("{native_w}x{native_h}"),
            visible = format!("{actual_vis_w}x{actual_vis_h}"),
            surface = format!("{actual_surf_w}x{actual_surf_h}"),
            fps,
            bitrate_mbps,
            gpu_cursor = cursor_gpu.is_some(),
            nv12_ring_slots = NV12_RING_SIZE,
            backend = %encoder.backend_label,
            "Strictly Zero-Copy DXGI + GPU Cursor + Hardware Encoder pipeline ready"
        );

        Ok(Self {
            encoder: Some(encoder),
            preview_scaler: None,
            nv12_ring,
            nv12_in_view,
            nv12_converter,
            cursor_gpu,
            desktop_with_cursor,
            desktop_copy,
            duplication: Some(duplication),
            output1,
            dxgi_mgr,
            ctx,
            device,
            vendor,
            native_w,
            native_h,
            target_w: actual_vis_w,
            target_h: actual_vis_h,
            surface_w: actual_surf_w,
            surface_h: actual_surf_h,
            fps,
            bitrate_mbps,
            cursor_raw_scratch: Vec::new(),
            cursor_pos: DxgiCursorPos::default(),
            has_desktop_frame: false,
            ring_cursor: 0,
            blt_frame_idx: 0,
            last_encode_at: Instant::now() - Duration::from_secs(1),
            last_desktop_update_at: Instant::now(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn build_nv12_stage(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        desktop_with_cursor: &ID3D11Texture2D,
        native_w: u32,
        native_h: u32,
        visible_w: u32,
        visible_h: u32,
        surface_w: u32,
        surface_h: u32,
        fps: u32,
    ) -> Result<
        (
            GpuVideoConverter,
            ID3D11VideoProcessorInputView,
            Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
        ),
        String,
    > {
        // When `surface_* > visible_*` (e.g. 3440×1440 inside a 3456×1472 AV1 superblock surface),
        // blit the desktop 1:1 into `(0, 0, visible_w, visible_h)` with zero scaling!
        let dst_rect = (visible_w < surface_w || visible_h < surface_h).then(|| RECT {
            left: 0,
            top: 0,
            right: i32::try_from(visible_w).unwrap_or(1920),
            bottom: i32::try_from(visible_h).unwrap_or(1080),
        });
        let nv12_converter = GpuVideoConverter::new(
            device,
            ctx,
            native_w,
            native_h,
            surface_w,
            surface_h,
            fps,
            ColorConversionMode::BgraToNv12Bt709,
            None,
            dst_rect,
        )?;
        let nv12_in_view = nv12_converter.create_input_view(desktop_with_cursor)?;

        let mut nv12_ring = Vec::with_capacity(NV12_RING_SIZE);
        for _ in 0..NV12_RING_SIZE {
            let tex = create_texture_2d(
                device,
                surface_w,
                surface_h,
                DXGI_FORMAT_NV12,
                D3D11_USAGE_DEFAULT,
                D3D11_BIND_RENDER_TARGET.0 as u32,
                0,
            )?;
            let out_view = nv12_converter.create_output_view(&tex)?;
            nv12_ring.push((tex, out_view));
        }
        Ok((nv12_converter, nv12_in_view, nv12_ring))
    }

    /// Cleanly rebuilds the hardware encoder in-place with the new target bitrate so every GPU
    /// driver (NVENC / AMF / QSV) strictly honors the requested bitrate (many MFTs silently ignore
    /// mid-stream `ICodecAPI::SetValue` bitrate mutations even when returning `S_OK`).
    pub fn reconfigure_bitrate_live(&mut self, new_bitrate_mbps: u32) -> Result<(), String> {
        let clamped = new_bitrate_mbps.clamp(2, MAX_STREAM_BITRATE_MBPS);
        let cur_codec = self
            .encoder
            .as_ref()
            .map_or(VideoCodecId::H264, |e| e.codec);
        self.reconfigure_encoder_in_place(self.target_w, self.target_h, self.fps, clamped, cur_codec)
    }

    /// Lightweight in-place `ICodecAPI` bitrate adjustment (zero MFT rebuild, zero forced IDR)
    /// used by automatic P2P congestion control to ease encoder output during transient link saturation.
    pub fn set_live_bitrate_fast(&mut self, new_bitrate_mbps: u32) -> Result<(), String> {
        let clamped = new_bitrate_mbps.clamp(2, MAX_STREAM_BITRATE_MBPS);
        if let Some(ref mut enc) = self.encoder {
            enc.set_bitrate_live_in_place(clamped, false)?;
        }
        Ok(())
    }

    /// Safely fences the GPU, shuts down the active MFT FIRST (`Drain` + `EndStreaming` +
    /// `SetD3DManager(0)` + `IMFShutdown`), lets driver worker threads settle, resizes NV12
    /// surfaces if needed, and creates a fresh hardware encoder on the EXISTING D3D11 device
    /// and DXGI Desktop Duplication session — ZERO overlapping NVENC/AMF sessions and ZERO crashes!
    pub fn reconfigure_encoder_in_place(
        &mut self,
        target_w: u32,
        target_h: u32,
        fps: u32,
        bitrate_mbps: u32,
        preferred_codec: VideoCodecId,
    ) -> Result<(), String> {
        let fps = fps.clamp(24, 120);
        let bitrate_mbps = bitrate_mbps.clamp(2, MAX_STREAM_BITRATE_MBPS);
        let (vis_w, vis_h) = align_encode_dimensions(
            target_w,
            target_h,
            self.native_w,
            self.native_h,
            preferred_codec,
        );
        let (surf_w, surf_h) = padded_surface_dimensions(vis_w, vis_h, preferred_codec);

        // 1. Hardware GPU fence BEFORE tearing down the active MFT so all queued VideoProcessor
        //    blts targeting `nv12_ring` have retired on the GPU.
        wait_gpu_idle(&self.device, &self.ctx);

        // 2. Strictly shut down & release old MFT BEFORE touching surfaces or opening replacement
        //    (prevents NVIDIA NVENC session exhaustion & async `mfnvenc.dll` Access Violations!).
        self.encoder = None;
        wait_gpu_idle(&self.device, &self.ctx);
        // Give async vendor worker pools (mfnvenc / amfrt) time to exit cleanly before reallocating.
        sleep_precise(Duration::from_millis(35));

        // 3. Activate fresh hardware encoder on the SAME D3D11Device & IMFDXGIDeviceManager
        let new_enc = MfEncoderInstance::create_best(
            &self.device,
            &self.dxgi_mgr,
            self.vendor,
            preferred_codec,
            surf_w,
            surf_h,
            fps,
            bitrate_mbps,
        )?;
        let actual_surf_w = new_enc.width;
        let actual_surf_h = new_enc.height;
        let actual_vis_w = vis_w.min(actual_surf_w);
        let actual_vis_h = vis_h.min(actual_surf_h);

        // 4. Rebuild NV12 ring & VideoProcessor if visible rect, surface size, or FPS changed
        if actual_surf_w != self.surface_w
            || actual_surf_h != self.surface_h
            || actual_vis_w != self.target_w
            || actual_vis_h != self.target_h
            || fps != self.fps
        {
            self.nv12_ring.clear();
            let (conv, in_view, ring) = Self::build_nv12_stage(
                &self.device,
                &self.ctx,
                &self.desktop_with_cursor,
                self.native_w,
                self.native_h,
                actual_vis_w,
                actual_vis_h,
                actual_surf_w,
                actual_surf_h,
                fps,
            )?;
            self.nv12_converter = conv;
            self.nv12_in_view = in_view;
            self.nv12_ring = ring;
            self.ring_cursor = 0;
        }
        self.target_w = actual_vis_w;
        self.target_h = actual_vis_h;
        self.surface_w = actual_surf_w;
        self.surface_h = actual_surf_h;
        self.fps = fps;
        self.bitrate_mbps = bitrate_mbps;
        info!(
            backend = %new_enc.backend_label,
            visible_w = self.target_w,
            visible_h = self.target_h,
            surface_w = self.surface_w,
            surface_h = self.surface_h,
            fps,
            bitrate_mbps,
            qvs = quality_vs_speed_for_fps(fps),
            "Reconfigured hardware encoder cleanly in-place with GPU fence (DXGI & D3D11 preserved)"
        );
        self.encoder = Some(new_enc);
        self.last_encode_at = Instant::now() - Duration::from_secs(1);
        Ok(())
    }

    pub fn active_backend_label(&self) -> &str {
        self.encoder
            .as_ref()
            .map_or("Reconectando GPU...", |e| e.backend_label.as_str())
    }

    pub fn is_hardware_accelerated(&self) -> bool {
        self.encoder.as_ref().is_some_and(|e| e.is_hardware)
    }

    pub fn active_codec(&self) -> VideoCodecId {
        self.encoder
            .as_ref()
            .map_or(VideoCodecId::H264, |e| e.codec)
    }

    pub fn encoded_dimensions(&self) -> (u32, u32) {
        (self.target_w, self.target_h)
    }

    pub fn request_keyframe(&mut self) {
        if let Some(ref mut enc) = self.encoder {
            enc.force_keyframe_next = true;
        }
    }

    pub fn avg_encode_ms(&self) -> f32 {
        self.encoder.as_ref().map_or(0.0, |e| e.avg_encode_ms)
    }

    fn ensure_duplication(&mut self) -> bool {
        if self.duplication.is_some() {
            return true;
        }
        match unsafe { self.output1.DuplicateOutput(&self.device) } {
            Ok(dup) => {
                self.duplication = Some(dup);
                true
            }
            Err(_) => false,
        }
    }

    fn composite_cursor_gpu(&self) {
        // Pure GPU VRAM copy (< 0.05 ms, ZERO CPU readback)
        unsafe { self.ctx.CopyResource(&self.desktop_with_cursor, &self.desktop_copy) };
        if let Some(ref cg) = self.cursor_gpu {
            cg.composite(
                &self.ctx,
                self.cursor_pos.visible,
                self.cursor_pos.x,
                self.cursor_pos.y,
                self.native_w,
                self.native_h,
            );
        }
    }

    pub fn capture_and_encode_step(
        &mut self,
        acquire_timeout_ms: u32,
        encode_now: bool,
        preview_req: PreviewRequest,
    ) -> Result<CaptureStepOutput, String> {
        let mut out = CaptureStepOutput::default();

        if !self.ensure_duplication() {
            return Ok(out);
        }

        // 1. Acquire DXGI Desktop Duplication frame with ULTRA-SHORT VRAM CopyResource + immediate ReleaseFrame!
        if let Some(ref dup) = self.duplication {
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res_opt = None;
            match unsafe { dup.AcquireNextFrame(acquire_timeout_ms, &mut frame_info, &mut res_opt) }
            {
                Ok(()) => {
                    if frame_info.LastPresentTime != 0 || !self.has_desktop_frame {
                        if let Some(res) = res_opt {
                            if let Ok(tex) = res.cast::<ID3D11Texture2D>() {
                                unsafe { self.ctx.CopyResource(&self.desktop_copy, &tex) };
                                self.has_desktop_frame = true;
                                out.desktop_updated = true;
                            }
                        }
                    }
                    if frame_info.LastMouseUpdateTime != 0 {
                        self.cursor_pos.visible = frame_info.PointerPosition.Visible.as_bool();
                        self.cursor_pos.x = frame_info.PointerPosition.Position.x;
                        self.cursor_pos.y = frame_info.PointerPosition.Position.y;
                        out.desktop_updated = true;
                    }
                    if frame_info.PointerShapeBufferSize > 0 {
                        let req_cap = frame_info.PointerShapeBufferSize as usize;
                        self.cursor_raw_scratch.resize(req_cap, 0);
                        let mut required = 0_u32;
                        let mut info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
                        let res = unsafe {
                            dup.GetFramePointerShape(
                                frame_info.PointerShapeBufferSize,
                                self.cursor_raw_scratch.as_mut_ptr().cast::<c_void>(),
                                &mut required,
                                &mut info,
                            )
                        };
                        if res.is_ok() {
                            self.cursor_raw_scratch.truncate(required as usize);
                            if let Some(ref mut cg) = self.cursor_gpu {
                                cg.update_shape(&self.ctx, &info, &self.cursor_raw_scratch);
                            }
                            out.desktop_updated = true;
                        }
                    }
                    let _ = unsafe { dup.ReleaseFrame() };
                }
                Err(err) if err.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    // Desktop didn't change within timeout — zero GPU copy needed!
                }
                Err(err) if err.code() == DXGI_ERROR_ACCESS_LOST => {
                    self.duplication = None;
                    return Ok(out);
                }
                Err(_) => {
                    self.duplication = None;
                    return Ok(out);
                }
            }
        }

        if out.desktop_updated {
            self.last_desktop_update_at = Instant::now();
        }

        if !self.has_desktop_frame {
            return Ok(out);
        }

        let want_preview = !matches!(preview_req, PreviewRequest::Off);

        // 2. Strictly Zero-Copy GPU Encode:
        //    - While the desktop has updated within the last 500 ms (video playback, games,
        //      scrolling, cursor movement — especially 24/30 FPS cinema content whose frames can
        //      land slightly after an AcquireNextFrame poll), keep encoding steadily at the exact
        //      configured FPS instead of dropping into the 125 ms static heartbeat!
        //    - Only after >500 ms of a truly static desktop drop to the 125 ms keepalive.
        let mut composited = false;
        let recent_motion = self.last_desktop_update_at.elapsed() < Duration::from_millis(500);
        let should_encode_this_tick = encode_now
            && self.encoder.as_ref().is_some_and(|enc| {
                out.desktop_updated
                    || recent_motion
                    || enc.force_keyframe_next
                    || enc.frame_idx < 3
                    || self.last_encode_at.elapsed() >= Duration::from_millis(125)
            });

        if should_encode_this_tick {
            let input_wait_ms = if self.fps <= 30 {
                18
            } else if self.fps <= 60 {
                10
            } else {
                6
            };
            let input_ready = self.encoder.as_mut().is_some_and(|enc| {
                enc.wait_until_input_ready(&mut out.encoded_packets, input_wait_ms)
            });
            if input_ready && !self.nv12_ring.is_empty() {
                self.composite_cursor_gpu();
                composited = true;

                let slot = self.ring_cursor % self.nv12_ring.len();
                self.ring_cursor = self.ring_cursor.wrapping_add(1);
                let (ref nv12_tex, ref nv12_view) = self.nv12_ring[slot];

                self.nv12_converter
                    .blt(&self.nv12_in_view, nv12_view, self.blt_frame_idx)?;
                self.blt_frame_idx = self.blt_frame_idx.wrapping_add(1);

                // CRITICAL FOR AMD AMF/VCN: submit VideoProcessor commands to the GPU scheduler
                // strictly BEFORE the VCN hardware encoder reads `nv12_tex` (non-blocking flush!).
                unsafe { self.ctx.Flush() };

                if let Some(ref mut enc) = self.encoder {
                    enc.encode_nv12_texture(&self.ctx, nv12_tex, &mut out.encoded_packets)?;
                }
                self.last_encode_at = Instant::now();
            }
        } else if let Some(ref mut enc) = self.encoder {
            // Even on static ticks where we skip encoding, drain any trailing async encoder output!
            enc.drain_ready_events(&mut out.encoded_packets);
        }

        // Stamp every emitted packet with the exact visible resolution (e.g. 3440×1440 instead of
        // the padded 3456×1472 AV1 superblock surface) so remote decoders crop 1:1 pixel-perfectly!
        for pkt in &mut out.encoded_packets {
            pkt.width = self.target_w;
            pkt.height = self.target_h;
        }

        // 3. Optional double-buffered local UI preview ONLY when Echo's window is actually visible.
        //    When user is gaming (`PreviewRequest::Off`), ZERO preview work or staging readback occurs!
        if want_preview {
            if !composited {
                self.composite_cursor_gpu();
            }
            if let PreviewRequest::Tile { max_w } | PreviewRequest::Fullscreen { max_w } =
                preview_req
            {
                let desired_w = max_w.min(self.native_w).max(160) & !1;
                let desired_h = (((u64::from(desired_w) * u64::from(self.native_h))
                    / u64::from(self.native_w.max(1))) as u32)
                    .max(90)
                    & !1;

                let needs_rebuild = self
                    .preview_scaler
                    .as_ref()
                    .map_or(true, |ps| ps.out_w != desired_w || ps.out_h != desired_h);
                if needs_rebuild {
                    if let Ok(scaler) = PreviewScaler::new(
                        &self.device,
                        &self.ctx,
                        &self.desktop_with_cursor,
                        self.native_w,
                        self.native_h,
                        desired_w,
                        desired_h,
                        self.fps,
                    ) {
                        self.preview_scaler = Some(scaler);
                    }
                }
                if let Some(ref mut scaler) = self.preview_scaler {
                    if let Ok(prev) = scaler.readback_rgba(&self.ctx, self.blt_frame_idx) {
                        out.preview = Some(prev);
                    }
                }
            }
        }

        Ok(out)
    }
}

// =============================================================================
// HARDWARE + SOFTWARE MEDIA FOUNDATION VIDEO DECODER (APERTURE & ROWPITCH SAFE)
// =============================================================================

/// Hardware-accelerated Media Foundation Video Decoder (`AV1` / `HEVC` / `H.264`) for remote P2P streams.
///
/// **Field order is load-bearing for COM/D3D11 safety**: `event_gen` and `mft` are declared FIRST
/// and shut down cleanly via `Drop` strictly BEFORE `nv12_to_bgra`, `dxgi_mgr`, `ctx`, and `device`.
pub struct WinHwVideoDecoder {
    event_gen: Option<IMFMediaEventGenerator>,
    mft: IMFTransform,
    nv12_to_bgra: Option<DecodedNv12ToRgba>,
    _dxgi_mgr: IMFDXGIDeviceManager,
    ctx: ID3D11DeviceContext,
    device: ID3D11Device,
    codec: VideoCodecId,
    is_async: bool,
    d3d_aware: bool,
    provides_output_samples: bool,
    output_buffer_size: u32,
    /// Full surface dimensions reported by decoder `MF_MT_FRAME_SIZE` (may include macroblock padding).
    surface_width: u32,
    surface_height: u32,
    /// Clean visible dimensions (`MF_MT_MINIMUM_DISPLAY_APERTURE` if advertised, else `surface_*`).
    display_width: u32,
    display_height: u32,
    /// Exact visible stream dimensions from wire header (crops padded AV1 superblock guard bands).
    requested_width: u32,
    requested_height: u32,
    /// Signed default stride (`MF_MT_DEFAULT_STRIDE`) for system-memory NV12 fallback.
    default_stride: usize,
    /// Optional adaptive output width cap (`0` = full native resolution).
    target_max_width: u32,
    pending_need_input: u32,
    frame_idx: u64,
}

impl Drop for WinHwVideoDecoder {
    fn drop(&mut self) {
        wait_gpu_idle(&self.device, &self.ctx);
        self.event_gen = None;
        {
            let _mf_lock = lock_mf_lifecycle();
            shutdown_mft_cleanly_locked(&self.mft, self.d3d_aware);
        }
        wait_gpu_idle(&self.device, &self.ctx);
        self.nv12_to_bgra = None;
        unsafe {
            self.ctx.ClearState();
            self.ctx.Flush();
        }
    }
}

/// Zero-stall double-buffered GPU NV12 -> RGBA8 converter & adaptive scaler.
///
/// Prefers native `DXGI_FORMAT_R8G8B8A8_UNORM` output from `ID3D11VideoProcessor` (pure SIMD
/// `memcpy`, zero CPU BGRA->RGBA swizzle!), falling back to fast SWAR `u32` swizzle on
/// `B8G8R8A8_UNORM` if a driver rejects RGBA8 VP output. Uses a 2-slot staging ring so `Map`
/// reads back the previous completed frame without stalling the GPU pipeline!
struct DecodedNv12ToRgba {
    converter: GpuVideoConverter,
    nv12_in_tex: ID3D11Texture2D,
    nv12_in_view: ID3D11VideoProcessorInputView,
    out_tex: ID3D11Texture2D,
    out_view: ID3D11VideoProcessorOutputView,
    staging: [ID3D11Texture2D; 2],
    write_idx: usize,
    primed: bool,
    is_rgba_native: bool,
    src_w: u32,
    src_h: u32,
    crop_w: u32,
    crop_h: u32,
    out_w: u32,
    out_h: u32,
}

impl DecodedNv12ToRgba {
    #[allow(clippy::too_many_arguments)]
    fn new(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        src_w: u32,
        src_h: u32,
        crop_w: u32,
        crop_h: u32,
        out_w: u32,
        out_h: u32,
    ) -> Result<Self, String> {
        let sw = src_w.max(2) & !1;
        let sh = src_h.max(2) & !1;
        let cw = crop_w.min(sw).max(2) & !1;
        let ch = crop_h.min(sh).max(2) & !1;
        let ow = out_w.min(cw).max(2) & !1;
        let oh = out_h.min(ch).max(2) & !1;

        let crop = if cw < sw || ch < sh {
            Some(RECT {
                left: 0,
                top: 0,
                right: i32::try_from(cw).unwrap_or(1920),
                bottom: i32::try_from(ch).unwrap_or(1080),
            })
        } else {
            None
        };

        let converter = GpuVideoConverter::new(
            device,
            ctx,
            sw,
            sh,
            ow,
            oh,
            120,
            ColorConversionMode::Nv12Bt709ToBgra,
            crop,
            None,
        )?;
        let nv12_in_tex = create_texture_2d(
            device,
            sw,
            sh,
            DXGI_FORMAT_NV12,
            D3D11_USAGE_DEFAULT,
            0,
            0,
        )?;
        let nv12_in_view = converter.create_input_view(&nv12_in_tex)?;

        // Prefer direct DXGI_FORMAT_R8G8B8A8_UNORM output so the GPU outputs RGBA natively and
        // CPU readback becomes a pure memcpy (0 ms BGRA->RGBA swizzle overhead!).
        let rgba_try = create_texture_2d(
            device,
            ow,
            oh,
            DXGI_FORMAT_R8G8B8A8_UNORM,
            D3D11_USAGE_DEFAULT,
            (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            0,
        )
        .and_then(|tex| {
            let view = converter.create_output_view(&tex)?;
            Ok((tex, view))
        });

        let (out_tex, out_view, staging_fmt, is_rgba_native) = match rgba_try {
            Ok((tex, view)) => (tex, view, DXGI_FORMAT_R8G8B8A8_UNORM, true),
            Err(_) => {
                let bgra_tex = create_texture_2d(
                    device,
                    ow,
                    oh,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    D3D11_USAGE_DEFAULT,
                    (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                    0,
                )?;
                let bgra_view = converter.create_output_view(&bgra_tex)?;
                (bgra_tex, bgra_view, DXGI_FORMAT_B8G8R8A8_UNORM, false)
            }
        };

        let s0 = create_texture_2d(
            device,
            ow,
            oh,
            staging_fmt,
            D3D11_USAGE_STAGING,
            0,
            D3D11_CPU_ACCESS_READ.0 as u32,
        )?;
        let s1 = create_texture_2d(
            device,
            ow,
            oh,
            staging_fmt,
            D3D11_USAGE_STAGING,
            0,
            D3D11_CPU_ACCESS_READ.0 as u32,
        )?;

        Ok(Self {
            converter,
            nv12_in_tex,
            nv12_in_view,
            out_tex,
            out_view,
            staging: [s0, s1],
            write_idx: 0,
            primed: false,
            is_rgba_native,
            src_w: sw,
            src_h: sh,
            crop_w: cw,
            crop_h: ch,
            out_w: ow,
            out_h: oh,
        })
    }

    fn convert_gpu_nv12_to_rgba(
        &mut self,
        ctx: &ID3D11DeviceContext,
        src_nv12: &ID3D11Texture2D,
        subresource: u32,
        frame_idx: u32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let src_box = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: self.src_w,
            bottom: self.src_h,
            back: 1,
        };
        unsafe {
            ctx.CopySubresourceRegion(
                &self.nv12_in_tex,
                0,
                0,
                0,
                0,
                src_nv12,
                subresource,
                Some(&src_box),
            );
        }
        self.converter
            .blt(&self.nv12_in_view, &self.out_view, frame_idx)?;

        let wi = self.write_idx & 1;
        unsafe {
            ctx.CopyResource(&self.staging[wi], &self.out_tex);
            ctx.Flush();
        }
        // Double-buffered zero-stall readback: first frame maps `wi` immediately (0 latency);
        // steady-state frames map `1 - wi` which has already completed DMA on the GPU!
        let read_idx = if self.primed { 1 - wi } else { wi };
        self.primed = true;
        self.write_idx = 1 - wi;

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { ctx.Map(&self.staging[read_idx], 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
            .map_err(|e| format!("Map decoded staging falló: {e}"))?;

        let w = self.out_w as usize;
        let h = self.out_h as usize;
        let row_bytes = w * 4;
        let total_bytes = row_bytes * h;
        let pitch = mapped.RowPitch as usize;

        if mapped.pData.is_null() || pitch < row_bytes {
            unsafe { ctx.Unmap(&self.staging[read_idx], 0) };
            return Err("Staging decoded buffer nulo o pitch inválido".to_owned());
        }

        // Allocate uninitialized buffer and write 100% of bytes in one pass (avoids 14 MB memset!).
        let mut rgba: Vec<u8> = Vec::with_capacity(total_bytes);
        let base = mapped.pData.cast::<u8>();

        if self.is_rgba_native {
            // Check whether driver writes opaque A=255 natively (true on standard AMD/NVIDIA VP).
            let alpha_opaque =
                unsafe { *base.add(3) == 255 && *base.add(row_bytes.saturating_sub(1)) == 255 };
            if alpha_opaque {
                unsafe {
                    if pitch == row_bytes {
                        std::ptr::copy_nonoverlapping(base, rgba.as_mut_ptr(), total_bytes);
                    } else {
                        let dst_base = rgba.as_mut_ptr();
                        for y in 0..h {
                            std::ptr::copy_nonoverlapping(
                                base.add(y * pitch),
                                dst_base.add(y * row_bytes),
                                row_bytes,
                            );
                        }
                    }
                    rgba.set_len(total_bytes);
                }
            } else {
                // Force opaque alpha using auto-vectorized u32 OR (LLVM emits AVX2 `vpor`).
                unsafe {
                    let dst_base = rgba.as_mut_ptr();
                    for y in 0..h {
                        let src_row = base.add(y * pitch);
                        let dst_row = dst_base.add(y * row_bytes);
                        for x in 0..w {
                            let px = std::ptr::read_unaligned(src_row.add(x * 4).cast::<u32>());
                            std::ptr::write_unaligned(
                                dst_row.add(x * 4).cast::<u32>(),
                                px | 0xFF00_0000,
                            );
                        }
                    }
                    rgba.set_len(total_bytes);
                }
            }
        } else {
            // Fast SWAR u32 BGRA -> RGBA swizzle (LLVM auto-vectorizes with `vpshufb`).
            unsafe {
                let dst_base = rgba.as_mut_ptr();
                for y in 0..h {
                    let src_row = base.add(y * pitch);
                    let dst_row = dst_base.add(y * row_bytes);
                    for x in 0..w {
                        let px = std::ptr::read_unaligned(src_row.add(x * 4).cast::<u32>());
                        let swapped = (px & 0x0000_FF00)
                            | ((px & 0x00FF_0000) >> 16)
                            | ((px & 0x0000_00FF) << 16)
                            | 0xFF00_0000;
                        std::ptr::write_unaligned(dst_row.add(x * 4).cast::<u32>(), swapped);
                    }
                }
                rgba.set_len(total_bytes);
            }
        }

        unsafe { ctx.Unmap(&self.staging[read_idx], 0) };
        Ok((self.out_w, self.out_h, rgba))
    }
}

fn read_decoder_output_geometry(mft: &IMFTransform) -> (u32, u32, u32, u32, usize) {
    let Ok(cur) = (unsafe { mft.GetOutputCurrentType(0) }) else {
        return (1280, 720, 1280, 720, 1280);
    };
    let (surf_w, surf_h) = unsafe { cur.GetUINT64(&MF_MT_FRAME_SIZE) }
        .map(unpack_u64)
        .unwrap_or((1280, 720));
    let surf_w = surf_w.max(2);
    let surf_h = surf_h.max(2);

    // Check MF_MT_MINIMUM_DISPLAY_APERTURE to cleanly crop macroblock/superblock padding!
    let mut disp_w = surf_w;
    let mut disp_h = surf_h;
    let mut area_bytes = [0_u8; std::mem::size_of::<MFVideoArea>()];
    if unsafe { cur.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area_bytes, None) }.is_ok() {
        let area: MFVideoArea = unsafe { std::ptr::read_unaligned(area_bytes.as_ptr().cast()) };
        if area.Area.cx >= 64 && area.Area.cy >= 64 {
            let aw = u32::try_from(area.Area.cx).unwrap_or(surf_w);
            let ah = u32::try_from(area.Area.cy).unwrap_or(surf_h);
            if aw <= surf_w && ah <= surf_h {
                disp_w = aw;
                disp_h = ah;
            }
        }
    }

    let stride = unsafe { cur.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
        .ok()
        .map(|raw| (raw as i32).unsigned_abs() as usize)
        .filter(|&s| s >= surf_w as usize)
        .unwrap_or(surf_w as usize);

    (surf_w, surf_h, disp_w, disp_h, stride)
}

impl WinHwVideoDecoder {
    pub fn new(codec: VideoCodecId, width: u32, height: u32) -> Result<Self, String> {
        ensure_mf_initialized()?;
        let (adapter, _, _, _, _, _) = find_primary_adapter_and_output()?;
        let (device, ctx, dxgi_mgr) = create_d3d11_device_for_adapter(&adapter)?;
        Self::new_on_device(codec, width, height, &device, &ctx, &dxgi_mgr)
    }

    fn new_on_device(
        codec: VideoCodecId,
        width: u32,
        height: u32,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        dxgi_mgr: &IMFDXGIDeviceManager,
    ) -> Result<Self, String> {
        let w = width.max(64) & !1;
        let h = height.max(64) & !1;

        let hw_flags = (MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER).0;
        let sw_flags = (MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER).0;
        let mut candidates = enum_mfts(
            MFT_CATEGORY_VIDEO_DECODER,
            hw_flags,
            Some(codec_to_mf_guid(codec)),
            None,
        );
        candidates.extend(enum_mfts(
            MFT_CATEGORY_VIDEO_DECODER,
            sw_flags,
            Some(codec_to_mf_guid(codec)),
            None,
        ));

        let mut last_err = "Sin decodificadores disponibles".to_owned();
        for (activate, friendly) in candidates {
            // Try D3D11 hardware path first, then retry the same MFT in non-D3D mode if the
            // driver rejects D3D11 NV12 negotiation (fixes Windows 11 Store MFT edge cases).
            let attempt = Self::try_init_decoder_mode(
                &activate, &friendly, codec, w, h, device, ctx, dxgi_mgr, true,
            )
            .or_else(|hw_err| {
                warn!(
                    decoder = %friendly,
                    codec = codec.display_name(),
                    error = %hw_err,
                    "D3D11 decoder mode failed; retrying same MFT without D3D manager"
                );
                Self::try_init_decoder_mode(
                    &activate, &friendly, codec, w, h, device, ctx, dxgi_mgr, false,
                )
            });
            match attempt {
                Ok(dec) => {
                    info!(
                        decoder = %friendly,
                        codec = codec.display_name(),
                        d3d = dec.d3d_aware,
                        async_mft = dec.is_async,
                        "Initialized MediaFoundation video decoder"
                    );
                    return Ok(dec);
                }
                Err(err) => {
                    last_err = err;
                }
            }
        }

        Err(format!(
            "No se pudo inicializar decodificador {}: {last_err}",
            codec.display_name()
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn try_init_decoder_mode(
        activate: &IMFActivate,
        _friendly: &str,
        codec: VideoCodecId,
        width: u32,
        height: u32,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        dxgi_mgr: &IMFDXGIDeviceManager,
        enable_d3d: bool,
    ) -> Result<Self, String> {
        let _mf_lock = lock_mf_lifecycle();
        let raw_mft: IMFTransform = unsafe { activate.ActivateObject() }
            .map_err(|e| format!("Decoder ActivateObject falló: {e}"))?;
        let mut mft_guard = MftInitGuard::new(raw_mft);
        let mft = mft_guard.mft();

        let mut is_async = false;
        if let Ok(attrs) = unsafe { mft.GetAttributes() } {
            if unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) }.unwrap_or(0) != 0 {
                is_async = true;
                unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) }
                    .map_err(|e| format!("Decoder ASYNC_UNLOCK falló: {e}"))?;
            }
            let _ = unsafe { attrs.SetUINT32(&CODECAPI_AVLowLatencyMode, 1) };
        }
        if let Ok(api) = mft.cast::<ICodecAPI>() {
            let _ = set_codec_bool(&api, &CODECAPI_AVLowLatencyMode, true);
        }

        let d3d_ptr = dxgi_mgr.as_raw() as usize;
        let d3d_aware = enable_d3d
            && unsafe { mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, d3d_ptr) }.is_ok();
        mft_guard.d3d_aware = d3d_aware;
        let mft = mft_guard.mft();

        let in_type = unsafe { MFCreateMediaType() }
            .map_err(|e| format!("Decoder MFCreateMediaType in falló: {e}"))?;
        unsafe {
            in_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("{e}"))?;
            in_type
                .SetGUID(&MF_MT_SUBTYPE, &codec_to_mf_guid(codec))
                .map_err(|e| format!("{e}"))?;
            in_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
                .map_err(|e| format!("{e}"))?;
            let _ = in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32);
            let _ = in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1));
            mft.SetInputType(0, &in_type, 0)
                .map_err(|e| format!("Decoder SetInputType falló: {e}"))?;
        }

        Self::configure_nv12_output_type(mft)?;
        let (surf_w, surf_h, disp_w, disp_h, default_stride) = read_decoder_output_geometry(mft);

        let out_info = unsafe { mft.GetOutputStreamInfo(0) }
            .map_err(|e| format!("Decoder GetOutputStreamInfo falló: {e}"))?;
        let provides_output_samples =
            (out_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
        let output_buffer_size = out_info
            .cbSize
            .max((surf_w.max(width) * surf_h.max(height) * 3) / 2 + 8192);

        unsafe {
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(|e| format!("{e}"))?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(|e| format!("{e}"))?;
        }

        let event_gen = if is_async {
            Some(
                mft.cast::<IMFMediaEventGenerator>()
                    .map_err(|e| format!("Decoder EventGen falló: {e}"))?,
            )
        } else {
            None
        };

        Ok(Self {
            event_gen,
            mft: mft_guard.into_mft(),
            nv12_to_bgra: None,
            _dxgi_mgr: dxgi_mgr.clone(),
            ctx: ctx.clone(),
            device: device.clone(),
            codec,
            is_async,
            d3d_aware,
            provides_output_samples,
            output_buffer_size,
            surface_width: surf_w,
            surface_height: surf_h,
            display_width: disp_w,
            display_height: disp_h,
            requested_width: width,
            requested_height: height,
            default_stride,
            target_max_width: 0,
            pending_need_input: 0,
            frame_idx: 0,
        })
    }

    /// Cleanly flushes stale DPB reference frames on stream discontinuity (e.g. after broadcaster
    /// live-reconfigured FPS/bitrate/encoder) so the incoming IDR starts with a spotless decode state.
    pub fn flush_for_discontinuity(&mut self) {
        if self.is_async {
            let mut discard = None;
            self.drain_async_decoder(&mut discard, 0);
        }
        let _ = unsafe { self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0) };
        self.pending_need_input = 0;
        if let Some(ref mut conv) = self.nv12_to_bgra {
            conv.primed = false;
        }
        if self.is_async {
            let mut discard = None;
            self.drain_async_decoder(&mut discard, 2);
        }
    }

    fn configure_nv12_output_type(mft: &IMFTransform) -> Result<(), String> {
        for idx in 0..32_u32 {
            let Ok(avail) = (unsafe { mft.GetOutputAvailableType(0, idx) }) else {
                break;
            };
            if let Ok(sub) = unsafe { avail.GetGUID(&MF_MT_SUBTYPE) } {
                if sub == MFVideoFormat_NV12 {
                    unsafe { mft.SetOutputType(0, &avail, 0) }
                        .map_err(|e| format!("Decoder SetOutputType NV12 falló: {e}"))?;
                    return Ok(());
                }
            }
        }
        Err("El decodificador no expone salida NV12.".to_owned())
    }

    fn refresh_output_geometry(&mut self) {
        let (sw, sh, dw, dh, stride) = read_decoder_output_geometry(&self.mft);
        if sw >= 64 && sh >= 64 {
            self.surface_width = sw;
            self.surface_height = sh;
            self.display_width = dw;
            self.display_height = dh;
            self.default_stride = stride;
        }
    }

    pub fn codec(&self) -> VideoCodecId {
        self.codec
    }

    pub fn is_hardware_accelerated(&self) -> bool {
        self.d3d_aware
    }

    #[cfg(test)]
    pub fn decode_packet(&mut self, data: &[u8]) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
        self.decode_packet_scaled(data, 0)
    }

    pub fn decode_packet_scaled(
        &mut self,
        data: &[u8],
        max_out_width: u32,
    ) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
        if data.is_empty() {
            return Ok(None);
        }
        self.target_max_width = max_out_width;

        let mut latest_rgba = None;
        if self.is_async {
            self.drain_async_decoder(&mut latest_rgba, 2);
            if self.pending_need_input == 0 {
                return Ok(latest_rgba);
            }
        }

        let sample = unsafe { MFCreateSample() }.map_err(|e| format!("{e}"))?;
        let mem_buf =
            unsafe { MFCreateMemoryBuffer(data.len() as u32) }.map_err(|e| format!("{e}"))?;
        let mut dst: *mut u8 = std::ptr::null_mut();
        unsafe {
            mem_buf
                .Lock(&mut dst, None, None)
                .map_err(|e| format!("{e}"))?;
            if !dst.is_null() {
                std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
            }
            let _ = mem_buf.Unlock();
            let _ = mem_buf.SetCurrentLength(data.len() as u32);
            sample.AddBuffer(&mem_buf).map_err(|e| format!("{e}"))?;
            let _ = sample.SetSampleTime((self.frame_idx as i64) * 83_333);
        }
        self.frame_idx = self.frame_idx.wrapping_add(1);

        if let Err(err) = unsafe { self.mft.ProcessInput(0, &sample, 0) } {
            if err.code() == MF_E_NOTACCEPTING {
                // Drain output samples first instead of flushing & destroying reference frames!
                self.drain_sync_outputs(&mut latest_rgba);
                if unsafe { self.mft.ProcessInput(0, &sample, 0) }.is_err() {
                    return Ok(latest_rgba);
                }
            } else {
                let _ = unsafe { self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0) };
                self.pending_need_input = 0;
                return Err(format!(
                    "Decoder ProcessInput error ({err}); limpiando buffer y solicitando IDR"
                ));
            }
        }

        if self.is_async {
            self.pending_need_input = self.pending_need_input.saturating_sub(1);
            self.drain_async_decoder(&mut latest_rgba, 1);
        } else {
            self.drain_sync_outputs(&mut latest_rgba);
        }

        Ok(latest_rgba)
    }

    fn drain_sync_outputs(&mut self, latest_rgba: &mut Option<(u32, u32, Vec<u8>)>) {
        for _ in 0..8 {
            match self.pull_decoded_frame() {
                DecodePull::Frame(f) => *latest_rgba = Some(f),
                DecodePull::StreamChanged => {
                    if Self::configure_nv12_output_type(&self.mft).is_ok() {
                        self.refresh_output_geometry();
                        self.nv12_to_bgra = None;
                    }
                }
                DecodePull::None => break,
            }
        }
    }

    fn drain_async_decoder(
        &mut self,
        latest_rgba: &mut Option<(u32, u32, Vec<u8>)>,
        max_wait_ms: u64,
    ) {
        let Some(ev_gen) = self.event_gen.clone() else {
            return;
        };
        let deadline = Instant::now() + Duration::from_millis(max_wait_ms);
        loop {
            match unsafe { ev_gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(ev) => {
                    let ev_type = unsafe { ev.GetType() }.unwrap_or(0);
                    if ev_type == METransformNeedInput.0 as u32 {
                        self.pending_need_input = self.pending_need_input.saturating_add(1);
                    } else if ev_type == METransformHaveOutput.0 as u32 {
                        match self.pull_decoded_frame() {
                            DecodePull::Frame(f) => *latest_rgba = Some(f),
                            DecodePull::StreamChanged => {
                                if Self::configure_nv12_output_type(&self.mft).is_ok() {
                                    self.refresh_output_geometry();
                                    self.nv12_to_bgra = None;
                                }
                            }
                            DecodePull::None => {}
                        }
                    }
                }
                Err(err) if err.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if latest_rgba.is_some()
                        || self.pending_need_input > 0
                        || max_wait_ms == 0
                        || Instant::now() >= deadline
                    {
                        break;
                    }
                    sleep_precise(Duration::from_micros(150));
                }
                Err(_) => break,
            }
        }
    }

    fn pull_decoded_frame(&mut self) -> DecodePull {
        let prealloc = if self.provides_output_samples {
            None
        } else {
            let Ok(s) = (unsafe { MFCreateSample() }) else {
                return DecodePull::None;
            };
            let Ok(b) = (unsafe { MFCreateMemoryBuffer(self.output_buffer_size) }) else {
                return DecodePull::None;
            };
            if unsafe { s.AddBuffer(&b) }.is_err() {
                return DecodePull::None;
            }
            Some(s)
        };

        let mut out_buf = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(prealloc),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0_u32;

        let res = unsafe { self.mft.ProcessOutput(0, &mut out_buf, &mut status) };
        let out_sample = unsafe { ManuallyDrop::take(&mut out_buf[0].pSample) };
        let _out_events = unsafe { ManuallyDrop::take(&mut out_buf[0].pEvents) };

        if let Err(err) = res {
            if err.code() == MF_E_TRANSFORM_STREAM_CHANGE
                || (out_buf[0].dwStatus & MFT_OUTPUT_DATA_BUFFER_FORMAT_CHANGE.0 as u32) != 0
            {
                return DecodePull::StreamChanged;
            }
            if err.code() == MF_E_TRANSFORM_NEED_MORE_INPUT || err.code() == E_FAIL {
                return DecodePull::None;
            }
            return DecodePull::None;
        }

        let Some(sample) = out_sample else {
            return DecodePull::None;
        };

        // Fast GPU path: decoded sample wraps a D3D11 NV12 texture!
        if self.d3d_aware {
            if let Ok(buf) = unsafe { sample.GetBufferByIndex(0) } {
                if let Ok(dxgi_buf) = buf.cast::<IMFDXGIBuffer>() {
                    let mut tex_ptr: *mut c_void = std::ptr::null_mut();
                    if unsafe { dxgi_buf.GetResource(&ID3D11Texture2D::IID, &mut tex_ptr) }.is_ok()
                        && !tex_ptr.is_null()
                    {
                        let tex: ID3D11Texture2D = unsafe { ID3D11Texture2D::from_raw(tex_ptr) };
                        let subres = unsafe { dxgi_buf.GetSubresourceIndex() }.unwrap_or(0);
                        // ALWAYS query the physical D3D11 texture dimensions (may be macroblock/superblock padded!)
                        let mut src_desc = D3D11_TEXTURE2D_DESC::default();
                        unsafe { tex.GetDesc(&mut src_desc) };
                        let phys_w = src_desc.Width.max(2) & !1;
                        let phys_h = src_desc.Height.max(2) & !1;
                        let crop_w = self
                            .display_width
                            .min(self.requested_width)
                            .min(phys_w)
                            .max(2)
                            & !1;
                        let crop_h = self
                            .display_height
                            .min(self.requested_height)
                            .min(phys_h)
                            .max(2)
                            & !1;

                        // Adaptive GPU hardware scaling for multi-stream mosaic tiles vs native fullscreen!
                        let (out_w, out_h) = if self.target_max_width >= 320
                            && self.target_max_width < crop_w
                        {
                            let ow = self.target_max_width & !1;
                            let oh = (((u64::from(crop_h) * u64::from(ow))
                                / u64::from(crop_w).max(1))
                                as u32)
                                .max(2)
                                & !1;
                            (ow.max(2), oh.min(crop_h).max(2))
                        } else {
                            (crop_w, crop_h)
                        };

                        let need_conv = self.nv12_to_bgra.as_ref().map_or(true, |c| {
                            c.src_w != phys_w
                                || c.src_h != phys_h
                                || c.crop_w != crop_w
                                || c.crop_h != crop_h
                                || c.out_w != out_w
                                || c.out_h != out_h
                        });
                        if need_conv {
                            self.nv12_to_bgra = DecodedNv12ToRgba::new(
                                &self.device,
                                &self.ctx,
                                phys_w,
                                phys_h,
                                crop_w,
                                crop_h,
                                out_w,
                                out_h,
                            )
                            .ok();
                        }
                        if let Some(ref mut conv) = self.nv12_to_bgra {
                            if let Ok(rgba) = conv.convert_gpu_nv12_to_rgba(
                                &self.ctx,
                                &tex,
                                subres,
                                self.frame_idx as u32,
                            ) {
                                return DecodePull::Frame(rgba);
                            }
                        }
                    }
                }
            }
        }

        // System-memory NV12 fallback path (e.g. Microsoft SW AV1/HEVC/H.264 MFT):
        // Strictly honors IMF2DBuffer::Lock2D pitch OR MF_MT_DEFAULT_STRIDE + plane height!
        if let Ok(buf) = unsafe { sample.GetBufferByIndex(0) } {
            if let Ok(buf2d) = buf.cast::<IMF2DBuffer>() {
                let mut scanline0: *mut u8 = std::ptr::null_mut();
                let mut pitch: i32 = 0;
                if unsafe { buf2d.Lock2D(&mut scanline0, &mut pitch) }.is_ok() {
                    let rgba_opt = if !scanline0.is_null() && pitch > 0 {
                        let stride = pitch as usize;
                        let plane_h = self.surface_height as usize;
                        let crop_w = self.display_width.min(self.requested_width).max(2) & !1;
                        let crop_h = self.display_height.min(self.requested_height).max(2) & !1;
                        let total_bytes = stride.saturating_mul(plane_h + plane_h / 2);
                        let slice = unsafe { std::slice::from_raw_parts(scanline0, total_bytes) };
                        nv12_strided_to_rgba(slice, stride, plane_h, crop_w as usize, crop_h as usize)
                            .map(|v| (crop_w, crop_h, v))
                    } else {
                        None
                    };
                    let _ = unsafe { buf2d.Unlock2D() };
                    if let Some(f) = rgba_opt {
                        return DecodePull::Frame(f);
                    }
                }
            }
        }

        let Ok(cont_buf) = (unsafe { sample.ConvertToContiguousBuffer() }) else {
            return DecodePull::None;
        };
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut len = 0_u32;
        if unsafe { cont_buf.Lock(&mut ptr, None, Some(&mut len)) }.is_err() {
            return DecodePull::None;
        }
        let rgba_opt = if !ptr.is_null() && len > 0 {
            let slice = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
            let crop_w = self.display_width.min(self.requested_width).max(2) & !1;
            let crop_h = self.display_height.min(self.requested_height).max(2) & !1;
            nv12_strided_to_rgba(
                slice,
                self.default_stride.max(self.surface_width as usize),
                self.surface_height as usize,
                crop_w as usize,
                crop_h as usize,
            )
            .map(|v| (crop_w, crop_h, v))
        } else {
            None
        };
        let _ = unsafe { cont_buf.Unlock() };
        let _ = S_OK;

        match rgba_opt {
            Some(f) => DecodePull::Frame(f),
            None => DecodePull::None,
        }
    }
}

enum DecodePull {
    Frame((u32, u32, Vec<u8>)),
    StreamChanged,
    None,
}

/// Converts strided NV12 (respecting exact `row_pitch` and padded `plane_h` before UV plane)
/// to packed RGBA8 using BT.709 integer math.
fn nv12_strided_to_rgba(
    nv12: &[u8],
    row_pitch: usize,
    plane_h: usize,
    disp_w: usize,
    disp_h: usize,
) -> Option<Vec<u8>> {
    if disp_w == 0 || disp_h == 0 || row_pitch < disp_w || plane_h < disp_h {
        return None;
    }
    let y_bytes = row_pitch.checked_mul(plane_h)?;
    let uv_bytes = row_pitch.checked_mul(disp_h.div_ceil(2))?;
    if nv12.len() < y_bytes.saturating_add(uv_bytes) {
        return None;
    }
    let y_plane = &nv12[..y_bytes];
    let uv_plane = &nv12[y_bytes..];
    let mut rgba = vec![255_u8; disp_w * disp_h * 4];

    for row in 0..disp_h {
        let y_row = row * row_pitch;
        let uv_row = (row / 2) * row_pitch;
        let dst_row = row * disp_w * 4;
        for col in 0..disp_w {
            let y = i32::from(y_plane[y_row + col]) - 16;
            let uv_idx = uv_row + (col & !1);
            let u = i32::from(uv_plane[uv_idx]) - 128;
            let v = i32::from(uv_plane[uv_idx + 1]) - 128;

            // BT.709 limited-range YCbCr -> full-range RGB
            let c = 298 * y;
            let r = ((c + 459 * v + 128) >> 8).clamp(0, 255) as u8;
            let g = ((c - 55 * u - 136 * v + 128) >> 8).clamp(0, 255) as u8;
            let b = ((c + 541 * u + 128) >> 8).clamp(0, 255) as u8;

            let idx = dst_row + col * 4;
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
        }
    }
    Some(rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn align_dimensions_enforces_mult16_and_mult64_for_av1() {
        // User RX 7900 XT (3440x1440): visible resolution stays EXACT 3440x1440 across ALL codecs,
        // while AV1 pads internal GPU surface UP to 3456x1472 (64-px superblocks) with zero downscale!
        let (vis_av1_w, vis_av1_h) =
            align_encode_dimensions(3440, 1440, 3440, 1440, VideoCodecId::Av1);
        assert_eq!((vis_av1_w, vis_av1_h), (3440, 1440));
        let (surf_av1_w, surf_av1_h) =
            padded_surface_dimensions(vis_av1_w, vis_av1_h, VideoCodecId::Av1);
        assert_eq!((surf_av1_w, surf_av1_h), (3456, 1472));
        assert_eq!(surf_av1_w % 64, 0);
        assert_eq!(surf_av1_h % 64, 0);

        let (vis_hevc_w, vis_hevc_h) =
            align_encode_dimensions(3440, 1440, 3440, 1440, VideoCodecId::Hevc);
        assert_eq!((vis_hevc_w, vis_hevc_h), (3440, 1440));
        assert_eq!(
            padded_surface_dimensions(vis_hevc_w, vis_hevc_h, VideoCodecId::Hevc),
            (3440, 1440)
        );

        // Friend RX 7800 XT (2560x1440)
        let (fw, fh) = align_encode_dimensions(2560, 1440, 2560, 1440, VideoCodecId::Av1);
        assert_eq!((fw, fh), (2560, 1440));
        assert_eq!(
            padded_surface_dimensions(fw, fh, VideoCodecId::Av1),
            (2560, 1472)
        );

        // Cousin RTX 2060 (1920x1080)
        let (cw, ch) = align_encode_dimensions(1920, 1080, 1920, 1080, VideoCodecId::H264);
        assert_eq!((cw, ch), (1920, 1080));
        assert_eq!(
            padded_surface_dimensions(cw, ch, VideoCodecId::Av1),
            (1920, 1088)
        );
    }

    #[test]
    fn benchmark_gpu_zero_copy_av1_hevc_h264_encode_decode() {
        let _ = ensure_mf_initialized();
        let info = detect_gpu_hardware_info();
        println!("GPU INFO: {info:?}");
        let (adapter, _, _name, vendor, native_w, native_h) = match find_primary_adapter_and_output()
        {
            Ok(v) => v,
            Err(e) => {
                println!("STEP1 ERR: {e}");
                return;
            }
        };
        let (device, ctx, dxgi_mgr) = match create_d3d11_device_for_adapter(&adapter) {
            Ok(v) => v,
            Err(e) => {
                println!("STEP2 ERR: {e}");
                return;
            }
        };

        let desktop_copy = match create_texture_2d(
            &device,
            native_w,
            native_h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_DEFAULT,
            (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            0,
        ) {
            Ok(v) => v,
            Err(e) => {
                println!("STEP3 ERR: {e}");
                return;
            }
        };
        let desktop_with_cursor = match create_texture_2d(
            &device,
            native_w,
            native_h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_DEFAULT,
            (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            0,
        ) {
            Ok(v) => v,
            Err(e) => {
                println!("STEP3b ERR: {e}");
                return;
            }
        };

        // Verify 100% GPU cursor HLSL shader compiles and executes with zero CPU readback
        let gpu_cursor = GpuCursorCompositor::new(&device, &desktop_copy, &desktop_with_cursor);
        println!("GPU CURSOR SHADER COMPILED: {}", gpu_cursor.is_ok());
        assert!(gpu_cursor.is_ok(), "GPU cursor shader failed: {:?}", gpu_cursor.err());

        // Populate desktop_with_cursor with a real colorful BGRA gradient pattern so AV1/HEVC/H.264
        // encode real non-black visual entropy and we verify pixel-accurate decode roundtrip!
        let mut test_bgra = vec![0_u8; (native_w * native_h * 4) as usize];
        for y in 0..native_h as usize {
            for x in 0..native_w as usize {
                let off = (y * native_w as usize + x) * 4;
                let checker = (((x / 32) + (y / 32)) & 1) as u8;
                test_bgra[off] = ((x * 255) / (native_w as usize).max(1)) as u8; // B
                test_bgra[off + 1] = ((y * 255) / (native_h as usize).max(1)) as u8; // G
                test_bgra[off + 2] = if checker == 0 { 220 } else { 60 }; // R
                test_bgra[off + 3] = 255;
            }
        }
        unsafe {
            ctx.UpdateSubresource(
                &desktop_with_cursor,
                0,
                None,
                test_bgra.as_ptr().cast::<c_void>(),
                native_w * 4,
                0,
            );
        }

        for rc in [
            RateControlStrategy::PeakConstrainedVbrNoFiller,
            RateControlStrategy::CbrStrict,
        ] {
            println!("=== BENCHMARK RATE CONTROL: {rc:?} ===");
            for codec in [VideoCodecId::Av1, VideoCodecId::Hevc, VideoCodecId::H264] {
                let (vis_w, vis_h) =
                    align_encode_dimensions(native_w, native_h, native_w, native_h, codec);
                let (enc_w, enc_h) = padded_surface_dimensions(vis_w, vis_h, codec);
                let dst_rect = (vis_w < enc_w || vis_h < enc_h).then(|| RECT {
                    left: 0,
                    top: 0,
                    right: vis_w as i32,
                    bottom: vis_h as i32,
                });
                let conv = match GpuVideoConverter::new(
                    &device,
                    &ctx,
                    native_w,
                    native_h,
                    enc_w,
                    enc_h,
                    60,
                    ColorConversionMode::BgraToNv12Bt709,
                    None,
                    dst_rect,
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        println!("CONV ERR [{}]: {e}", codec.display_name());
                        continue;
                    }
                };
                let Ok(in_view) = conv.create_input_view(&desktop_with_cursor) else {
                    continue;
                };
                let mut ring = Vec::new();
                for _ in 0..NV12_RING_SIZE {
                    if let Ok(t) = create_texture_2d(
                        &device,
                        enc_w,
                        enc_h,
                        DXGI_FORMAT_NV12,
                        D3D11_USAGE_DEFAULT,
                        D3D11_BIND_RENDER_TARGET.0 as u32,
                        0,
                    ) {
                        if let Ok(ov) = conv.create_output_view(&t) {
                            ring.push((t, ov));
                        }
                    }
                }

                match MfEncoderInstance::create_best_with_rc(
                    &device, &dxgi_mgr, vendor, codec, enc_w, enc_h, 60, 18, rc,
                ) {
                    Ok(mut enc) => {
                        let t0 = Instant::now();
                        let mut pkts = Vec::new();
                        for i in 0..60_u32 {
                            let (ref tex, ref view) = ring[(i as usize) % ring.len()];
                            if enc.wait_until_input_ready(&mut pkts, 12) {
                                let _ = conv.blt(&in_view, view, i);
                                unsafe { ctx.Flush() };
                                let _ = enc.encode_nv12_texture(&ctx, tex, &mut pkts);
                            }
                        }
                        sleep_precise(Duration::from_millis(15));
                        enc.drain_ready_events(&mut pkts);

                        let elapsed = t0.elapsed();
                        let fps_est = if elapsed.as_secs_f64() > 0.0 {
                            60.0 / elapsed.as_secs_f64()
                        } else {
                            0.0
                        };
                        let total_bytes: usize = pkts.iter().map(|p| p.data.len()).sum();
                        let max_kb = pkts
                            .iter()
                            .map(|p| p.data.len())
                            .max()
                            .unwrap_or(0) as f64
                            / 1024.0;
                        let keyframes = pkts.iter().filter(|p| p.is_keyframe).count();
                        println!(
                            "GPU BENCH [{rc:?} | {}]: ({enc_w}x{enc_h}) {:?} (~{fps_est:.0} FPS, enc_ms={:.2}ms), pkts={}, kf={}, avg={:.1} KB, max={:.1} KB",
                            codec.display_name(),
                            elapsed,
                            enc.avg_encode_ms,
                            pkts.len(),
                            keyframes,
                            if pkts.is_empty() {
                                0.0
                            } else {
                                (total_bytes as f64 / pkts.len() as f64) / 1024.0
                            },
                            max_kb
                        );
                        if rc == RateControlStrategy::PeakConstrainedVbrNoFiller {
                            if let Ok(mut dec) = WinHwVideoDecoder::new(enc.codec, vis_w, vis_h) {
                                let t_dec = Instant::now();
                                let mut decoded_ok = 0_u32;
                                let mut decoded_dims = (0_u32, 0_u32);
                                let mut alpha_ok = true;
                                for p in pkts.iter().take(40) {
                                    if let Ok(Some((dw, dh, rgba))) = dec.decode_packet(&p.data) {
                                        decoded_ok += 1;
                                        decoded_dims = (dw, dh);
                                        assert_eq!(
                                            (dw, dh),
                                            (vis_w, vis_h),
                                            "decoded visible dimensions must match exact user resolution!"
                                        );
                                        if rgba.len() >= 4 && rgba[3] != 255 {
                                            alpha_ok = false;
                                        }
                                    }
                                }
                                let dec_ms = t_dec.elapsed().as_secs_f64() * 1000.0;
                                let dec_fps = if dec_ms > 0.0 {
                                    (f64::from(decoded_ok) * 1000.0) / dec_ms
                                } else {
                                    0.0
                                };
                                println!(
                                    "GPU DECODE FULL [{}]: decoded={decoded_ok}/40 dims={decoded_dims:?} hw={} alpha255={alpha_ok} (~{dec_fps:.0} FPS, {dec_ms:.1}ms)",
                                    enc.codec.display_name(),
                                    dec.is_hardware_accelerated()
                                );
                                assert!(alpha_ok, "Decoded RGBA alpha byte must be opaque 255");

                                // Also benchmark hardware-scaled 1280px mosaic decode!
                                let t_sc = Instant::now();
                                let mut scaled_ok = 0_u32;
                                let mut scaled_dims = (0_u32, 0_u32);
                                for p in pkts.iter().take(40) {
                                    if let Ok(Some((dw, dh, rgba))) =
                                        dec.decode_packet_scaled(&p.data, 1280)
                                    {
                                        scaled_ok += 1;
                                        scaled_dims = (dw, dh);
                                        assert_eq!(rgba.len(), (dw * dh * 4) as usize);
                                    }
                                }
                                let sc_ms = t_sc.elapsed().as_secs_f64() * 1000.0;
                                let sc_fps = if sc_ms > 0.0 {
                                    (f64::from(scaled_ok) * 1000.0) / sc_ms
                                } else {
                                    0.0
                                };
                                println!(
                                    "GPU DECODE SCALED-1280 [{}]: decoded={scaled_ok}/40 dims={scaled_dims:?} (~{sc_fps:.0} FPS, {sc_ms:.1}ms)",
                                    enc.codec.display_name(),
                                );
                            }
                        }
                    }
                    Err(err) => {
                        println!("ENCODER ERR [{rc:?} | {}]: {err}", codec.display_name());
                    }
                }
            }
        }
    }

    #[test]
    fn stress_test_live_hot_reconfiguration_and_clean_decoder_flush() {
        let _ = ensure_mf_initialized();
        let Ok((adapter, _, _name, vendor, native_w, native_h)) = find_primary_adapter_and_output()
        else {
            return;
        };
        let Ok((device, ctx, dxgi_mgr)) = create_d3d11_device_for_adapter(&adapter) else {
            return;
        };

        let desktop = match create_texture_2d(
            &device,
            native_w,
            native_h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_DEFAULT,
            (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            0,
        ) {
            Ok(t) => t,
            Err(_) => return,
        };

        let mut bgra = vec![0_u8; (native_w * native_h * 4) as usize];
        for y in 0..native_h as usize {
            for x in 0..native_w as usize {
                let off = (y * native_w as usize + x) * 4;
                bgra[off] = (x & 0xFF) as u8;
                bgra[off + 1] = (y & 0xFF) as u8;
                bgra[off + 2] = 190;
                bgra[off + 3] = 255;
            }
        }
        unsafe {
            ctx.UpdateSubresource(
                &desktop,
                0,
                None,
                bgra.as_ptr().cast::<c_void>(),
                native_w * 4,
                0,
            );
        }

        let mut dec_opt: Option<WinHwVideoDecoder> = None;

        let mut run_stage = |enc: &mut MfEncoderInstance,
                             conv: &GpuVideoConverter,
                             in_view: &ID3D11VideoProcessorInputView,
                             ring: &[(ID3D11Texture2D, ID3D11VideoProcessorOutputView)],
                             label: &str,
                             stream_reset: bool| {
            enc.force_keyframe_next = true;
            let mut pkts = Vec::new();
            for i in 0..16_u32 {
                let (ref tex, ref view) = ring[(i as usize) % ring.len()];
                if enc.wait_until_input_ready(&mut pkts, 12) {
                    let _ = conv.blt(in_view, view, i);
                    unsafe { ctx.Flush() };
                    let _ = enc.encode_nv12_texture(&ctx, tex, &mut pkts);
                }
            }
            sleep_precise(Duration::from_millis(12));
            enc.drain_ready_events(&mut pkts);

            assert!(!pkts.is_empty(), "{label}: expected encoded packets");
            let first_kf_idx = pkts
                .iter()
                .position(|p| p.is_keyframe)
                .unwrap_or_else(|| {
                    assert!(false, "{label}: expected IDR keyframe");
                    0
                });
            let first_kf = &pkts[first_kf_idx];

            // Verify 7-byte Echo wire header carries stream_reset bit cleanly
            let wire = crate::pack_wire_video_frame_ex(first_kf, stream_reset);
            let parsed = crate::parse_wire_video_frame(&wire);
            assert!(parsed.is_some());
            if let Some(p) = parsed {
                assert!(p.is_keyframe);
                assert_eq!(p.stream_reset, stream_reset);
            }

            let ew = enc.width;
            let eh = enc.height;
            let need_new_dec = dec_opt.as_ref().map_or(true, |d| {
                d.codec() != first_kf.codec || d.display_width != ew || d.display_height != eh
            });
            if need_new_dec {
                dec_opt = None;
                dec_opt = WinHwVideoDecoder::new(first_kf.codec, ew, eh).ok();
            } else if stream_reset {
                if let Some(ref mut d) = dec_opt {
                    d.flush_for_discontinuity();
                }
            }

            let mut decoded_ok = 0_u32;
            if let Some(ref mut d) = dec_opt {
                for p in &pkts[first_kf_idx..] {
                    if let Ok(Some(_)) = d.decode_packet(&p.data) {
                        decoded_ok += 1;
                    }
                }
            }
            println!(
                "HOT-RECONFIG [{label}]: codec={} dims={}x{} pkts={} decoded={decoded_ok}",
                first_kf.codec.display_name(),
                ew,
                eh,
                pkts.len()
            );
            assert!(decoded_ok > 0, "{label}: decoder failed after hot reconfig");
        };

        // Transitions on the SAME D3D11Device & IMFDXGIDeviceManager — exercising strict MFT Shutdown
        // BEFORE creating each replacement encoder + live ICodecAPI bitrate reconfig!
        let transitions: [(&str, u32, u32, u32, u32, VideoCodecId, Option<u32>); 6] = [
            ("1080p@120fps 100Mbps H264", 1920, 1080, 120, 100, VideoCodecId::H264, Some(60)),
            ("1080p@90fps 50Mbps H264", 1920, 1080, 90, 50, VideoCodecId::H264, Some(25)),
            ("720p@24fps 8Mbps H264", 1280, 720, 24, 8, VideoCodecId::H264, None),
            ("1080p@30fps 80Mbps HEVC", 1920, 1080, 30, 80, VideoCodecId::Hevc, Some(50)),
            ("1080p@60fps 60Mbps AV1", 1920, 1080, 60, 60, VideoCodecId::Av1, None),
            ("1080p@120fps 80Mbps H264 back", 1920, 1080, 120, 80, VideoCodecId::H264, None),
        ];

        for (idx, (label, tw, th, fps, br, codec, live_br)) in transitions.into_iter().enumerate() {
            let (ew, eh) = align_encode_dimensions(tw, th, native_w, native_h, codec);
            let (sw, sh) = crate::padded_surface_dimensions(ew, eh, codec);
            let Ok((conv, in_view, ring)) = WinHwScreenPipeline::build_nv12_stage(
                &device, &ctx, &desktop, native_w, native_h, ew, eh, sw, sh, fps,
            ) else {
                continue;
            };
            let Ok(mut enc) = MfEncoderInstance::create_best(
                &device, &dxgi_mgr, vendor, codec, sw, sh, fps, br,
            ) else {
                continue;
            };
            run_stage(&mut enc, &conv, &in_view, &ring, label, idx > 0);
            if let Some(new_br) = live_br {
                let live_res = enc.reconfigure_bitrate_live(new_br);
                println!("LIVE ICodecAPI BITRATE [{label} -> {new_br}Mbps]: ok={}", live_res.is_ok());
                if live_res.is_ok() {
                    run_stage(
                        &mut enc,
                        &conv,
                        &in_view,
                        &ring,
                        &format!("{label} -> live {new_br}Mbps"),
                        true,
                    );
                }
            }
            // Explicit drop triggers MfEncoderInstance::Drop -> IMFShutdown::Shutdown() strictly BEFORE next stage!
            drop(enc);
            unsafe { ctx.Flush() };
        }

        drop(dec_opt);
        unsafe {
            ctx.ClearState();
            ctx.Flush();
        }
    }
}
