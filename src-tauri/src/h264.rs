//! Native Windows Media Foundation Hardware GPU H.264 encoder (`MfH264Encoder`).
//!
//! Zero external DLLs or FFmpeg dependencies: directly enumerates Windows hardware H.264 MFTs
//! (Intel QuickSync, NVIDIA NVENC, AMD AMF) with automatic D3D11 DXGI surface upload, falling
//! back seamlessly to Windows' built-in Media Foundation software H.264 MFT (`CMSH264EncoderMFT`)
//! if no hardware encoder accepts the configuration.

use lydesk_core::{EncodedFrame, FramePayload, QualityPreset, Rect};

#[cfg(windows)]
pub use win_h264::MfH264Encoder;

#[cfg(not(windows))]
pub struct MfH264Encoder;

#[cfg(not(windows))]
impl MfH264Encoder {
    pub fn new(
        _width: u16,
        _height: u16,
        _preset: QualityPreset,
        _target_fps: u8,
        _max_width: u16,
    ) -> Result<Self, String> {
        Err("Media Foundation H.264 encoder is only available on Windows".into())
    }

    pub fn backend_name(&self) -> &str {
        "Unsupported"
    }

    pub fn is_hardware(&self) -> bool {
        false
    }

    pub fn set_quality(&mut self, _preset: QualityPreset, _target_fps: u8, _max_width: u16) {}

    pub fn force_reset(&mut self) {}

    pub fn release_buffers(&mut self) {}

    pub fn encode_bgra(
        &mut self,
        _bgra: &[u8],
        _src_w: u16,
        _src_h: u16,
        _dirty_rects: Option<&[Rect]>,
        _force_keyframe: bool,
        _capture_us: u32,
    ) -> Result<Option<EncodedFrame>, String> {
        Err("Media Foundation H.264 encoder is only available on Windows".into())
    }
}

#[cfg(windows)]
mod win_h264 {
    use super::*;
    use rayon::prelude::*;
    use std::ffi::c_void;
    use std::mem::{zeroed, ManuallyDrop};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};
    use tracing::{info, warn};
    use windows::core::{Interface, PWSTR, VARIANT};
    use windows::Win32::Foundation::{HMODULE, RPC_E_CHANGED_MODE, TRUE};
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Resource,
        ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoContext1, ID3D11VideoDevice,
        ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
        ID3D11VideoProcessorOutputView, D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_WRITE,
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_WRITE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
        D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
        D3D11_VIDEO_PROCESSOR_COLOR_SPACE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
        D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        D3D11_VPIV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
        DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Media::MediaFoundation::{
        eAVEncCommonRateControlMode_CBR, eAVEncCommonRateControlMode_LowDelayVBR,
        eAVEncH264VProfile_Base, eAVEncH264VProfile_High, eAVEncH264VProfile_Main, ICodecAPI,
        IMFActivate, IMFDXGIDeviceManager, IMFMediaEventGenerator, IMFSample, IMFTransform, MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateMediaType,
        MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFSampleExtension_CleanPoint,
        MFStartup, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_NV12,
        MFVideoInterlace_Progressive, CODECAPI_AVEncCommonMaxBitRate,
        CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQuality,
        CODECAPI_AVEncCommonQualityVsSpeed, CODECAPI_AVEncCommonRateControlMode,
        CODECAPI_AVEncH264CABACEnable, CODECAPI_AVEncMPVDefaultBPictureCount,
        CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode, METransformHaveOutput,
        METransformNeedInput, MFSTARTUP_NOSOCKET, MFT_CATEGORY_VIDEO_ENCODER,
        MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
        MFT_ENUM_FLAG_SYNCMFT, MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_COMMAND_FLUSH,
        MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
        MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
        MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
        MFT_REGISTER_TYPE_INFO, MF_E_NO_EVENTS_AVAILABLE, MF_E_TRANSFORM_NEED_MORE_INPUT,
        MF_E_TRANSFORM_STREAM_CHANGE, MF_EVENT_FLAG_NO_WAIT, MF_MT_AVG_BITRATE,
        MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
        MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
        MF_SA_D3D11_AWARE, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
    };
    use windows::Win32::System::Com::{
        CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED,
    };

    const D3D_POOL_LEN: usize = 4;

    static MF_INIT: OnceLock<Result<(), String>> = OnceLock::new();

    fn ensure_mf_started() -> Result<(), String> {
        MF_INIT
            .get_or_init(|| unsafe {
                MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
                    .map_err(|e| format!("MFStartup failed: {e}"))
            })
            .clone()
    }

    fn pack_u32_pair(hi: u32, lo: u32) -> u64 {
        ((hi as u64) << 32) | (lo as u64)
    }

    fn preset_bitrate_bps(preset: QualityPreset, w: u32, h: u32, fps: u32) -> u32 {
        let base_1080p60: f64 = match preset {
            QualityPreset::HighQuality => 50_000_000.0,
            QualityPreset::Balanced => 32_000_000.0,
            QualityPreset::Fast => 22_000_000.0,
            QualityPreset::Fastest => 12_000_000.0,
        };
        let px_ratio = ((w as f64 * h as f64) / (1920.0 * 1080.0)).clamp(0.35, 2.5);
        let fps_ratio = ((fps as f64) / 60.0).clamp(0.75, 2.4).sqrt();
        (base_1080p60 * px_ratio * fps_ratio).clamp(3_500_000.0, 80_000_000.0) as u32
    }

    fn preset_quality_score(preset: QualityPreset) -> u32 {
        match preset {
            QualityPreset::HighQuality => 97,
            QualityPreset::Balanced => 91,
            QualityPreset::Fast => 84,
            QualityPreset::Fastest => 76,
        }
    }

    fn preset_quality_vs_speed(preset: QualityPreset) -> u32 {
        match preset {
            QualityPreset::Fastest => 10,
            QualityPreset::Fast => 22,
            QualityPreset::Balanced => 35,
            QualityPreset::HighQuality => 55,
        }
    }

    fn effective_encoder_fps(target_fps: u8) -> u32 {
        if target_fps == 0 {
            144
        } else {
            (target_fps as u32).clamp(30, 240)
        }
    }

    struct GpuColorConverter {
        video_dev: ID3D11VideoDevice,
        video_ctx: ID3D11VideoContext,
        processor: ID3D11VideoProcessor,
        enumerator: ID3D11VideoProcessorEnumerator,
        gpu_bgra: ID3D11Texture2D,
        input_view: ID3D11VideoProcessorInputView,
        ext_view_cache: Option<(usize, ID3D11VideoProcessorInputView)>,
        out_views: Vec<ID3D11VideoProcessorOutputView>,
        in_w: u32,
        in_h: u32,
        frame_idx: u32,
    }

    impl GpuColorConverter {
        fn try_new(
            device: &ID3D11Device,
            context: &ID3D11DeviceContext,
            gpu_nv12_ring: &[ID3D11Texture2D],
            in_w: u32,
            in_h: u32,
            out_w: u32,
            out_h: u32,
        ) -> Option<Self> {
            unsafe {
                let video_dev: ID3D11VideoDevice = device.cast().ok()?;
                let video_ctx: ID3D11VideoContext = context.cast().ok()?;

                let bgra_desc = D3D11_TEXTURE2D_DESC {
                    Width: in_w,
                    Height: in_h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: 0,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let mut gpu_bgra: Option<ID3D11Texture2D> = None;
                device.CreateTexture2D(&bgra_desc, None, Some(&mut gpu_bgra)).ok()?;
                let gpu_bgra = gpu_bgra?;

                let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                    InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                    InputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                    InputWidth: in_w,
                    InputHeight: in_h,
                    OutputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                    OutputWidth: out_w,
                    OutputHeight: out_h,
                    Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
                };
                let enumerator = video_dev.CreateVideoProcessorEnumerator(&content_desc).ok()?;
                let processor = video_dev.CreateVideoProcessor(&enumerator, 0).ok()?;

                // Set explicit BT.709 Full RGB -> Studio NV12 color space for crisp desktop colors
                if let Ok(vc1) = video_ctx.cast::<ID3D11VideoContext1>() {
                    vc1.VideoProcessorSetStreamColorSpace1(
                        &processor,
                        0,
                        DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                    );
                    vc1.VideoProcessorSetOutputColorSpace1(
                        &processor,
                        DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
                    );
                } else {
                    let in_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
                    // YCbCr_Matrix = BT.709 (bit 2), Nominal_Range = 16..235 (bits 4..5 = 1)
                    let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: (1 << 2) | (1 << 4) };
                    video_ctx.VideoProcessorSetStreamColorSpace(&processor, 0, &in_cs);
                    video_ctx.VideoProcessorSetOutputColorSpace(&processor, &out_cs);
                }

                let in_res: ID3D11Resource = gpu_bgra.cast().ok()?;
                let mut in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    ..zeroed()
                };
                in_desc.Anonymous.Texture2D.MipSlice = 0;
                in_desc.Anonymous.Texture2D.ArraySlice = 0;
                let mut input_view: Option<ID3D11VideoProcessorInputView> = None;
                video_dev
                    .CreateVideoProcessorInputView(
                        &in_res,
                        &enumerator,
                        &in_desc,
                        Some(&mut input_view),
                    )
                    .ok()?;
                let input_view = input_view?;

                let mut out_views = Vec::with_capacity(gpu_nv12_ring.len());
                for nv12 in gpu_nv12_ring {
                    let out_res: ID3D11Resource = nv12.cast().ok()?;
                    let mut out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                        ..zeroed()
                    };
                    out_desc.Anonymous.Texture2D.MipSlice = 0;
                    let mut ov: Option<ID3D11VideoProcessorOutputView> = None;
                    video_dev
                        .CreateVideoProcessorOutputView(
                            &out_res,
                            &enumerator,
                            &out_desc,
                            Some(&mut ov),
                        )
                        .ok()?;
                    out_views.push(ov?);
                }

                Some(Self {
                    video_dev,
                    video_ctx,
                    processor,
                    enumerator,
                    gpu_bgra,
                    input_view,
                    ext_view_cache: None,
                    out_views,
                    in_w,
                    in_h,
                    frame_idx: 0,
                })
            }
        }

        fn blt_external_texture(
            &mut self,
            src_tex: &ID3D11Texture2D,
            out_idx: usize,
        ) -> Result<(), String> {
            unsafe {
                let ptr_key = src_tex.as_raw() as usize;
                let view = match self.ext_view_cache {
                    Some((k, ref v)) if k == ptr_key => v.clone(),
                    _ => {
                        let in_res: ID3D11Resource = src_tex
                            .cast()
                            .map_err(|e| format!("Cast external GPU tex failed: {e}"))?;
                        let mut in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                            FourCC: 0,
                            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                            ..zeroed()
                        };
                        in_desc.Anonymous.Texture2D.MipSlice = 0;
                        in_desc.Anonymous.Texture2D.ArraySlice = 0;
                        let mut iv: Option<ID3D11VideoProcessorInputView> = None;
                        self.video_dev
                            .CreateVideoProcessorInputView(
                                &in_res,
                                &self.enumerator,
                                &in_desc,
                                Some(&mut iv),
                            )
                            .map_err(|e| format!("CreateVideoProcessorInputView(ext) failed: {e}"))?;
                        let iv = iv.ok_or("null external input view")?;
                        self.ext_view_cache = Some((ptr_key, iv.clone()));
                        iv
                    }
                };
                let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                    Enable: TRUE,
                    OutputIndex: 0,
                    InputFrameOrField: 0,
                    PastFrames: 0,
                    FutureFrames: 0,
                    ppPastSurfaces: std::ptr::null_mut(),
                    pInputSurface: ManuallyDrop::new(Some(view)),
                    ppFutureSurfaces: std::ptr::null_mut(),
                    ppPastSurfacesRight: std::ptr::null_mut(),
                    pInputSurfaceRight: ManuallyDrop::new(None),
                    ppFutureSurfacesRight: std::ptr::null_mut(),
                };
                let blt_res = self.video_ctx.VideoProcessorBlt(
                    &self.processor,
                    &self.out_views[out_idx],
                    self.frame_idx,
                    std::slice::from_ref(&stream),
                );
                let _ = ManuallyDrop::into_inner(stream.pInputSurface);
                let _ = ManuallyDrop::into_inner(stream.pInputSurfaceRight);
                self.frame_idx = self.frame_idx.wrapping_add(1);
                blt_res.map_err(|e| format!("VideoProcessorBlt(ext) failed: {e}"))
            }
        }
    }

    struct D3dNv12Pool {
        _device: ID3D11Device,
        context: ID3D11DeviceContext,
        _manager: IMFDXGIDeviceManager,
        staging: ID3D11Texture2D,
        gpu_ring: Vec<ID3D11Texture2D>,
        gpu_vp: Option<GpuColorConverter>,
        nv12_scratch: Vec<u8>,
        cursor: usize,
        using_shared_device: bool,
    }

    impl D3dNv12Pool {
        fn new(
            shared: Option<(ID3D11Device, ID3D11DeviceContext)>,
            src_w: u32,
            src_h: u32,
            dst_w: u32,
            dst_h: u32,
        ) -> Result<Self, String> {
            unsafe {
                let (device, context, using_shared_device) = if let Some((dev, ctx)) = shared {
                    if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
                        let _ = mt.SetMultithreadProtected(true);
                    }
                    (dev, ctx, true)
                } else {
                    let levels = [D3D_FEATURE_LEVEL_11_0];
                    let mut device: Option<ID3D11Device> = None;
                    let mut context: Option<ID3D11DeviceContext> = None;
                    let mut res = D3D11CreateDevice(
                        None,
                        D3D_DRIVER_TYPE_HARDWARE,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        Some(&levels),
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    );
                    if res.is_err() {
                        res = D3D11CreateDevice(
                            None,
                            D3D_DRIVER_TYPE_HARDWARE,
                            HMODULE::default(),
                            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                            Some(&levels),
                            D3D11_SDK_VERSION,
                            Some(&mut device),
                            None,
                            Some(&mut context),
                        );
                    }
                    res.map_err(|e| format!("D3D11CreateDevice failed: {e}"))?;
                    let device = device.ok_or("D3D11CreateDevice returned null device")?;
                    let context = context.ok_or("D3D11CreateDevice returned null context")?;
                    if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                        let _ = mt.SetMultithreadProtected(true);
                    }
                    (device, context, false)
                };

                let mut reset_token = 0u32;
                let mut manager: Option<IMFDXGIDeviceManager> = None;
                MFCreateDXGIDeviceManager(&mut reset_token, &mut manager)
                    .map_err(|e| format!("MFCreateDXGIDeviceManager failed: {e}"))?;
                let manager = manager.ok_or("MFCreateDXGIDeviceManager returned null")?;
                manager
                    .ResetDevice(&device, reset_token)
                    .map_err(|e| format!("IMFDXGIDeviceManager::ResetDevice failed: {e}"))?;

                let staging_desc = D3D11_TEXTURE2D_DESC {
                    Width: dst_w,
                    Height: dst_h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_NV12,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                    MiscFlags: 0,
                };
                let mut staging: Option<ID3D11Texture2D> = None;
                device
                    .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                    .map_err(|e| format!("CreateTexture2D(NV12 staging) failed: {e}"))?;
                let staging = staging.ok_or("null NV12 staging texture")?;

                // Prefer D3D11_BIND_RENDER_TARGET so hardware ID3D11VideoProcessor can convert BGRA->NV12 on GPU
                let mut gpu_desc = D3D11_TEXTURE2D_DESC {
                    Width: dst_w,
                    Height: dst_h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_NV12,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let mut probe: Option<ID3D11Texture2D> = None;
                if device.CreateTexture2D(&gpu_desc, None, Some(&mut probe)).is_err() {
                    gpu_desc.BindFlags = 0;
                }
                drop(probe);

                let mut gpu_ring = Vec::with_capacity(D3D_POOL_LEN);
                for _ in 0..D3D_POOL_LEN {
                    let mut tex: Option<ID3D11Texture2D> = None;
                    device
                        .CreateTexture2D(&gpu_desc, None, Some(&mut tex))
                        .map_err(|e| format!("CreateTexture2D(NV12 gpu) failed: {e}"))?;
                    gpu_ring.push(tex.ok_or("null NV12 gpu texture")?);
                }

                let gpu_vp = if gpu_desc.BindFlags != 0 {
                    GpuColorConverter::try_new(
                        &device,
                        &context,
                        &gpu_ring,
                        src_w,
                        src_h,
                        dst_w,
                        dst_h,
                    )
                } else {
                    None
                };

                Ok(Self {
                    _device: device,
                    context,
                    _manager: manager,
                    staging,
                    gpu_ring,
                    gpu_vp,
                    nv12_scratch: Vec::new(),
                    cursor: 0,
                    using_shared_device,
                })
            }
        }

        fn manager_raw(&self) -> usize {
            self._manager.as_raw() as usize
        }

        fn supports_zero_copy_gpu_input(&self) -> bool {
            self.using_shared_device && self.gpu_vp.is_some()
        }

        fn upload_gpu_texture_to_sample(
            &mut self,
            src_tex: &ID3D11Texture2D,
            dst_w: usize,
            dst_h: usize,
        ) -> Result<IMFSample, String> {
            let idx = self.cursor;
            self.cursor = (self.cursor + 1) % self.gpu_ring.len();
            let vp = self
                .gpu_vp
                .as_mut()
                .ok_or("GPU VideoProcessor unavailable for zero-copy texture")?;
            vp.blt_external_texture(src_tex, idx)?;
            let gpu_tex = &self.gpu_ring[idx];
            unsafe {
                let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, gpu_tex, 0, false)
                    .map_err(|e| format!("MFCreateDXGISurfaceBuffer failed: {e}"))?;
                let _ = buf.SetCurrentLength((dst_w * dst_h * 3 / 2) as u32);
                let sample = MFCreateSample().map_err(|e| format!("MFCreateSample failed: {e}"))?;
                sample
                    .AddBuffer(&buf)
                    .map_err(|e| format!("IMFSample::AddBuffer failed: {e}"))?;
                Ok(sample)
            }
        }

        fn upload_bgra_to_sample(
            &mut self,
            bgra: &[u8],
            w: usize,
            h: usize,
        ) -> Result<IMFSample, String> {
            unsafe {
                let idx = self.cursor;
                self.cursor = (self.cursor + 1) % self.gpu_ring.len();
                let gpu_tex = &self.gpu_ring[idx];

                let mut converted_on_gpu = false;
                if let Some(ref mut vp) = self.gpu_vp {
                    if vp.in_w as usize == w && vp.in_h as usize == h {
                        self.context.UpdateSubresource(
                            &vp.gpu_bgra,
                            0,
                            None,
                            bgra.as_ptr() as *const c_void,
                            (w * 4) as u32,
                            0,
                        );
                        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                            Enable: TRUE,
                            OutputIndex: 0,
                            InputFrameOrField: 0,
                            PastFrames: 0,
                            FutureFrames: 0,
                            ppPastSurfaces: std::ptr::null_mut(),
                            pInputSurface: ManuallyDrop::new(Some(vp.input_view.clone())),
                            ppFutureSurfaces: std::ptr::null_mut(),
                            ppPastSurfacesRight: std::ptr::null_mut(),
                            pInputSurfaceRight: ManuallyDrop::new(None),
                            ppFutureSurfacesRight: std::ptr::null_mut(),
                        };
                        let blt_res = vp.video_ctx.VideoProcessorBlt(
                            &vp.processor,
                            &vp.out_views[idx],
                            vp.frame_idx,
                            std::slice::from_ref(&stream),
                        );
                        let _ = ManuallyDrop::into_inner(stream.pInputSurface);
                        let _ = ManuallyDrop::into_inner(stream.pInputSurfaceRight);
                        vp.frame_idx = vp.frame_idx.wrapping_add(1);
                        if blt_res.is_ok() {
                            converted_on_gpu = true;
                        }
                    }
                }

                if !converted_on_gpu {
                    // Convert into cached RAM first, then sequential memcpy to Write-Combined staging buffer!
                    let nv12_len = w * (h + h / 2);
                    if self.nv12_scratch.len() != nv12_len {
                        self.nv12_scratch.resize(nv12_len, 0);
                    }
                    let (sy, suv) = self.nv12_scratch.split_at_mut(w * h);
                    bgra_to_nv12_parallel(bgra, w, h, sy, w, suv, w);

                    let mut mapped: D3D11_MAPPED_SUBRESOURCE = zeroed();
                    self.context
                        .Map(&self.staging, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped))
                        .map_err(|e| format!("Map NV12 staging failed: {e}"))?;
                    let pitch = mapped.RowPitch as usize;
                    let total_bytes = pitch * (h + h / 2);
                    let dst = std::slice::from_raw_parts_mut(mapped.pData as *mut u8, total_bytes);
                    if pitch == w {
                        dst[..nv12_len].copy_from_slice(&self.nv12_scratch);
                    } else {
                        for row in 0..(h + h / 2) {
                            let s_off = row * w;
                            let d_off = row * pitch;
                            dst[d_off..d_off + w].copy_from_slice(&self.nv12_scratch[s_off..s_off + w]);
                        }
                    }
                    self.context.Unmap(&self.staging, 0);
                    self.context.CopyResource(gpu_tex, &self.staging);
                }

                let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, gpu_tex, 0, false)
                    .map_err(|e| format!("MFCreateDXGISurfaceBuffer failed: {e}"))?;
                let _ = buf.SetCurrentLength((w * h * 3 / 2) as u32);
                let sample = MFCreateSample().map_err(|e| format!("MFCreateSample failed: {e}"))?;
                sample
                    .AddBuffer(&buf)
                    .map_err(|e| format!("IMFSample::AddBuffer failed: {e}"))?;
                Ok(sample)
            }
        }
    }

    struct ActiveMft {
        mft: IMFTransform,
        codec_api: Option<ICodecAPI>,
        event_gen: Option<IMFMediaEventGenerator>,
        d3d_pool: Option<D3dNv12Pool>,
        in_id: u32,
        out_id: u32,
        mft_provides_samples: bool,
        out_min_bytes: u32,
        is_hardware: bool,
        backend_name: String,
        pending_need_input: usize,
        src_width: u32,
        src_height: u32,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        sample_time_100ns: i64,
        sample_dur_100ns: i64,
        cached_sps: Option<Vec<u8>>,
        cached_pps: Option<Vec<u8>>,
        need_initial_keyframe: bool,
    }

    impl ActiveMft {
        fn create(
            shared_d3d: Option<(ID3D11Device, ID3D11DeviceContext)>,
            src_w: u32,
            src_h: u32,
            w: u32,
            h: u32,
            preset: QualityPreset,
            target_fps: u8,
        ) -> Result<Self, String> {
            let fps = effective_encoder_fps(target_fps);
            let bitrate = preset_bitrate_bps(preset, w, h, fps);
            let quality = preset_quality_score(preset);
            let qvs = preset_quality_vs_speed(preset);

            // 1) Try hardware MFTs first (Intel QuickSync, NVIDIA NVENC, AMD AMF)
            let hw_candidates = enumerate_h264_mfts(true);
            for (activate, friendly) in hw_candidates {
                // First try D3D11 NV12 GPU surface path (sharing DXGI's D3D11 device when present!)
                match Self::init_candidate(
                    &activate,
                    &friendly,
                    true,
                    true,
                    shared_d3d.clone(),
                    src_w,
                    src_h,
                    w,
                    h,
                    fps,
                    bitrate,
                    quality,
                    qvs,
                ) {
                    Ok(enc) => {
                        let zc = enc.supports_zero_copy_gpu();
                        info!(
                            "LyDesk H.264 encoder active (D3D11 HW, zero_copy={zc}): {} ({src_w}x{src_h}->{w}x{h} @ {fps}fps, {:.1} Mbps)",
                            enc.backend_name,
                            bitrate as f64 / 1_000_000.0
                        );
                        return Ok(enc);
                    }
                    Err(e_d3d) => {
                        match Self::init_candidate(
                            &activate,
                            &friendly,
                            true,
                            false,
                            None,
                            src_w,
                            src_h,
                            w,
                            h,
                            fps,
                            bitrate,
                            quality,
                            qvs,
                        ) {
                            Ok(enc) => {
                                info!(
                                    "LyDesk H.264 encoder active (HW): {} ({w}x{h} @ {fps}fps, {:.1} Mbps)",
                                    enc.backend_name,
                                    bitrate as f64 / 1_000_000.0
                                );
                                return Ok(enc);
                            }
                            Err(e_cpu) => {
                                warn!("Skipping HW H.264 MFT '{friendly}': d3d=({e_d3d}), cpu=({e_cpu})");
                            }
                        }
                    }
                }
            }

            // 2) Fallback to Windows built-in Media Foundation software H.264 MFT (CMSH264EncoderMFT)
            let sw_candidates = enumerate_h264_mfts(false);
            let mut last_err = "No Media Foundation H.264 encoder found".to_string();
            for (activate, friendly) in sw_candidates {
                match Self::init_candidate(
                    &activate,
                    &friendly,
                    false,
                    false,
                    None,
                    src_w,
                    src_h,
                    w,
                    h,
                    fps,
                    bitrate,
                    quality,
                    qvs,
                ) {
                    Ok(enc) => {
                        info!(
                            "LyDesk H.264 encoder active (SW): {} ({w}x{h} @ {fps}fps, {:.1} Mbps)",
                            enc.backend_name,
                            bitrate as f64 / 1_000_000.0
                        );
                        return Ok(enc);
                    }
                    Err(e) => {
                        warn!("Skipping SW H.264 MFT '{friendly}': {e}");
                        last_err = e;
                    }
                }
            }

            Err(last_err)
        }

        #[allow(clippy::too_many_arguments)]
        fn init_candidate(
            activate: &IMFActivate,
            friendly: &str,
            is_hardware: bool,
            use_d3d: bool,
            shared_d3d: Option<(ID3D11Device, ID3D11DeviceContext)>,
            src_w: u32,
            src_h: u32,
            w: u32,
            h: u32,
            fps: u32,
            bitrate_bps: u32,
            quality: u32,
            quality_vs_speed: u32,
        ) -> Result<Self, String> {
            unsafe {
                let mft: IMFTransform = activate
                    .ActivateObject()
                    .map_err(|e| format!("ActivateObject failed: {e}"))?;

                let attrs = mft.GetAttributes().ok();
                let is_async = attrs
                    .as_ref()
                    .and_then(|a| a.GetUINT32(&MF_TRANSFORM_ASYNC).ok())
                    .unwrap_or(0)
                    != 0;
                if is_async {
                    if let Some(ref a) = attrs {
                        a.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                            .map_err(|e| format!("MF_TRANSFORM_ASYNC_UNLOCK failed: {e}"))?;
                    }
                }
                let event_gen = if is_async {
                    Some(
                        mft.cast::<IMFMediaEventGenerator>()
                            .map_err(|e| format!("Query IMFMediaEventGenerator failed: {e}"))?,
                    )
                } else {
                    None
                };

                let d3d_aware = attrs
                    .as_ref()
                    .and_then(|a| a.GetUINT32(&MF_SA_D3D11_AWARE).ok())
                    .unwrap_or(0)
                    != 0;

                let d3d_pool = if is_hardware && use_d3d && d3d_aware {
                    let pool = D3dNv12Pool::new(shared_d3d, src_w, src_h, w, h)?;
                    mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, pool.manager_raw())
                        .map_err(|e| format!("MFT_MESSAGE_SET_D3D_MANAGER failed: {e}"))?;
                    Some(pool)
                } else if is_hardware && use_d3d && !d3d_aware {
                    return Err("MFT is not MF_SA_D3D11_AWARE".into());
                } else {
                    None
                };

                let mut in_ids = [0u32; 1];
                let mut out_ids = [0u32; 1];
                let (in_id, out_id) = match mft.GetStreamIDs(&mut in_ids, &mut out_ids) {
                    Ok(()) => (in_ids[0], out_ids[0]),
                    Err(_) => (0, 0),
                };

                let codec_api = mft.cast::<ICodecAPI>().ok();
                if let Some(ref api) = codec_api {
                    configure_codec_api(api, bitrate_bps, quality, quality_vs_speed);
                }

                // Output type (H.264) MUST be set before input type (NV12) in Media Foundation
                let mut out_ok = false;
                let mut last_out_err = String::new();
                for profile in [
                    eAVEncH264VProfile_High.0 as u32,
                    eAVEncH264VProfile_Main.0 as u32,
                    eAVEncH264VProfile_Base.0 as u32,
                ] {
                    let out_mt = MFCreateMediaType()
                        .map_err(|e| format!("MFCreateMediaType(out) failed: {e}"))?;
                    let _ = out_mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video);
                    let _ = out_mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264);
                    let _ = out_mt.SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps);
                    let _ = out_mt.SetUINT32(
                        &MF_MT_INTERLACE_MODE,
                        MFVideoInterlace_Progressive.0 as u32,
                    );
                    let _ = out_mt.SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(w, h));
                    let _ = out_mt.SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps, 1));
                    let _ = out_mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1));
                    let _ = out_mt.SetUINT32(&MF_MT_MPEG2_PROFILE, profile);
                    match mft.SetOutputType(out_id, &out_mt, 0) {
                        Ok(()) => {
                            out_ok = true;
                            break;
                        }
                        Err(e) => {
                            last_out_err = format!("SetOutputType(profile={profile}) failed: {e}");
                        }
                    }
                }
                if !out_ok {
                    return Err(last_out_err);
                }

                // Input type (NV12)
                let in_mt = MFCreateMediaType()
                    .map_err(|e| format!("MFCreateMediaType(in) failed: {e}"))?;
                let _ = in_mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video);
                let _ = in_mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12);
                let _ = in_mt.SetUINT32(
                    &MF_MT_INTERLACE_MODE,
                    MFVideoInterlace_Progressive.0 as u32,
                );
                let _ = in_mt.SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(w, h));
                let _ = in_mt.SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps, 1));
                let _ = in_mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1));
                let _ = in_mt.SetUINT32(&MF_MT_DEFAULT_STRIDE, w);
                mft.SetInputType(in_id, &in_mt, 0)
                    .map_err(|e| format!("SetInputType(NV12) failed: {e}"))?;

                // Re-apply ICodecAPI settings after types are negotiated (some drivers reset on SetOutputType)
                if let Some(ref api) = codec_api {
                    configure_codec_api(api, bitrate_bps, quality, quality_vs_speed);
                }

                let out_info = mft
                    .GetOutputStreamInfo(out_id)
                    .map_err(|e| format!("GetOutputStreamInfo failed: {e}"))?;
                let provides_mask = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32)
                    | (MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32);
                let mft_provides_samples = (out_info.dwFlags & provides_mask) != 0;
                let out_min_bytes = out_info.cbSize.max(512 * 1024);

                let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
                let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

                let short_label = shorten_backend_name(friendly, is_hardware);
                Ok(Self {
                    mft,
                    codec_api,
                    event_gen,
                    d3d_pool,
                    in_id,
                    out_id,
                    mft_provides_samples,
                    out_min_bytes,
                    is_hardware,
                    backend_name: short_label,
                    pending_need_input: 0,
                    src_width: src_w,
                    src_height: src_h,
                    width: w,
                    height: h,
                    fps,
                    bitrate_bps,
                    sample_time_100ns: 0,
                    sample_dur_100ns: (10_000_000i64 / fps.max(1) as i64).max(1),
                    cached_sps: None,
                    cached_pps: None,
                    need_initial_keyframe: true,
                })
            }
        }

        fn supports_zero_copy_gpu(&self) -> bool {
            self.d3d_pool
                .as_ref()
                .map(|p| p.supports_zero_copy_gpu_input())
                .unwrap_or(false)
        }

        fn build_gpu_input_sample(&mut self, src_tex: &ID3D11Texture2D) -> Result<IMFSample, String> {
            let w = self.width as usize;
            let h = self.height as usize;
            let pool = self
                .d3d_pool
                .as_mut()
                .ok_or("D3D11 pool unavailable for GPU input")?;
            let sample = pool.upload_gpu_texture_to_sample(src_tex, w, h)?;
            unsafe {
                let _ = sample.SetSampleTime(self.sample_time_100ns);
                let _ = sample.SetSampleDuration(self.sample_dur_100ns);
                self.sample_time_100ns += self.sample_dur_100ns;
            }
            Ok(sample)
        }

        fn build_input_sample(&mut self, bgra: &[u8]) -> Result<IMFSample, String> {
            let w = self.width as usize;
            let h = self.height as usize;
            let sample = if let Some(ref mut pool) = self.d3d_pool {
                pool.upload_bgra_to_sample(bgra, w, h)?
            } else {
                unsafe {
                    let nv12_len = w * h * 3 / 2;
                    let buf = MFCreateMemoryBuffer(nv12_len as u32)
                        .map_err(|e| format!("MFCreateMemoryBuffer failed: {e}"))?;
                    let mut ptr: *mut u8 = std::ptr::null_mut();
                    buf.Lock(&mut ptr, None, None)
                        .map_err(|e| format!("IMFMediaBuffer::Lock failed: {e}"))?;
                    let dst = std::slice::from_raw_parts_mut(ptr, nv12_len);
                    let (y_plane, uv_plane) = dst.split_at_mut(w * h);
                    bgra_to_nv12_parallel(bgra, w, h, y_plane, w, uv_plane, w);
                    let _ = buf.Unlock();
                    buf.SetCurrentLength(nv12_len as u32)
                        .map_err(|e| format!("SetCurrentLength failed: {e}"))?;
                    let sample = MFCreateSample()
                        .map_err(|e| format!("MFCreateSample failed: {e}"))?;
                    sample
                        .AddBuffer(&buf)
                        .map_err(|e| format!("IMFSample::AddBuffer failed: {e}"))?;
                    sample
                }
            };
            unsafe {
                let _ = sample.SetSampleTime(self.sample_time_100ns);
                let _ = sample.SetSampleDuration(self.sample_dur_100ns);
                self.sample_time_100ns += self.sample_dur_100ns;
            }
            Ok(sample)
        }

        fn encode_gpu_texture(
            &mut self,
            src_tex: &ID3D11Texture2D,
            force_keyframe: bool,
        ) -> Result<Option<(Vec<u8>, bool)>, String> {
            let sample = self.build_gpu_input_sample(src_tex)?;
            self.encode_sample(&sample, force_keyframe)
        }

        fn encode_frame(
            &mut self,
            bgra: &[u8],
            force_keyframe: bool,
        ) -> Result<Option<(Vec<u8>, bool)>, String> {
            let sample = self.build_input_sample(bgra)?;
            self.encode_sample(&sample, force_keyframe)
        }

        fn encode_sample(
            &mut self,
            sample: &IMFSample,
            force_keyframe: bool,
        ) -> Result<Option<(Vec<u8>, bool)>, String> {
            let want_key = force_keyframe || self.need_initial_keyframe;
            if want_key {
                if let Some(ref api) = self.codec_api {
                    unsafe {
                        let v = VARIANT::from(1u32);
                        let _ = api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &v);
                    }
                }
            }

            let raw_out = if self.event_gen.is_some() {
                self.encode_async(sample)?
            } else {
                self.encode_sync(sample)?
            };

            let Some((mut bytes, clean_point)) = raw_out else {
                return Ok(None);
            };
            if bytes.is_empty() {
                return Ok(None);
            }

            let (has_sps, has_pps, has_idr) = scan_and_cache_nals(
                &bytes,
                &mut self.cached_sps,
                &mut self.cached_pps,
            );
            let is_key = has_idr || clean_point;
            if is_key {
                self.need_initial_keyframe = false;
                if !has_sps || !has_pps {
                    if let (Some(ref sps), Some(ref pps)) = (&self.cached_sps, &self.cached_pps) {
                        let mut full = Vec::with_capacity(sps.len() + pps.len() + bytes.len());
                        if !has_sps {
                            full.extend_from_slice(sps);
                        }
                        if !has_pps {
                            full.extend_from_slice(pps);
                        }
                        full.extend_from_slice(&bytes);
                        bytes = full;
                    }
                }
            }

            Ok(Some((bytes, is_key)))
        }

        fn encode_async(&mut self, sample: &IMFSample) -> Result<Option<(Vec<u8>, bool)>, String> {
            // 1) Ensure we have a NeedInput credit (collecting any stale HaveOutput first)
            let mut latest_output: Option<(Vec<u8>, bool)> = None;
            let deadline_in = Instant::now() + Duration::from_millis(450);
            while self.pending_need_input == 0 {
                match self.poll_event()? {
                    Some(ev_type) if ev_type == METransformNeedInput.0 as u32 => {
                        self.pending_need_input += 1;
                    }
                    Some(ev_type) if ev_type == METransformHaveOutput.0 as u32 => {
                        if let Some(out) = self.collect_one_output()? {
                            latest_output = Some(out);
                        }
                    }
                    Some(_) => {}
                    None => {
                        if Instant::now() >= deadline_in {
                            return Err("Async H.264 MFT timed out waiting for NeedInput".into());
                        }
                        std::thread::sleep(Duration::from_micros(250));
                    }
                }
            }

            // 2) Submit input sample
            self.pending_need_input -= 1;
            unsafe {
                self.mft
                    .ProcessInput(self.in_id, sample, 0)
                    .map_err(|e| format!("Async ProcessInput failed: {e}"))?;
            }

            // 3) Wait for HaveOutput (if MFT emits another NeedInput first, it is priming 1 frame)
            let deadline_out = Instant::now() + Duration::from_millis(450);
            loop {
                match self.poll_event()? {
                    Some(ev_type) if ev_type == METransformHaveOutput.0 as u32 => {
                        if let Some(out) = self.collect_one_output()? {
                            return Ok(Some(out));
                        }
                    }
                    Some(ev_type) if ev_type == METransformNeedInput.0 as u32 => {
                        self.pending_need_input += 1;
                        // MFT explicitly requested another input before emitting output (1-frame priming)
                        if latest_output.is_some() {
                            return Ok(latest_output);
                        }
                        return Ok(None);
                    }
                    Some(_) => {}
                    None => {
                        if Instant::now() >= deadline_out {
                            if latest_output.is_some() {
                                return Ok(latest_output);
                            }
                            return Err("Async H.264 MFT timed out waiting for HaveOutput".into());
                        }
                        std::thread::sleep(Duration::from_micros(250));
                    }
                }
            }
        }

        fn poll_event(&self) -> Result<Option<u32>, String> {
            let Some(ref gen) = self.event_gen else {
                return Ok(None);
            };
            unsafe {
                match gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                    Ok(ev) => {
                        let ev_type = ev
                            .GetType()
                            .map_err(|e| format!("IMFMediaEvent::GetType failed: {e}"))?;
                        Ok(Some(ev_type))
                    }
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => Ok(None),
                    Err(e) => Err(format!("IMFMediaEventGenerator::GetEvent failed: {e}")),
                }
            }
        }

        fn encode_sync(&mut self, sample: &IMFSample) -> Result<Option<(Vec<u8>, bool)>, String> {
            unsafe {
                self.mft
                    .ProcessInput(self.in_id, sample, 0)
                    .map_err(|e| format!("Sync ProcessInput failed: {e}"))?;
            }
            let mut combined: Option<(Vec<u8>, bool)> = None;
            for _ in 0..8 {
                match self.collect_one_output_sync() {
                    Ok(Some((bytes, clean))) => {
                        match combined {
                            None => combined = Some((bytes, clean)),
                            Some((ref mut prev, ref mut prev_clean)) => {
                                prev.extend_from_slice(&bytes);
                                *prev_clean |= clean;
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(e) => return Err(e),
                }
            }
            Ok(combined)
        }

        fn collect_one_output(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
            self.collect_one_output_inner()
        }

        fn collect_one_output_sync(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
            self.collect_one_output_inner()
        }

        fn collect_one_output_inner(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
            unsafe {
                let pre_alloc = if self.mft_provides_samples {
                    None
                } else {
                    let s = MFCreateSample()
                        .map_err(|e| format!("MFCreateSample(out) failed: {e}"))?;
                    let b = MFCreateMemoryBuffer(self.out_min_bytes)
                        .map_err(|e| format!("MFCreateMemoryBuffer(out) failed: {e}"))?;
                    s.AddBuffer(&b)
                        .map_err(|e| format!("AddBuffer(out) failed: {e}"))?;
                    Some(s)
                };

                let mut out_buf = MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: self.out_id,
                    pSample: ManuallyDrop::new(pre_alloc),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                };
                let mut status = 0u32;
                let res = self.mft.ProcessOutput(
                    0,
                    std::slice::from_mut(&mut out_buf),
                    &mut status,
                );

                let sample_opt = ManuallyDrop::into_inner(out_buf.pSample);
                let _events_opt = ManuallyDrop::into_inner(out_buf.pEvents);

                match res {
                    Ok(()) => {}
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                        return Ok(None);
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        if let Ok(new_mt) = self.mft.GetOutputAvailableType(self.out_id, 0) {
                            let _ = self.mft.SetOutputType(self.out_id, &new_mt, 0);
                            if let Ok(info) = self.mft.GetOutputStreamInfo(self.out_id) {
                                let provides_mask = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32)
                                    | (MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32);
                                self.mft_provides_samples = (info.dwFlags & provides_mask) != 0;
                                self.out_min_bytes = info.cbSize.max(512 * 1024);
                            }
                        }
                        return Ok(None);
                    }
                    Err(e) => {
                        return Err(format!("ProcessOutput failed: {e}"));
                    }
                }

                let Some(sample) = sample_opt else {
                    return Ok(None);
                };

                let clean_point = sample
                    .GetUINT32(&MFSampleExtension_CleanPoint)
                    .unwrap_or(0)
                    != 0;
                let contig = sample
                    .ConvertToContiguousBuffer()
                    .map_err(|e| format!("ConvertToContiguousBuffer failed: {e}"))?;
                let mut ptr: *mut u8 = std::ptr::null_mut();
                let mut cur_len = 0u32;
                contig
                    .Lock(&mut ptr, None, Some(&mut cur_len))
                    .map_err(|e| format!("Output buffer Lock failed: {e}"))?;
                let bytes = if !ptr.is_null() && cur_len > 0 {
                    std::slice::from_raw_parts(ptr, cur_len as usize).to_vec()
                } else {
                    Vec::new()
                };
                let _ = contig.Unlock();
                Ok(Some((bytes, clean_point)))
            }
        }
    }

    impl Drop for ActiveMft {
        fn drop(&mut self) {
            unsafe {
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            }
        }
    }

    fn configure_codec_api(
        api: &ICodecAPI,
        bitrate_bps: u32,
        quality: u32,
        quality_vs_speed: u32,
    ) {
        unsafe {
            let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &VARIANT::from(true));
            let _ = api.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &VARIANT::from(0u32));
            let rc_low_delay = VARIANT::from(eAVEncCommonRateControlMode_LowDelayVBR.0 as u32);
            if api
                .SetValue(&CODECAPI_AVEncCommonRateControlMode, &rc_low_delay)
                .is_err()
            {
                let rc_cbr = VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32);
                let _ = api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &rc_cbr);
            }
            let _ = api.SetValue(
                &CODECAPI_AVEncCommonMeanBitRate,
                &VARIANT::from(bitrate_bps),
            );
            let max_br = (bitrate_bps as u64 * 8 / 5).min(85_000_000) as u32;
            let _ = api.SetValue(&CODECAPI_AVEncCommonMaxBitRate, &VARIANT::from(max_br));
            let _ = api.SetValue(&CODECAPI_AVEncCommonQuality, &VARIANT::from(quality));
            let _ = api.SetValue(
                &CODECAPI_AVEncCommonQualityVsSpeed,
                &VARIANT::from(quality_vs_speed),
            );
            let _ = api.SetValue(&CODECAPI_AVEncH264CABACEnable, &VARIANT::from(true));
        }
    }

    fn enumerate_h264_mfts(hardware: bool) -> Vec<(IMFActivate, String)> {
        unsafe {
            let out_type = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_H264,
            };
            let flags = if hardware {
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER
            } else {
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER
            };
            let mut ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            if MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                flags,
                None,
                Some(&out_type),
                &mut ptr,
                &mut count,
            )
            .is_err()
            {
                return Vec::new();
            }
            let mut out = Vec::with_capacity(count as usize);
            if !ptr.is_null() {
                let slice = std::slice::from_raw_parts_mut(ptr, count as usize);
                for slot in slice.iter_mut() {
                    if let Some(act) = slot.take() {
                        let name = read_friendly_name(&act);
                        out.push((act, name));
                    }
                }
                CoTaskMemFree(Some(ptr as *const c_void));
            }
            out
        }
    }

    fn read_friendly_name(act: &IMFActivate) -> String {
        unsafe {
            let mut pwstr = PWSTR::null();
            let mut len = 0u32;
            if act
                .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut pwstr, &mut len)
                .is_ok()
                && !pwstr.is_null()
            {
                let s = pwstr.to_string().unwrap_or_else(|_| "H.264 MFT".into());
                CoTaskMemFree(Some(pwstr.0 as *const c_void));
                s
            } else {
                "H.264 MFT".into()
            }
        }
    }

    fn shorten_backend_name(friendly: &str, is_hardware: bool) -> String {
        let low = friendly.to_ascii_lowercase();
        if is_hardware {
            if low.contains("intel") || low.contains("qsv") || low.contains("quick") {
                return "H.264 GPU (Intel QuickSync)".into();
            }
            if low.contains("nvidia") || low.contains("nvenc") {
                return "H.264 GPU (NVIDIA NVENC)".into();
            }
            if low.contains("amd") || low.contains("radeon") || low.contains("amf") {
                return "H.264 GPU (AMD AMF)".into();
            }
            return format!("H.264 GPU ({})", friendly.chars().take(24).collect::<String>());
        }
        "H.264 (Media Foundation)".into()
    }

    /// Scans an Annex-B bitstream for SPS (7), PPS (8), and IDR (5) NAL units,
    /// caching SPS/PPS with 4-byte Annex-B start codes so every future IDR is self-contained.
    fn scan_and_cache_nals(
        data: &[u8],
        cached_sps: &mut Option<Vec<u8>>,
        cached_pps: &mut Option<Vec<u8>>,
    ) -> (bool, bool, bool) {
        let mut has_sps = false;
        let mut has_pps = false;
        let mut has_idr = false;

        let mut starts: Vec<(usize, usize)> = Vec::new();
        let mut i = 0usize;
        while i + 3 < data.len() {
            if data[i] == 0 && data[i + 1] == 0 {
                if data[i + 2] == 1 {
                    starts.push((i, i + 3));
                    i += 3;
                    continue;
                } else if i + 3 < data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                    starts.push((i, i + 4));
                    i += 4;
                    continue;
                }
            }
            i += 1;
        }

        for idx in 0..starts.len() {
            let (_, body_start) = starts[idx];
            let body_end = if idx + 1 < starts.len() {
                starts[idx + 1].0
            } else {
                data.len()
            };
            if body_start >= body_end {
                continue;
            }
            let nal_type = data[body_start] & 0x1F;
            match nal_type {
                7 => {
                    has_sps = true;
                    let mut nal = Vec::with_capacity(4 + (body_end - body_start));
                    nal.extend_from_slice(&[0, 0, 0, 1]);
                    nal.extend_from_slice(&data[body_start..body_end]);
                    *cached_sps = Some(nal);
                }
                8 => {
                    has_pps = true;
                    let mut nal = Vec::with_capacity(4 + (body_end - body_start));
                    nal.extend_from_slice(&[0, 0, 0, 1]);
                    nal.extend_from_slice(&data[body_start..body_end]);
                    *cached_pps = Some(nal);
                }
                5 => {
                    has_idr = true;
                }
                _ => {}
            }
        }
        (has_sps, has_pps, has_idr)
    }

    /// Parallel BT.709 limited-range BGRA → NV12 conversion (2×2 averaged chroma for razor-sharp UI).
    /// Processes 16 rows per Rayon task for cache locality and low scheduling overhead.
    pub(crate) fn bgra_to_nv12_parallel(
        bgra: &[u8],
        w: usize,
        h: usize,
        y_plane: &mut [u8],
        y_stride: usize,
        uv_plane: &mut [u8],
        uv_stride: usize,
    ) {
        const BAND_PAIRS: usize = 8; // 16 luma rows per Rayon task
        let bgra_stride = w * 4;
        let pair_count = h / 2;
        y_plane[..pair_count * 2 * y_stride]
            .par_chunks_mut(y_stride * 2 * BAND_PAIRS)
            .zip(uv_plane[..pair_count * uv_stride].par_chunks_mut(uv_stride * BAND_PAIRS))
            .enumerate()
            .for_each(|(band_idx, (y_band, uv_band))| {
                let pairs_in_band = uv_band.len() / uv_stride;
                let base_pair = band_idx * BAND_PAIRS;
                for local_p in 0..pairs_in_band {
                    let pair_idx = base_pair + local_p;
                    let row0_off = (pair_idx * 2) * bgra_stride;
                    let row1_off = row0_off + bgra_stride;
                    let src0 = &bgra[row0_off..row0_off + bgra_stride];
                    let src1 = &bgra[row1_off..row1_off + bgra_stride];
                    let y0_off = local_p * 2 * y_stride;
                    let y1_off = y0_off + y_stride;
                    let (y0, rest) = y_band[y0_off..y1_off + y_stride].split_at_mut(y_stride);
                    let y1 = &mut rest[..y_stride];
                    let uv_row = &mut uv_band[local_p * uv_stride..(local_p + 1) * uv_stride];

                    let mut x = 0usize;
                    while x + 1 < w {
                        let i0 = x * 4;
                        let i1 = i0 + 4;

                        let b00 = src0[i0] as i32;
                        let g00 = src0[i0 + 1] as i32;
                        let r00 = src0[i0 + 2] as i32;

                        let b01 = src0[i1] as i32;
                        let g01 = src0[i1 + 1] as i32;
                        let r01 = src0[i1 + 2] as i32;

                        let b10 = src1[i0] as i32;
                        let g10 = src1[i0 + 1] as i32;
                        let r10 = src1[i0 + 2] as i32;

                        let b11 = src1[i1] as i32;
                        let g11 = src1[i1 + 1] as i32;
                        let r11 = src1[i1 + 2] as i32;

                        y0[x] = (((47 * r00 + 157 * g00 + 16 * b00 + 128) >> 8) + 16) as u8;
                        y0[x + 1] = (((47 * r01 + 157 * g01 + 16 * b01 + 128) >> 8) + 16) as u8;
                        y1[x] = (((47 * r10 + 157 * g10 + 16 * b10 + 128) >> 8) + 16) as u8;
                        y1[x + 1] = (((47 * r11 + 157 * g11 + 16 * b11 + 128) >> 8) + 16) as u8;

                        let r = (r00 + r01 + r10 + r11 + 2) >> 2;
                        let g = (g00 + g01 + g10 + g11 + 2) >> 2;
                        let b = (b00 + b01 + b10 + b11 + 2) >> 2;

                        uv_row[x] = (((-26 * r - 87 * g + 112 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
                        uv_row[x + 1] = (((112 * r - 102 * g - 10 * b + 128) >> 8) + 128).clamp(16, 240) as u8;

                        x += 2;
                    }
                }
            });
    }

    fn downsample_bgra_even(
        src: &[u8],
        src_w: usize,
        src_h: usize,
        dst_w: usize,
        dst_h: usize,
        out: &mut Vec<u8>,
    ) {
        out.resize(dst_w * dst_h * 4, 255);
        let x_step = ((src_w as u64) << 16) / dst_w as u64;
        let y_step = ((src_h as u64) << 16) / dst_h as u64;
        out.par_chunks_mut(dst_w * 4).enumerate().for_each(|(dy, row)| {
            let sy = (((dy as u64 * y_step) >> 16) as usize).min(src_h - 1);
            let src_row_off = sy * src_w * 4;
            let mut sx_fp = 0u64;
            for dx in 0..dst_w {
                let sx = ((sx_fp >> 16) as usize).min(src_w - 1);
                let s_off = src_row_off + sx * 4;
                let d_off = dx * 4;
                row[d_off] = src[s_off];
                row[d_off + 1] = src[s_off + 1];
                row[d_off + 2] = src[s_off + 2];
                row[d_off + 3] = 255;
                sx_fp += x_step;
            }
        });
    }

    fn compute_even_target(src_w: usize, src_h: usize, max_width: u16) -> (usize, usize) {
        let cap = max_width as usize;
        if cap > 0 && src_w > cap && src_w > 0 && src_h > 0 {
            let dw = (cap & !1).max(64);
            let dh = (((src_h as u64 * dw as u64) / src_w as u64) as usize & !1).max(64);
            return (dw, dh);
        }
        ((src_w & !1).max(64), (src_h & !1).max(64))
    }

    fn rects_differ(cur: &[u8], prev: &[u8], w: usize, h: usize, rects: &[Rect]) -> bool {
        let stride = w * 4;
        for r in rects {
            let x0 = (r.x as usize).min(w);
            let y0 = (r.y as usize).min(h);
            let x1 = (x0 + r.w as usize).min(w);
            let y1 = (y0 + r.h as usize).min(h);
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            let row_bytes = (x1 - x0) * 4;
            let off_x = x0 * 4;
            for row in y0..y1 {
                let start = row * stride + off_x;
                if cur[start..start + row_bytes] != prev[start..start + row_bytes] {
                    return true;
                }
            }
        }
        false
    }

    fn copy_dirty_rects(prev: &mut [u8], cur: &[u8], w: usize, h: usize, rects: &[Rect]) {
        let stride = w * 4;
        for r in rects {
            let x0 = (r.x as usize).min(w);
            let y0 = (r.y as usize).min(h);
            let x1 = (x0 + r.w as usize).min(w);
            let y1 = (y0 + r.h as usize).min(h);
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            let row_bytes = (x1 - x0) * 4;
            let off_x = x0 * 4;
            for row in y0..y1 {
                let start = row * stride + off_x;
                prev[start..start + row_bytes].copy_from_slice(&cur[start..start + row_bytes]);
            }
        }
    }

    /// High-level Windows Media Foundation H.264 encoder with automatic GPU MFT selection,
    /// zero-copy shared D3D11 DXGI->VideoProcessor->MFT pipeline, dynamic resolution/bitrate reinit,
    /// fast idle skip, and Annex-B SPS/PPS enforcement.
    pub struct MfH264Encoder {
        com_owned: bool,
        shared_d3d: Option<(ID3D11Device, ID3D11DeviceContext)>,
        active: Option<ActiveMft>,
        prev_bgra: Vec<u8>,
        scaled_bgra: Vec<u8>,
        prev_w: usize,
        prev_h: usize,
        frame_id: u32,
        preset: QualityPreset,
        target_fps: u8,
        max_width: u16,
        backend_name: String,
        is_hardware: bool,
    }

    impl MfH264Encoder {
        #[cfg(test)]
        pub fn new(
            width: u16,
            height: u16,
            preset: QualityPreset,
            target_fps: u8,
            max_width: u16,
        ) -> Result<Self, String> {
            Self::new_with_d3d11(None, width, height, preset, target_fps, max_width)
        }

        pub fn new_with_d3d11(
            shared_d3d: Option<(ID3D11Device, ID3D11DeviceContext)>,
            width: u16,
            height: u16,
            preset: QualityPreset,
            target_fps: u8,
            max_width: u16,
        ) -> Result<Self, String> {
            let com_owned = unsafe {
                let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
                if hr.is_ok() {
                    true
                } else if hr == RPC_E_CHANGED_MODE {
                    false
                } else {
                    return Err(format!("CoInitializeEx failed: {hr}"));
                }
            };
            if let Err(e) = ensure_mf_started() {
                if com_owned {
                    unsafe { CoUninitialize() };
                }
                return Err(e);
            }

            let sw = (width as u32).max(64);
            let sh = (height as u32).max(64);
            let (dw, dh) = compute_even_target(sw as usize, sh as usize, max_width);
            let active = match ActiveMft::create(
                shared_d3d.clone(),
                sw,
                sh,
                dw as u32,
                dh as u32,
                preset,
                target_fps,
            ) {
                Ok(a) => a,
                Err(e) => {
                    if com_owned {
                        unsafe { CoUninitialize() };
                    }
                    return Err(e);
                }
            };
            let backend_name = active.backend_name.clone();
            let is_hardware = active.is_hardware;

            Ok(Self {
                com_owned,
                shared_d3d,
                active: Some(active),
                prev_bgra: Vec::new(),
                scaled_bgra: Vec::new(),
                prev_w: 0,
                prev_h: 0,
                frame_id: 0,
                preset,
                target_fps,
                max_width,
                backend_name,
                is_hardware,
            })
        }

        pub fn backend_name(&self) -> &str {
            &self.backend_name
        }

        #[cfg_attr(not(test), allow(dead_code))]
        pub fn is_hardware(&self) -> bool {
            self.is_hardware
        }

        pub fn supports_zero_copy_gpu(&self) -> bool {
            self.active
                .as_ref()
                .map(|a| a.supports_zero_copy_gpu())
                .unwrap_or(false)
        }

        pub fn set_shared_d3d11(&mut self, shared: Option<(ID3D11Device, ID3D11DeviceContext)>) {
            let old_ptr = self.shared_d3d.as_ref().map(|(d, _)| d.as_raw() as usize);
            let new_ptr = shared.as_ref().map(|(d, _)| d.as_raw() as usize);
            if old_ptr != new_ptr {
                self.shared_d3d = shared;
                self.active = None;
            }
        }

        #[cfg(test)]
        pub fn uses_gpu_color_conv(&self) -> bool {
            self.active
                .as_ref()
                .and_then(|a| a.d3d_pool.as_ref())
                .and_then(|p| p.gpu_vp.as_ref())
                .is_some()
        }

        pub fn set_quality(&mut self, preset: QualityPreset, target_fps: u8, max_width: u16) {
            let changed = self.preset != preset
                || self.target_fps != target_fps
                || self.max_width != max_width;
            self.preset = preset;
            self.target_fps = target_fps;
            self.max_width = max_width;
            if changed {
                if let Some(ref mut act) = self.active {
                    let new_fps = effective_encoder_fps(target_fps);
                    let new_br = preset_bitrate_bps(preset, act.width, act.height, new_fps);
                    let new_q = preset_quality_score(preset);
                    let new_qvs = preset_quality_vs_speed(preset);
                    if new_fps != act.fps {
                        self.active = None;
                    } else if let Some(ref api) = act.codec_api {
                        configure_codec_api(api, new_br, new_q, new_qvs);
                        act.bitrate_bps = new_br;
                        act.need_initial_keyframe = true;
                    }
                }
            }
        }

        pub fn force_reset(&mut self) {
            self.prev_w = 0;
            self.prev_h = 0;
            self.prev_bgra.clear();
            if let Some(ref mut act) = self.active {
                act.need_initial_keyframe = true;
            }
        }

        pub fn release_buffers(&mut self) {
            self.active = None;
            self.shared_d3d = None;
            self.prev_bgra = Vec::new();
            self.scaled_bgra = Vec::new();
            self.prev_w = 0;
            self.prev_h = 0;
        }

        /// Zero-copy GPU-to-GPU encode directly from a shared DXGI `ID3D11Texture2D` (BGRA).
        /// Performs GPU hardware scaling + BT.709 NV12 conversion + H.264 encode with 0 CPU pixel copies!
        pub fn encode_d3d11_texture(
            &mut self,
            src_tex: &ID3D11Texture2D,
            src_w: u16,
            src_h: u16,
            force_keyframe: bool,
            capture_us: u32,
        ) -> Result<Option<EncodedFrame>, String> {
            let sw = src_w as usize;
            let sh = src_h as usize;
            if sw < 64 || sh < 64 {
                return Err(format!("Invalid GPU texture dimensions {sw}x{sh}"));
            }
            let t0 = Instant::now();
            let (dw, dh) = compute_even_target(sw, sh, self.max_width);

            let need_recreate = match self.active {
                Some(ref act) => {
                    act.src_width as usize != sw
                        || act.src_height as usize != sh
                        || act.width as usize != dw
                        || act.height as usize != dh
                        || !act.supports_zero_copy_gpu()
                }
                None => true,
            };
            if need_recreate {
                self.active = None;
                let fresh = ActiveMft::create(
                    self.shared_d3d.clone(),
                    sw as u32,
                    sh as u32,
                    dw as u32,
                    dh as u32,
                    self.preset,
                    self.target_fps,
                )?;
                self.backend_name = fresh.backend_name.clone();
                self.is_hardware = fresh.is_hardware;
                self.active = Some(fresh);
            }

            let act = self.active.as_mut().ok_or("H.264 MFT not initialized")?;
            let encoded = act.encode_gpu_texture(src_tex, force_keyframe || need_recreate)?;

            let Some((annex_b, is_key)) = encoded else {
                return Ok(None);
            };

            self.frame_id = self.frame_id.wrapping_add(1);
            let encode_us = t0.elapsed().as_micros().min(u32::MAX as u128) as u32;

            Ok(Some(EncodedFrame {
                frame_id: self.frame_id,
                width: dw as u16,
                height: dh as u16,
                src_width: src_w,
                src_height: src_h,
                is_keyframe: is_key,
                capture_us,
                encode_us,
                payload: FramePayload::H264AnnexB(annex_b),
            }))
        }

        pub fn encode_bgra(
            &mut self,
            bgra: &[u8],
            src_w: u16,
            src_h: u16,
            dirty_rects: Option<&[Rect]>,
            force_keyframe: bool,
            capture_us: u32,
        ) -> Result<Option<EncodedFrame>, String> {
            let sw = src_w as usize;
            let sh = src_h as usize;
            if sw < 64 || sh < 64 || bgra.len() < sw * sh * 4 {
                return Err(format!("Invalid BGRA frame dimensions {sw}x{sh}"));
            }
            let t0 = Instant::now();

            let (dw, dh) = compute_even_target(sw, sh, self.max_width);
            let current: &[u8] = if dw == sw && dh == sh {
                &bgra[..sw * sh * 4]
            } else {
                downsample_bgra_even(bgra, sw, sh, dw, dh, &mut self.scaled_bgra);
                &self.scaled_bgra[..dw * dh * 4]
            };

            let dim_changed = self.prev_w != dw
                || self.prev_h != dh
                || self.prev_bgra.len() != dw * dh * 4;

            // Zero-bandwidth idle skip when nothing visually changed
            let mut changed_by_rects = true;
            if !force_keyframe && !dim_changed {
                if let Some(rects) = dirty_rects {
                    if rects.is_empty() {
                        return Ok(None);
                    }
                    if dw == sw && dh == sh {
                        changed_by_rects = rects_differ(current, &self.prev_bgra, dw, dh, rects);
                        if !changed_by_rects {
                            return Ok(None);
                        }
                    } else if self.prev_bgra.as_slice() == current {
                        return Ok(None);
                    }
                } else if self.prev_bgra.as_slice() == current {
                    return Ok(None);
                }
            }
            let _ = changed_by_rects;

            // Re-create MFT cleanly if dimensions or FPS changed
            let need_recreate = match self.active {
                Some(ref act) => act.width as usize != dw || act.height as usize != dh,
                None => true,
            };
            if need_recreate {
                self.active = None;
                let fresh = ActiveMft::create(
                    self.shared_d3d.clone(),
                    dw as u32,
                    dh as u32,
                    dw as u32,
                    dh as u32,
                    self.preset,
                    self.target_fps,
                )?;
                self.backend_name = fresh.backend_name.clone();
                self.is_hardware = fresh.is_hardware;
                self.active = Some(fresh);
            }

            let act = self.active.as_mut().ok_or("H.264 MFT not initialized")?;
            let encoded = act.encode_frame(current, force_keyframe || dim_changed)?;

            // Update previous frame snapshot (only dirty rects when available — avoids 8.3 MB memcpy!)
            if dim_changed {
                self.prev_bgra.clear();
                self.prev_bgra.extend_from_slice(current);
                self.prev_w = dw;
                self.prev_h = dh;
            } else if dw == sw && dh == sh {
                if let Some(rects) = dirty_rects {
                    copy_dirty_rects(&mut self.prev_bgra, current, dw, dh, rects);
                } else {
                    self.prev_bgra.copy_from_slice(current);
                }
            } else {
                self.prev_bgra.copy_from_slice(current);
            }

            let Some((annex_b, is_key)) = encoded else {
                return Ok(None);
            };

            self.frame_id = self.frame_id.wrapping_add(1);
            let encode_us = t0.elapsed().as_micros().min(u32::MAX as u128) as u32;

            Ok(Some(EncodedFrame {
                frame_id: self.frame_id,
                width: dw as u16,
                height: dh as u16,
                src_width: src_w,
                src_height: src_h,
                is_keyframe: is_key,
                capture_us,
                encode_us,
                payload: FramePayload::H264AnnexB(annex_b),
            }))
        }
    }

    impl Drop for MfH264Encoder {
        fn drop(&mut self) {
            self.active = None;
            if self.com_owned {
                unsafe { CoUninitialize() };
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn has_nal_type(data: &[u8], target: u8) -> bool {
            let mut i = 0usize;
            while i + 4 <= data.len() {
                if data[i] == 0 && data[i + 1] == 0 {
                    if data[i + 2] == 1 && i + 3 < data.len() {
                        if (data[i + 3] & 0x1F) == target {
                            return true;
                        }
                        i += 3;
                        continue;
                    } else if data[i + 2] == 0 && data[i + 3] == 1 && i + 4 < data.len() {
                        if (data[i + 4] & 0x1F) == target {
                            return true;
                        }
                        i += 4;
                        continue;
                    }
                }
                i += 1;
            }
            false
        }

        #[test]
        fn bgra_to_nv12_speed_and_accuracy() {
            let w = 1920usize;
            let h = 1080usize;
            let mut bgra = vec![0u8; w * h * 4];
            for px in bgra.chunks_exact_mut(4) {
                px[0] = 255; // B
                px[1] = 255; // G
                px[2] = 255; // R
                px[3] = 255;
            }
            let mut y = vec![0u8; w * h];
            let mut uv = vec![0u8; w * h / 2];
            let t0 = Instant::now();
            for _ in 0..10 {
                bgra_to_nv12_parallel(&bgra, w, h, &mut y, w, &mut uv, w);
            }
            let avg_ms = t0.elapsed().as_secs_f64() * 1000.0 / 10.0;
            println!("1920x1080 parallel BT.709 BGRA->NV12 avg = {avg_ms:.2} ms");
            assert!((234..=236).contains(&y[0]), "White Y expected ~235, got {}", y[0]);
            assert!((127..=129).contains(&uv[0]), "White U expected ~128, got {}", uv[0]);
            assert!((127..=129).contains(&uv[1]), "White V expected ~128, got {}", uv[1]);
        }

        #[test]
        fn mf_h264_encodes_1080p_frames_and_benchmark() {
            let w = 1920u16;
            let h = 1080u16;
            let mut enc = MfH264Encoder::new(w, h, QualityPreset::Balanced, 60, 0)
                .expect("Windows Media Foundation H.264 encoder should initialize");
            println!(
                "Selected H.264 encoder: '{}' (hardware={}, gpu_color_conv={})",
                enc.backend_name(),
                enc.is_hardware(),
                enc.uses_gpu_color_conv()
            );

            // Build realistic desktop-like 1080p frame with moving colorful bar + UI grid
            let mut bgra = vec![24u8; (w as usize) * (h as usize) * 4];
            let mut total_bytes = 0usize;
            let mut total_enc_us = 0u64;
            let mut emitted = 0usize;
            let mut saw_keyframe_with_sps_pps = false;
            let mut saw_pframe = false;

            for f in 0..30usize {
                let bar_x = (f * 36) % (w as usize - 240);
                let bar_y = 120 + (f * 14) % 600;
                for y in bar_y..bar_y + 180 {
                    let row = y * (w as usize) * 4;
                    for x in bar_x..bar_x + 240 {
                        let o = row + x * 4;
                        bgra[o] = ((x + f * 7) & 0xFF) as u8;
                        bgra[o + 1] = ((y + f * 11) & 0xFF) as u8;
                        bgra[o + 2] = ((x ^ y) & 0xFF) as u8;
                        bgra[o + 3] = 255;
                    }
                }
                let force_key = f == 0 || f == 15;
                let dirty = [Rect {
                    x: bar_x as u32,
                    y: bar_y as u32,
                    w: 240,
                    h: 180,
                }];
                if let Some(frame) = enc
                    .encode_bgra(&bgra, w, h, Some(&dirty), force_key, 200)
                    .expect("H.264 encode failed")
                {
                    let FramePayload::H264AnnexB(ref bytes) = frame.payload else {
                        panic!("Expected H264AnnexB payload");
                    };
                    if frame.is_keyframe {
                        assert!(
                            has_nal_type(bytes, 7) && has_nal_type(bytes, 8) && has_nal_type(bytes, 5),
                            "Keyframe must include SPS (7) + PPS (8) + IDR (5); len={}",
                            bytes.len()
                        );
                        saw_keyframe_with_sps_pps = true;
                    } else {
                        saw_pframe = true;
                    }
                    total_bytes += bytes.len();
                    total_enc_us += frame.encode_us as u64;
                    emitted += 1;
                }
            }

            assert!(emitted >= 25, "Expected >=25 emitted H.264 frames, got {emitted}");
            assert!(saw_keyframe_with_sps_pps, "Expected keyframe with SPS+PPS+IDR");
            assert!(saw_pframe, "Expected inter P-frames");

            // Identical static frame must return None (0 bytes transmitted!)
            let idle = enc
                .encode_bgra(&bgra, w, h, None, false, 100)
                .expect("idle encode failed");
            assert!(idle.is_none(), "Unchanged frame must emit None (0 B/s)");

            let avg_ms = (total_enc_us as f64 / emitted as f64) / 1000.0;
            let avg_kb = (total_bytes as f64 / emitted as f64) / 1024.0;
            println!(
                "H.264 1920x1080 benchmark ({} frames via {}): avg encode = {:.2} ms, avg frame = {:.1} KB ({:.2} Mbps @ 60fps)",
                emitted,
                enc.backend_name(),
                avg_ms,
                avg_kb,
                avg_kb * 8.0 * 60.0 / 1000.0
            );
        }

        #[test]
        fn mf_h264_zero_copy_gpu_texture_benchmark() {
            let w = 1920u32;
            let h = 1080u32;
            let (dev, ctx, tex) = unsafe {
                let levels = [D3D_FEATURE_LEVEL_11_0];
                let mut dev: Option<ID3D11Device> = None;
                let mut ctx: Option<ID3D11DeviceContext> = None;
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut dev),
                    None,
                    Some(&mut ctx),
                )
                .expect("create shared D3D11 video device");
                let dev = dev.unwrap();
                let ctx = ctx.unwrap();
                if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
                    let _ = mt.SetMultithreadProtected(true);
                }
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: 0,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let mut tex: Option<ID3D11Texture2D> = None;
                dev.CreateTexture2D(&desc, None, Some(&mut tex))
                    .expect("create GPU BGRA texture");
                (dev, ctx, tex.unwrap())
            };

            let mut enc = MfH264Encoder::new_with_d3d11(
                Some((dev, ctx)),
                w as u16,
                h as u16,
                QualityPreset::Fast,
                144,
                0,
            )
            .expect("zero-copy GPU H.264 encoder init");
            assert!(
                enc.supports_zero_copy_gpu(),
                "Expected zero-copy GPU VideoProcessor path on shared D3D11 device"
            );

            let mut total_us = 0u64;
            let mut total_bytes = 0usize;
            let mut emitted = 0usize;
            for f in 0..60usize {
                if let Some(frame) = enc
                    .encode_d3d11_texture(&tex, w as u16, h as u16, f == 0, 100)
                    .expect("zero-copy GPU encode failed")
                {
                    let FramePayload::H264AnnexB(ref bytes) = frame.payload else {
                        panic!("expected H264AnnexB");
                    };
                    if f == 0 {
                        assert!(has_nal_type(bytes, 7) && has_nal_type(bytes, 8) && has_nal_type(bytes, 5));
                    }
                    total_us += frame.encode_us as u64;
                    total_bytes += bytes.len();
                    emitted += 1;
                }
            }
            assert!(emitted >= 55);
            let avg_ms = (total_us as f64 / emitted as f64) / 1000.0;
            let fps_ceiling = 1000.0 / avg_ms.max(0.01);
            println!(
                "ZERO-COPY GPU->GPU 1920x1080 ({} frames via {}): avg encode = {:.2} ms (~{:.0} FPS ceiling), avg frame = {:.1} KB",
                emitted,
                enc.backend_name(),
                avg_ms,
                fps_ceiling,
                (total_bytes as f64 / emitted as f64) / 1024.0
            );
        }
    }
}
