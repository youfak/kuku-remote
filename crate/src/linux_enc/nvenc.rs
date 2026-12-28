//! Tier 1 Linux In-Process `dlopen` NVIDIA NVENC + CUDA Driver Encoder (`M1`).
//!
//! Dynamically loads `libcuda.so.1` and `libnvidia-encode.so.1` at runtime (zero `-dev` headers,
//! zero `DT_NEEDED` entries, excluded on `target_env = "musl"`), negotiates NVENC `v12.0` / `v11.1`,
//! shares one CUDA Primary Context across `SharedStreamHub` `spawn_blocking` threads and
//! `DualYuv444H264Encoder` substreams, and provides zero-restart bitrate/FPS/QP updates,
//! 1-frame instantaneous IDR, and pinned host staging buffers.

#[cfg(any(all(target_os = "linux", not(target_env = "musl")), test))]
use super::nvenc_abi::{NvEncConfig, NvencApiProfile};

#[cfg(test)]
pub(crate) fn apply_rc_and_codec_params(
    profile: NvencApiProfile,
    is_hevc: bool,
    fps: u32,
    bitrate_bps: u32,
    qp_bounds: Option<(u8, u8)>,
    cfg: &mut NvEncConfig,
) {
    apply_rc_and_codec_params_ex(profile, is_hevc, fps, bitrate_bps, qp_bounds, true, cfg);
}

#[cfg(any(all(target_os = "linux", not(target_env = "musl")), test))]
pub(crate) fn apply_rc_and_codec_params_ex(
    profile: NvencApiProfile,
    is_hevc: bool,
    fps: u32,
    bitrate_bps: u32,
    qp_bounds: Option<(u8, u8)>,
    enhanced_rc: bool,
    cfg: &mut NvEncConfig,
) {
    let codec = if is_hevc {
        kuku_proto::VideoFrameCodec::HevcAnnexB
    } else {
        kuku_proto::VideoFrameCodec::H264AnnexB
    };
    crate::nvenc_abi::apply_nvenc_rc_and_codec_params_ex(
        profile,
        codec,
        fps,
        bitrate_bps,
        qp_bounds,
        enhanced_rc,
        cfg,
    );
}

#[cfg(all(target_os = "linux", not(target_env = "musl")))]
pub(crate) mod imp {
    use std::ffi::{CStr, c_int, c_void};
    use std::ptr;
    use std::sync::OnceLock;

    use super::super::dl_loader::sys::DynLib;
    use super::super::nvenc_abi::{
        CU_MEMHOSTALLOC_WRITECOMBINED, CU_MEMORYTYPE_DEVICE, CU_MEMORYTYPE_HOST,
        CU_STREAM_NON_BLOCKING, CUDA_SUCCESS, CuContext, CuDevice, CuDevicePtr, CuStream,
        FnCuCtxPopCurrent, FnCuCtxPushCurrent, FnCuDeviceGet, FnCuDeviceGetCount,
        FnCuDevicePrimaryCtxRetain, FnCuInit, FnCuMemAllocPitch, FnCuMemFree, FnCuMemFreeHost,
        FnCuMemHostAlloc, FnCuMemcpy2DAsync, FnCuStreamCreate, FnCuStreamDestroy,
        FnCuStreamSynchronize, FnNvEncodeApiCreateInstance, FnNvEncodeApiGetMaxSupportedVersion,
        Guid, NV_ENC_BUFFER_FORMAT_NV12, NV_ENC_CAPS_HEIGHT_MAX,
        NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE, NV_ENC_CAPS_SUPPORT_DYN_RES_CHANGE,
        NV_ENC_CAPS_WIDTH_MAX, NV_ENC_CODEC_H264_GUID, NV_ENC_CODEC_HEVC_GUID,
        NV_ENC_DEVICE_TYPE_CUDA, NV_ENC_ERR_INVALID_PARAM, NV_ENC_ERR_INVALID_VERSION,
        NV_ENC_ERR_NEED_MORE_INPUT, NV_ENC_ERR_UNSUPPORTED_PARAM, NV_ENC_INPUT_IMAGE,
        NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR, NV_ENC_PIC_FLAG_FORCEIDR,
        NV_ENC_PIC_FLAG_OUTPUT_SPSPPS, NV_ENC_PIC_STRUCT_FRAME, NV_ENC_PIC_TYPE_I,
        NV_ENC_PIC_TYPE_IDR, NV_ENC_PRESET_LOW_LATENCY_HP_GUID, NV_ENC_PRESET_P1_GUID,
        NV_ENC_RECONFIG_FLAG_FORCE_IDR, NV_ENC_RECONFIG_FLAG_RESET_ENCODER, NV_ENC_SUCCESS,
        NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY, NV_ENC_TUNING_INFO_UNDEFINED, NvEncCapsParam,
        NvEncConfig, NvEncCreateBitstreamBuffer, NvEncInitializeParams, NvEncLockBitstream,
        NvEncMapInputResource, NvEncOpenEncodeSessionExParams, NvEncPicParams, NvEncPresetConfig,
        NvEncReconfigureParams, NvEncRegisterResource, NvEncStatus, NvEncodeApiFunctionList,
        NvencApiProfile, is_session_limit_error, nvenc_status_name,
        select_nvenc_realtime_preset_for_effort,
    };
    use super::super::{LinuxBackendKind, LinuxEncodeParams, LinuxVideoEncoderBackend};
    use super::apply_rc_and_codec_params_ex;

    #[derive(Clone, Debug)]
    pub(crate) enum NvencInitError {
        Permanent(String),
        SessionLimit(String),
    }

    impl NvencInitError {
        pub(crate) fn message(&self) -> &str {
            match self {
                Self::Permanent(s) | Self::SessionLimit(s) => s.as_str(),
            }
        }
    }

    #[derive(Clone, Copy)]
    struct CudaApi {
        cu_init: FnCuInit,
        cu_device_get_count: FnCuDeviceGetCount,
        cu_device_get: FnCuDeviceGet,
        cu_device_primary_ctx_retain: FnCuDevicePrimaryCtxRetain,
        cu_ctx_push_current: FnCuCtxPushCurrent,
        cu_ctx_pop_current: FnCuCtxPopCurrent,
        cu_mem_alloc_pitch: FnCuMemAllocPitch,
        cu_mem_free: FnCuMemFree,
        cu_mem_host_alloc: Option<FnCuMemHostAlloc>,
        cu_mem_free_host: Option<FnCuMemFreeHost>,
        cu_memcpy_2d_async: FnCuMemcpy2DAsync,
        cu_stream_create: FnCuStreamCreate,
        cu_stream_synchronize: FnCuStreamSynchronize,
        cu_stream_destroy: FnCuStreamDestroy,
    }

    struct NvencRuntime {
        cuda: CudaApi,
        primary_ctx: CuContext,
        profile: NvencApiProfile,
        fn_list: NvEncodeApiFunctionList,
        create_instance: FnNvEncodeApiCreateInstance,
    }

    use super::super::nvenc_abi::CudaMemcpy2D;

    // SAFETY: `primary_ctx` is a CUDA Primary Context (thread-safe when pushed/popped via `CudaCtxGuard`)
    // and `fn_list` holds immutable process-lifetime driver function pointers.
    unsafe impl Send for NvencRuntime {}
    // SAFETY: Same as `Send`.
    unsafe impl Sync for NvencRuntime {}

    struct CudaCtxGuard<'a> {
        cuda: &'a CudaApi,
        pushed: bool,
    }

    impl<'a> CudaCtxGuard<'a> {
        fn push(rt: &'a NvencRuntime) -> Result<Self, String> {
            // SAFETY: `rt.primary_ctx` is a retained valid CUDA Primary Context.
            let rc = unsafe { (rt.cuda.cu_ctx_push_current)(rt.primary_ctx) };
            if rc != CUDA_SUCCESS {
                return Err(format!("cuCtxPushCurrent failed with CUDA error {rc}"));
            }
            Ok(Self {
                cuda: &rt.cuda,
                pushed: true,
            })
        }
    }

    impl Drop for CudaCtxGuard<'_> {
        fn drop(&mut self) {
            if self.pushed {
                let mut popped: CuContext = ptr::null_mut();
                // SAFETY: Paired with `cuCtxPushCurrent` on entry on the same OS thread.
                unsafe {
                    let _ = (self.cuda.cu_ctx_pop_current)(&mut popped);
                }
            }
        }
    }

    fn load_cuda_api() -> Result<CudaApi, String> {
        let lib = DynLib::open_any(&[c"libcuda.so.1", c"libcuda.so"])
            .ok_or_else(|| "libcuda.so.1 not found".to_owned())?;
        // SAFETY: Each symbol signature matches the CUDA Driver API ABI (`dynlink_cuda.h`).
        unsafe {
            let cu_init: FnCuInit = lib
                .load_sym(c"cuInit")
                .ok_or_else(|| "missing symbol cuInit".to_owned())?;
            let cu_device_get_count: FnCuDeviceGetCount = lib
                .load_sym(c"cuDeviceGetCount")
                .ok_or_else(|| "missing symbol cuDeviceGetCount".to_owned())?;
            let cu_device_get: FnCuDeviceGet = lib
                .load_sym(c"cuDeviceGet")
                .ok_or_else(|| "missing symbol cuDeviceGet".to_owned())?;
            let cu_device_primary_ctx_retain: FnCuDevicePrimaryCtxRetain = lib
                .load_sym(c"cuDevicePrimaryCtxRetain")
                .ok_or_else(|| "missing symbol cuDevicePrimaryCtxRetain".to_owned())?;
            let cu_ctx_push_current: FnCuCtxPushCurrent = lib
                .load_sym(c"cuCtxPushCurrent_v2")
                .or_else(|| lib.load_sym(c"cuCtxPushCurrent"))
                .ok_or_else(|| "missing symbol cuCtxPushCurrent_v2".to_owned())?;
            let cu_ctx_pop_current: FnCuCtxPopCurrent = lib
                .load_sym(c"cuCtxPopCurrent_v2")
                .or_else(|| lib.load_sym(c"cuCtxPopCurrent"))
                .ok_or_else(|| "missing symbol cuCtxPopCurrent_v2".to_owned())?;
            let cu_mem_alloc_pitch: FnCuMemAllocPitch = lib
                .load_sym(c"cuMemAllocPitch_v2")
                .or_else(|| lib.load_sym(c"cuMemAllocPitch"))
                .ok_or_else(|| "missing symbol cuMemAllocPitch_v2".to_owned())?;
            let cu_mem_free: FnCuMemFree = lib
                .load_sym(c"cuMemFree_v2")
                .or_else(|| lib.load_sym(c"cuMemFree"))
                .ok_or_else(|| "missing symbol cuMemFree_v2".to_owned())?;
            let cu_mem_host_alloc: Option<FnCuMemHostAlloc> = lib.load_sym(c"cuMemHostAlloc");
            let cu_mem_free_host: Option<FnCuMemFreeHost> = lib.load_sym(c"cuMemFreeHost");
            let cu_memcpy_2d_async: FnCuMemcpy2DAsync = lib
                .load_sym(c"cuMemcpy2DAsync_v2")
                .or_else(|| lib.load_sym(c"cuMemcpy2DAsync"))
                .ok_or_else(|| "missing symbol cuMemcpy2DAsync_v2".to_owned())?;
            let cu_stream_create: FnCuStreamCreate = lib
                .load_sym(c"cuStreamCreate")
                .ok_or_else(|| "missing symbol cuStreamCreate".to_owned())?;
            let cu_stream_synchronize: FnCuStreamSynchronize = lib
                .load_sym(c"cuStreamSynchronize")
                .ok_or_else(|| "missing symbol cuStreamSynchronize".to_owned())?;
            let cu_stream_destroy: FnCuStreamDestroy = lib
                .load_sym(c"cuStreamDestroy_v2")
                .or_else(|| lib.load_sym(c"cuStreamDestroy"))
                .ok_or_else(|| "missing symbol cuStreamDestroy_v2".to_owned())?;

            Ok(CudaApi {
                cu_init,
                cu_device_get_count,
                cu_device_get,
                cu_device_primary_ctx_retain,
                cu_ctx_push_current,
                cu_ctx_pop_current,
                cu_mem_alloc_pitch,
                cu_mem_free,
                cu_mem_host_alloc,
                cu_mem_free_host,
                cu_memcpy_2d_async,
                cu_stream_create,
                cu_stream_synchronize,
                cu_stream_destroy,
            })
        }
    }

    fn init_runtime() -> Result<NvencRuntime, String> {
        let cuda = load_cuda_api()?;
        let nvenc_lib = DynLib::open_any(&[c"libnvidia-encode.so.1", c"libnvidia-encode.so"])
            .ok_or_else(|| "libnvidia-encode.so.1 not found".to_owned())?;

        // SAFETY: `NvEncodeAPIGetMaxSupportedVersion` and `NvEncodeAPICreateInstance` match `nvEncodeAPI.h`.
        let (get_max_ver, create_instance): (
            FnNvEncodeApiGetMaxSupportedVersion,
            FnNvEncodeApiCreateInstance,
        ) = unsafe {
            (
                nvenc_lib
                    .load_sym(c"NvEncodeAPIGetMaxSupportedVersion")
                    .ok_or_else(|| "missing NvEncodeAPIGetMaxSupportedVersion".to_owned())?,
                nvenc_lib
                    .load_sym(c"NvEncodeAPICreateInstance")
                    .ok_or_else(|| "missing NvEncodeAPICreateInstance".to_owned())?,
            )
        };

        let mut max_ver_raw: u32 = 0;
        // SAFETY: `max_ver_raw` is a valid stack `u32`.
        let ver_st = unsafe { get_max_ver(&mut max_ver_raw) };
        if ver_st != NV_ENC_SUCCESS {
            return Err(format!(
                "NvEncodeAPIGetMaxSupportedVersion failed: {} ({ver_st})",
                nvenc_status_name(ver_st)
            ));
        }
        let mut profile = NvencApiProfile::negotiate(max_ver_raw).ok_or_else(|| {
            format!(
                "NVENC driver max version {}.{} (raw=0x{max_ver_raw:x}) is below minimum supported 11.1",
                max_ver_raw >> 4,
                max_ver_raw & 0xf
            )
        })?;

        let mut fn_list = NvEncodeApiFunctionList {
            version: profile.function_list_ver(),
            ..Default::default()
        };
        // SAFETY: `fn_list.version` is initialized to the negotiated profile version.
        let mut inst_st = unsafe { create_instance(&mut fn_list) };
        if inst_st == super::super::nvenc_abi::NV_ENC_ERR_INVALID_VERSION
            && profile == NvencApiProfile::V12_0
        {
            tracing::warn!(
                max_ver_raw = format_args!("0x{max_ver_raw:x}"),
                "NvEncodeAPICreateInstance(v12.0) returned NV_ENC_ERR_INVALID_VERSION; retrying v11.1"
            );
            profile = NvencApiProfile::V11_1;
            fn_list = NvEncodeApiFunctionList {
                version: profile.function_list_ver(),
                ..Default::default()
            };
            // SAFETY: Retrying `NvEncodeAPICreateInstance` with conservative v11.1 function list version.
            inst_st = unsafe { create_instance(&mut fn_list) };
        }
        if inst_st != NV_ENC_SUCCESS {
            return Err(format!(
                "NvEncodeAPICreateInstance(v{}, max_raw=0x{max_ver_raw:x}) failed: {} ({inst_st})",
                profile.label(),
                nvenc_status_name(inst_st)
            ));
        }

        // SAFETY: Standard CUDA initialization sequence on GPU 0.
        let cu_rc = unsafe { (cuda.cu_init)(0) };
        if cu_rc != CUDA_SUCCESS {
            return Err(format!("cuInit(0) failed with CUDA error {cu_rc}"));
        }
        let mut dev_count: c_int = 0;
        // SAFETY: `dev_count` is a valid stack `c_int`.
        let cnt_rc = unsafe { (cuda.cu_device_get_count)(&mut dev_count) };
        if cnt_rc != CUDA_SUCCESS || dev_count <= 0 {
            return Err(format!(
                "no CUDA devices available (rc={cnt_rc}, count={dev_count})"
            ));
        }
        let mut cu_dev: CuDevice = 0;
        // SAFETY: Device ordinal 0 is guaranteed valid when `dev_count > 0`.
        let get_rc = unsafe { (cuda.cu_device_get)(&mut cu_dev, 0) };
        if get_rc != CUDA_SUCCESS {
            return Err(format!("cuDeviceGet(0) failed with CUDA error {get_rc}"));
        }
        let mut primary_ctx: CuContext = ptr::null_mut();
        // SAFETY: Retains shared Primary Context on device 0 for the process lifetime.
        let retain_rc = unsafe { (cuda.cu_device_primary_ctx_retain)(&mut primary_ctx, cu_dev) };
        if retain_rc != CUDA_SUCCESS || primary_ctx.is_null() {
            return Err(format!(
                "cuDevicePrimaryCtxRetain failed with CUDA error {retain_rc}"
            ));
        }

        Ok(NvencRuntime {
            cuda,
            primary_ctx,
            profile,
            fn_list,
            create_instance,
        })
    }

    fn runtime() -> Result<&'static NvencRuntime, String> {
        static RUNTIME: OnceLock<Result<NvencRuntime, String>> = OnceLock::new();
        RUNTIME.get_or_init(init_runtime).as_ref().map_err(Clone::clone)
    }

    fn nvenc_last_error(fn_list: &NvEncodeApiFunctionList, encoder: *mut c_void) -> String {
        if encoder.is_null() {
            return String::new();
        }
        let Some(get_err) = fn_list.nv_enc_get_last_error_string else {
            return String::new();
        };
        // SAFETY: `encoder` is a valid open session handle.
        let ptr_msg = unsafe { get_err(encoder) };
        if ptr_msg.is_null() {
            return String::new();
        }
        // SAFETY: NVENC returns a NUL-terminated static/session string buffer.
        unsafe { CStr::from_ptr(ptr_msg) }
            .to_string_lossy()
            .trim()
            .to_owned()
    }

    fn open_nvenc_session(
        rt: &NvencRuntime,
    ) -> Result<(*mut c_void, NvencApiProfile, NvEncodeApiFunctionList), (NvEncStatus, String)> {
        let mut last_err = (
            -1,
            "missing nvEncOpenEncodeSessionEx in NVENC function list".to_owned(),
        );
        for profile in super::nvenc_session_profiles(rt.profile) {
            let fn_list = if *profile == rt.profile {
                rt.fn_list
            } else {
                let mut fb_list = NvEncodeApiFunctionList {
                    version: profile.function_list_ver(),
                    ..Default::default()
                };
                // SAFETY: `fb_list.version` is initialized for the fallback API profile.
                let inst_st = unsafe { (rt.create_instance)(&mut fb_list) };
                if inst_st != NV_ENC_SUCCESS {
                    last_err = (
                        inst_st,
                        format!(
                            "NvEncodeAPICreateInstance(v{}) failed during session fallback: {} ({inst_st})",
                            profile.label(),
                            nvenc_status_name(inst_st)
                        ),
                    );
                    continue;
                }
                fb_list
            };
            let Some(open_ex) = fn_list.nv_enc_open_encode_session_ex else {
                last_err = (
                    -1,
                    format!(
                        "missing nvEncOpenEncodeSessionEx in NVENC v{} function list",
                        profile.label()
                    ),
                );
                continue;
            };
            let mut params = NvEncOpenEncodeSessionExParams {
                version: profile.open_session_ex_ver(),
                device_type: NV_ENC_DEVICE_TYPE_CUDA,
                device: rt.primary_ctx,
                api_version: profile.api_version(),
                ..Default::default()
            };
            let mut encoder: *mut c_void = ptr::null_mut();
            // SAFETY: `params` is fully populated with negotiated `api_version` and `CUcontext`.
            let st = unsafe { open_ex(&mut params, &mut encoder) };
            if st == NV_ENC_SUCCESS && !encoder.is_null() {
                if *profile != rt.profile {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "video.encoder",
                        &format!(
                            "Linux NVENC session opened via fallback profile=v{} after v{} returned NV_ENC_ERR_INVALID_VERSION",
                            profile.label(),
                            rt.profile.label()
                        ),
                    );
                }
                return Ok((encoder, *profile, fn_list));
            }
            let msg = format!(
                "nvEncOpenEncodeSessionEx(v{}) failed: {} ({st})",
                profile.label(),
                nvenc_status_name(st)
            );
            if st == NV_ENC_ERR_INVALID_VERSION && *profile == NvencApiProfile::V12_0 {
                tracing::warn!(
                    "{msg}; retrying nvEncOpenEncodeSessionEx with v11.1"
                );
                last_err = (st, msg);
                continue;
            }
            return Err((st, msg));
        }
        Err(last_err)
    }

    fn destroy_nvenc_session(fn_list: &NvEncodeApiFunctionList, encoder: *mut c_void) {
        if !encoder.is_null()
            && let Some(destroy) = fn_list.nv_enc_destroy_encoder
        {
            // SAFETY: `encoder` is a valid session pointer being torn down.
            unsafe {
                let _ = destroy(encoder);
            }
        }
    }

    #[derive(Clone, Copy, Debug)]
    struct NvencCodecSupport {
        h264: bool,
        hevc: bool,
    }

    /// Probes supported codec GUIDs on NVENC once per process.
    pub(crate) fn probe_codec_support() -> (bool, bool) {
        static SUPPORT: OnceLock<NvencCodecSupport> = OnceLock::new();
        let sup = *SUPPORT.get_or_init(|| {
            let Ok(rt) = runtime() else {
                return NvencCodecSupport {
                    h264: false,
                    hevc: false,
                };
            };
            let Ok(_guard) = CudaCtxGuard::push(rt) else {
                return NvencCodecSupport {
                    h264: false,
                    hevc: false,
                };
            };
            let Ok((enc, _profile, fn_list)) = open_nvenc_session(rt) else {
                return NvencCodecSupport {
                    h264: false,
                    hevc: false,
                };
            };
            let (Some(get_cnt), Some(get_guids)) = (
                fn_list.nv_enc_get_encode_guid_count,
                fn_list.nv_enc_get_encode_guids,
            ) else {
                destroy_nvenc_session(&fn_list, enc);
                return NvencCodecSupport {
                    h264: false,
                    hevc: false,
                };
            };
            let mut count: u32 = 0;
            // SAFETY: `enc` is a valid open session.
            let st_cnt = unsafe { get_cnt(enc, &mut count) };
            let mut res = NvencCodecSupport {
                h264: false,
                hevc: false,
            };
            if st_cnt == NV_ENC_SUCCESS && count > 0 {
                let cap = (count as usize).min(32);
                let mut guids = vec![
                    Guid {
                        data1: 0,
                        data2: 0,
                        data3: 0,
                        data4: [0; 8],
                    };
                    cap
                ];
                let mut actual: u32 = 0;
                // SAFETY: `guids` has capacity `cap` matching `count`.
                let st_list = unsafe { get_guids(enc, guids.as_mut_ptr(), cap as u32, &mut actual) };
                if st_list == NV_ENC_SUCCESS {
                    let slice = &guids[..(actual as usize).min(cap)];
                    res.h264 = slice.contains(&NV_ENC_CODEC_H264_GUID);
                    res.hevc = slice.contains(&NV_ENC_CODEC_HEVC_GUID);
                }
            }
            destroy_nvenc_session(&fn_list, enc);
            res
        });
        (sup.h264, sup.hevc)
    }

    enum HostStagingBuffer {
        Pinned {
            ptr: *mut u8,
            len: usize,
            free_fn: FnCuMemFreeHost,
        },
        Heap(Vec<u8>),
    }

    // SAFETY: `Pinned` owns an exclusive `cuMemHostAlloc` allocation freed only on Drop/reallocation.
    unsafe impl Send for HostStagingBuffer {}

    impl HostStagingBuffer {
        fn allocate(rt: &NvencRuntime, byte_len: usize) -> Self {
            if let (Some(alloc_fn), Some(free_fn)) =
                (rt.cuda.cu_mem_host_alloc, rt.cuda.cu_mem_free_host)
            {
                let mut host_ptr: *mut c_void = ptr::null_mut();
                // SAFETY: Valid `host_ptr` out-pointer with write-combined pinned flags.
                let rc = unsafe { alloc_fn(&mut host_ptr, byte_len, CU_MEMHOSTALLOC_WRITECOMBINED) };
                if rc == CUDA_SUCCESS && !host_ptr.is_null() {
                    return Self::Pinned {
                        ptr: host_ptr.cast::<u8>(),
                        len: byte_len,
                        free_fn,
                    };
                }
            }
            Self::Heap(vec![0u8; byte_len])
        }

        fn len(&self) -> usize {
            match self {
                Self::Pinned { len, .. } => *len,
                Self::Heap(v) => v.len(),
            }
        }

        fn as_slice(&self) -> &[u8] {
            match self {
                Self::Pinned { ptr, len, .. } => {
                    // SAFETY: Exclusively owned pinned buffer of `len` bytes.
                    unsafe { std::slice::from_raw_parts(*ptr, *len) }
                }
                Self::Heap(v) => v.as_slice(),
            }
        }

        fn as_mut_slice(&mut self) -> &mut [u8] {
            match self {
                Self::Pinned { ptr, len, .. } => {
                    // SAFETY: Exclusively owned (`&mut self`) pinned buffer of `len` bytes.
                    unsafe { std::slice::from_raw_parts_mut(*ptr, *len) }
                }
                Self::Heap(v) => v.as_mut_slice(),
            }
        }
    }

    impl Drop for HostStagingBuffer {
        fn drop(&mut self) {
            if let Self::Pinned { ptr, free_fn, .. } = self
                && !ptr.is_null()
            {
                // SAFETY: `ptr` was allocated by `cuMemHostAlloc` and has not been freed.
                unsafe {
                    let _ = free_fn(ptr.cast::<c_void>());
                }
                *ptr = ptr::null_mut();
            }
        }
    }

    struct MappedInputGuard<'a> {
        fn_list: &'a NvEncodeApiFunctionList,
        encoder: *mut c_void,
        mapped: *mut c_void,
    }

    impl Drop for MappedInputGuard<'_> {
        fn drop(&mut self) {
            if !self.mapped.is_null()
                && let Some(unmap) = self.fn_list.nv_enc_unmap_input_resource
            {
                // SAFETY: `self.mapped` was produced by `nvEncMapInputResource` on `self.encoder`.
                unsafe {
                    let _ = unmap(self.encoder, self.mapped);
                }
            }
        }
    }

    struct LockedBitstreamGuard<'a> {
        fn_list: &'a NvEncodeApiFunctionList,
        encoder: *mut c_void,
        bitstream_buf: *mut c_void,
        locked: bool,
    }

    impl Drop for LockedBitstreamGuard<'_> {
        fn drop(&mut self) {
            if self.locked
                && let Some(unlock) = self.fn_list.nv_enc_unlock_bitstream
            {
                // SAFETY: `self.bitstream_buf` is locked on `self.encoder`.
                unsafe {
                    let _ = unlock(self.encoder, self.bitstream_buf);
                }
            }
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct NvEncReconfigKey {
        bitrate_bps: u32,
        fps: u32,
        qp_bounds: Option<(u8, u8)>,
    }

    pub(crate) struct NvEncEncoder {
        rt: &'static NvencRuntime,
        profile: NvencApiProfile,
        fn_list: NvEncodeApiFunctionList,
        encoder: *mut c_void,
        is_hevc: bool,
        stream_tag: &'static str,
        width: u32,
        height: u32,
        max_encode_w: u32,
        max_encode_h: u32,
        supports_dyn_res_change: bool,
        supports_dyn_bitrate_change: bool,
        fps: u32,
        applied_fps: u32,
        bitrate_bps: u32,
        applied_bitrate_bps: u32,
        qp_bounds: Option<(u8, u8)>,
        applied_qp_bounds: Option<(u8, u8)>,
        enhanced_rc: bool,
        last_rejected_reconfig: Option<NvEncReconfigKey>,
        encode_config: Box<NvEncConfig>,
        init_params: Box<NvEncInitializeParams>,
        cu_stream: CuStream,
        io_stream_bound: bool,
        cu_device_ptr: CuDevicePtr,
        cu_device_pitch: usize,
        registered_resource: *mut c_void,
        bitstream_buffer: *mut c_void,
        host_staging: HostStagingBuffer,
        frame_idx: u32,
    }

    // SAFETY: All CUDA & NVENC session calls push/pop `rt.primary_ctx` via `CudaCtxGuard`,
    // making single-owner `&mut self` moves across Tokio blocking threads sound.
    unsafe impl Send for NvEncEncoder {}

    impl Drop for NvEncEncoder {
        fn drop(&mut self) {
            let _guard = CudaCtxGuard::push(self.rt);
            self.release_io_resources();
            if !self.cu_stream.is_null() {
                // SAFETY: `cu_stream` was created under `rt.primary_ctx`.
                unsafe {
                    let _ = (self.rt.cuda.cu_stream_destroy)(self.cu_stream);
                }
                self.cu_stream = ptr::null_mut();
            }
            destroy_nvenc_session(&self.fn_list, self.encoder);
            self.encoder = ptr::null_mut();
        }
    }

    impl NvEncEncoder {
        pub(crate) fn new(params: &LinuxEncodeParams) -> Result<Self, NvencInitError> {
            let rt = runtime().map_err(NvencInitError::Permanent)?;
            let _ctx_guard = CudaCtxGuard::push(rt).map_err(NvencInitError::Permanent)?;
            Self::new_with_runtime(rt, params)
        }

        fn query_cap(
            profile: NvencApiProfile,
            fn_list: &NvEncodeApiFunctionList,
            encoder: *mut c_void,
            codec_guid: Guid,
            cap: u32,
        ) -> Option<i32> {
            let get_caps = fn_list.nv_enc_get_encode_caps?;
            let mut param = NvEncCapsParam {
                version: profile.caps_param_ver(),
                caps_to_query: cap,
                ..Default::default()
            };
            let mut val: c_int = 0;
            // SAFETY: `encoder` is valid; `param` and `val` are properly sized.
            let st = unsafe { get_caps(encoder, codec_guid, &mut param, &mut val) };
            if st == NV_ENC_SUCCESS {
                Some(val)
            } else {
                None
            }
        }

        fn apply_rc_and_codec_params(
            profile: NvencApiProfile,
            is_hevc: bool,
            fps: u32,
            bitrate_bps: u32,
            qp_bounds: Option<(u8, u8)>,
            enhanced_rc: bool,
            cfg: &mut NvEncConfig,
        ) {
            apply_rc_and_codec_params_ex(
                profile,
                is_hevc,
                fps,
                bitrate_bps,
                qp_bounds,
                enhanced_rc,
                cfg,
            );
        }

        fn allocate_io_resources(&mut self, w: u32, h: u32) -> Result<(), String> {
            let total_rows = (h as usize) + (h as usize) / 2;
            let mut dev_ptr: CuDevicePtr = 0;
            let mut dev_pitch: usize = 0;
            // SAFETY: Pushed primary CUDA context is active; allocates pitch-aligned NV12 surface.
            let alloc_rc = unsafe {
                (self.rt.cuda.cu_mem_alloc_pitch)(
                    &mut dev_ptr,
                    &mut dev_pitch,
                    w as usize,
                    total_rows,
                    16,
                )
            };
            if alloc_rc != CUDA_SUCCESS || dev_ptr == 0 {
                return Err(format!(
                    "cuMemAllocPitch({w}x{h}) failed with CUDA error {alloc_rc}"
                ));
            }
            self.cu_device_ptr = dev_ptr;
            self.cu_device_pitch = dev_pitch;

            let register_fn = self
                .fn_list
                .nv_enc_register_resource
                .ok_or_else(|| "missing nvEncRegisterResource".to_owned())?;
            let mut reg = NvEncRegisterResource {
                version: self.profile.register_resource_ver(),
                resource_type: NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR,
                width: w,
                height: h,
                pitch: dev_pitch as u32,
                resource_to_register: dev_ptr as usize as *mut c_void,
                buffer_format: NV_ENC_BUFFER_FORMAT_NV12,
                buffer_usage: NV_ENC_INPUT_IMAGE,
                ..Default::default()
            };
            // SAFETY: `dev_ptr` is a valid device allocation with pitch `dev_pitch`.
            let reg_st = unsafe { register_fn(self.encoder, &mut reg) };
            if reg_st != NV_ENC_SUCCESS || reg.registered_resource.is_null() {
                let err_tail = nvenc_last_error(&self.fn_list, self.encoder);
                return Err(format!(
                    "nvEncRegisterResource({w}x{h}) failed: {} ({reg_st}) {err_tail}",
                    nvenc_status_name(reg_st)
                ));
            }
            self.registered_resource = reg.registered_resource;

            let create_bs = self
                .fn_list
                .nv_enc_create_bitstream_buffer
                .ok_or_else(|| "missing nvEncCreateBitstreamBuffer".to_owned())?;
            let mut bs = NvEncCreateBitstreamBuffer {
                version: self.profile.create_bitstream_buffer_ver(),
                ..Default::default()
            };
            // SAFETY: `self.encoder` is initialized.
            let bs_st = unsafe { create_bs(self.encoder, &mut bs) };
            if bs_st != NV_ENC_SUCCESS || bs.bitstream_buffer.is_null() {
                let err_tail = nvenc_last_error(&self.fn_list, self.encoder);
                return Err(format!(
                    "nvEncCreateBitstreamBuffer failed: {} ({bs_st}) {err_tail}",
                    nvenc_status_name(bs_st)
                ));
            }
            self.bitstream_buffer = bs.bitstream_buffer;

            let needed_host = (w as usize) * (h as usize) * 3 / 2;
            if self.host_staging.len() != needed_host {
                self.host_staging = HostStagingBuffer::allocate(self.rt, needed_host);
            }
            Ok(())
        }

        fn release_io_resources(&mut self) {
            if !self.encoder.is_null() {
                if !self.bitstream_buffer.is_null()
                    && let Some(destroy_bs) = self.fn_list.nv_enc_destroy_bitstream_buffer
                {
                    // SAFETY: `self.bitstream_buffer` belongs to `self.encoder`.
                    unsafe {
                        let _ = destroy_bs(self.encoder, self.bitstream_buffer);
                    }
                    self.bitstream_buffer = ptr::null_mut();
                }
                if !self.registered_resource.is_null()
                    && let Some(unreg) = self.fn_list.nv_enc_unregister_resource
                {
                    // SAFETY: `self.registered_resource` belongs to `self.encoder`.
                    unsafe {
                        let _ = unreg(self.encoder, self.registered_resource);
                    }
                    self.registered_resource = ptr::null_mut();
                }
            }
            if self.cu_device_ptr != 0 {
                // SAFETY: `self.cu_device_ptr` was allocated by `cuMemAllocPitch_v2`.
                unsafe {
                    let _ = (self.rt.cuda.cu_mem_free)(self.cu_device_ptr);
                }
                self.cu_device_ptr = 0;
                self.cu_device_pitch = 0;
            }
        }

        fn new_with_runtime(
            rt: &'static NvencRuntime,
            params: &LinuxEncodeParams,
        ) -> Result<Self, NvencInitError> {
            let even_w = (params.width & !1).clamp(16, 4096);
            let even_h = (params.height & !1).clamp(16, 4096);
            let eff_fps = params.fps.clamp(5, 144);
            let eff_bps = params.bitrate_bps.clamp(150_000, 100_000_000);
            let codec_guid = if params.prefer_hevc {
                NV_ENC_CODEC_HEVC_GUID
            } else {
                NV_ENC_CODEC_H264_GUID
            };

            let (encoder, profile, fn_list) = open_nvenc_session(rt).map_err(|(st, msg)| {
                if is_session_limit_error(st) {
                    NvencInitError::SessionLimit(msg)
                } else {
                    NvencInitError::Permanent(msg)
                }
            })?;

            // Guard teardown if initialization fails partway through.
            struct SessionCleanup {
                fn_list: NvEncodeApiFunctionList,
                encoder: *mut c_void,
                armed: bool,
            }
            impl Drop for SessionCleanup {
                fn drop(&mut self) {
                    if self.armed {
                        destroy_nvenc_session(&self.fn_list, self.encoder);
                    }
                }
            }
            let mut cleanup = SessionCleanup {
                fn_list,
                encoder,
                armed: true,
            };

            let caps_max_w = Self::query_cap(profile, &fn_list, encoder, codec_guid, NV_ENC_CAPS_WIDTH_MAX)
                .filter(|&v| v > 0)
                .map(|v| v as u32)
                .unwrap_or(4096);
            let caps_max_h = Self::query_cap(profile, &fn_list, encoder, codec_guid, NV_ENC_CAPS_HEIGHT_MAX)
                .filter(|&v| v > 0)
                .map(|v| v as u32)
                .unwrap_or(4096);
            let supports_dyn_res_change =
                Self::query_cap(profile, &fn_list, encoder, codec_guid, NV_ENC_CAPS_SUPPORT_DYN_RES_CHANGE)
                    .unwrap_or(1)
                    != 0;
            let supports_dyn_bitrate_change = Self::query_cap(
                profile,
                &fn_list,
                encoder,
                codec_guid,
                NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE,
            )
            .unwrap_or(1)
                != 0;

            let max_encode_w = even_w.max(2560).min(caps_max_w);
            let max_encode_h = even_h.max(1440).min(caps_max_h);

            let mut preset_cfg = NvEncPresetConfig::new_for_profile(profile);
            let mut ex_err: Option<String> = None;
            let preferred_preset_guid = select_nvenc_realtime_preset_for_effort(
                even_w,
                even_h,
                eff_fps,
                params.high_compression,
            );
            let mut enhanced_rc = params.high_compression;
            let (chosen_preset_guid, chosen_tuning_info) =
                if let Some(get_ex) = fn_list.nv_enc_get_encode_preset_config_ex {
                    let mut picked = None;
                    let preset_candidates: &[Guid] = if !params.high_compression
                        || preferred_preset_guid == NV_ENC_PRESET_P1_GUID
                    {
                        &[NV_ENC_PRESET_P1_GUID]
                    } else {
                        &[preferred_preset_guid, NV_ENC_PRESET_P1_GUID]
                    };
                    for &cand in preset_candidates {
                        preset_cfg = NvEncPresetConfig::new_for_profile(profile);
                        // SAFETY: Both `preset_cfg.version` and nested `preset_cfg.preset_cfg.version`
                        // are initialized for the negotiated API profile.
                        let st = unsafe {
                            get_ex(
                                encoder,
                                codec_guid,
                                cand,
                                NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
                                &mut preset_cfg,
                            )
                        };
                        if st == NV_ENC_SUCCESS {
                            picked = Some((cand, NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY));
                            break;
                        }
                        let err_tail = nvenc_last_error(&fn_list, encoder);
                        let msg = format!(
                            "nvEncGetEncodePresetConfigEx(v{}, ULL) failed: {} ({st}) {err_tail}",
                            profile.label(),
                            nvenc_status_name(st)
                        );
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Warn,
                            "video.encoder",
                            &format!("{msg}; attempting preset fallback"),
                        );
                        ex_err = Some(msg);
                    }
                    picked.unwrap_or((NV_ENC_PRESET_LOW_LATENCY_HP_GUID, NV_ENC_TUNING_INFO_UNDEFINED))
                } else {
                    (NV_ENC_PRESET_LOW_LATENCY_HP_GUID, NV_ENC_TUNING_INFO_UNDEFINED)
                };

            if chosen_tuning_info == NV_ENC_TUNING_INFO_UNDEFINED {
                let get_legacy = fn_list
                    .nv_enc_get_encode_preset_config
                    .ok_or_else(|| {
                        NvencInitError::Permanent(ex_err.clone().unwrap_or_else(|| {
                            "missing nvEncGetEncodePresetConfig in NVENC function list".into()
                        }))
                    })?;
                preset_cfg = NvEncPresetConfig::new_for_profile(profile);
                // SAFETY: Legacy fallback preset query without `tuningInfo`; nested
                // `preset_cfg.preset_cfg.version` is initialized.
                let st = unsafe {
                    get_legacy(encoder, codec_guid, chosen_preset_guid, &mut preset_cfg)
                };
                if st != NV_ENC_SUCCESS {
                    let err_tail = nvenc_last_error(&fn_list, encoder);
                    let legacy_msg = format!(
                        "nvEncGetEncodePresetConfig(LOW_LATENCY_HP) failed: {} ({st}) {err_tail}",
                        nvenc_status_name(st)
                    );
                    let combined = match ex_err {
                        Some(ex) => format!("{ex}; {legacy_msg}"),
                        None => legacy_msg,
                    };
                    return Err(NvencInitError::Permanent(combined));
                }
            }

            let mut encode_config = Box::new(preset_cfg.preset_cfg);
            Self::apply_rc_and_codec_params(
                profile,
                params.prefer_hevc,
                eff_fps,
                eff_bps,
                params.qp_bounds,
                enhanced_rc,
                &mut encode_config,
            );

            let mut init_params = Box::new(NvEncInitializeParams::new_cuda(
                profile,
                codec_guid,
                chosen_preset_guid,
                chosen_tuning_info,
                even_w,
                even_h,
                eff_fps,
                max_encode_w,
                max_encode_h,
                &raw mut *encode_config,
            ));

            let init_fn = fn_list.nv_enc_initialize_encoder.ok_or_else(|| {
                NvencInitError::Permanent("missing nvEncInitializeEncoder".into())
            })?;
            // SAFETY: `init_params` and `encode_config` stay valid and pinned in `Box` for the call.
            let mut init_st = unsafe { init_fn(encoder, &mut *init_params) };
            if (init_st == NV_ENC_ERR_UNSUPPORTED_PARAM || init_st == NV_ENC_ERR_INVALID_PARAM)
                && enhanced_rc
            {
                enhanced_rc = false;
                if chosen_tuning_info == NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY
                    && chosen_preset_guid != NV_ENC_PRESET_P1_GUID
                    && let Some(get_ex) = fn_list.nv_enc_get_encode_preset_config_ex
                {
                    let mut fb_cfg = NvEncPresetConfig::new_for_profile(profile);
                    // SAFETY: Fallback preset query on older Maxwell/Pascal drivers.
                    if unsafe {
                        get_ex(
                            encoder,
                            codec_guid,
                            NV_ENC_PRESET_P1_GUID,
                            NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
                            &mut fb_cfg,
                        )
                    } == NV_ENC_SUCCESS
                    {
                        *encode_config = fb_cfg.preset_cfg;
                        init_params.preset_guid = NV_ENC_PRESET_P1_GUID;
                    }
                }
                Self::apply_rc_and_codec_params(
                    profile,
                    params.prefer_hevc,
                    eff_fps,
                    eff_bps,
                    params.qp_bounds,
                    false,
                    &mut encode_config,
                );
                init_params.encode_config = &raw mut *encode_config;
                // SAFETY: Retry init with fallback preset and enhanced_rc disabled.
                init_st = unsafe { init_fn(encoder, &mut *init_params) };
            }
            if init_st != NV_ENC_SUCCESS {
                let err_tail = nvenc_last_error(&fn_list, encoder);
                let msg = format!(
                    "nvEncInitializeEncoder({even_w}x{even_h}, hevc={}) failed: {} ({init_st}) {err_tail}",
                    params.prefer_hevc,
                    nvenc_status_name(init_st)
                );
                return Err(if is_session_limit_error(init_st) {
                    NvencInitError::SessionLimit(msg)
                } else {
                    NvencInitError::Permanent(msg)
                });
            }

            let mut cu_stream: CuStream = ptr::null_mut();
            // SAFETY: Creates non-blocking CUDA stream under active primary context.
            let stream_rc = unsafe { (rt.cuda.cu_stream_create)(&mut cu_stream, CU_STREAM_NON_BLOCKING) };
            if stream_rc != CUDA_SUCCESS || cu_stream.is_null() {
                return Err(NvencInitError::Permanent(format!(
                    "cuStreamCreate failed with CUDA error {stream_rc}"
                )));
            }

            let io_stream_bound = if let Some(set_streams) = fn_list.nv_enc_set_io_cuda_streams {
                let mut in_stream = cu_stream;
                let mut out_stream = cu_stream;
                // SAFETY: Binds our CUDA stream to NVENC input/output synchronization.
                unsafe {
                    set_streams(
                        encoder,
                        (&raw mut in_stream).cast::<c_void>(),
                        (&raw mut out_stream).cast::<c_void>(),
                    ) == NV_ENC_SUCCESS
                }
            } else {
                false
            };

            let host_staging = HostStagingBuffer::allocate(rt, (even_w as usize) * (even_h as usize) * 3 / 2);

            cleanup.armed = false;
            let mut inst = Self {
                rt,
                profile,
                fn_list,
                encoder,
                is_hevc: params.prefer_hevc,
                stream_tag: params.stream_tag,
                width: even_w,
                height: even_h,
                max_encode_w,
                max_encode_h,
                supports_dyn_res_change,
                supports_dyn_bitrate_change,
                fps: eff_fps,
                applied_fps: eff_fps,
                bitrate_bps: eff_bps,
                applied_bitrate_bps: eff_bps,
                qp_bounds: params.qp_bounds,
                applied_qp_bounds: params.qp_bounds,
                enhanced_rc,
                last_rejected_reconfig: None,
                encode_config,
                init_params,
                cu_stream,
                io_stream_bound,
                cu_device_ptr: 0,
                cu_device_pitch: 0,
                registered_resource: ptr::null_mut(),
                bitstream_buffer: ptr::null_mut(),
                host_staging,
                frame_idx: 0,
            };

            if let Err(err) = inst.allocate_io_resources(even_w, even_h) {
                return Err(NvencInitError::Permanent(err));
            }

            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "video.encoder",
                &format!(
                    "Linux in-process NVENC initialized: tag={} api=v{} hevc={} size={}x{} max={}x{} fps={} bps={} pinned={} io_stream={}",
                    inst.stream_tag,
                    inst.profile.label(),
                    inst.is_hevc,
                    even_w,
                    even_h,
                    max_encode_w,
                    max_encode_h,
                    eff_fps,
                    eff_bps,
                    matches!(inst.host_staging, HostStagingBuffer::Pinned { .. }),
                    io_stream_bound
                ),
            );
            Ok(inst)
        }

        fn apply_live_reconfigure(&mut self, force_reset_with_idr: bool) -> Result<(), String> {
            let bps_diff = self.bitrate_bps.abs_diff(self.applied_bitrate_bps);
            let bps_pct_floor = ((u64::from(self.applied_bitrate_bps.max(1)) * 6) / 100) as u32;
            let changed_bps = bps_diff >= bps_pct_floor.max(50_000);
            let crossing_idle_moving = (self.fps <= 10) != (self.applied_fps <= 10);
            let changed_fps = crossing_idle_moving || self.fps.abs_diff(self.applied_fps) >= 5;
            let changed_qp = self.qp_bounds != self.applied_qp_bounds;
            if !force_reset_with_idr && !changed_bps && !changed_fps && !changed_qp {
                return Ok(());
            }

            let target_bps = if force_reset_with_idr || changed_bps {
                self.bitrate_bps
            } else {
                self.applied_bitrate_bps
            };
            let target_fps = if force_reset_with_idr || changed_fps {
                self.fps
            } else {
                self.applied_fps
            };
            let req_key = NvEncReconfigKey {
                bitrate_bps: target_bps,
                fps: target_fps,
                qp_bounds: self.qp_bounds,
            };
            if force_reset_with_idr {
                self.last_rejected_reconfig = None;
            } else if self.last_rejected_reconfig == Some(req_key) {
                return Ok(());
            }

            let reconfig_fn = self
                .rt
                .fn_list
                .nv_enc_reconfigure_encoder
                .ok_or_else(|| "missing nvEncReconfigureEncoder".to_owned())?;
            let major_bps_shift = super::super::ffmpeg_cli::linux_bitrate_changed_significantly(
                self.applied_bitrate_bps,
                target_bps,
            );

            Self::apply_rc_and_codec_params(
                self.profile,
                self.is_hevc,
                target_fps,
                target_bps,
                self.qp_bounds,
                self.enhanced_rc,
                &mut self.encode_config,
            );
            self.init_params.encode_width = self.width;
            self.init_params.encode_height = self.height;
            self.init_params.dar_width = self.width;
            self.init_params.dar_height = self.height;
            self.init_params.frame_rate_num = target_fps;
            self.init_params.frame_rate_den = 1;
            self.init_params.encode_config = &raw mut *self.encode_config;

            let _ctx_guard = CudaCtxGuard::push(self.rt)?;
            let mut flags = if force_reset_with_idr {
                NV_ENC_RECONFIG_FLAG_RESET_ENCODER | NV_ENC_RECONFIG_FLAG_FORCE_IDR
            } else {
                0
            };
            let mut reconfig = NvEncReconfigureParams {
                version: self.profile.reconfig_params_ver(),
                re_init_encode_params: *self.init_params,
                flags,
                ..Default::default()
            };
            // SAFETY: `reconfig` contains valid `init_params` pointing to pinned `self.encode_config`.
            let mut st = unsafe { reconfig_fn(self.encoder, &mut reconfig) };
            let mut actual_fps = target_fps;
            if st != NV_ENC_SUCCESS
                && flags == 0
                && target_fps != self.applied_fps
                && (changed_bps || changed_qp)
            {
                // Some NVIDIA drivers reject live `frameRateNum` updates without reset; apply
                // bitrate/QP seamlessly while keeping the already-initialized frame rate.
                Self::apply_rc_and_codec_params(
                    self.profile,
                    self.is_hevc,
                    self.applied_fps,
                    target_bps,
                    self.qp_bounds,
                    self.enhanced_rc,
                    &mut self.encode_config,
                );
                self.init_params.frame_rate_num = self.applied_fps;
                self.init_params.encode_config = &raw mut *self.encode_config;
                reconfig.re_init_encode_params = *self.init_params;
                // SAFETY: Same valid `reconfig` struct with previous `frame_rate_num`.
                st = unsafe { reconfig_fn(self.encoder, &mut reconfig) };
                if st == NV_ENC_SUCCESS {
                    actual_fps = self.applied_fps;
                }
            }
            if st != NV_ENC_SUCCESS && flags == 0 {
                if major_bps_shift && !self.supports_dyn_bitrate_change {
                    flags = NV_ENC_RECONFIG_FLAG_RESET_ENCODER | NV_ENC_RECONFIG_FLAG_FORCE_IDR;
                    reconfig.flags = flags;
                    // SAFETY: Same valid `reconfig` struct for major bitrate shift on legacy driver.
                    st = unsafe { reconfig_fn(self.encoder, &mut reconfig) };
                } else {
                    // Minor FPS/bitrate/QP tweak rejected seamlessly: restore cached params and
                    // memoize this rejected tuple so we do not re-issue failing driver ioctls per frame.
                    Self::apply_rc_and_codec_params(
                        self.profile,
                        self.is_hevc,
                        self.applied_fps,
                        self.applied_bitrate_bps,
                        self.applied_qp_bounds,
                        self.enhanced_rc,
                        &mut self.encode_config,
                    );
                    self.init_params.frame_rate_num = self.applied_fps;
                    self.init_params.encode_config = &raw mut *self.encode_config;
                    self.last_rejected_reconfig = Some(req_key);
                    return Ok(());
                }
            }
            if st != NV_ENC_SUCCESS {
                let err_tail = nvenc_last_error(&self.fn_list, self.encoder);
                return Err(format!(
                    "nvEncReconfigureEncoder failed: {} ({st}) {err_tail}",
                    nvenc_status_name(st)
                ));
            }
            self.last_rejected_reconfig = None;
            self.applied_bitrate_bps = target_bps;
            self.applied_fps = actual_fps;
            self.applied_qp_bounds = self.qp_bounds;
            Ok(())
        }
    }

    impl LinuxVideoEncoderBackend for NvEncEncoder {
        fn backend_kind(&self) -> LinuxBackendKind {
            LinuxBackendKind::InProcessNvenc
        }

        fn is_hevc(&self) -> bool {
            self.is_hevc
        }

        fn is_hardware_accelerated(&self) -> bool {
            true
        }

        fn supports_zero_restart_reconfig(&self) -> bool {
            true
        }

        fn acquire_nv12_write_slot(&mut self, w: u32, h: u32) -> Option<&mut [u8]> {
            let even_w = (w & !1).clamp(16, 4096);
            let even_h = (h & !1).clamp(16, 4096);
            if (even_w != self.width || even_h != self.height)
                && self.reconfigure_dimensions(even_w, even_h).is_err()
            {
                return None;
            }
            let expected = (self.width as usize) * (self.height as usize) * 3 / 2;
            if self.host_staging.len() == expected {
                Some(self.host_staging.as_mut_slice())
            } else {
                None
            }
        }

        fn encode_nv12_slot(
            &mut self,
            nv12: Option<&[u8]>,
            w: u32,
            h: u32,
            force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            let even_w = (w & !1).clamp(16, 4096);
            let even_h = (h & !1).clamp(16, 4096);
            if even_w != self.width || even_h != self.height {
                self.reconfigure_dimensions(even_w, even_h)?;
            }
            self.apply_live_reconfigure(false)?;
            let expected = (self.width as usize) * (self.height as usize) * 3 / 2;
            let src_slice = match nv12 {
                Some(buf) => {
                    if buf.len() < expected {
                        return Err("NV12 input buffer shorter than expected dimensions".into());
                    }
                    &buf[..expected]
                }
                None => {
                    if self.host_staging.len() != expected {
                        return Err("NV12 staging buffer size mismatch".into());
                    }
                    self.host_staging.as_slice()
                }
            };

            let _ctx_guard = CudaCtxGuard::push(self.rt)?;

            let copy_desc = CudaMemcpy2D {
                src_x_in_bytes: 0,
                src_y: 0,
                src_memory_type: CU_MEMORYTYPE_HOST,
                src_host: src_slice.as_ptr().cast::<c_void>(),
                src_pitch: self.width as usize,
                dst_x_in_bytes: 0,
                dst_y: 0,
                dst_memory_type: CU_MEMORYTYPE_DEVICE,
                dst_device: self.cu_device_ptr,
                dst_pitch: self.cu_device_pitch,
                width_in_bytes: self.width as usize,
                height: (self.height as usize) + (self.height as usize) / 2,
                ..Default::default()
            };
            // SAFETY: `src_slice` has `expected` bytes and `cu_device_ptr` was pitched for the same rows.
            let cpy_rc = unsafe { (self.rt.cuda.cu_memcpy_2d_async)(&copy_desc, self.cu_stream) };
            if cpy_rc != CUDA_SUCCESS {
                return Err(format!("cuMemcpy2DAsync failed with CUDA error {cpy_rc}"));
            }
            if !self.io_stream_bound {
                // SAFETY: Ensure host->device copy completes before NVENC consumes the device surface.
                let sync_rc = unsafe { (self.rt.cuda.cu_stream_synchronize)(self.cu_stream) };
                if sync_rc != CUDA_SUCCESS {
                    return Err(format!(
                        "cuStreamSynchronize failed with CUDA error {sync_rc}"
                    ));
                }
            }

            let map_fn = self
                .fn_list
                .nv_enc_map_input_resource
                .ok_or_else(|| "missing nvEncMapInputResource".to_owned())?;
            let mut map_res = NvEncMapInputResource {
                version: self.profile.map_input_resource_ver(),
                registered_resource: self.registered_resource,
                ..Default::default()
            };
            // SAFETY: `self.registered_resource` is a valid registered CUDA device pointer resource.
            let map_st = unsafe { map_fn(self.encoder, &mut map_res) };
            if map_st != NV_ENC_SUCCESS || map_res.mapped_resource.is_null() {
                let err_tail = nvenc_last_error(&self.fn_list, self.encoder);
                return Err(format!(
                    "nvEncMapInputResource failed: {} ({map_st}) {err_tail}",
                    nvenc_status_name(map_st)
                ));
            }
            let _map_guard = MappedInputGuard {
                fn_list: &self.fn_list,
                encoder: self.encoder,
                mapped: map_res.mapped_resource,
            };

            let encode_fn = self
                .fn_list
                .nv_enc_encode_picture
                .ok_or_else(|| "missing nvEncEncodePicture".to_owned())?;
            let is_idr_req = force_keyframe || self.frame_idx == 0;
            let mut pic_params = NvEncPicParams {
                version: self.profile.pic_params_ver(),
                input_width: self.width,
                input_height: self.height,
                input_pitch: self.cu_device_pitch as u32,
                encode_pic_flags: if is_idr_req {
                    NV_ENC_PIC_FLAG_FORCEIDR | NV_ENC_PIC_FLAG_OUTPUT_SPSPPS
                } else {
                    0
                },
                frame_idx: self.frame_idx,
                input_time_stamp: u64::from(self.frame_idx),
                input_duration: 1,
                input_buffer: map_res.mapped_resource,
                output_bitstream: self.bitstream_buffer,
                buffer_fmt: if map_res.mapped_buffer_fmt != 0 {
                    map_res.mapped_buffer_fmt
                } else {
                    NV_ENC_BUFFER_FORMAT_NV12
                },
                picture_struct: NV_ENC_PIC_STRUCT_FRAME,
                ..Default::default()
            };
            // SAFETY: Input surface is mapped and output bitstream buffer is allocated.
            let enc_st = unsafe { encode_fn(self.encoder, &mut pic_params) };
            if enc_st == NV_ENC_ERR_NEED_MORE_INPUT {
                return Ok((Vec::new(), false, self.width, self.height));
            }
            if enc_st != NV_ENC_SUCCESS {
                let err_tail = nvenc_last_error(&self.fn_list, self.encoder);
                return Err(format!(
                    "nvEncEncodePicture failed: {} ({enc_st}) {err_tail}",
                    nvenc_status_name(enc_st)
                ));
            }
            self.frame_idx = self.frame_idx.wrapping_add(1);

            let lock_fn = self
                .fn_list
                .nv_enc_lock_bitstream
                .ok_or_else(|| "missing nvEncLockBitstream".to_owned())?;
            let mut lock_bs = NvEncLockBitstream {
                version: self.profile.lock_bitstream_ver(),
                output_bitstream: self.bitstream_buffer,
                ..Default::default()
            };
            // SAFETY: `self.bitstream_buffer` holds the synchronously encoded frame output.
            let lock_st = unsafe { lock_fn(self.encoder, &mut lock_bs) };
            if lock_st != NV_ENC_SUCCESS {
                let err_tail = nvenc_last_error(&self.fn_list, self.encoder);
                return Err(format!(
                    "nvEncLockBitstream failed: {} ({lock_st}) {err_tail}",
                    nvenc_status_name(lock_st)
                ));
            }
            let _lock_guard = LockedBitstreamGuard {
                fn_list: &self.fn_list,
                encoder: self.encoder,
                bitstream_buf: self.bitstream_buffer,
                locked: true,
            };

            let out_bytes = if lock_bs.bitstream_size_in_bytes > 0
                && !lock_bs.bitstream_buffer_ptr.is_null()
            {
                // SAFETY: NVENC guarantees `bitstream_buffer_ptr` is valid for `bitstream_size_in_bytes` until unlock.
                unsafe {
                    std::slice::from_raw_parts(
                        lock_bs.bitstream_buffer_ptr.cast::<u8>(),
                        lock_bs.bitstream_size_in_bytes as usize,
                    )
                }
                .to_vec()
            } else {
                Vec::new()
            };
            let is_key = matches!(lock_bs.picture_type, NV_ENC_PIC_TYPE_IDR | NV_ENC_PIC_TYPE_I);
            Ok((out_bytes, is_key, self.width, self.height))
        }

        fn set_bitrate_live(&mut self, bitrate_bps: u32) -> Result<(), String> {
            self.bitrate_bps = bitrate_bps.clamp(150_000, 100_000_000);
            Ok(())
        }

        fn set_fps_live(&mut self, fps: u32) -> Result<(), String> {
            self.fps = fps.clamp(5, 144);
            Ok(())
        }

        fn set_qp_bounds_live(&mut self, qp_min: u8, qp_max: u8) -> Result<(), String> {
            self.qp_bounds = Some((qp_min, qp_max));
            Ok(())
        }

        fn reconfigure_dimensions(&mut self, width: u32, height: u32) -> Result<(), String> {
            let even_w = (width & !1).clamp(16, 4096);
            let even_h = (height & !1).clamp(16, 4096);
            if even_w == self.width && even_h == self.height {
                return Ok(());
            }

            if even_w <= self.max_encode_w
                && even_h <= self.max_encode_h
                && self.supports_dyn_res_change
            {
                let io_reallocated = {
                    let _ctx_guard = CudaCtxGuard::push(self.rt)?;
                    self.release_io_resources();
                    self.width = even_w;
                    self.height = even_h;
                    self.allocate_io_resources(even_w, even_h).is_ok()
                };
                if io_reallocated && self.apply_live_reconfigure(true).is_ok() {
                    return Ok(());
                }
            }

            // Fallback: clean in-process session recreation (still zero child processes).
            let params = LinuxEncodeParams {
                width: even_w,
                height: even_h,
                fps: self.fps,
                bitrate_bps: self.bitrate_bps,
                qp_bounds: self.qp_bounds,
                prefer_hevc: self.is_hevc,
                target_codec: if self.is_hevc {
                    kuku_proto::VideoFrameCodec::HevcAnnexB
                } else {
                    kuku_proto::VideoFrameCodec::H264AnnexB
                },
                stream_tag: self.stream_tag,
                high_compression: self.enhanced_rc,
            };
            let rebuilt = Self::new_with_runtime(self.rt, &params)
                .map_err(|e| e.message().to_owned())?;
            *self = rebuilt;
            Ok(())
        }
    }
}

#[cfg(any(all(target_os = "linux", not(target_env = "musl")), test))]
pub(crate) fn nvenc_session_profiles(preferred: NvencApiProfile) -> &'static [NvencApiProfile] {
    match preferred {
        NvencApiProfile::V12_0 => &[NvencApiProfile::V12_0, NvencApiProfile::V11_1],
        NvencApiProfile::V11_1 => &[NvencApiProfile::V11_1],
    }
}

#[cfg(test)]
mod tests {
    use super::super::nvenc_abi::{
        NV_ENC_BUFFER_FORMAT_UNDEFINED, NV_ENC_CODEC_H264_GUID, NV_ENC_PRESET_P1_GUID,
        NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY, NvEncInitializeParams, NvEncPresetConfig,
        NvencApiProfile,
    };
    use super::{apply_rc_and_codec_params, nvenc_session_profiles};

    #[test]
    fn nvenc_session_profiles_falls_back_from_v12_0_to_v11_1() {
        assert_eq!(
            nvenc_session_profiles(NvencApiProfile::V12_0),
            &[NvencApiProfile::V12_0, NvencApiProfile::V11_1]
        );
        assert_eq!(
            nvenc_session_profiles(NvencApiProfile::V11_1),
            &[NvencApiProfile::V11_1]
        );
    }

    #[test]
    fn nvenc_preset_init_and_rc_builder_populate_expected_driver_fields() {
        for profile in [NvencApiProfile::V11_1, NvencApiProfile::V12_0] {
            let mut preset_cfg = NvEncPresetConfig::new_for_profile(profile);
            assert_eq!(preset_cfg.version, profile.preset_config_ver());
            assert_eq!(preset_cfg.preset_cfg.version, profile.config_ver());

            apply_rc_and_codec_params(
                profile,
                false,
                60,
                8_000_000,
                Some((14, 42)),
                &mut preset_cfg.preset_cfg,
            );
            assert_eq!(preset_cfg.preset_cfg.version, profile.config_ver());
            assert_eq!(preset_cfg.preset_cfg.rc_params.version, profile.rc_params_ver());
            assert_eq!(preset_cfg.preset_cfg.rc_params.average_bit_rate, 8_000_000);
            assert_eq!(preset_cfg.preset_cfg.rc_params.min_qp.qp_inter_p, 14);
            assert_eq!(preset_cfg.preset_cfg.rc_params.max_qp.qp_inter_p, 42);
            assert_eq!(preset_cfg.preset_cfg.gop_length, 3600);

            let init_params = NvEncInitializeParams::new_cuda(
                profile,
                NV_ENC_CODEC_H264_GUID,
                NV_ENC_PRESET_P1_GUID,
                NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
                1920,
                1080,
                60,
                2560,
                1440,
                &raw mut preset_cfg.preset_cfg,
            );
            assert_eq!(init_params.version, profile.init_params_ver());
            assert_eq!(init_params.preset_guid, NV_ENC_PRESET_P1_GUID);
            assert_eq!(init_params.tuning_info, NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY);
            assert_eq!(init_params.buffer_format, NV_ENC_BUFFER_FORMAT_UNDEFINED);
            assert_eq!(init_params.encode_config, &raw mut preset_cfg.preset_cfg);
        }
    }
}
