//! Native Windows zero-copy GPU screen capture (`IDXGIOutputDuplication`),
//! GPU scaling/colorspace (`ID3D11VideoProcessor`), and Hardware Media Foundation
//! Video Encoder & Decoder (`IMFTransform` + `IMFDXGIDeviceManager`).
//!
//! Supports **AMD AMF/VCN**, **NVIDIA NVENC**, and **Intel Quick Sync Video** with
//! zero external dependencies and zero DWM/cursor stalling.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::OnceLock;
use std::time::Instant;

use tracing::{debug, info, warn};
use windows::core::{Interface, GUID, PCWSTR, VARIANT};
use windows::Win32::Foundation::{BOOL, E_FAIL, S_OK};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Gdi::{EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    ID3D11VideoContext, ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    DXGI_OUTDUPL_POINTER_SHAPE_INFO, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR,
    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME,
};
use windows::Win32::Media::MediaFoundation::{
    eAVEncCommonRateControlMode_CBR, eAVEncH264VProfile_Main, eAVEncH265VProfile_Main_420_8,
    ICodecAPI, IMFActivate, IMFDXGIBuffer, IMFDXGIDeviceManager, IMFMediaBuffer,
    IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFTransform, MFCreateDXGIDeviceManager,
    MFCreateDXGISurfaceBuffer, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFStartup,
    MFTEnumEx, MFMediaType_Video, MFSampleExtension_CleanPoint, MFVideoFormat_AV1,
    MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQualityVsSpeed,
    CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode, METransformHaveOutput,
    METransformNeedInput, MFSTARTUP_NOSOCKET, MFT_CATEGORY_VIDEO_DECODER,
    MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_LOCALMFT,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_FRIENDLY_NAME_Attribute,
    MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_DATA_BUFFER_FORMAT_CHANGE, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MF_EVENT_FLAG_NO_WAIT, MF_E_NO_EVENTS_AVAILABLE,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_AVG_BITRATE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC,
    MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED,
};

use crate::{
    CaptureStepOutput, GpuHardwareInfo, GpuVendor, HwEncodedPacket, MonitorDisplayInfo,
    PreviewRequest, PreviewRgbaFrame, VideoCodecId,
};

const NV12_RING_SIZE: usize = 4;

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
                // Deduplicate in case multiple adapters expose the same desktop rect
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

    // Primary monitor always first (Monitor 1), followed by remaining monitors left-to-right, top-to-bottom.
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
///
/// Runs on a dedicated short-lived MTA thread so the caller's GUI STA thread is never altered.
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

/// Detects the primary DXGI GPU adapter and probes which Media Foundation Hardware Encoders are installed.
///
/// Always executes the COM/MediaFoundation probe on a dedicated short-lived MTA thread so the
/// caller's thread (e.g. `winit` / `iced` main GUI STA thread requiring `OleInitialize`) is NEVER
/// initialized as `COINIT_MULTITHREADED`.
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
    let (_, _, adapter_name, vendor, primary_width, primary_height) =
        find_primary_adapter_and_output().ok()?;

    let hw_flags = (MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER).0;
    let mut supported = Vec::new();
    for codec in [VideoCodecId::Av1, VideoCodecId::Hevc, VideoCodecId::H264] {
        let list = enum_mfts(
            MFT_CATEGORY_VIDEO_ENCODER,
            hw_flags,
            None,
            Some(codec_to_mf_guid(codec)),
        );
        if !list.is_empty() {
            supported.push(codec);
        }
    }

    Some(GpuHardwareInfo {
        adapter_name,
        vendor,
        supported_hw_encoders: supported,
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
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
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

struct GpuVideoConverter {
    video_device: ID3D11VideoDevice,
    video_ctx: ID3D11VideoContext,
    vp_enum: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
}

impl GpuVideoConverter {
    fn new(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        in_w: u32,
        in_h: u32,
        out_w: u32,
        out_h: u32,
        fps: u32,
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
                Numerator: fps,
                Denominator: 1,
            },
            InputWidth: in_w,
            InputHeight: in_h,
            OutputFrameRate: DXGI_RATIONAL {
                Numerator: fps,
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

        Ok(Self {
            video_device,
            video_ctx,
            vp_enum,
            vp,
        })
    }

    fn create_input_view(&self, tex: &ID3D11Texture2D) -> Result<ID3D11VideoProcessorInputView, String> {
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

struct PreviewScaler {
    converter: GpuVideoConverter,
    in_view: ID3D11VideoProcessorInputView,
    out_tex: ID3D11Texture2D,
    out_view: ID3D11VideoProcessorOutputView,
    staging_tex: ID3D11Texture2D,
    out_w: u32,
    out_h: u32,
}

impl PreviewScaler {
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
        let converter = GpuVideoConverter::new(device, ctx, in_w, in_h, out_w, out_h, fps)?;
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
        let staging_tex = create_texture_2d(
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
            staging_tex,
            out_w,
            out_h,
        })
    }

    fn readback_rgba(
        &self,
        ctx: &ID3D11DeviceContext,
        frame_idx: u32,
    ) -> Result<PreviewRgbaFrame, String> {
        self.converter.blt(&self.in_view, &self.out_view, frame_idx)?;
        unsafe { ctx.CopyResource(&self.staging_tex, &self.out_tex) };

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { ctx.Map(&self.staging_tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
            .map_err(|e| format!("Map staging preview falló: {e}"))?;

        let w = self.out_w as usize;
        let h = self.out_h as usize;
        let row_pitch = mapped.RowPitch as usize;
        let mut rgba = vec![0_u8; w * h * 4];

        if !mapped.pData.is_null() {
            let src_ptr = mapped.pData.cast::<u8>();
            for y in 0..h {
                let src_row = unsafe { std::slice::from_raw_parts(src_ptr.add(y * row_pitch), w * 4) };
                let dst_row = &mut rgba[y * w * 4..(y + 1) * w * 4];
                for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                    // BGRA -> RGBA (opaque alpha = 255)
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 255;
                }
            }
        }

        unsafe { ctx.Unmap(&self.staging_tex, 0) };
        Ok(PreviewRgbaFrame {
            width: self.out_w,
            height: self.out_h,
            rgba,
        })
    }
}

struct MfEncoderInstance {
    mft: IMFTransform,
    event_gen: Option<IMFMediaEventGenerator>,
    codec_api: Option<ICodecAPI>,
    is_async: bool,
    is_hardware: bool,
    d3d_aware: bool,
    provides_output_samples: bool,
    output_buffer_size: u32,
    codec: VideoCodecId,
    backend_label: String,
    pending_need_input: u32,
    frame_idx: u64,
    fps: u32,
    force_keyframe_next: bool,
    nv12_staging: Option<ID3D11Texture2D>,
    width: u32,
    height: u32,
}

impl MfEncoderInstance {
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

        // 1. Try Hardware MFTs first (AMD AMF / NVIDIA NVENC / Intel QSV)
        for &codec in &codec_order {
            let candidates = enum_mfts(
                MFT_CATEGORY_VIDEO_ENCODER,
                hw_flags,
                None,
                Some(codec_to_mf_guid(codec)),
            );
            for (activate, friendly) in candidates {
                match Self::try_init_activate(
                    &activate,
                    &friendly,
                    true,
                    vendor,
                    device,
                    dxgi_mgr,
                    codec,
                    width,
                    height,
                    fps,
                    bitrate_mbps,
                ) {
                    Ok(enc) => {
                        info!(
                            backend = %enc.backend_label,
                            width,
                            height,
                            fps,
                            bitrate_mbps,
                            d3d_zero_copy = enc.d3d_aware,
                            "Initialized Hardware Media Foundation Video Encoder"
                        );
                        return Ok(enc);
                    }
                    Err(err) => {
                        warn!(mft = %friendly, codec = codec.display_name(), error = %err, "HW MFT init skipped");
                        last_err = err;
                    }
                }
            }
        }

        // 2. Fallback to Software Media Foundation H.264 MFT (still far faster & smaller than JPEG!)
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
            ) {
                Ok(enc) => {
                    warn!(backend = %enc.backend_label, "Using software MFT H.264 fallback (no compatible GPU HW encoder found)");
                    return Ok(enc);
                }
                Err(err) => {
                    last_err = err;
                }
            }
        }

        Err(format!("No se pudo iniciar ningún codificador MediaFoundation: {last_err}"))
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
    ) -> Result<Self, String> {
        let mft: IMFTransform = unsafe { activate.ActivateObject() }
            .map_err(|e| format!("ActivateObject falló: {e}"))?;

        let mut is_async = false;
        if let Ok(attrs) = unsafe { mft.GetAttributes() } {
            if unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) }.unwrap_or(0) != 0 {
                is_async = true;
                unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) }
                    .map_err(|e| format!("MF_TRANSFORM_ASYNC_UNLOCK falló: {e}"))?;
            }
        }

        // Bind D3D11 device manager so GPU HW MFT encodes NV12 textures directly from VRAM!
        let d3d_ptr = dxgi_mgr.as_raw() as usize;
        let d3d_aware = is_hardware
            && unsafe { mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, d3d_ptr) }.is_ok();

        let codec_api = mft.cast::<ICodecAPI>().ok();
        let bitrate_bps = bitrate_mbps.clamp(2, 35) * 1_000_000;

        if codec != VideoCodecId::Av1 {
            if let Some(ref api) = codec_api {
                let _ = set_codec_bool(api, &CODECAPI_AVLowLatencyMode, true);
                let _ = set_codec_u32(
                    api,
                    &CODECAPI_AVEncCommonRateControlMode,
                    eAVEncCommonRateControlMode_CBR.0 as u32,
                );
                let _ = set_codec_u32(api, &CODECAPI_AVEncCommonMeanBitRate, bitrate_bps);
                let _ = set_codec_u32(api, &CODECAPI_AVEncMPVGOPSize, (fps * 2).max(24));
                let _ = set_codec_u32(api, &CODECAPI_AVEncCommonQualityVsSpeed, 30);
            }
        }

        // Output type MUST be set BEFORE Input type on MF Video Encoders!
        // If the MFT advertises a template output type for this codec (required by AMD AV1 MFT),
        // clone/modify it rather than creating a bare empty media type.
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
                    let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32);
                }
                VideoCodecId::Hevc => {
                    let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH265VProfile_Main_420_8.0 as u32);
                }
                _ => {}
            }

            mft.SetOutputType(0, &out_type, 0)
                .map_err(|e| format!("SetOutputType ({} {}x{}@{}fps) falló: {e}", codec.display_name(), width, height, fps))?;
        }

        // Configure NV12 input type matching our GPU ID3D11VideoProcessor output
        let in_type: IMFMediaType =
            unsafe { MFCreateMediaType() }.map_err(|e| format!("MFCreateMediaType in falló: {e}"))?;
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

        // Re-apply low-latency bitrate settings after media types (some AMD/Intel MFTs require this)
        if let Some(ref api) = codec_api {
            if codec != VideoCodecId::Av1 {
                let _ = set_codec_bool(api, &CODECAPI_AVLowLatencyMode, true);
                let _ = set_codec_u32(api, &CODECAPI_AVEncMPVGOPSize, (fps * 2).max(24));
            }
            let _ = set_codec_u32(api, &CODECAPI_AVEncCommonMeanBitRate, bitrate_bps);
        }

        let out_stream_info = unsafe { mft.GetOutputStreamInfo(0) }
            .map_err(|e| format!("GetOutputStreamInfo falló: {e}"))?;
        let provides_output_samples =
            (out_stream_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
        let output_buffer_size = out_stream_info.cbSize.max(512 * 1024);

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
            let zc = if d3d_aware { "Zero-Copy VRAM" } else { "HW" };
            format!(
                "HW GPU {} • {} ({zc})",
                vendor.hw_engine_name(),
                codec.display_name()
            )
        } else {
            format!("CPU Opt • {} ({friendly})", codec.display_name())
        };

        Ok(Self {
            mft,
            event_gen,
            codec_api,
            is_async,
            is_hardware,
            d3d_aware,
            provides_output_samples,
            output_buffer_size,
            codec,
            backend_label,
            pending_need_input: 0,
            frame_idx: 0,
            fps: fps.max(1),
            force_keyframe_next: true,
            nv12_staging,
            width,
            height,
        })
    }

    fn drain_async_events(&mut self, out_packets: &mut Vec<HwEncodedPacket>, max_wait_ms: u64) {
        let Some(ev_gen) = self.event_gen.clone() else {
            return;
        };
        let deadline = Instant::now() + std::time::Duration::from_millis(max_wait_ms);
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
                Err(err) if err.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if self.pending_need_input > 0
                        || !out_packets.is_empty()
                        || max_wait_ms == 0
                        || Instant::now() >= deadline
                    {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Err(_) => break,
            }
        }
    }

    fn encode_nv12_texture(
        &mut self,
        ctx: &ID3D11DeviceContext,
        nv12_tex: &ID3D11Texture2D,
    ) -> Result<Vec<HwEncodedPacket>, String> {
        let mut packets = Vec::new();

        if self.is_async {
            self.drain_async_events(&mut packets, 4);
            if self.pending_need_input == 0 {
                // Encoder ASIC busy for this instant — return any drained packets without stalling!
                return Ok(packets);
            }
        }

        if self.force_keyframe_next || self.frame_idx % u64::from(self.fps * 2) == 0 {
            if let Some(ref api) = self.codec_api {
                let _ = set_codec_u32(api, &CODECAPI_AVEncVideoForceKeyFrame, 1);
            }
            self.force_keyframe_next = false;
        }

        let sample = self.build_input_sample(ctx, nv12_tex)?;
        let dur_100ns = 10_000_000_i64 / i64::from(self.fps);
        let pts_100ns = (self.frame_idx as i64) * dur_100ns;
        unsafe {
            let _ = sample.SetSampleTime(pts_100ns);
            let _ = sample.SetSampleDuration(dur_100ns);
        }

        if let Err(err) = unsafe { self.mft.ProcessInput(0, &sample, 0) } {
            debug!(error = %err, "MFT ProcessInput returned busy/transient error");
            return Ok(packets);
        }

        self.frame_idx = self.frame_idx.wrapping_add(1);

        if self.is_async {
            self.pending_need_input = self.pending_need_input.saturating_sub(1);
            // Non-blocking drain of any immediately ready encoded bitstream packets
            self.drain_async_events(&mut packets, 1);
        } else {
            while let Some(pkt) = self.pull_one_output_packet() {
                packets.push(pkt);
            }
        }

        Ok(packets)
    }

    fn build_input_sample(
        &self,
        ctx: &ID3D11DeviceContext,
        nv12_tex: &ID3D11Texture2D,
    ) -> Result<IMFSample, String> {
        let sample = unsafe { MFCreateSample() }.map_err(|e| format!("MFCreateSample falló: {e}"))?;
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

        // Software MFT fallback path: copy GPU NV12 texture into MF memory buffer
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
            // Y plane (h rows) + UV interleaved plane (h/2 rows)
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

        // Always reclaim ManuallyDrop COM handles so zero COM refs leak!
        let out_sample = unsafe { ManuallyDrop::take(&mut out_buf[0].pSample) };
        let _out_events = unsafe { ManuallyDrop::take(&mut out_buf[0].pEvents) };

        if res.is_err() {
            return None;
        }

        let sample = out_sample?;
        let is_keyframe =
            unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.unwrap_or(0) != 0;
        let cont_buf = unsafe { sample.ConvertToContiguousBuffer() }.ok()?;

        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut cur_len = 0_u32;
        if unsafe { cont_buf.Lock(&mut ptr, None, Some(&mut cur_len)) }.is_err() {
            return None;
        }

        let data = if !ptr.is_null() && cur_len > 0 {
            unsafe { std::slice::from_raw_parts(ptr, cur_len as usize) }.to_vec()
        } else {
            Vec::new()
        };
        let _ = unsafe { cont_buf.Unlock() };

        if data.is_empty() {
            return None;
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

const CURSOR_MAX_DIM: u32 = 128;

#[derive(Default)]
struct DxgiCursorState {
    visible: bool,
    x: i32,
    y: i32,
    shape_info: DXGI_OUTDUPL_POINTER_SHAPE_INFO,
    shape_bytes: Vec<u8>,
}

/// Complete Windows DXGI Desktop Duplication + GPU VideoProcessor + Hardware MFT Encoder pipeline.
pub struct WinHwScreenPipeline {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    output1: IDXGIOutput1,
    duplication: Option<IDXGIOutputDuplication>,
    native_w: u32,
    native_h: u32,
    target_w: u32,
    target_h: u32,
    fps: u32,
    desktop_copy: ID3D11Texture2D,
    desktop_with_cursor: ID3D11Texture2D,
    cursor_staging: ID3D11Texture2D,
    cursor_blend_buf: Vec<u8>,
    cursor: DxgiCursorState,
    has_desktop_frame: bool,
    nv12_converter: GpuVideoConverter,
    nv12_in_view: ID3D11VideoProcessorInputView,
    nv12_ring: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    ring_cursor: usize,
    preview_scaler: Option<PreviewScaler>,
    encoder: MfEncoderInstance,
    blt_frame_idx: u32,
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

        // Hardware video codecs require even dimensions; AMD/Intel AV1 hardware MFTs require
        // 64-pixel superblock width alignment (e.g., 3440 -> 3456, 2560 -> 2560, 1920 -> 1920).
        let raw_w = target_w.clamp(640, native_w.max(640));
        let enc_w = if preferred_codec == VideoCodecId::Av1 {
            ((raw_w + 31) & !63).max(640)
        } else {
            raw_w & !1
        };
        let enc_h = (target_h.clamp(360, native_h.max(360))) & !1;
        let fps = fps.clamp(24, 120);

        let duplication = unsafe { output1.DuplicateOutput(&device) }
            .map_err(|e| format!("DXGI DuplicateOutput falló: {e}"))?;

        let desktop_copy = create_texture_2d(
            &device,
            native_w,
            native_h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_DEFAULT,
            D3D11_BIND_RENDER_TARGET.0 as u32,
            0,
        )?;
        let desktop_with_cursor = create_texture_2d(
            &device,
            native_w,
            native_h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_DEFAULT,
            D3D11_BIND_RENDER_TARGET.0 as u32,
            0,
        )?;
        let cursor_staging = create_texture_2d(
            &device,
            CURSOR_MAX_DIM,
            CURSOR_MAX_DIM,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_STAGING,
            0,
            D3D11_CPU_ACCESS_READ.0 as u32,
        )?;

        let nv12_converter =
            GpuVideoConverter::new(&device, &ctx, native_w, native_h, enc_w, enc_h, fps)?;
        let nv12_in_view = nv12_converter.create_input_view(&desktop_with_cursor)?;

        let mut nv12_ring = Vec::with_capacity(NV12_RING_SIZE);
        for _ in 0..NV12_RING_SIZE {
            let tex = create_texture_2d(
                &device,
                enc_w,
                enc_h,
                DXGI_FORMAT_NV12,
                D3D11_USAGE_DEFAULT,
                D3D11_BIND_RENDER_TARGET.0 as u32,
                0,
            )?;
            let out_view = nv12_converter.create_output_view(&tex)?;
            nv12_ring.push((tex, out_view));
        }

        let encoder = MfEncoderInstance::create_best(
            &device,
            &dxgi_mgr,
            vendor,
            preferred_codec,
            enc_w,
            enc_h,
            fps,
            bitrate_mbps,
        )?;

        info!(
            gpu = %adapter_name,
            native = format!("{native_w}x{native_h}"),
            encoded = format!("{enc_w}x{enc_h}"),
            fps,
            bitrate_mbps,
            backend = %encoder.backend_label,
            "DXGI Desktop Duplication + Hardware Encoder pipeline ready"
        );

        Ok(Self {
            device,
            ctx,
            output1,
            duplication: Some(duplication),
            native_w,
            native_h,
            target_w: enc_w,
            target_h: enc_h,
            fps,
            desktop_copy,
            desktop_with_cursor,
            cursor_staging,
            cursor_blend_buf: Vec::with_capacity((CURSOR_MAX_DIM * CURSOR_MAX_DIM * 4) as usize),
            cursor: DxgiCursorState::default(),
            has_desktop_frame: false,
            nv12_converter,
            nv12_in_view,
            nv12_ring,
            ring_cursor: 0,
            preview_scaler: None,
            encoder,
            blt_frame_idx: 0,
        })
    }

    pub fn active_backend_label(&self) -> &str {
        &self.encoder.backend_label
    }

    pub fn is_hardware_accelerated(&self) -> bool {
        self.encoder.is_hardware
    }

    pub fn active_codec(&self) -> VideoCodecId {
        self.encoder.codec
    }

    pub fn encoded_dimensions(&self) -> (u32, u32) {
        (self.target_w, self.target_h)
    }

    pub fn request_keyframe(&mut self) {
        self.encoder.force_keyframe_next = true;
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

    fn composite_cursor_onto_desktop(&mut self) {
        // Always start from the clean desktop copy in VRAM (pure GPU copy, < 0.05 ms).
        unsafe { self.ctx.CopyResource(&self.desktop_with_cursor, &self.desktop_copy) };

        if !self.cursor.visible || self.cursor.shape_bytes.is_empty() {
            return;
        }

        let shape_type = self.cursor.shape_info.Type;
        let shape_w = self.cursor.shape_info.Width;
        let shape_h = if shape_type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 as u32 {
            self.cursor.shape_info.Height / 2
        } else {
            self.cursor.shape_info.Height
        };
        if shape_w == 0 || shape_h == 0 {
            return;
        }

        let src_x0 = u32::try_from((-self.cursor.x).max(0)).unwrap_or(0);
        let src_y0 = u32::try_from((-self.cursor.y).max(0)).unwrap_or(0);
        let dst_x0 = u32::try_from(self.cursor.x.max(0)).unwrap_or(0);
        let dst_y0 = u32::try_from(self.cursor.y.max(0)).unwrap_or(0);

        if dst_x0 >= self.native_w || dst_y0 >= self.native_h {
            return;
        }

        let draw_w = shape_w
            .saturating_sub(src_x0)
            .min(self.native_w.saturating_sub(dst_x0))
            .min(CURSOR_MAX_DIM);
        let draw_h = shape_h
            .saturating_sub(src_y0)
            .min(self.native_h.saturating_sub(dst_y0))
            .min(CURSOR_MAX_DIM);
        if draw_w == 0 || draw_h == 0 {
            return;
        }

        let region_box = D3D11_BOX {
            left: dst_x0,
            top: dst_y0,
            front: 0,
            right: dst_x0 + draw_w,
            bottom: dst_y0 + draw_h,
            back: 1,
        };

        // Read back ONLY the tiny cursor bounding box (e.g. 32x32 px = 4 KB) from VRAM.
        unsafe {
            self.ctx.CopySubresourceRegion(
                &self.cursor_staging,
                0,
                0,
                0,
                0,
                &self.desktop_copy,
                0,
                Some(&region_box),
            );
        }

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if unsafe { self.ctx.Map(&self.cursor_staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
            .is_err()
        {
            return;
        }

        let dw = draw_w as usize;
        let dh = draw_h as usize;
        let row_bytes = dw * 4;
        self.cursor_blend_buf.resize(row_bytes * dh, 0);

        if !mapped.pData.is_null() {
            let src_pitch = mapped.RowPitch as usize;
            let base = mapped.pData.cast::<u8>();
            for y in 0..dh {
                let srow = unsafe { std::slice::from_raw_parts(base.add(y * src_pitch), row_bytes) };
                self.cursor_blend_buf[y * row_bytes..(y + 1) * row_bytes].copy_from_slice(srow);
            }
        }
        unsafe { self.ctx.Unmap(&self.cursor_staging, 0) };

        let pitch = self.cursor.shape_info.Pitch as usize;
        let bytes = &self.cursor.shape_bytes;
        let sx0 = src_x0 as usize;
        let sy0 = src_y0 as usize;

        if shape_type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0 as u32 {
            for y in 0..dh {
                let sy = sy0 + y;
                let src_row_off = sy.saturating_mul(pitch);
                let dst_row_off = y * row_bytes;
                for x in 0..dw {
                    let sx = sx0 + x;
                    let si = src_row_off + sx * 4;
                    if si + 4 > bytes.len() {
                        continue;
                    }
                    let sb = bytes[si];
                    let sg = bytes[si + 1];
                    let sr = bytes[si + 2];
                    let sa = bytes[si + 3];
                    if sa == 0 && sb == 0 && sg == 0 && sr == 0 {
                        continue;
                    }
                    let di = dst_row_off + x * 4;
                    if sa == 255 {
                        self.cursor_blend_buf[di] = sb;
                        self.cursor_blend_buf[di + 1] = sg;
                        self.cursor_blend_buf[di + 2] = sr;
                        self.cursor_blend_buf[di + 3] = 255;
                    } else {
                        let inv_a = u16::from(255 - sa);
                        let db = u16::from(self.cursor_blend_buf[di]);
                        let dg = u16::from(self.cursor_blend_buf[di + 1]);
                        let dr = u16::from(self.cursor_blend_buf[di + 2]);
                        // Support both premultiplied DWM cursors and straight-alpha cursors cleanly.
                        let is_premul = sb <= sa && sg <= sa && sr <= sa;
                        if is_premul {
                            self.cursor_blend_buf[di] = sb.saturating_add(((db * inv_a) / 255) as u8);
                            self.cursor_blend_buf[di + 1] = sg.saturating_add(((dg * inv_a) / 255) as u8);
                            self.cursor_blend_buf[di + 2] = sr.saturating_add(((dr * inv_a) / 255) as u8);
                        } else {
                            let a16 = u16::from(sa);
                            self.cursor_blend_buf[di] =
                                ((u16::from(sb) * a16 + db * inv_a) / 255) as u8;
                            self.cursor_blend_buf[di + 1] =
                                ((u16::from(sg) * a16 + dg * inv_a) / 255) as u8;
                            self.cursor_blend_buf[di + 2] =
                                ((u16::from(sr) * a16 + dr * inv_a) / 255) as u8;
                        }
                        self.cursor_blend_buf[di + 3] = 255;
                    }
                }
            }
        } else if shape_type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR.0 as u32 {
            for y in 0..dh {
                let sy = sy0 + y;
                let src_row_off = sy.saturating_mul(pitch);
                let dst_row_off = y * row_bytes;
                for x in 0..dw {
                    let sx = sx0 + x;
                    let si = src_row_off + sx * 4;
                    if si + 4 > bytes.len() {
                        continue;
                    }
                    let sb = bytes[si];
                    let sg = bytes[si + 1];
                    let sr = bytes[si + 2];
                    let mask = bytes[si + 3];
                    let di = dst_row_off + x * 4;
                    if mask != 0 {
                        self.cursor_blend_buf[di] ^= sb;
                        self.cursor_blend_buf[di + 1] ^= sg;
                        self.cursor_blend_buf[di + 2] ^= sr;
                    } else {
                        self.cursor_blend_buf[di] = sb;
                        self.cursor_blend_buf[di + 1] = sg;
                        self.cursor_blend_buf[di + 2] = sr;
                    }
                    self.cursor_blend_buf[di + 3] = 255;
                }
            }
        } else if shape_type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 as u32 {
            let xor_plane_off = (shape_h as usize).saturating_mul(pitch);
            for y in 0..dh {
                let sy = sy0 + y;
                let and_row_off = sy.saturating_mul(pitch);
                let xor_row_off = xor_plane_off + and_row_off;
                let dst_row_off = y * row_bytes;
                for x in 0..dw {
                    let sx = sx0 + x;
                    let byte_idx = sx >> 3;
                    let bit_mask = 0x80_u8 >> (sx & 7);
                    let ai = and_row_off + byte_idx;
                    let xi = xor_row_off + byte_idx;
                    if xi >= bytes.len() || ai >= bytes.len() {
                        continue;
                    }
                    let and_mask = if (bytes[ai] & bit_mask) != 0 { 0xFF } else { 0x00 };
                    let xor_mask = if (bytes[xi] & bit_mask) != 0 { 0xFF } else { 0x00 };
                    let di = dst_row_off + x * 4;
                    self.cursor_blend_buf[di] = (self.cursor_blend_buf[di] & and_mask) ^ xor_mask;
                    self.cursor_blend_buf[di + 1] =
                        (self.cursor_blend_buf[di + 1] & and_mask) ^ xor_mask;
                    self.cursor_blend_buf[di + 2] =
                        (self.cursor_blend_buf[di + 2] & and_mask) ^ xor_mask;
                    self.cursor_blend_buf[di + 3] = 255;
                }
            }
        }

        // Upload the composited cursor patch directly into the VRAM desktop_with_cursor texture.
        unsafe {
            self.ctx.UpdateSubresource(
                &self.desktop_with_cursor,
                0,
                Some(&region_box),
                self.cursor_blend_buf.as_ptr().cast::<c_void>(),
                draw_w * 4,
                0,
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

        // 1. Acquire DXGI Desktop Duplication frame with ULTRA-SHORT VRAM copy + cursor metadata + immediate ReleaseFrame!
        // Holding DXGI duplication longer than ~0.2ms causes DWM / cursor / game swapchain stalls.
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
                        self.cursor.visible = frame_info.PointerPosition.Visible.as_bool();
                        self.cursor.x = frame_info.PointerPosition.Position.x;
                        self.cursor.y = frame_info.PointerPosition.Position.y;
                        out.desktop_updated = true;
                    }
                    if frame_info.PointerShapeBufferSize > 0 {
                        let req_cap = frame_info.PointerShapeBufferSize as usize;
                        self.cursor.shape_bytes.resize(req_cap, 0);
                        let mut required = 0_u32;
                        let mut info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
                        let res = unsafe {
                            dup.GetFramePointerShape(
                                frame_info.PointerShapeBufferSize,
                                self.cursor.shape_bytes.as_mut_ptr().cast::<c_void>(),
                                &mut required,
                                &mut info,
                            )
                        };
                        if res.is_ok() {
                            self.cursor.shape_bytes.truncate(required as usize);
                            self.cursor.shape_info = info;
                            out.desktop_updated = true;
                        }
                    }
                    let _ = unsafe { dup.ReleaseFrame() };
                }
                Err(err) if err.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    // Desktop didn't change within timeout — zero GPU work!
                }
                Err(err) if err.code() == DXGI_ERROR_ACCESS_LOST => {
                    // Fullscreen game mode switch / UAC — drop & seamlessly re-acquire next tick!
                    self.duplication = None;
                    return Ok(out);
                }
                Err(_) => {
                    self.duplication = None;
                    return Ok(out);
                }
            }
        }

        if !self.has_desktop_frame {
            return Ok(out);
        }

        let want_preview = !matches!(preview_req, PreviewRequest::Off);
        if encode_now || want_preview {
            self.composite_cursor_onto_desktop();
        }

        // 2. Hardware GPU BGRA -> NV12 scaling + Hardware ASIC Encode (0% CPU pixel work!)
        if encode_now {
            let slot = self.ring_cursor % self.nv12_ring.len();
            self.ring_cursor = self.ring_cursor.wrapping_add(1);
            let (ref nv12_tex, ref nv12_view) = self.nv12_ring[slot];

            self.nv12_converter
                .blt(&self.nv12_in_view, nv12_view, self.blt_frame_idx)?;
            self.blt_frame_idx = self.blt_frame_idx.wrapping_add(1);

            out.encoded_packets = self.encoder.encode_nv12_texture(&self.ctx, nv12_tex)?;
        }

        // 3. Optional GPU-downscaled preview ONLY when Echo's UI is actively visible or taking a remote thumbnail!
        // When user is gaming (PreviewRequest::Off), ZERO VRAM->RAM preview readback occurs!
        match preview_req {
            PreviewRequest::Off => {}
            PreviewRequest::Tile { max_w } | PreviewRequest::Fullscreen { max_w } => {
                let desired_w = max_w.min(self.native_w).max(160) & !1;
                let desired_h =
                    (((u64::from(desired_w) * u64::from(self.native_h)) / u64::from(self.native_w.max(1))) as u32)
                        .max(90)
                        & !1;

                let needs_rebuild = self.preview_scaler.as_ref().map_or(true, |ps| {
                    ps.out_w != desired_w || ps.out_h != desired_h
                });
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
                if let Some(ref scaler) = self.preview_scaler {
                    if let Ok(prev) = scaler.readback_rgba(&self.ctx, self.blt_frame_idx) {
                        out.preview = Some(prev);
                    }
                }
            }
        }

        Ok(out)
    }
}

/// Hardware-accelerated Media Foundation Video Decoder (`AV1` / `HEVC` / `H.264`) for remote P2P streams.
pub struct WinHwVideoDecoder {
    codec: VideoCodecId,
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    mft: IMFTransform,
    event_gen: Option<IMFMediaEventGenerator>,
    is_async: bool,
    d3d_aware: bool,
    provides_output_samples: bool,
    output_buffer_size: u32,
    width: u32,
    height: u32,
    pending_need_input: u32,
    frame_idx: u64,
    // GPU NV12 -> BGRA converter for decoded output frames
    nv12_to_bgra: Option<DecodedNv12ToRgba>,
}

struct DecodedNv12ToRgba {
    converter: GpuVideoConverter,
    nv12_in_tex: ID3D11Texture2D,
    nv12_in_view: ID3D11VideoProcessorInputView,
    bgra_out_tex: ID3D11Texture2D,
    bgra_out_view: ID3D11VideoProcessorOutputView,
    bgra_staging: ID3D11Texture2D,
    width: u32,
    height: u32,
}

impl DecodedNv12ToRgba {
    fn new(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let w = width.max(2) & !1;
        let h = height.max(2) & !1;
        let converter = GpuVideoConverter::new(device, ctx, w, h, w, h, 60)?;
        let nv12_in_tex = create_texture_2d(
            device,
            w,
            h,
            DXGI_FORMAT_NV12,
            D3D11_USAGE_DEFAULT,
            0,
            0,
        )?;
        let nv12_in_view = converter.create_input_view(&nv12_in_tex)?;
        let bgra_out_tex = create_texture_2d(
            device,
            w,
            h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_DEFAULT,
            (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            0,
        )?;
        let bgra_out_view = converter.create_output_view(&bgra_out_tex)?;
        let bgra_staging = create_texture_2d(
            device,
            w,
            h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_STAGING,
            0,
            D3D11_CPU_ACCESS_READ.0 as u32,
        )?;
        Ok(Self {
            converter,
            nv12_in_tex,
            nv12_in_view,
            bgra_out_tex,
            bgra_out_view,
            bgra_staging,
            width: w,
            height: h,
        })
    }

    fn convert_gpu_nv12_to_rgba(
        &self,
        ctx: &ID3D11DeviceContext,
        src_nv12: &ID3D11Texture2D,
        subresource: u32,
        frame_idx: u32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        unsafe {
            ctx.CopySubresourceRegion(&self.nv12_in_tex, 0, 0, 0, 0, src_nv12, subresource, None);
        }
        self.converter
            .blt(&self.nv12_in_view, &self.bgra_out_view, frame_idx)?;
        unsafe { ctx.CopyResource(&self.bgra_staging, &self.bgra_out_tex) };

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { ctx.Map(&self.bgra_staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
            .map_err(|e| format!("Map decoded BGRA staging falló: {e}"))?;

        let w = self.width as usize;
        let h = self.height as usize;
        let pitch = mapped.RowPitch as usize;
        let mut rgba = vec![0_u8; w * h * 4];
        if !mapped.pData.is_null() {
            let base = mapped.pData.cast::<u8>();
            for y in 0..h {
                let srow = unsafe { std::slice::from_raw_parts(base.add(y * pitch), w * 4) };
                let drow = &mut rgba[y * w * 4..(y + 1) * w * 4];
                for (s, d) in srow.chunks_exact(4).zip(drow.chunks_exact_mut(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 255;
                }
            }
        }
        unsafe { ctx.Unmap(&self.bgra_staging, 0) };
        Ok((self.width, self.height, rgba))
    }
}

impl WinHwVideoDecoder {
    pub fn new(codec: VideoCodecId, width: u32, height: u32) -> Result<Self, String> {
        ensure_mf_initialized()?;
        let (adapter, _, _, _, _, _) = find_primary_adapter_and_output()?;
        let (device, ctx, dxgi_mgr) = create_d3d11_device_for_adapter(&adapter)?;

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
            match Self::try_init_decoder(
                &activate,
                &friendly,
                codec,
                w,
                h,
                &device,
                &ctx,
                &dxgi_mgr,
            ) {
                Ok(dec) => {
                    info!(decoder = %friendly, codec = codec.display_name(), d3d = dec.d3d_aware, "Initialized MediaFoundation video decoder");
                    return Ok(dec);
                }
                Err(err) => {
                    last_err = err;
                }
            }
        }

        Err(format!("No se pudo inicializar decodificador {}: {last_err}", codec.display_name()))
    }

    #[allow(clippy::too_many_arguments)]
    fn try_init_decoder(
        activate: &IMFActivate,
        _friendly: &str,
        codec: VideoCodecId,
        width: u32,
        height: u32,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        dxgi_mgr: &IMFDXGIDeviceManager,
    ) -> Result<Self, String> {
        let mft: IMFTransform = unsafe { activate.ActivateObject() }
            .map_err(|e| format!("Decoder ActivateObject falló: {e}"))?;

        let mut is_async = false;
        if let Ok(attrs) = unsafe { mft.GetAttributes() } {
            if unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) }.unwrap_or(0) != 0 {
                is_async = true;
                unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) }
                    .map_err(|e| format!("Decoder ASYNC_UNLOCK falló: {e}"))?;
            }
            let _ = unsafe { attrs.SetUINT32(&CODECAPI_AVLowLatencyMode, 1) };
        }

        let d3d_ptr = dxgi_mgr.as_raw() as usize;
        let d3d_aware = unsafe { mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, d3d_ptr) }.is_ok();

        // Decoder: Input type FIRST, then Output type (NV12)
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
            mft.SetInputType(0, &in_type, 0)
                .map_err(|e| format!("Decoder SetInputType falló: {e}"))?;
        }

        Self::configure_nv12_output_type(&mft)?;

        let out_info = unsafe { mft.GetOutputStreamInfo(0) }
            .map_err(|e| format!("Decoder GetOutputStreamInfo falló: {e}"))?;
        let provides_output_samples =
            (out_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
        let output_buffer_size = out_info.cbSize.max((width * height * 3) / 2 + 4096);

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
            codec,
            device: device.clone(),
            ctx: ctx.clone(),
            mft,
            event_gen,
            is_async,
            d3d_aware,
            provides_output_samples,
            output_buffer_size,
            width,
            height,
            pending_need_input: 0,
            frame_idx: 0,
            nv12_to_bgra: None,
        })
    }

    fn configure_nv12_output_type(mft: &IMFTransform) -> Result<(u32, u32), String> {
        for idx in 0..32_u32 {
            let Ok(avail) = (unsafe { mft.GetOutputAvailableType(0, idx) }) else {
                break;
            };
            if let Ok(sub) = unsafe { avail.GetGUID(&MF_MT_SUBTYPE) } {
                if sub == MFVideoFormat_NV12 {
                    unsafe { mft.SetOutputType(0, &avail, 0) }
                        .map_err(|e| format!("Decoder SetOutputType NV12 falló: {e}"))?;
                    let (w, h) = unsafe { avail.GetUINT64(&MF_MT_FRAME_SIZE) }
                        .map(unpack_u64)
                        .unwrap_or((1280, 720));
                    return Ok((w.max(2), h.max(2)));
                }
            }
        }
        Err("El decodificador no expone salida NV12.".to_owned())
    }

    pub fn codec(&self) -> VideoCodecId {
        self.codec
    }

    pub fn decode_packet(&mut self, data: &[u8]) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
        if data.is_empty() {
            return Ok(None);
        }

        let mut latest_rgba = None;
        if self.is_async {
            self.drain_async_decoder(&mut latest_rgba, 3);
            if self.pending_need_input == 0 {
                return Ok(latest_rgba);
            }
        }

        let sample = unsafe { MFCreateSample() }.map_err(|e| format!("{e}"))?;
        let mem_buf = unsafe { MFCreateMemoryBuffer(data.len() as u32) }.map_err(|e| format!("{e}"))?;
        let mut dst: *mut u8 = std::ptr::null_mut();
        unsafe {
            mem_buf.Lock(&mut dst, None, None).map_err(|e| format!("{e}"))?;
            if !dst.is_null() {
                std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
            }
            let _ = mem_buf.Unlock();
            let _ = mem_buf.SetCurrentLength(data.len() as u32);
            sample.AddBuffer(&mem_buf).map_err(|e| format!("{e}"))?;
            let _ = sample.SetSampleTime((self.frame_idx as i64) * 166_666);
        }
        self.frame_idx = self.frame_idx.wrapping_add(1);

        if unsafe { self.mft.ProcessInput(0, &sample, 0) }.is_err() {
            let _ = unsafe { self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0) };
            return Ok(latest_rgba);
        }

        if self.is_async {
            self.pending_need_input = self.pending_need_input.saturating_sub(1);
            self.drain_async_decoder(&mut latest_rgba, 2);
        } else {
            for _ in 0..4 {
                match self.pull_decoded_frame() {
                    DecodePull::Frame(f) => latest_rgba = Some(f),
                    DecodePull::StreamChanged => {
                        if let Ok((w, h)) = Self::configure_nv12_output_type(&self.mft) {
                            self.width = w;
                            self.height = h;
                            self.nv12_to_bgra = None;
                        }
                    }
                    DecodePull::None => break,
                }
            }
        }

        Ok(latest_rgba)
    }

    fn drain_async_decoder(
        &mut self,
        latest_rgba: &mut Option<(u32, u32, Vec<u8>)>,
        max_wait_ms: u64,
    ) {
        let Some(ev_gen) = self.event_gen.clone() else {
            return;
        };
        let deadline = Instant::now() + std::time::Duration::from_millis(max_wait_ms);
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
                                if let Ok((w, h)) = Self::configure_nv12_output_type(&self.mft) {
                                    self.width = w;
                                    self.height = h;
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
                    std::thread::sleep(std::time::Duration::from_millis(1));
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

        // Update actual output dimensions if decoder negotiated them
        if let Ok(cur_out) = unsafe { self.mft.GetOutputCurrentType(0) } {
            if let Ok(packed) = unsafe { cur_out.GetUINT64(&MF_MT_FRAME_SIZE) } {
                let (w, h) = unpack_u64(packed);
                if w >= 64 && h >= 64 {
                    self.width = w;
                    self.height = h;
                }
            }
        }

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
                        let need_conv = self.nv12_to_bgra.as_ref().map_or(true, |c| {
                            c.width != (self.width & !1) || c.height != (self.height & !1)
                        });
                        if need_conv {
                            self.nv12_to_bgra = DecodedNv12ToRgba::new(
                                &self.device,
                                &self.ctx,
                                self.width,
                                self.height,
                            )
                            .ok();
                        }
                        if let Some(ref conv) = self.nv12_to_bgra {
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

        // System-memory NV12 fallback path (BT.709 fast integer YUV -> RGBA)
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
            nv12_cpu_to_rgba(slice, self.width as usize, self.height as usize)
                .map(|v| (self.width, self.height, v))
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

fn nv12_cpu_to_rgba(nv12: &[u8], w: usize, h: usize) -> Option<Vec<u8>> {
    let y_len = w * h;
    if nv12.len() < y_len + (y_len / 2) {
        return None;
    }
    let y_plane = &nv12[..y_len];
    let uv_plane = &nv12[y_len..];
    let mut rgba = vec![255_u8; w * h * 4];

    for row in 0..h {
        let y_row = row * w;
        let uv_row = (row / 2) * w;
        let dst_row = row * w * 4;
        for col in 0..w {
            let y = i32::from(y_plane[y_row + col]) - 16;
            let uv_idx = uv_row + (col & !1);
            let u = i32::from(uv_plane[uv_idx]) - 128;
            let v = i32::from(uv_plane[uv_idx + 1]) - 128;

            let c = 298 * y;
            let r = ((c + 409 * v + 128) >> 8).clamp(0, 255) as u8;
            let g = ((c - 100 * u - 208 * v + 128) >> 8).clamp(0, 255) as u8;
            let b = ((c + 516 * u + 128) >> 8).clamp(0, 255) as u8;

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
    fn benchmark_gpu_zero_copy_av1_hevc_h264_encode_decode() {
        let _ = ensure_mf_initialized();
        let info = detect_gpu_hardware_info();
        println!("GPU INFO: {info:?}");
        let (adapter, _, name, vendor, w, h) = match find_primary_adapter_and_output() {
            Ok(v) => v,
            Err(e) => { println!("STEP1 ERR: {e}"); return; }
        };
        let (device, ctx, dxgi_mgr) = match create_d3d11_device_for_adapter(&adapter) {
            Ok(v) => v,
            Err(e) => { println!("STEP2 ERR: {e}"); return; }
        };
        let enc_w = w & !1;
        let enc_h = h & !1;
        let bgra_tex = match create_texture_2d(
            &device,
            enc_w,
            enc_h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_DEFAULT,
            D3D11_BIND_RENDER_TARGET.0 as u32,
            0,
        ) {
            Ok(v) => v,
            Err(e) => { println!("STEP3 ERR: {e}"); return; }
        };
        let conv = match GpuVideoConverter::new(&device, &ctx, enc_w, enc_h, enc_w, enc_h, 60) {
            Ok(v) => v,
            Err(e) => { println!("STEP4 ERR: {e}"); return; }
        };
        let in_view = match conv.create_input_view(&bgra_tex) {
            Ok(v) => v,
            Err(e) => { println!("STEP5 ERR: {e}"); return; }
        };
        let nv12_tex = match create_texture_2d(
            &device,
            enc_w,
            enc_h,
            DXGI_FORMAT_NV12,
            D3D11_USAGE_DEFAULT,
            D3D11_BIND_RENDER_TARGET.0 as u32,
            0,
        ) {
            Ok(v) => v,
            Err(e) => { println!("STEP6 ERR: {e}"); return; }
        };
        let nv12_view = match conv.create_output_view(&nv12_tex) {
            Ok(v) => v,
            Err(e) => { println!("STEP7 ERR: {e}"); return; }
        };

        // Check AMD AV1 at 3456x1440 (64-px superblock aligned for VCN4 AV1!)
        if let Ok(mut enc) = MfEncoderInstance::create_best(
            &device, &dxgi_mgr, vendor, VideoCodecId::Av1, 3456, 1440, 60, 12,
        ) {
            if let (Ok(c2), Ok(nv2)) = (
                GpuVideoConverter::new(&device, &ctx, enc_w, enc_h, 3456, 1440, 60),
                create_texture_2d(&device, 3456, 1440, DXGI_FORMAT_NV12, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET.0 as u32, 0),
            ) {
                if let (Ok(iv2), Ok(ov2)) = (c2.create_input_view(&bgra_tex), c2.create_output_view(&nv2)) {
                    let t0 = Instant::now();
                    let mut av1_pkts = Vec::new();
                    for i in 0..60_u32 {
                        let _ = c2.blt(&iv2, &ov2, i);
                        if let Ok(mut out) = enc.encode_nv12_texture(&ctx, &nv2) {
                            av1_pkts.append(&mut out);
                        }
                    }
                    let el = t0.elapsed();
                    let tot: usize = av1_pkts.iter().map(|p| p.data.len()).sum();
                    println!(
                        "AV1 3456x1440 BENCH: backend='{}' 60 frames in {:?} (~{:.0} FPS!), pkts={}, avg={:.1} KB",
                        enc.backend_label,
                        el,
                        60.0 / el.as_secs_f64().max(0.001),
                        av1_pkts.len(),
                        if av1_pkts.is_empty() { 0.0 } else { (tot as f64 / av1_pkts.len() as f64) / 1024.0 }
                    );
                }
            }
        }

        for codec in [VideoCodecId::Av1, VideoCodecId::Hevc, VideoCodecId::H264] {
            match MfEncoderInstance::create_best(
                &device, &dxgi_mgr, vendor, codec, enc_w, enc_h, 60, 12,
            ) {
                Ok(mut enc) => {
                    let t0 = Instant::now();
                    let mut pkts = Vec::new();
                    for i in 0..60_u32 {
                        let _ = conv.blt(&in_view, &nv12_view, i);
                        if let Ok(mut out) = enc.encode_nv12_texture(&ctx, &nv12_tex) {
                            pkts.append(&mut out);
                        }
                    }
                    let elapsed = t0.elapsed();
                    let fps_est = if elapsed.as_secs_f64() > 0.0 {
                        60.0 / elapsed.as_secs_f64()
                    } else {
                        0.0
                    };
                    let total_bytes: usize = pkts.iter().map(|p| p.data.len()).sum();
                    println!(
                        "GPU BENCH [{name} | {}]: backend='{}' hw={} zero_copy={} 60 frames ({}x{}) in {:?} (~{:.0} FPS!), pkts={}, avg={:.1} KB",
                        codec.display_name(),
                        enc.backend_label,
                        enc.is_hardware,
                        enc.d3d_aware,
                        enc_w,
                        enc_h,
                        elapsed,
                        fps_est,
                        pkts.len(),
                        if pkts.is_empty() { 0.0 } else { (total_bytes as f64 / pkts.len() as f64) / 1024.0 }
                    );
                    if let Ok(mut dec) = WinHwVideoDecoder::new(enc.codec, enc_w, enc_h) {
                        let mut decoded_ok = 0_u32;
                        let mut decoded_dims = (0_u32, 0_u32);
                        for p in pkts.iter().take(10) {
                            if let Ok(Some((dw, dh, _))) = dec.decode_packet(&p.data) {
                                decoded_ok += 1;
                                decoded_dims = (dw, dh);
                            }
                        }
                        println!(
                            "GPU DECODE [{}]: decoded_frames={} dims={:?}",
                            enc.codec.display_name(),
                            decoded_ok,
                            decoded_dims
                        );
                    }
                }
                Err(err) => {
                    println!("ENCODER ERR [{}]: {err}", codec.display_name());
                }
            }
        }
    }
}
