//! Windows Tier-1 In-Process `dlopen` Direct3D 11 NVIDIA NVENC Encoder (`docs/37` W1).
//!
//! Dynamically loads the system `nvEncodeAPI64.dll` at runtime (zero C/SDK build dependencies,
//! zero current-directory DLL hijack risk via `LOAD_LIBRARY_SEARCH_SYSTEM32` with Win7
//! `GetSystemDirectoryW` fallback, and zero missing-DLL dialogs via `SetThreadErrorMode`).
//!
//! Uses `NV_ENC_DEVICE_TYPE_DIRECTX` + `NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX` with a 2-slot
//! `ID3D11Texture2D` NV12 staging/default ring so WDDM GeForce / Quadro / Tesla P4 / VDD GPUs
//! encode H.264/HEVC natively even when Media Foundation NVIDIA MFTs are absent.

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::io::{Read, Write};
use std::mem::ManuallyDrop;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::ptr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use kuku_proto::VideoFrameCodec;
use windows::core::{Interface, PCSTR, PCWSTR, w};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_CPU_ACCESS_WRITE, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_MAP_WRITE, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT, D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV,
    D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoDevice, ID3D11VideoProcessor,
    ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
    ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode,
    SetThreadErrorMode, THREAD_ERROR_MODE,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW, LoadLibraryW,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;

use crate::nvenc_abi::{
    FnNvEncCreateBitstreamBuffer, FnNvEncDestroyBitstreamBuffer, FnNvEncDestroyEncoder,
    FnNvEncEncodePicture, FnNvEncGetEncodeCaps, FnNvEncGetEncodeGuidCount, FnNvEncGetEncodeGuids,
    FnNvEncGetEncodePresetConfig, FnNvEncGetEncodePresetConfigEx, FnNvEncGetLastErrorString,
    FnNvEncInitializeEncoder, FnNvEncLockBitstream, FnNvEncMapInputResource,
    FnNvEncOpenEncodeSessionEx, FnNvEncReconfigureEncoder, FnNvEncRegisterResource,
    FnNvEncUnlockBitstream, FnNvEncUnmapInputResource, FnNvEncUnregisterResource,
    FnNvEncodeApiCreateInstance, FnNvEncodeApiGetMaxSupportedVersion, Guid,
    NV_ENC_BUFFER_FORMAT_NV12, NV_ENC_CAPS_HEIGHT_MAX, NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE, NV_ENC_CAPS_SUPPORT_DYN_RES_CHANGE,
    NV_ENC_CAPS_WIDTH_MAX, NV_ENC_CODEC_AV1_GUID, NV_ENC_CODEC_H264_GUID,
    NV_ENC_CODEC_HEVC_GUID, NV_ENC_DEVICE_TYPE_DIRECTX, NV_ENC_ERR_INVALID_PARAM,
    NV_ENC_ERR_NEED_MORE_INPUT, NV_ENC_ERR_UNSUPPORTED_PARAM, NV_ENC_INPUT_IMAGE,
    NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX, NV_ENC_PIC_FLAG_FORCEIDR, NV_ENC_PIC_FLAG_OUTPUT_SPSPPS,
    NV_ENC_PIC_STRUCT_FRAME, NV_ENC_PIC_TYPE_I, NV_ENC_PIC_TYPE_IDR,
    NV_ENC_PRESET_LOW_LATENCY_HP_GUID, NV_ENC_PRESET_P1_GUID, NV_ENC_SUCCESS,
    NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY, NV_ENC_TUNING_INFO_UNDEFINED, NvEncCapsParam,
    NvEncConfig, NvEncCreateBitstreamBuffer, NvEncInitializeParams, NvEncLockBitstream,
    NvEncMapInputResource, NvEncOpenEncodeSessionExParams, NvEncPicParams, NvEncPresetConfig,
    NvEncReconfigureParams, NvEncRegisterResource, NvEncStatus, NvEncodeApiFunctionList,
    NvencApiProfile, apply_nvenc_rc_and_codec_params_with_h264_level, is_session_limit_error,
    nvenc_effective_pinned_h264_level, nvenc_pinned_h264_level, nvenc_reconfig_flags,
    nvenc_status_name, select_nvenc_realtime_preset_for_effort,
};

/// Synthetic `NvEncStatus` returned by `nvenc_seh.c` when `nvEncodeAPI64.dll` raises a native
/// Windows Structured Exception (e.g. `0xC0000005` access violation) inside `__try / __except`.
pub(crate) const NV_ENC_ERR_SEH_CRASH: NvEncStatus = 0x7FFF_0001;

mod raw_seh {
    use super::*;

    #[cfg(target_env = "msvc")]
    unsafe extern "C" {
        pub(super) fn kuku_nvenc_seh_open_session_ex(
            f: FnNvEncOpenEncodeSessionEx,
            params: *mut NvEncOpenEncodeSessionExParams,
            out_encoder: *mut *mut c_void,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_init_encoder(
            f: FnNvEncInitializeEncoder,
            encoder: *mut c_void,
            params: *mut NvEncInitializeParams,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_create_bitstream(
            f: FnNvEncCreateBitstreamBuffer,
            encoder: *mut c_void,
            params: *mut NvEncCreateBitstreamBuffer,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_destroy_bitstream(
            f: FnNvEncDestroyBitstreamBuffer,
            encoder: *mut c_void,
            bitstream_buf: *mut c_void,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_reconfigure(
            f: FnNvEncReconfigureEncoder,
            encoder: *mut c_void,
            params: *mut NvEncReconfigureParams,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_register_resource(
            f: FnNvEncRegisterResource,
            encoder: *mut c_void,
            params: *mut NvEncRegisterResource,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_unregister_resource(
            f: FnNvEncUnregisterResource,
            encoder: *mut c_void,
            registered_resource: *mut c_void,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_map_input(
            f: FnNvEncMapInputResource,
            encoder: *mut c_void,
            params: *mut NvEncMapInputResource,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_unmap_input(
            f: FnNvEncUnmapInputResource,
            encoder: *mut c_void,
            mapped_resource: *mut c_void,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_encode_picture(
            f: FnNvEncEncodePicture,
            encoder: *mut c_void,
            pic_params: *mut NvEncPicParams,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_lock_bitstream(
            f: FnNvEncLockBitstream,
            encoder: *mut c_void,
            lock_params: *mut NvEncLockBitstream,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_unlock_bitstream(
            f: FnNvEncUnlockBitstream,
            encoder: *mut c_void,
            bitstream_buf: *mut c_void,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_destroy_encoder(
            f: FnNvEncDestroyEncoder,
            encoder: *mut c_void,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_get_max_supported_version(
            f: FnNvEncodeApiGetMaxSupportedVersion,
            out_version: *mut u32,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_create_instance(
            f: FnNvEncodeApiCreateInstance,
            fn_list: *mut NvEncodeApiFunctionList,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_get_last_error_string(
            f: FnNvEncGetLastErrorString,
            encoder: *mut c_void,
            out_buf: *mut c_char,
            out_buf_cap: usize,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_get_encode_guid_count(
            f: FnNvEncGetEncodeGuidCount,
            encoder: *mut c_void,
            out_count: *mut u32,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_get_encode_guids(
            f: FnNvEncGetEncodeGuids,
            encoder: *mut c_void,
            guids: *mut Guid,
            guid_array_size: u32,
            out_guid_count: *mut u32,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_get_encode_caps(
            f: FnNvEncGetEncodeCaps,
            encoder: *mut c_void,
            codec_guid: *const Guid,
            caps_param: *mut NvEncCapsParam,
            out_caps_val: *mut c_int,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_get_encode_preset_config(
            f: FnNvEncGetEncodePresetConfig,
            encoder: *mut c_void,
            codec_guid: *const Guid,
            preset_guid: *const Guid,
            preset_cfg: *mut NvEncPresetConfig,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
        pub(super) fn kuku_nvenc_seh_get_encode_preset_config_ex(
            f: FnNvEncGetEncodePresetConfigEx,
            encoder: *mut c_void,
            codec_guid: *const Guid,
            preset_guid: *const Guid,
            tuning_info: u32,
            preset_cfg: *mut NvEncPresetConfig,
            out_exc_code: *mut u32,
        ) -> NvEncStatus;
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_open_session_ex(
        f: FnNvEncOpenEncodeSessionEx,
        params: *mut NvEncOpenEncodeSessionExParams,
        out_encoder: *mut *mut c_void,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(params, out_encoder)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_init_encoder(
        f: FnNvEncInitializeEncoder,
        encoder: *mut c_void,
        params: *mut NvEncInitializeParams,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(encoder, params)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_create_bitstream(
        f: FnNvEncCreateBitstreamBuffer,
        encoder: *mut c_void,
        params: *mut NvEncCreateBitstreamBuffer,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(encoder, params)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_destroy_bitstream(
        f: FnNvEncDestroyBitstreamBuffer,
        encoder: *mut c_void,
        bitstream_buf: *mut c_void,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(encoder, bitstream_buf)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_reconfigure(
        f: FnNvEncReconfigureEncoder,
        encoder: *mut c_void,
        params: *mut NvEncReconfigureParams,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(encoder, params)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_register_resource(
        f: FnNvEncRegisterResource,
        encoder: *mut c_void,
        params: *mut NvEncRegisterResource,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(encoder, params)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_unregister_resource(
        f: FnNvEncUnregisterResource,
        encoder: *mut c_void,
        registered_resource: *mut c_void,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(encoder, registered_resource)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_map_input(
        f: FnNvEncMapInputResource,
        encoder: *mut c_void,
        params: *mut NvEncMapInputResource,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(encoder, params)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_unmap_input(
        f: FnNvEncUnmapInputResource,
        encoder: *mut c_void,
        mapped_resource: *mut c_void,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(encoder, mapped_resource)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_encode_picture(
        f: FnNvEncEncodePicture,
        encoder: *mut c_void,
        pic_params: *mut NvEncPicParams,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(encoder, pic_params)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_lock_bitstream(
        f: FnNvEncLockBitstream,
        encoder: *mut c_void,
        lock_params: *mut NvEncLockBitstream,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(encoder, lock_params)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_unlock_bitstream(
        f: FnNvEncUnlockBitstream,
        encoder: *mut c_void,
        bitstream_buf: *mut c_void,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(encoder, bitstream_buf)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_destroy_encoder(
        f: FnNvEncDestroyEncoder,
        encoder: *mut c_void,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(encoder)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_get_max_supported_version(
        f: FnNvEncodeApiGetMaxSupportedVersion,
        out_version: *mut u32,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(out_version)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_create_instance(
        f: FnNvEncodeApiCreateInstance,
        fn_list: *mut NvEncodeApiFunctionList,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(fn_list)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_get_last_error_string(
        f: FnNvEncGetLastErrorString,
        encoder: *mut c_void,
        out_buf: *mut c_char,
        out_buf_cap: usize,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        if !out_buf.is_null() && out_buf_cap > 0 {
            *out_buf = 0;
        }
        let s = f(encoder);
        if !s.is_null() && !out_buf.is_null() && out_buf_cap > 1 {
            let bytes = CStr::from_ptr(s).to_bytes();
            let n = bytes.len().min(out_buf_cap - 1);
            ptr::copy_nonoverlapping(bytes.as_ptr().cast::<c_char>(), out_buf, n);
            *out_buf.add(n) = 0;
        }
        NV_ENC_SUCCESS
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_get_encode_guid_count(
        f: FnNvEncGetEncodeGuidCount,
        encoder: *mut c_void,
        out_count: *mut u32,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(encoder, out_count)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_get_encode_guids(
        f: FnNvEncGetEncodeGuids,
        encoder: *mut c_void,
        guids: *mut Guid,
        guid_array_size: u32,
        out_guid_count: *mut u32,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(encoder, guids, guid_array_size, out_guid_count)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_get_encode_caps(
        f: FnNvEncGetEncodeCaps,
        encoder: *mut c_void,
        codec_guid: *const Guid,
        caps_param: *mut NvEncCapsParam,
        out_caps_val: *mut c_int,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(encoder, *codec_guid, caps_param, out_caps_val)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_get_encode_preset_config(
        f: FnNvEncGetEncodePresetConfig,
        encoder: *mut c_void,
        codec_guid: *const Guid,
        preset_guid: *const Guid,
        preset_cfg: *mut NvEncPresetConfig,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(encoder, *codec_guid, *preset_guid, preset_cfg)
    }

    #[cfg(not(target_env = "msvc"))]
    #[allow(unsafe_op_in_unsafe_fn)]
    pub(super) unsafe fn kuku_nvenc_seh_get_encode_preset_config_ex(
        f: FnNvEncGetEncodePresetConfigEx,
        encoder: *mut c_void,
        codec_guid: *const Guid,
        preset_guid: *const Guid,
        tuning_info: u32,
        preset_cfg: *mut NvEncPresetConfig,
        out_exc_code: *mut u32,
    ) -> NvEncStatus {
        if !out_exc_code.is_null() {
            *out_exc_code = 0;
        }
        f(encoder, *codec_guid, *preset_guid, tuning_info, preset_cfg)
    }
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_open_session_ex(
    f: FnNvEncOpenEncodeSessionEx,
    params: *mut NvEncOpenEncodeSessionExParams,
    out_encoder: *mut *mut c_void,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_open_session_ex(f, params, out_encoder, out_exc_code)
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_init_encoder(
    f: FnNvEncInitializeEncoder,
    encoder: *mut c_void,
    params: *mut NvEncInitializeParams,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_init_encoder(f, encoder, params, out_exc_code)
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_create_bitstream(
    f: FnNvEncCreateBitstreamBuffer,
    encoder: *mut c_void,
    params: *mut NvEncCreateBitstreamBuffer,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_create_bitstream(f, encoder, params, out_exc_code)
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_destroy_bitstream(
    f: FnNvEncDestroyBitstreamBuffer,
    encoder: *mut c_void,
    bitstream_buf: *mut c_void,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_destroy_bitstream(f, encoder, bitstream_buf, out_exc_code)
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_reconfigure(
    f: FnNvEncReconfigureEncoder,
    encoder: *mut c_void,
    params: *mut NvEncReconfigureParams,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_reconfigure(f, encoder, params, out_exc_code)
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_register_resource(
    f: FnNvEncRegisterResource,
    encoder: *mut c_void,
    params: *mut NvEncRegisterResource,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_register_resource(f, encoder, params, out_exc_code)
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_unregister_resource(
    f: FnNvEncUnregisterResource,
    encoder: *mut c_void,
    registered_resource: *mut c_void,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_unregister_resource(f, encoder, registered_resource, out_exc_code)
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_map_input(
    f: FnNvEncMapInputResource,
    encoder: *mut c_void,
    params: *mut NvEncMapInputResource,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_map_input(f, encoder, params, out_exc_code)
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_unmap_input(
    f: FnNvEncUnmapInputResource,
    encoder: *mut c_void,
    mapped_resource: *mut c_void,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_unmap_input(f, encoder, mapped_resource, out_exc_code)
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_encode_picture(
    f: FnNvEncEncodePicture,
    encoder: *mut c_void,
    pic_params: *mut NvEncPicParams,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_encode_picture(f, encoder, pic_params, out_exc_code)
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_lock_bitstream(
    f: FnNvEncLockBitstream,
    encoder: *mut c_void,
    lock_params: *mut NvEncLockBitstream,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_lock_bitstream(f, encoder, lock_params, out_exc_code)
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_unlock_bitstream(
    f: FnNvEncUnlockBitstream,
    encoder: *mut c_void,
    bitstream_buf: *mut c_void,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_unlock_bitstream(f, encoder, bitstream_buf, out_exc_code)
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_destroy_encoder(
    f: FnNvEncDestroyEncoder,
    encoder: *mut c_void,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_destroy_encoder(f, encoder, out_exc_code)
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_get_max_supported_version(
    f: FnNvEncodeApiGetMaxSupportedVersion,
    out_version: *mut u32,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_get_max_supported_version(f, out_version, out_exc_code)
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_create_instance(
    f: FnNvEncodeApiCreateInstance,
    fn_list: *mut NvEncodeApiFunctionList,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_create_instance(f, fn_list, out_exc_code)
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_get_last_error_string(
    f: FnNvEncGetLastErrorString,
    encoder: *mut c_void,
    out_buf: *mut c_char,
    out_buf_cap: usize,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_get_last_error_string(f, encoder, out_buf, out_buf_cap, out_exc_code)
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_get_encode_guid_count(
    f: FnNvEncGetEncodeGuidCount,
    encoder: *mut c_void,
    out_count: *mut u32,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_get_encode_guid_count(f, encoder, out_count, out_exc_code)
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_get_encode_guids(
    f: FnNvEncGetEncodeGuids,
    encoder: *mut c_void,
    guids: *mut Guid,
    guid_array_size: u32,
    out_guid_count: *mut u32,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_get_encode_guids(
        f,
        encoder,
        guids,
        guid_array_size,
        out_guid_count,
        out_exc_code,
    )
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_get_encode_caps(
    f: FnNvEncGetEncodeCaps,
    encoder: *mut c_void,
    codec_guid: *const Guid,
    caps_param: *mut NvEncCapsParam,
    out_caps_val: *mut c_int,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_get_encode_caps(
        f,
        encoder,
        codec_guid,
        caps_param,
        out_caps_val,
        out_exc_code,
    )
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_get_encode_preset_config(
    f: FnNvEncGetEncodePresetConfig,
    encoder: *mut c_void,
    codec_guid: *const Guid,
    preset_guid: *const Guid,
    preset_cfg: *mut NvEncPresetConfig,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_get_encode_preset_config(
        f,
        encoder,
        codec_guid,
        preset_guid,
        preset_cfg,
        out_exc_code,
    )
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn kuku_nvenc_seh_get_encode_preset_config_ex(
    f: FnNvEncGetEncodePresetConfigEx,
    encoder: *mut c_void,
    codec_guid: *const Guid,
    preset_guid: *const Guid,
    tuning_info: u32,
    preset_cfg: *mut NvEncPresetConfig,
    out_exc_code: *mut u32,
) -> NvEncStatus {
    let _veh = kuku_proto::enter_win_seh_suppression();
    raw_seh::kuku_nvenc_seh_get_encode_preset_config_ex(
        f,
        encoder,
        codec_guid,
        preset_guid,
        tuning_info,
        preset_cfg,
        out_exc_code,
    )
}

fn record_nvenc_seh_crash_and_trip_breaker(
    op: &str,
    exc_code: u32,
    adapter_luid: u64,
    adapter_key: Option<&str>,
    adapter_name: &str,
) -> String {
    evict_shared_d3d11_device_for_luid(adapter_luid);
    let msg = format!(
        "nvEncodeAPI64.dll SEH exception 0x{exc_code:08X} intercepted during {op} on adapter \"{adapter_name}\" (luid=0x{adapter_luid:x} key={}); evicting shared D3D11 device and tripping NVENC crash breaker",
        adapter_key.unwrap_or("*")
    );
    kuku_proto::record_diag(kuku_proto::DiagLevel::Error, "video.encoder", &msg);
    super::trip_nvenc_crash_breaker(adapter_key, Some(exc_code), &msg);
    msg
}

use super::dxgi_adapters::{enumerate_hardware_adapters, find_dxgi_adapter_by_luid};
use super::{
    HostVideoEncoderBackendPref, VENDOR_ID_NVIDIA, WinAdapterCandidate,
    active_win_encoder_preference,
};

const NVENC_RING_SLOTS: usize = 2;
const NVENC_PROBE_CHILD_ENV: &str = "KUKU_IN_NVENC_PROBE";
const NVENC_PROBE_TIMEOUT: Duration = Duration::from_millis(3500);
const WIN_CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct ProbeComMtaGuard {
    active: bool,
}

impl ProbeComMtaGuard {
    fn enter() -> Self {
        let active = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
        Self { active }
    }
}

impl Drop for ProbeComMtaGuard {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum NvencInitError {
    Permanent(String),
    SessionLimit(String),
}

struct ThreadErrorModeGuard {
    prev: THREAD_ERROR_MODE,
    active: bool,
}

impl ThreadErrorModeGuard {
    fn suppress_dll_dialogs() -> Self {
        let mut prev = THREAD_ERROR_MODE(0);
        let active = unsafe {
            SetThreadErrorMode(
                SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX,
                Some(&mut prev),
            )
            .is_ok()
        };
        Self { prev, active }
    }
}

impl Drop for ThreadErrorModeGuard {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                let _ = SetThreadErrorMode(self.prev, None);
            }
        }
    }
}

struct WinNvencModule {
    _module: HMODULE,
    create_instance: FnNvEncodeApiCreateInstance,
    max_ver_raw: u32,
    preferred_profile: NvencApiProfile,
}

// SAFETY: `_module` is kept loaded for process lifetime (`OnceLock`) and `create_instance` is an
// immutable exported DLL entry point serialized by `nvenc_loader_lock()`.
unsafe impl Send for WinNvencModule {}
// SAFETY: Same as `Send`.
unsafe impl Sync for WinNvencModule {}

#[derive(Clone, Copy)]
struct WinNvencLibrary {
    profile: NvencApiProfile,
    fn_list: NvEncodeApiFunctionList,
}

// SAFETY: `fn_list` holds immutable driver function pointers from the process-lifetime DLL.
unsafe impl Send for WinNvencLibrary {}
// SAFETY: Same as `Send`.
unsafe impl Sync for WinNvencLibrary {}

fn nvenc_loader_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn load_system_nvenc_module() -> Result<HMODULE, String> {
    let _err_guard = ThreadErrorModeGuard::suppress_dll_dialogs();
    #[cfg(target_pointer_width = "64")]
    let dll_name_w = w!("nvEncodeAPI64.dll");
    #[cfg(target_pointer_width = "32")]
    let dll_name_w = w!("nvEncodeAPI.dll");
    #[cfg(target_pointer_width = "64")]
    let dll_name_str = "nvEncodeAPI64.dll";
    #[cfg(target_pointer_width = "32")]
    let dll_name_str = "nvEncodeAPI.dll";

    // Primary path: explicit System32 search (immune to working-directory DLL hijacking).
    if let Ok(hmod) = unsafe { LoadLibraryExW(dll_name_w, None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
        && !hmod.is_invalid()
    {
        return Ok(hmod);
    }

    // Fallback for unpatched Windows 7 SP1 lacking `LOAD_LIBRARY_SEARCH_SYSTEM32`:
    // construct absolute `<System32>\nvEncodeAPI64.dll` path (still never searches CWD).
    let mut sys_dir = vec![0u16; 260];
    let len = unsafe { GetSystemDirectoryW(Some(&mut sys_dir)) } as usize;
    if len == 0 || len >= sys_dir.len() {
        return Err(format!("{dll_name_str} not found in System32"));
    }
    sys_dir.truncate(len);
    if !sys_dir.ends_with(&[b'\\' as u16]) {
        sys_dir.push(b'\\' as u16);
    }
    sys_dir.extend(dll_name_str.encode_utf16());
    sys_dir.push(0);
    unsafe { LoadLibraryW(PCWSTR(sys_dir.as_ptr())) }
        .map_err(|e| format!("{dll_name_str} unavailable: {e}"))
}

fn load_nvenc_module() -> Result<&'static WinNvencModule, String> {
    static MOD: OnceLock<Result<WinNvencModule, String>> = OnceLock::new();
    MOD.get_or_init(|| {
        let hmod = load_system_nvenc_module()?;
        let (get_max_ver, create_instance): (
            FnNvEncodeApiGetMaxSupportedVersion,
            FnNvEncodeApiCreateInstance,
        ) = unsafe {
            let p_ver = GetProcAddress(
                hmod,
                PCSTR(c"NvEncodeAPIGetMaxSupportedVersion".as_ptr().cast()),
            )
            .ok_or_else(|| "missing NvEncodeAPIGetMaxSupportedVersion".to_owned())?;
            let p_create = GetProcAddress(
                hmod,
                PCSTR(c"NvEncodeAPICreateInstance".as_ptr().cast()),
            )
            .ok_or_else(|| "missing NvEncodeAPICreateInstance".to_owned())?;
            (
                std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    FnNvEncodeApiGetMaxSupportedVersion,
                >(p_ver),
                std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    FnNvEncodeApiCreateInstance,
                >(p_create),
            )
        };

        let mut max_ver_raw: u32 = 0;
        let mut exc_code: u32 = 0;
        let st_ver = unsafe {
            kuku_nvenc_seh_get_max_supported_version(get_max_ver, &mut max_ver_raw, &mut exc_code)
        };
        if st_ver == NV_ENC_ERR_SEH_CRASH {
            let msg = record_nvenc_seh_crash_and_trip_breaker(
                "NvEncodeAPIGetMaxSupportedVersion",
                exc_code,
                0,
                None,
                "nvEncodeAPI64",
            );
            return Err(msg);
        }
        if st_ver != NV_ENC_SUCCESS {
            return Err(format!(
                "NvEncodeAPIGetMaxSupportedVersion failed: {} ({st_ver})",
                nvenc_status_name(st_ver)
            ));
        }
        let preferred_profile = NvencApiProfile::negotiate(max_ver_raw).ok_or_else(|| {
            format!(
                "installed NVENC driver API {}.{} (0x{max_ver_raw:x}) is older than required 11.1",
                max_ver_raw >> 4,
                max_ver_raw & 0x0f
            )
        })?;

        Ok(WinNvencModule {
            _module: hmod,
            create_instance,
            max_ver_raw,
            preferred_profile,
        })
    })
    .as_ref()
    .map_err(|e| e.clone())
}

fn create_nvenc_fn_list(
    module: &WinNvencModule,
    profile: NvencApiProfile,
) -> Result<WinNvencLibrary, String> {
    let mut fn_list = NvEncodeApiFunctionList {
        version: profile.function_list_ver(),
        ..Default::default()
    };
    let mut exc_code: u32 = 0;
    let inst_st = unsafe {
        kuku_nvenc_seh_create_instance(module.create_instance, &mut fn_list, &mut exc_code)
    };
    if inst_st == NV_ENC_ERR_SEH_CRASH {
        let msg = record_nvenc_seh_crash_and_trip_breaker(
            "NvEncodeAPICreateInstance",
            exc_code,
            0,
            None,
            "nvEncodeAPI64",
        );
        return Err(msg);
    }
    if inst_st != NV_ENC_SUCCESS {
        return Err(format!(
            "NvEncodeAPICreateInstance(v{}, max_ver=v{}.{} [0x{:x}]) failed: {} ({inst_st})",
            profile.label(),
            module.max_ver_raw >> 4,
            module.max_ver_raw & 0x0f,
            module.max_ver_raw,
            nvenc_status_name(inst_st)
        ));
    }

    // Ensure every core entry point used by the D3D11 session is present.
    if fn_list.nv_enc_open_encode_session_ex.is_none()
        || fn_list.nv_enc_get_encode_guid_count.is_none()
        || fn_list.nv_enc_get_encode_guids.is_none()
        || fn_list.nv_enc_initialize_encoder.is_none()
        || fn_list.nv_enc_create_bitstream_buffer.is_none()
        || fn_list.nv_enc_destroy_bitstream_buffer.is_none()
        || fn_list.nv_enc_register_resource.is_none()
        || fn_list.nv_enc_unregister_resource.is_none()
        || fn_list.nv_enc_map_input_resource.is_none()
        || fn_list.nv_enc_unmap_input_resource.is_none()
        || fn_list.nv_enc_encode_picture.is_none()
        || fn_list.nv_enc_lock_bitstream.is_none()
        || fn_list.nv_enc_unlock_bitstream.is_none()
        || fn_list.nv_enc_destroy_encoder.is_none()
    {
        return Err("nvEncodeAPI function list is missing required D3D11 entry points".into());
    }

    Ok(WinNvencLibrary { profile, fn_list })
}

fn create_d3d11_device_for_luid(luid: u64) -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    let adapter = find_dxgi_adapter_by_luid(luid)
        .ok_or_else(|| format!("DXGI adapter LUID 0x{luid:x} not found"))?;
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
    let mut dev_opt: Option<ID3D11Device> = None;
    let mut ctx_opt: Option<ID3D11DeviceContext> = None;
    unsafe {
        D3D11CreateDevice(
            Some(&adapter),
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            flags,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev_opt),
            None,
            Some(&mut ctx_opt),
        )
        .map_err(|e| format!("D3D11CreateDevice(luid=0x{luid:x}) failed: {e}"))?;
    }
    let dev = dev_opt.ok_or_else(|| "D3D11CreateDevice returned null device".to_owned())?;
    let ctx = ctx_opt.ok_or_else(|| "D3D11CreateDevice returned null context".to_owned())?;
    let mut dev_mt_ok = false;
    if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
        unsafe {
            let _ = mt.SetMultithreadProtected(true);
        }
        dev_mt_ok = true;
    }
    let mut ctx_mt_ok = false;
    if let Ok(mt) = ctx.cast::<ID3D11Multithread>() {
        unsafe {
            let _ = mt.SetMultithreadProtected(true);
        }
        ctx_mt_ok = true;
    }
    if !dev_mt_ok || !ctx_mt_ok {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "video.encoder",
            &format!(
                "D3D11 ID3D11Multithread partially unavailable for luid=0x{luid:x} (dev={dev_mt_ok} ctx={ctx_mt_ok})"
            ),
        );
    }
    Ok((dev, ctx))
}

#[derive(Clone)]
struct SharedD3d11PoolEntry {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    op_lock: Arc<Mutex<()>>,
}

fn shared_d3d11_device_pool() -> &'static Mutex<HashMap<u64, SharedD3d11PoolEntry>> {
    static POOL: OnceLock<Mutex<HashMap<u64, SharedD3d11PoolEntry>>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(HashMap::new()))
}

fn shared_d3d11_create_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Acquires a shared thread-safe `ID3D11Device`, `ID3D11DeviceContext`, and per-LUID operation
/// lock (`Arc<Mutex<()>>`) so `WinD3d11NvencEncoder` and DXGI/WGC capture serialize immediate
/// context & NVENC critical sections without TOCTOU duplicate device creation (`BUG-CR-04`).
pub fn acquire_shared_d3d11_device_with_lock_for_luid(
    luid: u64,
) -> Result<(ID3D11Device, ID3D11DeviceContext, Arc<Mutex<()>>), String> {
    if let Ok(mut pool) = shared_d3d11_device_pool().lock()
        && let Some(entry) = pool.get(&luid)
    {
        if unsafe { entry.device.GetDeviceRemovedReason() }.is_ok() {
            return Ok((
                entry.device.clone(),
                entry.context.clone(),
                Arc::clone(&entry.op_lock),
            ));
        }
        pool.remove(&luid);
    }

    // Serialize cold creation per-process with double-checked lookup to eliminate TOCTOU races.
    let _create_guard = shared_d3d11_create_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Ok(mut pool) = shared_d3d11_device_pool().lock()
        && let Some(entry) = pool.get(&luid)
    {
        if unsafe { entry.device.GetDeviceRemovedReason() }.is_ok() {
            return Ok((
                entry.device.clone(),
                entry.context.clone(),
                Arc::clone(&entry.op_lock),
            ));
        }
        pool.remove(&luid);
    }

    let (device, context) = create_d3d11_device_for_luid(luid)?;
    let op_lock = Arc::new(Mutex::new(()));
    let entry = SharedD3d11PoolEntry {
        device: device.clone(),
        context: context.clone(),
        op_lock: Arc::clone(&op_lock),
    };
    if let Ok(mut pool) = shared_d3d11_device_pool().lock() {
        pool.insert(luid, entry);
    }
    Ok((device, context, op_lock))
}

/// Acquires a shared thread-safe `ID3D11Device` + `ID3D11DeviceContext` for `luid` so
/// `DualYuv444H264Encoder`, concurrent streams, and DXGI/WGC capture share one GPU device (`docs/37` W3.3).
/// Automatically evicts and recreates the device if a TDR / `DXGI_ERROR_DEVICE_REMOVED` occurred.
pub fn acquire_shared_d3d11_device_for_luid(
    luid: u64,
) -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    let (dev, ctx, _) = acquire_shared_d3d11_device_with_lock_for_luid(luid)?;
    Ok((dev, ctx))
}

/// Evicts the cached shared `ID3D11Device` for `luid` after a device-removed/TDR failure
/// and clears any pooled GPU BGRA textures that may belong to the invalidated device.
pub fn evict_shared_d3d11_device_for_luid(luid: u64) {
    if let Ok(mut pool) = shared_d3d11_device_pool().lock() {
        pool.remove(&luid);
    }
    clear_gpu_bgra_tex_pool();
}

/// Returns the top-ranked NVIDIA hardware adapter `LUID` according to the active Windows
/// encoder preference (`docs/37`), enabling WGC capture to initialize on the exact same shared
/// `ID3D11Device` as NVENC for 0-CPU-readback encoding.
pub fn preferred_nvenc_adapter_luid() -> Option<u64> {
    if super::is_nvenc_crash_breaker_tripped(None) {
        return None;
    }
    let pref = active_win_encoder_preference();
    if matches!(
        pref.backend,
        HostVideoEncoderBackendPref::Mft | HostVideoEncoderBackendPref::Software
    ) {
        return None;
    }
    let adapters = enumerate_hardware_adapters();
    let order = super::select_win_nvenc_adapter_order(&adapters, &pref);
    order.first().and_then(|&idx| adapters.get(idx)).map(|a| a.luid)
}

struct RecycledGpuTexEntry {
    texture: ID3D11Texture2D,
    device_ptr: usize,
    width: u32,
    height: u32,
}

fn gpu_bgra_tex_pool() -> &'static Mutex<Vec<RecycledGpuTexEntry>> {
    static POOL: OnceLock<Mutex<Vec<RecycledGpuTexEntry>>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(Vec::new()))
}

struct SharedD3d11BgraInner {
    texture: Option<ID3D11Texture2D>,
    device_ptr: usize,
    width: u32,
    height: u32,
}

// SAFETY: D3D11 devices in `shared_d3d11_device_pool` enable `ID3D11Multithread::SetMultithreadProtected(true)`
// and `ID3D11Texture2D` is a COM object with atomic refcounting.
unsafe impl Send for SharedD3d11BgraInner {}
// SAFETY: Same as `Send`.
unsafe impl Sync for SharedD3d11BgraInner {}

impl Drop for SharedD3d11BgraInner {
    fn drop(&mut self) {
        if let Some(tex) = self.texture.take() {
            let device_healthy = unsafe { tex.GetDevice() }
                .ok()
                .is_some_and(|dev| unsafe { dev.GetDeviceRemovedReason() }.is_ok());
            if device_healthy
                && let Ok(mut pool) = gpu_bgra_tex_pool().lock()
                && pool.len() < 3
            {
                pool.retain(|e| {
                    e.device_ptr == self.device_ptr
                        && e.width == self.width
                        && e.height == self.height
                });
                pool.push(RecycledGpuTexEntry {
                    texture: tex,
                    device_ptr: self.device_ptr,
                    width: self.width,
                    height: self.height,
                });
            }
        }
    }
}

/// Ref-counted pooled GPU-resident `DXGI_FORMAT_B8G8R8A8_UNORM` texture (`D3D11_USAGE_DEFAULT`)
/// passed from Windows DXGI/WGC capture directly into `WinD3d11NvencEncoder::encode_d3d11_bgra_texture`
/// with zero CPU staging readback (`docs/37` W3.3 / `#96`).
#[derive(Clone)]
pub struct SharedD3d11BgraTexture {
    inner: std::sync::Arc<SharedD3d11BgraInner>,
}

impl SharedD3d11BgraTexture {
    /// Acquires a pooled default-usage BGRA `ID3D11Texture2D` on `device`, creating a new one
    /// only if the bounded 3-slot pool is empty or dimensions changed.
    pub fn acquire_or_create(
        device: &ID3D11Device,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let device_ptr = device.as_raw() as usize;
        if let Ok(mut pool) = gpu_bgra_tex_pool().lock()
            && let Some(pos) = pool.iter().position(|e| {
                e.device_ptr == device_ptr && e.width == width && e.height == height
            })
        {
            let entry = pool.swap_remove(pos);
            return Ok(Self {
                inner: std::sync::Arc::new(SharedD3d11BgraInner {
                    texture: Some(entry.texture),
                    device_ptr,
                    width,
                    height,
                }),
            });
        }
        // D3D11 `CreateVideoProcessorInputView` on NVIDIA/WDDM drivers requires `RENDER_TARGET`
        // (alongside `SHADER_RESOURCE`) on BGRA input surfaces; fall back to `BindFlags: 0` if a
        // driver rejects the combined flags (`#113`).
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex_opt: Option<ID3D11Texture2D> = None;
        let create_res = unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex_opt)) };
        if create_res.is_err() {
            desc.BindFlags = 0;
            tex_opt = None;
            unsafe {
                device
                    .CreateTexture2D(&desc, None, Some(&mut tex_opt))
                    .map_err(|e| {
                        format!("CreateTexture2D(shared BGRA {width}x{height}) failed: {e}")
                    })?;
            }
        }
        let texture = tex_opt.ok_or_else(|| "CreateTexture2D(shared BGRA) returned null".to_owned())?;
        Ok(Self {
            inner: std::sync::Arc::new(SharedD3d11BgraInner {
                texture: Some(texture),
                device_ptr,
                width,
                height,
            }),
        })
    }

    #[inline]
    pub fn texture(&self) -> &ID3D11Texture2D {
        self.inner
            .texture
            .as_ref()
            .expect("SharedD3d11BgraTexture live until Drop")
    }

    #[inline]
    pub fn device_ptr(&self) -> usize {
        self.inner.device_ptr
    }

    #[inline]
    pub fn width(&self) -> u32 {
        self.inner.width
    }

    #[inline]
    pub fn height(&self) -> u32 {
        self.inner.height
    }
}

/// Clears any pooled GPU BGRA textures (called when idle or on device reset).
pub fn clear_gpu_bgra_tex_pool() {
    if let Ok(mut pool) = gpu_bgra_tex_pool().lock() {
        pool.clear();
    }
}

/// Opens a D3D11 NVENC session while holding `nvenc_loader_lock()`, automatically retrying with
/// a fresh `NvEncodeAPICreateInstance` and downgrading `V12_0 -> V11_1` if the adapter's UMD
/// rejects v12.0 with `NV_ENC_ERR_INVALID_VERSION (15)` (e.g. older Pascal TITAN X drivers or
/// in-process DLL version clobber).
fn open_nvenc_dx11_session_with_fallback(
    module: &WinNvencModule,
    device: &ID3D11Device,
    required_codec: Option<VideoFrameCodec>,
    adapter_luid: u64,
    adapter_key: Option<&str>,
    adapter_name: &str,
) -> Result<(WinNvencLibrary, *mut c_void), NvencInitError> {
    let _guard = nvenc_loader_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut candidates = Vec::with_capacity(2);
    candidates.push(module.preferred_profile);
    if module.preferred_profile == NvencApiProfile::V12_0 {
        candidates.push(NvencApiProfile::V11_1);
    }

    let mut last_err = NvencInitError::Permanent("no NVENC API profile candidates".to_owned());
    let mut saw_invalid_version = false;
    for (attempt_idx, profile) in candidates.into_iter().enumerate() {
        if let Some(codec) = required_codec
            && codec_to_nvenc_guid(codec, profile).is_none()
        {
            if !saw_invalid_version {
                last_err = NvencInitError::Permanent(format!(
                    "Windows D3D11 NVENC v{} does not support codec {codec:?} (max_ver=v{}.{} [0x{:x}])",
                    profile.label(),
                    module.max_ver_raw >> 4,
                    module.max_ver_raw & 0x0f,
                    module.max_ver_raw
                ));
            }
            continue;
        }
        let lib = match create_nvenc_fn_list(module, profile) {
            Ok(l) => l,
            Err(e) => {
                last_err = NvencInitError::Permanent(e);
                continue;
            }
        };
        let open_ex = match lib.fn_list.nv_enc_open_encode_session_ex {
            Some(f) => f,
            None => {
                last_err = NvencInitError::Permanent("missing nvEncOpenEncodeSessionEx".to_owned());
                continue;
            }
        };
        let mut params = NvEncOpenEncodeSessionExParams {
            version: lib.profile.open_session_ex_ver(),
            device_type: NV_ENC_DEVICE_TYPE_DIRECTX,
            device: device.as_raw(),
            api_version: lib.profile.api_version(),
            ..Default::default()
        };
        let mut encoder: *mut c_void = ptr::null_mut();
        let mut exc_code: u32 = 0;
        let st = unsafe {
            kuku_nvenc_seh_open_session_ex(open_ex, &mut params, &mut encoder, &mut exc_code)
        };
        if st == NV_ENC_ERR_SEH_CRASH {
            let msg = record_nvenc_seh_crash_and_trip_breaker(
                "nvEncOpenEncodeSessionEx",
                exc_code,
                adapter_luid,
                adapter_key,
                adapter_name,
            );
            return Err(NvencInitError::Permanent(msg));
        }
        if st == NV_ENC_SUCCESS && !encoder.is_null() {
            if attempt_idx > 0 {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "video.encoder",
                    &format!(
                        "windows NVENC session opened via fallback profile=v{} (max_ver=v{}.{} [0x{:x}])",
                        profile.label(),
                        module.max_ver_raw >> 4,
                        module.max_ver_raw & 0x0f,
                        module.max_ver_raw
                    ),
                );
            }
            return Ok((lib, encoder));
        }
        let msg = format!(
            "nvEncOpenEncodeSessionEx(DIRECTX, v{}, max_ver=v{}.{} [0x{:x}]) failed: {} ({st})",
            lib.profile.label(),
            module.max_ver_raw >> 4,
            module.max_ver_raw & 0x0f,
            module.max_ver_raw,
            nvenc_status_name(st)
        );
        if st == crate::nvenc_abi::NV_ENC_ERR_INVALID_VERSION {
            saw_invalid_version = true;
            last_err = NvencInitError::Permanent(msg);
            continue;
        }
        return Err(if is_session_limit_error(st) {
            NvencInitError::SessionLimit(msg)
        } else {
            NvencInitError::Permanent(msg)
        });
    }
    Err(last_err)
}

fn nvenc_last_error(
    device: &ID3D11Device,
    adapter_luid: u64,
    lib: &WinNvencLibrary,
    encoder: *mut c_void,
) -> String {
    if unsafe { device.GetDeviceRemovedReason() }.is_err() {
        evict_shared_d3d11_device_for_luid(adapter_luid);
        return "driver=<device_removed>".to_owned();
    }
    if encoder.is_null() {
        return String::new();
    }
    let Some(get_err) = lib.fn_list.nv_enc_get_last_error_string else {
        return String::new();
    };
    let mut err_buf = [0u8; 256];
    let mut exc_code: u32 = 0;
    let st = unsafe {
        kuku_nvenc_seh_get_last_error_string(
            get_err,
            encoder,
            err_buf.as_mut_ptr().cast::<c_char>(),
            err_buf.len(),
            &mut exc_code,
        )
    };
    if st == NV_ENC_ERR_SEH_CRASH {
        let _ = record_nvenc_seh_crash_and_trip_breaker(
            "nvEncGetLastErrorString",
            exc_code,
            adapter_luid,
            None,
            "nvEncodeAPI64",
        );
        return "driver=<seh_crash>".to_owned();
    }
    if err_buf[0] == 0 {
        return String::new();
    }
    err_buf[err_buf.len() - 1] = 0;
    let s = unsafe { CStr::from_ptr(err_buf.as_ptr().cast::<c_char>()) }.to_string_lossy();
    let trimmed = s.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("driver=\"{trimmed}\"")
    }
}

fn destroy_nvenc_session(
    lib: &WinNvencLibrary,
    encoder: *mut c_void,
    adapter_luid: u64,
    adapter_key: Option<&str>,
    adapter_name: &str,
) {
    if !encoder.is_null()
        && let Some(destroy_fn) = lib.fn_list.nv_enc_destroy_encoder
    {
        let mut exc_code: u32 = 0;
        let st = unsafe { kuku_nvenc_seh_destroy_encoder(destroy_fn, encoder, &mut exc_code) };
        if st == NV_ENC_ERR_SEH_CRASH {
            let _ = record_nvenc_seh_crash_and_trip_breaker(
                "nvEncDestroyEncoder",
                exc_code,
                adapter_luid,
                adapter_key,
                adapter_name,
            );
        }
    }
}

fn query_supported_encode_guids(
    lib: &WinNvencLibrary,
    encoder: *mut c_void,
    adapter_luid: u64,
    adapter_key: Option<&str>,
    adapter_name: &str,
) -> Result<Vec<Guid>, String> {
    let (Some(get_cnt), Some(get_guids)) = (
        lib.fn_list.nv_enc_get_encode_guid_count,
        lib.fn_list.nv_enc_get_encode_guids,
    ) else {
        return Ok(Vec::new());
    };
    let mut count: u32 = 0;
    let mut exc_code: u32 = 0;
    let cnt_st = unsafe {
        kuku_nvenc_seh_get_encode_guid_count(get_cnt, encoder, &mut count, &mut exc_code)
    };
    if cnt_st == NV_ENC_ERR_SEH_CRASH {
        return Err(record_nvenc_seh_crash_and_trip_breaker(
            "nvEncGetEncodeGUIDCount",
            exc_code,
            adapter_luid,
            adapter_key,
            adapter_name,
        ));
    }
    if cnt_st != NV_ENC_SUCCESS || count == 0 {
        return Ok(Vec::new());
    }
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
    exc_code = 0;
    let guids_st = unsafe {
        kuku_nvenc_seh_get_encode_guids(
            get_guids,
            encoder,
            guids.as_mut_ptr(),
            cap as u32,
            &mut actual,
            &mut exc_code,
        )
    };
    if guids_st == NV_ENC_ERR_SEH_CRASH {
        return Err(record_nvenc_seh_crash_and_trip_breaker(
            "nvEncGetEncodeGUIDs",
            exc_code,
            adapter_luid,
            adapter_key,
            adapter_name,
        ));
    }
    if guids_st != NV_ENC_SUCCESS {
        return Ok(Vec::new());
    }
    guids.truncate((actual as usize).min(cap));
    Ok(guids)
}

#[allow(clippy::too_many_arguments)]
fn query_cap(
    lib: &WinNvencLibrary,
    encoder: *mut c_void,
    codec_guid: Guid,
    cap_id: u32,
    adapter_luid: u64,
    adapter_key: Option<&str>,
    adapter_name: &str,
) -> Result<Option<c_int>, String> {
    let Some(get_caps) = lib.fn_list.nv_enc_get_encode_caps else {
        return Ok(None);
    };
    let mut param = NvEncCapsParam {
        version: lib.profile.caps_param_ver(),
        caps_to_query: cap_id,
        ..Default::default()
    };
    let mut val: c_int = 0;
    let mut exc_code: u32 = 0;
    let st = unsafe {
        kuku_nvenc_seh_get_encode_caps(
            get_caps,
            encoder,
            &codec_guid,
            &mut param,
            &mut val,
            &mut exc_code,
        )
    };
    if st == NV_ENC_ERR_SEH_CRASH {
        return Err(record_nvenc_seh_crash_and_trip_breaker(
            "nvEncGetEncodeCaps",
            exc_code,
            adapter_luid,
            adapter_key,
            adapter_name,
        ));
    }
    Ok((st == NV_ENC_SUCCESS).then_some(val))
}

fn codec_to_nvenc_guid(codec: VideoFrameCodec, profile: NvencApiProfile) -> Option<Guid> {
    match codec {
        VideoFrameCodec::H264AnnexB => Some(NV_ENC_CODEC_H264_GUID),
        VideoFrameCodec::HevcAnnexB => Some(NV_ENC_CODEC_HEVC_GUID),
        VideoFrameCodec::Av1 if profile == NvencApiProfile::V12_0 => Some(NV_ENC_CODEC_AV1_GUID),
        _ => None,
    }
}

fn codec_label(codec: VideoFrameCodec) -> &'static str {
    match codec {
        VideoFrameCodec::H264AnnexB => "h264",
        VideoFrameCodec::HevcAnnexB => "hevc",
        VideoFrameCodec::Av1 => "av1",
        VideoFrameCodec::Vp9 => "vp9",
        _ => "unknown",
    }
}

fn probe_cache_store() -> &'static Mutex<HashMap<u64, Vec<VideoFrameCodec>>> {
    static CACHE: OnceLock<Mutex<HashMap<u64, Vec<VideoFrameCodec>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn emit_probe_json_and_flush(out: &super::NvencProbeOutput) {
    if let Ok(line) = serde_json::to_string(out) {
        let mut stdout = std::io::stdout().lock();
        let _ = writeln!(stdout, "{line}");
        let _ = stdout.flush();
    }
}

/// Entry point for `--probe-nvenc <luid_hex>` executed in an isolated child process before the
/// host process ever loads `nvEncodeAPI64.dll` (`BUG-CR-04`).
///
/// Runs COM MTA init, loads `nvEncodeAPI64.dll`, queries supported encode GUIDs, and performs a
/// tiny 256×256 H.264 1-frame encode + clean teardown. If the driver suffers an uncatchable SEH
/// `0xC0000005` anywhere inside init/encode/destroy, only this short-lived child dies while the
/// parent host trips its persistent crash breaker and falls back smoothly to MFT/CPU.
pub fn run_isolated_nvenc_probe_cli(luid: u64) -> i32 {
    let _err_guard = ThreadErrorModeGuard::suppress_dll_dialogs();
    unsafe {
        let _ = SetErrorMode(
            SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX,
        );
    }
    let _com_guard = ProbeComMtaGuard::enter();

    let emit_fail = |err: String| -> i32 {
        emit_probe_json_and_flush(&super::NvencProbeOutput {
            ok: false,
            h264: false,
            hevc: false,
            av1: false,
            error: Some(err),
        });
        0
    };

    let module = match load_nvenc_module() {
        Ok(m) => m,
        Err(err) => return emit_fail(err),
    };

    let adapters = enumerate_hardware_adapters();
    let adapter = if luid != 0 {
        adapters.into_iter().find(|a| a.luid == luid)
    } else {
        adapters
            .into_iter()
            .find(|a| a.fingerprint.vendor_id == VENDOR_ID_NVIDIA)
    };
    let Some(adapter) = adapter else {
        return emit_fail(format!("nvidia adapter not found for luid=0x{luid:x}"));
    };

    let (has_h264, has_hevc, has_av1) = {
        let adapter_key = adapter.fingerprint.adapter_key();
        let (dev, _ctx) = match create_d3d11_device_for_luid(adapter.luid) {
            Ok(pair) => pair,
            Err(err) => return emit_fail(err),
        };
        let (lib, enc) = match open_nvenc_dx11_session_with_fallback(
            module,
            &dev,
            None,
            adapter.luid,
            Some(&adapter_key),
            &adapter.fingerprint.adapter_name,
        ) {
            Ok(pair) => pair,
            Err(NvencInitError::SessionLimit(msg)) => {
                // Another application holds all consumer NVENC sessions; do not falsely report
                // driver breakage when the driver responded cleanly with a session-limit error.
                emit_probe_json_and_flush(&super::NvencProbeOutput {
                    ok: true,
                    h264: true,
                    hevc: false,
                    av1: false,
                    error: Some(msg),
                });
                return 0;
            }
            Err(NvencInitError::Permanent(msg)) => return emit_fail(msg),
        };
        let guids = match query_supported_encode_guids(
            &lib,
            enc,
            adapter.luid,
            Some(&adapter_key),
            &adapter.fingerprint.adapter_name,
        ) {
            Ok(g) => g,
            Err(msg) => return emit_fail(msg),
        };
        if unsafe { dev.GetDeviceRemovedReason() }.is_ok() {
            destroy_nvenc_session(
                &lib,
                enc,
                adapter.luid,
                Some(&adapter_key),
                &adapter.fingerprint.adapter_name,
            );
        }
        (
            guids.contains(&NV_ENC_CODEC_H264_GUID),
            guids.contains(&NV_ENC_CODEC_HEVC_GUID),
            lib.profile == NvencApiProfile::V12_0 && guids.contains(&NV_ENC_CODEC_AV1_GUID),
        )
    };

    if !has_h264 && !has_hevc && !has_av1 {
        return emit_fail("nvenc reported zero supported encode GUIDs".into());
    }

    let test_codec = if has_h264 {
        VideoFrameCodec::H264AnnexB
    } else if has_hevc {
        VideoFrameCodec::HevcAnnexB
    } else {
        VideoFrameCodec::Av1
    };

    // Tiny 256x256 1-frame black NV12 encode self-test + clean Drop.
    match WinD3d11NvencEncoder::new_with_effort_inner(
        256,
        256,
        30,
        1_500_000,
        test_codec,
        None,
        &adapter,
        true,
        true,
    ) {
        Ok(mut enc) => {
            let mut black_nv12 = vec![0x10u8; 256 * 256 + 256 * 128];
            black_nv12[256 * 256..].fill(0x80);
            let enc_res = enc.encode_nv12(&black_nv12, 256, 256, true);
            drop(enc);
            if let Err(err) = enc_res {
                return emit_fail(format!("256x256 self-test encode failed: {err}"));
            }
        }
        Err(NvencInitError::SessionLimit(msg)) => {
            emit_probe_json_and_flush(&super::NvencProbeOutput {
                ok: true,
                h264: has_h264,
                hevc: has_hevc,
                av1: has_av1,
                error: Some(msg),
            });
            return 0;
        }
        Err(NvencInitError::Permanent(msg)) => {
            return emit_fail(format!("256x256 self-test init failed: {msg}"));
        }
    }

    emit_probe_json_and_flush(&super::NvencProbeOutput {
        ok: true,
        h264: has_h264,
        hevc: has_hevc,
        av1: has_av1,
        error: None,
    });
    0
}

fn spawn_isolated_nvenc_probe_for_adapter(
    luid: u64,
    adapter_key: Option<&str>,
) -> Vec<VideoFrameCodec> {
    if std::env::var_os(NVENC_PROBE_CHILD_ENV).is_some() {
        return Vec::new();
    }
    let Ok(exe) = std::env::current_exe() else {
        return Vec::new();
    };
    let is_test_harness = super::looks_like_cargo_test_binary(&exe);
    let mut cmd = Command::new(&exe);
    cmd.arg("--probe-nvenc")
        .arg(format!("{luid:x}"))
        .env(NVENC_PROBE_CHILD_ENV, "1")
        .creation_flags(WIN_CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "video.encoder",
                &format!("failed to spawn isolated --probe-nvenc child (luid=0x{luid:x}): {err}"),
            );
            return Vec::new();
        }
    };

    let start = Instant::now();
    let exit_status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if start.elapsed() >= NVENC_PROBE_TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let Some(status) = exit_status else {
        if !is_test_harness {
            let reason = format!(
                "isolated --probe-nvenc child timed out after {}ms (luid=0x{luid:x})",
                NVENC_PROBE_TIMEOUT.as_millis()
            );
            super::trip_nvenc_crash_breaker(adapter_key, None, &reason);
        }
        return Vec::new();
    };

    let mut stdout_buf = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        let _ = stdout.take(16 * 1024).read_to_end(&mut stdout_buf);
    }
    let stdout_str = String::from_utf8_lossy(&stdout_buf);

    match super::classify_nvenc_probe_exit(status.code(), &stdout_str, is_test_harness) {
        super::NvencProbeExitDecision::Supported(codecs) => codecs,
        super::NvencProbeExitDecision::CleanUnavailable(reason) => {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "video.encoder",
                &format!(
                    "isolated --probe-nvenc reported unavailable (luid=0x{luid:x}): {reason}"
                ),
            );
            Vec::new()
        }
        super::NvencProbeExitDecision::IgnoreTestHarness => Vec::new(),
        super::NvencProbeExitDecision::CrashTrip { exit_code, reason } => {
            super::trip_nvenc_crash_breaker(adapter_key, exit_code, &reason);
            Vec::new()
        }
    }
}

/// Probes H.264/HEVC/AV1 NVENC support on a single NVIDIA DXGI adapter using an isolated
/// `--probe-nvenc <luid_hex>` subprocess so driver SEH crashes (`0xC0000005` in
/// `nvEncodeAPI64.dll`) trip the persistent crash breaker instead of crashing the host process.
pub(crate) fn probe_nvenc_codecs_for_adapter(luid: u64) -> Vec<VideoFrameCodec> {
    if let Ok(cache) = probe_cache_store().lock()
        && let Some(cached) = cache.get(&luid)
    {
        return cached.clone();
    }

    let adapter_key = enumerate_hardware_adapters()
        .into_iter()
        .find(|a| a.luid == luid)
        .map(|a| a.fingerprint.adapter_key());

    if super::is_nvenc_crash_breaker_tripped(adapter_key.as_deref()) {
        if let Ok(mut cache) = probe_cache_store().lock() {
            cache.insert(luid, Vec::new());
        }
        return Vec::new();
    }

    let codecs = spawn_isolated_nvenc_probe_for_adapter(luid, adapter_key.as_deref());

    if let Ok(mut cache) = probe_cache_store().lock() {
        cache.insert(luid, codecs.clone());
    }
    codecs
}

pub(crate) fn probe_nvenc_codec_labels_for_adapter(luid: u64) -> Vec<String> {
    probe_nvenc_codecs_for_adapter(luid)
        .into_iter()
        .map(|c| codec_label(c).to_owned())
        .collect()
}

/// Returns the union of NVENC-supported wire codecs (`Av1`, `HevcAnnexB`, `H264AnnexB`) across all
/// NVIDIA DXGI adapters (empty if preference forces `Software`/`Mft` or crash breaker is tripped).
pub(crate) fn probe_nvenc_supported_wire_codecs() -> Vec<VideoFrameCodec> {
    if super::is_nvenc_crash_breaker_tripped(None) {
        return Vec::new();
    }
    let pref = active_win_encoder_preference();
    if matches!(
        pref.backend,
        HostVideoEncoderBackendPref::Software | HostVideoEncoderBackendPref::Mft
    ) {
        return Vec::new();
    }
    let adapters = enumerate_hardware_adapters();
    let mut has_av1 = false;
    let mut has_hevc = false;
    let mut has_h264 = false;
    for ad in adapters {
        if ad.fingerprint.vendor_id != VENDOR_ID_NVIDIA {
            continue;
        }
        let supported = probe_nvenc_codecs_for_adapter(ad.luid);
        has_av1 |= supported.contains(&VideoFrameCodec::Av1);
        has_hevc |= supported.contains(&VideoFrameCodec::HevcAnnexB);
        has_h264 |= supported.contains(&VideoFrameCodec::H264AnnexB);
    }
    let mut out = Vec::with_capacity(3);
    if has_av1 {
        out.push(VideoFrameCodec::Av1);
    }
    if has_hevc {
        out.push(VideoFrameCodec::HevcAnnexB);
    }
    if has_h264 {
        out.push(VideoFrameCodec::H264AnnexB);
    }
    out
}

struct InitSessionGuard<'a> {
    device: &'a ID3D11Device,
    adapter_luid: u64,
    adapter_key: &'a str,
    adapter_name: &'a str,
    lib: Option<WinNvencLibrary>,
    encoder: *mut c_void,
    armed: bool,
}

impl Drop for InitSessionGuard<'_> {
    fn drop(&mut self) {
        if self.armed
            && !self.encoder.is_null()
            && let Some(ref lib) = self.lib
        {
            if unsafe { self.device.GetDeviceRemovedReason() }.is_err() {
                evict_shared_d3d11_device_for_luid(self.adapter_luid);
                return;
            }
            destroy_nvenc_session(
                lib,
                self.encoder,
                self.adapter_luid,
                Some(self.adapter_key),
                self.adapter_name,
            );
        }
    }
}

struct StagingMapGuard<'a> {
    ctx: &'a ID3D11DeviceContext,
    tex: &'a ID3D11Texture2D,
    mapped: bool,
}

impl Drop for StagingMapGuard<'_> {
    fn drop(&mut self) {
        if self.mapped {
            unsafe {
                self.ctx.Unmap(self.tex, 0);
            }
        }
    }
}

struct MappedInputGuard<'a> {
    device: &'a ID3D11Device,
    adapter_luid: u64,
    adapter_key: &'a str,
    adapter_name: &'a str,
    lib: &'a WinNvencLibrary,
    encoder: *mut c_void,
    mapped: *mut c_void,
}

impl Drop for MappedInputGuard<'_> {
    fn drop(&mut self) {
        if !self.mapped.is_null()
            && unsafe { self.device.GetDeviceRemovedReason() }.is_ok()
            && let Some(unmap) = self.lib.fn_list.nv_enc_unmap_input_resource
        {
            let mut exc_code: u32 = 0;
            let st = unsafe {
                kuku_nvenc_seh_unmap_input(unmap, self.encoder, self.mapped, &mut exc_code)
            };
            if st == NV_ENC_ERR_SEH_CRASH {
                let _ = record_nvenc_seh_crash_and_trip_breaker(
                    "nvEncUnmapInputResource",
                    exc_code,
                    self.adapter_luid,
                    Some(self.adapter_key),
                    self.adapter_name,
                );
            }
        }
    }
}

struct LockedBitstreamGuard<'a> {
    device: &'a ID3D11Device,
    adapter_luid: u64,
    adapter_key: &'a str,
    adapter_name: &'a str,
    lib: &'a WinNvencLibrary,
    encoder: *mut c_void,
    bitstream_buf: *mut c_void,
    locked: bool,
}

impl Drop for LockedBitstreamGuard<'_> {
    fn drop(&mut self) {
        if self.locked
            && unsafe { self.device.GetDeviceRemovedReason() }.is_ok()
            && let Some(unlock) = self.lib.fn_list.nv_enc_unlock_bitstream
        {
            let mut exc_code: u32 = 0;
            let st = unsafe {
                kuku_nvenc_seh_unlock_bitstream(
                    unlock,
                    self.encoder,
                    self.bitstream_buf,
                    &mut exc_code,
                )
            };
            if st == NV_ENC_ERR_SEH_CRASH {
                let _ = record_nvenc_seh_crash_and_trip_breaker(
                    "nvEncUnlockBitstream",
                    exc_code,
                    self.adapter_luid,
                    Some(self.adapter_key),
                    self.adapter_name,
                );
            }
        }
    }
}

struct D3d11NvencSlot {
    staging_tex: ID3D11Texture2D,
    gpu_tex: ID3D11Texture2D,
    registered_resource: *mut c_void,
}

/// Cached GPU hardware color-space converter (`BGRA -> BT.709 studio NV12`) via D3D11
/// `ID3D11VideoProcessor` for same-device zero-copy capture-to-NVENC encoding (`docs/37` W3.3).
struct D3d11VideoCscState {
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    out_views: Vec<ID3D11VideoProcessorOutputView>,
    in_views: Vec<(usize, ID3D11VideoProcessorInputView)>,
    src_dims: (u32, u32),
    dst_dims: (u32, u32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ReconfigKey {
    bitrate_bps: u32,
    fps: u32,
    qp_bounds: Option<(u8, u8)>,
}

/// Windows Direct3D 11 in-process `dlopen` NVIDIA NVENC H.264/HEVC/AV1 encoder.
pub(crate) struct WinD3d11NvencEncoder {
    lib: WinNvencLibrary,
    // Declared before `d3d11_*` AND explicitly torn down in `Drop` so NVENC releases all
    // D3D11 resources before `ID3D11Device` / `ID3D11DeviceContext` drop.
    encoder: *mut c_void,
    bitstream_buffer: *mut c_void,
    video_csc: Option<D3d11VideoCscState>,
    slots: Vec<D3d11NvencSlot>,
    gpu_tex_supports_video_out: bool,
    slot_cursor: usize,
    nv12_scratch: Vec<u8>,
    cached_av1_seq_header: Vec<u8>,
    cached_h264_sps: Vec<u8>,
    cached_h264_pps: Vec<u8>,
    d3d11_context: ID3D11DeviceContext,
    d3d11_device: ID3D11Device,
    d3d11_op_lock: Arc<Mutex<()>>,
    adapter_luid: u64,
    adapter_key: String,
    adapter_name: String,
    codec: VideoFrameCodec,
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
    explicit_qp_bounds: Option<(u32, u32)>,
    applied_qp_bounds: Option<(u8, u8)>,
    pinned_h264_level: u32,
    enhanced_rc: bool,
    static_refinement_active: bool,
    pending_reconfig: bool,
    pending_fps_reconfig: bool,
    poisoned: bool,
    seh_crashed: bool,
    last_rejected_reconfig: Option<ReconfigKey>,
    encode_config: Box<NvEncConfig>,
    init_params: Box<NvEncInitializeParams>,
    frame_idx: u64,
    has_emitted_any_frame: bool,
    first_frame_inflight_guard: Option<super::GlobalNvencInflightGuard>,
}

// SAFETY: Exclusively owned behind `&mut self` on `spawn_blocking` workers, and
// `ID3D11Multithread::SetMultithreadProtected(true)` + per-LUID `d3d11_op_lock` protect D3D11/NVENC.
unsafe impl Send for WinD3d11NvencEncoder {}

impl Drop for WinD3d11NvencEncoder {
    fn drop(&mut self) {
        // Always disarm any pending first-frame crash sentinel cleanly (zero panics).
        self.first_frame_inflight_guard = None;
        let op_lock = Arc::clone(&self.d3d11_op_lock);
        let _op_guard = op_lock.lock().unwrap_or_else(|e| e.into_inner());
        let dev_removed = self.is_device_removed();
        self.video_csc = None;
        if dev_removed || self.seh_crashed {
            // Device suffered TDR / `DXGI_ERROR_DEVICE_REMOVED` or an intercepted SEH fault:
            // evict shared LUID device and skip unsafe NVENC teardown FFI on corrupted UMD state.
            evict_shared_d3d11_device_for_luid(self.adapter_luid);
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "video.encoder",
                &format!(
                    "windows NVENC Drop observed unsafe state (dev_removed={dev_removed} seh_crashed={} adapter=\"{}\" luid=0x{:x}); skipping NVENC resource teardown",
                    self.seh_crashed, self.adapter_name, self.adapter_luid
                ),
            );
            for slot in &mut self.slots {
                slot.registered_resource = ptr::null_mut();
            }
            self.slots.clear();
            self.bitstream_buffer = ptr::null_mut();
            self.encoder = ptr::null_mut();
            return;
        }
        self.unregister_all_slots();
        if !self.seh_crashed
            && !self.is_device_removed()
            && !self.bitstream_buffer.is_null()
            && !self.encoder.is_null()
            && let Some(destroy_bs) = self.lib.fn_list.nv_enc_destroy_bitstream_buffer
        {
            let mut exc_code: u32 = 0;
            let st = unsafe {
                kuku_nvenc_seh_destroy_bitstream(
                    destroy_bs,
                    self.encoder,
                    self.bitstream_buffer,
                    &mut exc_code,
                )
            };
            if st == NV_ENC_ERR_SEH_CRASH {
                let _ = self.handle_nvenc_seh_crash("nvEncDestroyBitstreamBuffer", exc_code);
            }
            self.bitstream_buffer = ptr::null_mut();
        }
        if !self.seh_crashed && !self.is_device_removed() {
            destroy_nvenc_session(
                &self.lib,
                self.encoder,
                self.adapter_luid,
                Some(&self.adapter_key),
                &self.adapter_name,
            );
        } else if self.is_device_removed() {
            evict_shared_d3d11_device_for_luid(self.adapter_luid);
        }
        self.encoder = ptr::null_mut();
        self.slots.clear();
    }
}

impl WinD3d11NvencEncoder {
    #[allow(dead_code)]
    pub(crate) fn new(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        target_codec: VideoFrameCodec,
        explicit_qp: Option<(u8, u8)>,
        adapter: &WinAdapterCandidate,
    ) -> Result<Self, NvencInitError> {
        Self::new_with_effort(
            width,
            height,
            fps,
            bitrate_bps,
            target_codec,
            explicit_qp,
            adapter,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_with_effort(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        target_codec: VideoFrameCodec,
        explicit_qp: Option<(u8, u8)>,
        adapter: &WinAdapterCandidate,
        high_compression: bool,
    ) -> Result<Self, NvencInitError> {
        Self::new_with_effort_inner(
            width,
            height,
            fps,
            bitrate_bps,
            target_codec,
            explicit_qp,
            adapter,
            high_compression,
            std::env::var_os(NVENC_PROBE_CHILD_ENV).is_some(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_with_effort_inner(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        target_codec: VideoFrameCodec,
        explicit_qp: Option<(u8, u8)>,
        adapter: &WinAdapterCandidate,
        high_compression: bool,
        in_probe_child: bool,
    ) -> Result<Self, NvencInitError> {
        let adapter_key = adapter.fingerprint.adapter_key();
        if !in_probe_child {
            if super::is_nvenc_crash_breaker_tripped(Some(&adapter_key)) {
                return Err(NvencInitError::Permanent(format!(
                    "persistent NVENC crash circuit breaker is active for adapter \"{}\" ({adapter_key})",
                    adapter.fingerprint.adapter_name
                )));
            }
            // Ensure isolated out-of-process self-test has validated this adapter before the host
            // process ever loads or invokes `nvEncodeAPI64.dll` in-process (`BUG-CR-04`).
            let probed = probe_nvenc_codecs_for_adapter(adapter.luid);
            if super::is_nvenc_crash_breaker_tripped(Some(&adapter_key)) {
                return Err(NvencInitError::Permanent(format!(
                    "isolated NVENC self-test tripped crash circuit breaker for adapter \"{}\" ({adapter_key})",
                    adapter.fingerprint.adapter_name
                )));
            }
            if !probed.contains(&target_codec) {
                return Err(NvencInitError::Permanent(format!(
                    "isolated NVENC self-test reported {target_codec:?} unavailable on adapter \"{}\"",
                    adapter.fingerprint.adapter_name
                )));
            }
        }

        let inflight_guard = if in_probe_child {
            None
        } else {
            super::arm_global_nvenc_inflight_guard(&adapter_key, "init_and_first_frame")
        };

        let even_w = (width & !1).max(16);
        let even_h = (height & !1).max(16);
        let eff_fps = fps.clamp(1, 240);
        let eff_bps = bitrate_bps.clamp(150_000, 100_000_000);

        let module = load_nvenc_module().map_err(NvencInitError::Permanent)?;
        let (d3d11_device, d3d11_context, d3d11_op_lock) =
            acquire_shared_d3d11_device_with_lock_for_luid(adapter.luid)
                .map_err(NvencInitError::Permanent)?;
        let _op_guard = d3d11_op_lock.lock().unwrap_or_else(|e| e.into_inner());
        if unsafe { d3d11_device.GetDeviceRemovedReason() }.is_err() {
            evict_shared_d3d11_device_for_luid(adapter.luid);
            return Err(NvencInitError::Permanent(format!(
                "D3D11 device removed before NVENC init on adapter \"{}\" (luid=0x{:x})",
                adapter.fingerprint.adapter_name, adapter.luid
            )));
        }
        let (lib_owned, encoder) = open_nvenc_dx11_session_with_fallback(
            module,
            &d3d11_device,
            Some(target_codec),
            adapter.luid,
            Some(&adapter_key),
            &adapter.fingerprint.adapter_name,
        )?;
        // Arm `init_guard` immediately after session open (before `codec_to_nvenc_guid`) so the
        // native NVENC handle can never leak on any early error path.
        let mut init_guard = InitSessionGuard {
            device: &d3d11_device,
            adapter_luid: adapter.luid,
            adapter_key: &adapter_key,
            adapter_name: &adapter.fingerprint.adapter_name,
            lib: Some(lib_owned),
            encoder,
            armed: true,
        };
        let lib = &lib_owned;
        let codec_guid = codec_to_nvenc_guid(target_codec, lib.profile).ok_or_else(|| {
            NvencInitError::Permanent(format!(
                "Windows D3D11 NVENC v{} does not support codec {target_codec:?}",
                lib.profile.label()
            ))
        })?;

        let guids = match query_supported_encode_guids(
            lib,
            encoder,
            adapter.luid,
            Some(&adapter_key),
            &adapter.fingerprint.adapter_name,
        ) {
            Ok(g) => g,
            Err(msg) => {
                init_guard.armed = false;
                return Err(NvencInitError::Permanent(msg));
            }
        };
        if !guids.contains(&codec_guid) {
            return Err(NvencInitError::Permanent(format!(
                "adapter \"{}\" NVENC does not support {target_codec:?}",
                adapter.fingerprint.adapter_name
            )));
        }

        let caps_max_w = match query_cap(
            lib,
            encoder,
            codec_guid,
            NV_ENC_CAPS_WIDTH_MAX,
            adapter.luid,
            Some(&adapter_key),
            &adapter.fingerprint.adapter_name,
        ) {
            Ok(v) => v.filter(|&w| w > 0).map(|w| w as u32).unwrap_or(4096),
            Err(msg) => {
                init_guard.armed = false;
                return Err(NvencInitError::Permanent(msg));
            }
        };
        let caps_max_h = match query_cap(
            lib,
            encoder,
            codec_guid,
            NV_ENC_CAPS_HEIGHT_MAX,
            adapter.luid,
            Some(&adapter_key),
            &adapter.fingerprint.adapter_name,
        ) {
            Ok(v) => v.filter(|&h| h > 0).map(|h| h as u32).unwrap_or(4096),
            Err(msg) => {
                init_guard.armed = false;
                return Err(NvencInitError::Permanent(msg));
            }
        };
        if even_w > caps_max_w || even_h > caps_max_h {
            return Err(NvencInitError::Permanent(format!(
                "requested {even_w}x{even_h} exceeds NVENC max {caps_max_w}x{caps_max_h}"
            )));
        }
        let supports_dyn_res_change = match query_cap(
            lib,
            encoder,
            codec_guid,
            NV_ENC_CAPS_SUPPORT_DYN_RES_CHANGE,
            adapter.luid,
            Some(&adapter_key),
            &adapter.fingerprint.adapter_name,
        ) {
            Ok(v) => v.unwrap_or(1) != 0,
            Err(msg) => {
                init_guard.armed = false;
                return Err(NvencInitError::Permanent(msg));
            }
        };
        let supports_dyn_bitrate_change = match query_cap(
            lib,
            encoder,
            codec_guid,
            NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE,
            adapter.luid,
            Some(&adapter_key),
            &adapter.fingerprint.adapter_name,
        ) {
            Ok(v) => v.unwrap_or(1) != 0,
            Err(msg) => {
                init_guard.armed = false;
                return Err(NvencInitError::Permanent(msg));
            }
        };

        let max_encode_w = even_w.max(2560).min(caps_max_w);
        let max_encode_h = even_h.max(1440).min(caps_max_h);

        let mut preset_cfg = NvEncPresetConfig::new_for_profile(lib.profile);
        let mut ex_err: Option<String> = None;
        let preferred_preset_guid =
            select_nvenc_realtime_preset_for_effort(even_w, even_h, eff_fps, high_compression);
        let mut enhanced_rc = high_compression;
        let (chosen_preset_guid, chosen_tuning_info) =
            if let Some(get_ex) = lib.fn_list.nv_enc_get_encode_preset_config_ex {
                let mut picked = None;
                let preset_candidates: &[Guid] = if !high_compression
                    || preferred_preset_guid == NV_ENC_PRESET_P1_GUID
                {
                    &[NV_ENC_PRESET_P1_GUID]
                } else {
                    &[preferred_preset_guid, NV_ENC_PRESET_P1_GUID]
                };
                for &cand in preset_candidates {
                    preset_cfg = NvEncPresetConfig::new_for_profile(lib.profile);
                    let mut preset_exc_code: u32 = 0;
                    let st = unsafe {
                        kuku_nvenc_seh_get_encode_preset_config_ex(
                            get_ex,
                            encoder,
                            &codec_guid,
                            &cand,
                            NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
                            &mut preset_cfg,
                            &mut preset_exc_code,
                        )
                    };
                    if st == NV_ENC_ERR_SEH_CRASH {
                        init_guard.armed = false;
                        let msg = record_nvenc_seh_crash_and_trip_breaker(
                            "nvEncGetEncodePresetConfigEx",
                            preset_exc_code,
                            adapter.luid,
                            Some(&adapter_key),
                            &adapter.fingerprint.adapter_name,
                        );
                        return Err(NvencInitError::Permanent(msg));
                    }
                    if st == NV_ENC_SUCCESS {
                        picked = Some((cand, NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY));
                        break;
                    }
                    let err_tail = nvenc_last_error(&d3d11_device, adapter.luid, lib, encoder);
                    ex_err = Some(format!(
                        "nvEncGetEncodePresetConfigEx(v{}, ULL) failed: {} ({st}) {err_tail}",
                        lib.profile.label(),
                        nvenc_status_name(st)
                    ));
                }
                picked.unwrap_or((
                    NV_ENC_PRESET_LOW_LATENCY_HP_GUID,
                    NV_ENC_TUNING_INFO_UNDEFINED,
                ))
            } else {
                (
                    NV_ENC_PRESET_LOW_LATENCY_HP_GUID,
                    NV_ENC_TUNING_INFO_UNDEFINED,
                )
            };

        if chosen_tuning_info == NV_ENC_TUNING_INFO_UNDEFINED {
            let get_legacy = lib.fn_list.nv_enc_get_encode_preset_config.ok_or_else(|| {
                NvencInitError::Permanent(ex_err.clone().unwrap_or_else(|| {
                    "missing nvEncGetEncodePresetConfig in NVENC function list".into()
                }))
            })?;
            preset_cfg = NvEncPresetConfig::new_for_profile(lib.profile);
            let mut preset_exc_code: u32 = 0;
            let st = unsafe {
                kuku_nvenc_seh_get_encode_preset_config(
                    get_legacy,
                    encoder,
                    &codec_guid,
                    &chosen_preset_guid,
                    &mut preset_cfg,
                    &mut preset_exc_code,
                )
            };
            if st == NV_ENC_ERR_SEH_CRASH {
                init_guard.armed = false;
                let msg = record_nvenc_seh_crash_and_trip_breaker(
                    "nvEncGetEncodePresetConfig",
                    preset_exc_code,
                    adapter.luid,
                    Some(&adapter_key),
                    &adapter.fingerprint.adapter_name,
                );
                return Err(NvencInitError::Permanent(msg));
            }
            if st != NV_ENC_SUCCESS {
                let err_tail = nvenc_last_error(&d3d11_device, adapter.luid, lib, encoder);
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

        let explicit_qp_u32 = explicit_qp.map(|(lo, hi)| {
            let qmin = u32::from(lo).clamp(10, 36);
            let qmax = u32::from(hi).clamp(qmin + 4, 48);
            (qmin, qmax)
        });
        let eff_qp = Self::compute_effective_qp(even_w, even_h, eff_bps, explicit_qp_u32, false);

        let pinned_h264_level = nvenc_pinned_h264_level(even_w, even_h, eff_fps);

        let mut encode_config = Box::new(preset_cfg.preset_cfg);
        apply_nvenc_rc_and_codec_params_with_h264_level(
            lib.profile,
            target_codec,
            eff_fps,
            eff_bps,
            eff_qp,
            enhanced_rc,
            pinned_h264_level,
            &mut encode_config,
        );

        let mut init_params = Box::new(NvEncInitializeParams::new_directx(
            lib.profile,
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

        let init_fn = lib.fn_list.nv_enc_initialize_encoder.ok_or_else(|| {
            NvencInitError::Permanent("missing nvEncInitializeEncoder".to_owned())
        })?;
        let mut init_exc_code: u32 = 0;
        let mut init_st = unsafe {
            kuku_nvenc_seh_init_encoder(init_fn, encoder, &mut *init_params, &mut init_exc_code)
        };
        if init_st == NV_ENC_ERR_SEH_CRASH {
            init_guard.armed = false;
            let msg = record_nvenc_seh_crash_and_trip_breaker(
                "nvEncInitializeEncoder",
                init_exc_code,
                adapter.luid,
                Some(&adapter_key),
                &adapter.fingerprint.adapter_name,
            );
            return Err(NvencInitError::Permanent(msg));
        }
        if (init_st == NV_ENC_ERR_UNSUPPORTED_PARAM || init_st == NV_ENC_ERR_INVALID_PARAM)
            && enhanced_rc
        {
            enhanced_rc = false;
            if chosen_tuning_info == NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY
                && chosen_preset_guid != NV_ENC_PRESET_P1_GUID
                && let Some(get_ex) = lib.fn_list.nv_enc_get_encode_preset_config_ex
            {
                let mut fb_cfg = NvEncPresetConfig::new_for_profile(lib.profile);
                let mut fb_exc_code: u32 = 0;
                let fb_st = unsafe {
                    kuku_nvenc_seh_get_encode_preset_config_ex(
                        get_ex,
                        encoder,
                        &codec_guid,
                        &NV_ENC_PRESET_P1_GUID,
                        NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
                        &mut fb_cfg,
                        &mut fb_exc_code,
                    )
                };
                if fb_st == NV_ENC_ERR_SEH_CRASH {
                    init_guard.armed = false;
                    let msg = record_nvenc_seh_crash_and_trip_breaker(
                        "nvEncGetEncodePresetConfigEx(fallback)",
                        fb_exc_code,
                        adapter.luid,
                        Some(&adapter_key),
                        &adapter.fingerprint.adapter_name,
                    );
                    return Err(NvencInitError::Permanent(msg));
                }
                if fb_st == NV_ENC_SUCCESS {
                    *encode_config = fb_cfg.preset_cfg;
                    init_params.preset_guid = NV_ENC_PRESET_P1_GUID;
                }
            }
            apply_nvenc_rc_and_codec_params_with_h264_level(
                lib.profile,
                target_codec,
                eff_fps,
                eff_bps,
                eff_qp,
                false,
                pinned_h264_level,
                &mut encode_config,
            );
            init_params.encode_config = &raw mut *encode_config;
            init_exc_code = 0;
            init_st = unsafe {
                kuku_nvenc_seh_init_encoder(init_fn, encoder, &mut *init_params, &mut init_exc_code)
            };
            if init_st == NV_ENC_ERR_SEH_CRASH {
                init_guard.armed = false;
                let msg = record_nvenc_seh_crash_and_trip_breaker(
                    "nvEncInitializeEncoder(fallback)",
                    init_exc_code,
                    adapter.luid,
                    Some(&adapter_key),
                    &adapter.fingerprint.adapter_name,
                );
                return Err(NvencInitError::Permanent(msg));
            }
        }
        if init_st != NV_ENC_SUCCESS {
            let err_tail = nvenc_last_error(&d3d11_device, adapter.luid, lib, encoder);
            let msg = format!(
                "nvEncInitializeEncoder(DIRECTX {even_w}x{even_h}, {target_codec:?}) failed: {} ({init_st}) {err_tail}",
                nvenc_status_name(init_st)
            );
            return Err(if is_session_limit_error(init_st) {
                NvencInitError::SessionLimit(msg)
            } else {
                NvencInitError::Permanent(msg)
            });
        }

        // Create output bitstream buffer.
        let create_bs = lib.fn_list.nv_enc_create_bitstream_buffer.ok_or_else(|| {
            NvencInitError::Permanent("missing nvEncCreateBitstreamBuffer".to_owned())
        })?;
        let mut bs_param = NvEncCreateBitstreamBuffer {
            version: lib.profile.create_bitstream_buffer_ver(),
            ..Default::default()
        };
        let mut bs_exc_code: u32 = 0;
        let bs_st = unsafe {
            kuku_nvenc_seh_create_bitstream(create_bs, encoder, &mut bs_param, &mut bs_exc_code)
        };
        if bs_st == NV_ENC_ERR_SEH_CRASH {
            init_guard.armed = false;
            let msg = record_nvenc_seh_crash_and_trip_breaker(
                "nvEncCreateBitstreamBuffer",
                bs_exc_code,
                adapter.luid,
                Some(&adapter_key),
                &adapter.fingerprint.adapter_name,
            );
            return Err(NvencInitError::Permanent(msg));
        }
        if bs_st != NV_ENC_SUCCESS || bs_param.bitstream_buffer.is_null() {
            let err_tail = nvenc_last_error(&d3d11_device, adapter.luid, lib, encoder);
            let msg = format!(
                "nvEncCreateBitstreamBuffer failed: {} ({bs_st}) {err_tail}",
                nvenc_status_name(bs_st)
            );
            return Err(if is_session_limit_error(bs_st) {
                NvencInitError::SessionLimit(msg)
            } else {
                NvencInitError::Permanent(msg)
            });
        }

        let adapter_name = adapter.fingerprint.adapter_name.clone();

        init_guard.armed = false;
        let lib = init_guard.lib.take().unwrap_or(lib_owned);
        drop(init_guard);
        let mut inst = Self {
            lib,
            encoder,
            bitstream_buffer: bs_param.bitstream_buffer,
            video_csc: None,
            slots: Vec::with_capacity(NVENC_RING_SLOTS),
            gpu_tex_supports_video_out: false,
            slot_cursor: 0,
            nv12_scratch: Vec::new(),
            cached_av1_seq_header: Vec::new(),
            cached_h264_sps: Vec::new(),
            cached_h264_pps: Vec::new(),
            d3d11_context,
            d3d11_device,
            d3d11_op_lock: Arc::clone(&d3d11_op_lock),
            adapter_luid: adapter.luid,
            adapter_key,
            adapter_name,
            codec: target_codec,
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
            explicit_qp_bounds: explicit_qp_u32,
            applied_qp_bounds: eff_qp,
            pinned_h264_level,
            enhanced_rc,
            static_refinement_active: false,
            pending_reconfig: false,
            pending_fps_reconfig: false,
            poisoned: false,
            seh_crashed: false,
            last_rejected_reconfig: None,
            encode_config,
            init_params,
            frame_idx: 0,
            has_emitted_any_frame: false,
            first_frame_inflight_guard: inflight_guard,
        };

        if let Err(err) = inst.allocate_slots(even_w, even_h) {
            inst.poisoned = true;
            drop(_op_guard);
            return Err(NvencInitError::Permanent(err));
        }
        drop(_op_guard);

        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "video.encoder",
            &format!(
                "windows NVENC ready codec={target_codec:?} adapter=\"{}\" key={} display_out={} api=v{} {even_w}x{even_h}@{eff_fps}fps bps={eff_bps} max={max_encode_w}x{max_encode_h}",
                inst.adapter_name,
                inst.adapter_key,
                adapter.has_display_output,
                lib.profile.label()
            ),
        );
        Ok(inst)
    }

    fn compute_effective_qp(
        w: u32,
        h: u32,
        bps: u32,
        explicit_qp: Option<(u32, u32)>,
        is_static_refinement: bool,
    ) -> Option<(u8, u8)> {
        let (raw_qmin, raw_qmax) = explicit_qp?;
        let (_, auto_qmax, _) = crate::h264_vt::calc_h264_q_values(w, h, bps);
        let qmax = crate::h264_vt::effective_win_hw_qp_max_for_step(
            raw_qmax,
            auto_qmax,
            true,
            raw_qmin,
            bps,
            is_static_refinement,
        );
        Some((raw_qmin.min(51) as u8, qmax.max(raw_qmin).min(51) as u8))
    }

    fn nvenc_last_error_checked(&mut self) -> String {
        if self.is_device_removed() {
            self.poisoned = true;
            evict_shared_d3d11_device_for_luid(self.adapter_luid);
            return "driver=<device_removed>".to_owned();
        }
        nvenc_last_error(&self.d3d11_device, self.adapter_luid, &self.lib, self.encoder)
    }

    fn handle_nvenc_seh_crash(&mut self, op: &str, exc_code: u32) -> String {
        self.poisoned = true;
        self.seh_crashed = true;
        self.first_frame_inflight_guard = None;
        record_nvenc_seh_crash_and_trip_breaker(
            op,
            exc_code,
            self.adapter_luid,
            Some(&self.adapter_key),
            &self.adapter_name,
        )
    }

    fn unregister_all_slots(&mut self) {
        self.video_csc = None;
        let can_call_nvenc = !self.seh_crashed && !self.is_device_removed();
        if !can_call_nvenc && self.is_device_removed() {
            self.poisoned = true;
            evict_shared_d3d11_device_for_luid(self.adapter_luid);
        }
        if can_call_nvenc
            && let Some(unreg) = self.lib.fn_list.nv_enc_unregister_resource
            && !self.encoder.is_null()
        {
            let mut seh_fault: Option<u32> = None;
            for slot in &mut self.slots {
                if !slot.registered_resource.is_null() {
                    if seh_fault.is_none() && unsafe { self.d3d11_device.GetDeviceRemovedReason() }.is_ok() {
                        let mut exc_code: u32 = 0;
                        let st = unsafe {
                            kuku_nvenc_seh_unregister_resource(
                                unreg,
                                self.encoder,
                                slot.registered_resource,
                                &mut exc_code,
                            )
                        };
                        if st == NV_ENC_ERR_SEH_CRASH {
                            seh_fault = Some(exc_code);
                        }
                    }
                    slot.registered_resource = ptr::null_mut();
                }
            }
            if let Some(exc_code) = seh_fault {
                let _ = self.handle_nvenc_seh_crash("nvEncUnregisterResource", exc_code);
            }
        } else {
            for slot in &mut self.slots {
                slot.registered_resource = ptr::null_mut();
            }
        }
        self.slots.clear();
        self.slot_cursor = 0;
    }

    fn allocate_slots(&mut self, even_w: u32, even_h: u32) -> Result<(), String> {
        self.unregister_all_slots();
        let reg_fn = self
            .lib
            .fn_list
            .nv_enc_register_resource
            .ok_or_else(|| "missing nvEncRegisterResource".to_owned())?;

        let sample_desc = DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        };
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: even_w,
            Height: even_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: sample_desc,
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
        };
        let gpu_desc_rt = D3D11_TEXTURE2D_DESC {
            Width: even_w,
            Height: even_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: sample_desc,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let gpu_desc_sr = D3D11_TEXTURE2D_DESC {
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..gpu_desc_rt
        };
        let mut supports_video_out = true;

        for idx in 0..NVENC_RING_SLOTS {
            let mut staging_opt: Option<ID3D11Texture2D> = None;
            let mut gpu_opt: Option<ID3D11Texture2D> = None;
            unsafe {
                self.d3d11_device
                    .CreateTexture2D(&staging_desc, None, Some(&mut staging_opt))
                    .map_err(|e| format!("CreateTexture2D staging[{idx}] ({even_w}x{even_h}) failed: {e}"))?;
                if self
                    .d3d11_device
                    .CreateTexture2D(&gpu_desc_rt, None, Some(&mut gpu_opt))
                    .is_err()
                {
                    supports_video_out = false;
                    self.d3d11_device
                        .CreateTexture2D(&gpu_desc_sr, None, Some(&mut gpu_opt))
                        .map_err(|e| {
                            format!("CreateTexture2D gpu[{idx}] ({even_w}x{even_h}) failed: {e}")
                        })?;
                }
            }
            let staging_tex = staging_opt
                .ok_or_else(|| format!("CreateTexture2D staging[{idx}] returned null"))?;
            let gpu_tex =
                gpu_opt.ok_or_else(|| format!("CreateTexture2D gpu[{idx}] returned null"))?;

            let mut reg_params = NvEncRegisterResource {
                version: self.lib.profile.register_resource_ver(),
                resource_type: NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX,
                width: even_w,
                height: even_h,
                pitch: 0,
                sub_resource_index: 0,
                resource_to_register: gpu_tex.as_raw(),
                buffer_format: NV_ENC_BUFFER_FORMAT_NV12,
                buffer_usage: NV_ENC_INPUT_IMAGE,
                ..Default::default()
            };
            let mut reg_exc_code: u32 = 0;
            let st = unsafe {
                kuku_nvenc_seh_register_resource(
                    reg_fn,
                    self.encoder,
                    &mut reg_params,
                    &mut reg_exc_code,
                )
            };
            if st == NV_ENC_ERR_SEH_CRASH {
                return Err(self.handle_nvenc_seh_crash("nvEncRegisterResource", reg_exc_code));
            }
            if st != NV_ENC_SUCCESS || reg_params.registered_resource.is_null() {
                let err_tail = self.nvenc_last_error_checked();
                return Err(format!(
                    "nvEncRegisterResource(DIRECTX slot={idx} {even_w}x{even_h}) failed: {} ({st}) {err_tail}",
                    nvenc_status_name(st)
                ));
            }
            self.slots.push(D3d11NvencSlot {
                staging_tex,
                gpu_tex,
                registered_resource: reg_params.registered_resource,
            });
        }
        self.gpu_tex_supports_video_out = supports_video_out;
        Ok(())
    }

    pub(crate) fn d3d11_device(&self) -> &ID3D11Device {
        &self.d3d11_device
    }

    pub(crate) fn is_device_removed(&self) -> bool {
        unsafe { self.d3d11_device.GetDeviceRemovedReason() }.is_err()
    }

    pub(crate) fn is_poisoned(&self) -> bool {
        self.poisoned || self.slots.is_empty() || self.encoder.is_null()
    }

    fn check_device_healthy(&mut self) -> Result<(), String> {
        if self.poisoned || self.slots.is_empty() || self.encoder.is_null() {
            return Err("NVENC encoder session is poisoned or has no active slots".into());
        }
        if self.is_device_removed() {
            self.poisoned = true;
            evict_shared_d3d11_device_for_luid(self.adapter_luid);
            return Err(format!(
                "D3D11 device removed (TDR) on adapter \"{}\" (luid=0x{:x})",
                self.adapter_name, self.adapter_luid
            ));
        }
        Ok(())
    }

    pub(crate) fn adapter_luid(&self) -> u64 {
        self.adapter_luid
    }

    pub(crate) fn adapter_key(&self) -> &str {
        &self.adapter_key
    }

    pub(crate) fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    pub(crate) fn wire_codec(&self) -> VideoFrameCodec {
        self.codec
    }

    pub(crate) fn is_hevc(&self) -> bool {
        self.codec == VideoFrameCodec::HevcAnnexB
    }

    pub(crate) fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub(crate) fn bitrate_bps(&self) -> u32 {
        self.bitrate_bps
    }

    pub(crate) fn fps(&self) -> u32 {
        self.fps
    }

    pub(crate) fn explicit_qp_u8(&self) -> Option<(u8, u8)> {
        self.explicit_qp_bounds
            .map(|(lo, hi)| (lo.min(51) as u8, hi.min(51) as u8))
    }

    pub(crate) fn is_warming_up(&self) -> bool {
        !self.has_emitted_any_frame
    }

    pub(crate) fn supports_dimensions_reconfig(&self, w: u32, h: u32) -> bool {
        self.supports_dyn_res_change && w <= self.max_encode_w && h <= self.max_encode_h
    }

    pub(crate) fn max_encode_dims(&self) -> (u32, u32) {
        (self.max_encode_w, self.max_encode_h)
    }

    pub(crate) fn set_bitrate(&mut self, bitrate_bps: u32) {
        let clamped = bitrate_bps.clamp(150_000, 100_000_000);
        let min_delta = if self.is_hevc() {
            (self.bitrate_bps / 12).clamp(120_000, 600_000)
        } else {
            (self.bitrate_bps / 16).clamp(80_000, 500_000)
        };
        if !self.static_refinement_active && clamped.abs_diff(self.bitrate_bps) < min_delta {
            return;
        }
        self.bitrate_bps = clamped;
        self.pending_reconfig = true;
    }

    pub(crate) fn set_fps(&mut self, fps: u32) {
        let clamped = fps.clamp(1, 240);
        if clamped == self.fps {
            return;
        }
        self.fps = clamped;
        self.pending_reconfig = true;
        self.pending_fps_reconfig = clamped != self.applied_fps;
    }

    pub(crate) fn set_quality_bounds_for_step(
        &mut self,
        qp_min: u8,
        qp_max: u8,
        is_static_refinement: bool,
    ) {
        let raw_qmin = u32::from(qp_min).clamp(10, 36);
        let raw_qmax = u32::from(qp_max).clamp(raw_qmin + 4, 48);
        let changed = self.explicit_qp_bounds != Some((raw_qmin, raw_qmax))
            || self.static_refinement_active != is_static_refinement;
        self.explicit_qp_bounds = Some((raw_qmin, raw_qmax));
        self.static_refinement_active = is_static_refinement;
        if changed {
            self.pending_reconfig = true;
        }
    }

    /// Applies pending live NVENC reconfiguration. Returns `Ok(true)` when the reconfigure altered
    /// FPS or reset the encoder (signaling the caller to also set `FORCEIDR | OUTPUT_SPSPPS` on
    /// the immediately following `nvEncEncodePicture` so decoders never observe a mid-GOP SPS
    /// VUI/HRD timing change without an IDR).
    fn apply_live_reconfigure(&mut self, force_reset_with_idr: bool) -> Result<bool, String> {
        if self.encoder.is_null() || self.poisoned {
            return Err("NVENC encoder session is poisoned".into());
        }
        if self.is_device_removed() {
            self.poisoned = true;
            evict_shared_d3d11_device_for_luid(self.adapter_luid);
            return Err(format!(
                "D3D11 device removed before nvEncReconfigureEncoder on adapter \"{}\" (luid=0x{:x})",
                self.adapter_name, self.adapter_luid
            ));
        }
        let desired_qp = Self::compute_effective_qp(
            self.width,
            self.height,
            self.bitrate_bps,
            self.explicit_qp_bounds,
            self.static_refinement_active,
        );
        let key = ReconfigKey {
            bitrate_bps: self.bitrate_bps,
            fps: self.fps,
            qp_bounds: desired_qp,
        };
        if !force_reset_with_idr {
            if !self.supports_dyn_bitrate_change {
                self.pending_fps_reconfig = false;
                return Ok(false);
            }
            if self.applied_bitrate_bps == key.bitrate_bps
                && self.applied_fps == key.fps
                && self.applied_qp_bounds == key.qp_bounds
            {
                self.pending_fps_reconfig = false;
                return Ok(false);
            }
            if self.last_rejected_reconfig == Some(key) {
                self.pending_fps_reconfig = false;
                return Ok(false);
            }
        }
        let Some(reconfig_fn) = self.lib.fn_list.nv_enc_reconfigure_encoder else {
            return Err("missing nvEncReconfigureEncoder".to_owned());
        };

        let fps_changed = self.pending_fps_reconfig || self.fps != self.applied_fps;
        let next_h264_level = if force_reset_with_idr {
            nvenc_pinned_h264_level(self.width, self.height, self.fps)
        } else {
            nvenc_effective_pinned_h264_level(
                self.pinned_h264_level,
                self.width,
                self.height,
                self.fps,
            )
        };

        let prev_cfg = *self.encode_config;
        let prev_init = *self.init_params;
        apply_nvenc_rc_and_codec_params_with_h264_level(
            self.lib.profile,
            self.codec,
            self.fps,
            self.bitrate_bps,
            desired_qp,
            self.enhanced_rc,
            next_h264_level,
            &mut self.encode_config,
        );
        self.init_params.encode_width = self.width;
        self.init_params.encode_height = self.height;
        self.init_params.dar_width = self.width;
        self.init_params.dar_height = self.height;
        self.init_params.frame_rate_num = self.fps;
        self.init_params.frame_rate_den = 1;
        self.init_params.encode_config = &raw mut *self.encode_config;

        let mut reconf = NvEncReconfigureParams {
            version: self.lib.profile.reconfig_params_ver(),
            re_init_encode_params: *self.init_params,
            flags: nvenc_reconfig_flags(force_reset_with_idr, fps_changed),
            ..Default::default()
        };
        let mut reconf_exc_code: u32 = 0;
        let st = unsafe {
            kuku_nvenc_seh_reconfigure(reconfig_fn, self.encoder, &mut reconf, &mut reconf_exc_code)
        };
        if st == NV_ENC_ERR_SEH_CRASH {
            *self.encode_config = prev_cfg;
            *self.init_params = prev_init;
            self.init_params.encode_config = &raw mut *self.encode_config;
            self.pending_fps_reconfig = false;
            return Err(self.handle_nvenc_seh_crash("nvEncReconfigureEncoder", reconf_exc_code));
        }
        if st != NV_ENC_SUCCESS {
            *self.encode_config = prev_cfg;
            *self.init_params = prev_init;
            self.init_params.encode_config = &raw mut *self.encode_config;
            self.pending_fps_reconfig = false;
            if !force_reset_with_idr {
                self.last_rejected_reconfig = Some(key);
            }
            let err_tail = self.nvenc_last_error_checked();
            return Err(format!(
                "nvEncReconfigureEncoder(DIRECTX {}x{} bps={} fps={}) failed: {} ({st}) {err_tail}",
                self.width,
                self.height,
                self.bitrate_bps,
                self.fps,
                nvenc_status_name(st)
            ));
        }

        self.applied_bitrate_bps = self.bitrate_bps;
        self.applied_fps = self.fps;
        self.applied_qp_bounds = desired_qp;
        self.pinned_h264_level = next_h264_level;
        self.pending_fps_reconfig = false;
        self.last_rejected_reconfig = None;
        Ok(force_reset_with_idr || fps_changed)
    }

    pub(crate) fn reconfigure_dimensions(&mut self, width: u32, height: u32) -> Result<(), String> {
        self.check_device_healthy()?;
        let even_w = (width & !1).max(16);
        let even_h = (height & !1).max(16);
        if even_w == self.width && even_h == self.height {
            return Ok(());
        }
        if !self.supports_dimensions_reconfig(even_w, even_h) {
            return Err(format!(
                "NVENC session max {}x{} cannot dynamically resize to {even_w}x{even_h}",
                self.max_encode_w, self.max_encode_h
            ));
        }
        let op_lock = Arc::clone(&self.d3d11_op_lock);
        let _op_guard = op_lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_device_removed() {
            self.poisoned = true;
            evict_shared_d3d11_device_for_luid(self.adapter_luid);
            return Err(format!(
                "D3D11 device removed before reconfigure_dimensions on adapter \"{}\" (luid=0x{:x})",
                self.adapter_name, self.adapter_luid
            ));
        }

        // Flush any queued D3D11 commands and unregister existing D3D11 input resources BEFORE
        // `nvEncReconfigureEncoder(RESET_ENCODER)` so NVENC never dereferences stale-dimension
        // surfaces across encoder reset (`BUG-CR-04`).
        unsafe {
            self.d3d11_context.Flush();
        }
        self.unregister_all_slots();
        if self.seh_crashed || self.is_device_removed() {
            self.poisoned = true;
            evict_shared_d3d11_device_for_luid(self.adapter_luid);
            return Err(format!(
                "D3D11 device removed or NVENC SEH faulted after unregister_all_slots in reconfigure_dimensions on adapter \"{}\" (luid=0x{:x})",
                self.adapter_name, self.adapter_luid
            ));
        }
        self.width = even_w;
        self.height = even_h;
        self.cached_h264_sps.clear();
        self.cached_h264_pps.clear();
        if let Err(err) = self.apply_live_reconfigure(true) {
            self.poisoned = true;
            return Err(err);
        }
        if let Err(err) = self.allocate_slots(even_w, even_h) {
            self.poisoned = true;
            return Err(err);
        }
        self.frame_idx = 0;
        self.has_emitted_any_frame = false;
        self.pending_reconfig = false;
        self.pending_fps_reconfig = false;
        Ok(())
    }

    fn encode_current_slot_locked(
        &mut self,
        slot_idx: usize,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool, u32, u32), String> {
        self.check_device_healthy()?;
        if slot_idx >= self.slots.len() {
            self.poisoned = true;
            return Err("NVENC slot index out of bounds".into());
        }
        let slot = &self.slots[slot_idx];
        // Copy CPU-updated staging texture to GPU default texture and flush immediate context
        // before handing the GPU resource to NVENC (`BUG-CR-04`).
        unsafe {
            self.d3d11_context
                .CopyResource(&slot.gpu_tex, &slot.staging_tex);
            self.d3d11_context.Flush();
        }
        self.encode_current_slot_gpu_ready_locked(slot_idx, force_keyframe)
    }

    fn encode_current_slot_gpu_ready_locked(
        &mut self,
        slot_idx: usize,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool, u32, u32), String> {
        self.check_device_healthy()?;
        if slot_idx >= self.slots.len() {
            self.poisoned = true;
            return Err("NVENC slot index out of bounds".into());
        }
        // Defer live `nvEncReconfigureEncoder` until after Frame 0 succeeds (`BUG-CR-04`).
        let mut reconfig_forced_idr = false;
        if super::should_apply_live_nvenc_reconfig(
            self.pending_reconfig,
            self.has_emitted_any_frame,
            self.frame_idx,
            self.poisoned,
        ) {
            self.pending_reconfig = false;
            match self.apply_live_reconfigure(false) {
                Ok(need_idr) => {
                    reconfig_forced_idr = need_idr;
                }
                Err(err) => {
                    if self.seh_crashed || self.poisoned || self.is_device_removed() {
                        self.poisoned = true;
                        evict_shared_d3d11_device_for_luid(self.adapter_luid);
                        return Err(err);
                    }
                }
            }
        }
        self.check_device_healthy()?;
        let slot_registered = self.slots[slot_idx].registered_resource;
        let map_fn = self
            .lib
            .fn_list
            .nv_enc_map_input_resource
            .ok_or_else(|| "missing nvEncMapInputResource".to_owned())?;
        let encode_fn = self
            .lib
            .fn_list
            .nv_enc_encode_picture
            .ok_or_else(|| "missing nvEncEncodePicture".to_owned())?;
        let lock_fn = self
            .lib
            .fn_list
            .nv_enc_lock_bitstream
            .ok_or_else(|| "missing nvEncLockBitstream".to_owned())?;

        let mut map_params = NvEncMapInputResource {
            version: self.lib.profile.map_input_resource_ver(),
            registered_resource: slot_registered,
            ..Default::default()
        };
        let mut map_exc_code: u32 = 0;
        let map_st = unsafe {
            kuku_nvenc_seh_map_input(map_fn, self.encoder, &mut map_params, &mut map_exc_code)
        };
        if map_st == NV_ENC_ERR_SEH_CRASH {
            return Err(self.handle_nvenc_seh_crash("nvEncMapInputResource", map_exc_code));
        }
        if map_st != NV_ENC_SUCCESS || map_params.mapped_resource.is_null() {
            let err_tail = self.nvenc_last_error_checked();
            return Err(format!(
                "nvEncMapInputResource(DIRECTX) failed: {} ({map_st}) {err_tail}",
                nvenc_status_name(map_st)
            ));
        }
        let mut map_guard = MappedInputGuard {
            device: &self.d3d11_device,
            adapter_luid: self.adapter_luid,
            adapter_key: &self.adapter_key,
            adapter_name: &self.adapter_name,
            lib: &self.lib,
            encoder: self.encoder,
            mapped: map_params.mapped_resource,
        };

        if unsafe { self.d3d11_device.GetDeviceRemovedReason() }.is_err() {
            drop(map_guard);
            self.poisoned = true;
            evict_shared_d3d11_device_for_luid(self.adapter_luid);
            return Err(format!(
                "D3D11 device removed before nvEncEncodePicture on adapter \"{}\" (luid=0x{:x})",
                self.adapter_name, self.adapter_luid
            ));
        }

        let force_idr = force_keyframe || reconfig_forced_idr || self.frame_idx == 0;
        let encode_pic_flags = if force_idr {
            NV_ENC_PIC_FLAG_FORCEIDR | NV_ENC_PIC_FLAG_OUTPUT_SPSPPS
        } else {
            0
        };
        let frame_idx_u32 = self.frame_idx as u32;
        let frame_dur = (1_000_000u64 / u64::from(self.fps.max(1))).max(1);
        let mut pic = NvEncPicParams {
            version: self.lib.profile.pic_params_ver(),
            input_width: self.width,
            input_height: self.height,
            input_pitch: 0,
            encode_pic_flags,
            frame_idx: frame_idx_u32,
            input_time_stamp: self.frame_idx.saturating_mul(frame_dur),
            input_duration: frame_dur,
            input_buffer: map_params.mapped_resource,
            output_bitstream: self.bitstream_buffer,
            completion_event: ptr::null_mut(),
            buffer_fmt: map_params.mapped_buffer_fmt,
            picture_struct: NV_ENC_PIC_STRUCT_FRAME,
            picture_type: if force_idr { NV_ENC_PIC_TYPE_IDR } else { 0 },
            ..Default::default()
        };

        let mut enc_exc_code: u32 = 0;
        let enc_st = unsafe {
            kuku_nvenc_seh_encode_picture(encode_fn, self.encoder, &mut pic, &mut enc_exc_code)
        };
        if enc_st == NV_ENC_ERR_SEH_CRASH {
            map_guard.mapped = ptr::null_mut();
            drop(map_guard);
            return Err(self.handle_nvenc_seh_crash("nvEncEncodePicture", enc_exc_code));
        }
        if enc_st == NV_ENC_ERR_NEED_MORE_INPUT {
            drop(map_guard);
            self.frame_idx = self.frame_idx.wrapping_add(1);
            return Ok((Vec::new(), false, self.width, self.height));
        }
        if enc_st != NV_ENC_SUCCESS {
            drop(map_guard);
            let err_tail = self.nvenc_last_error_checked();
            return Err(format!(
                "nvEncEncodePicture(DIRECTX {codec:?}) failed: {} ({enc_st}) {err_tail}",
                nvenc_status_name(enc_st),
                codec = self.codec
            ));
        }

        if unsafe { self.d3d11_device.GetDeviceRemovedReason() }.is_err() {
            drop(map_guard);
            self.poisoned = true;
            evict_shared_d3d11_device_for_luid(self.adapter_luid);
            return Err(format!(
                "D3D11 device removed before nvEncLockBitstream on adapter \"{}\" (luid=0x{:x})",
                self.adapter_name, self.adapter_luid
            ));
        }

        let mut lock = NvEncLockBitstream {
            version: self.lib.profile.lock_bitstream_ver(),
            output_bitstream: self.bitstream_buffer,
            ..Default::default()
        };
        let mut lock_exc_code: u32 = 0;
        let lock_st = unsafe {
            kuku_nvenc_seh_lock_bitstream(lock_fn, self.encoder, &mut lock, &mut lock_exc_code)
        };
        if lock_st == NV_ENC_ERR_SEH_CRASH {
            map_guard.mapped = ptr::null_mut();
            drop(map_guard);
            return Err(self.handle_nvenc_seh_crash("nvEncLockBitstream", lock_exc_code));
        }
        if lock_st != NV_ENC_SUCCESS {
            drop(map_guard);
            let err_tail = self.nvenc_last_error_checked();
            return Err(format!(
                "nvEncLockBitstream(DIRECTX) failed: {} ({lock_st}) {err_tail}",
                nvenc_status_name(lock_st)
            ));
        }
        let lock_guard = LockedBitstreamGuard {
            device: &self.d3d11_device,
            adapter_luid: self.adapter_luid,
            adapter_key: &self.adapter_key,
            adapter_name: &self.adapter_name,
            lib: &self.lib,
            encoder: self.encoder,
            bitstream_buf: self.bitstream_buffer,
            locked: true,
        };

        let byte_len = lock.bitstream_size_in_bytes as usize;
        let raw_out = if byte_len > 0 && !lock.bitstream_buffer_ptr.is_null() {
            unsafe {
                std::slice::from_raw_parts(lock.bitstream_buffer_ptr.cast::<u8>(), byte_len)
                    .to_vec()
            }
        } else {
            Vec::new()
        };
        let locked_picture_type = lock.picture_type;
        drop(lock_guard);
        drop(map_guard);
        let mut is_keyframe = force_idr
            || locked_picture_type == NV_ENC_PIC_TYPE_IDR
            || locked_picture_type == NV_ENC_PIC_TYPE_I;
        let out = if self.codec == VideoFrameCodec::H264AnnexB {
            if raw_out.is_empty() {
                is_keyframe = false;
                raw_out
            } else {
                // Strict H.264 IDR (`NAL 5`) truth (`fb_7b04c0e6` / `#127`): never trust
                // `NV_ENC_PIC_TYPE_I` or `force_idr` alone when the bitstream only carries
                // non-IDR `NAL 1` slices, and cache/prepend `SPS` + `PPS` if an IDR lacks them.
                match crate::h264_vt::normalize_mf_h264_annex_b_with_clean_point(
                    &raw_out,
                    &mut self.cached_h264_sps,
                    &mut self.cached_h264_pps,
                    false,
                ) {
                    Some((norm, norm_idr)) => {
                        is_keyframe = norm_idr && crate::h264_vt::annex_b_has_h264_idr(&norm);
                        norm
                    }
                    None => {
                        is_keyframe = crate::h264_vt::annex_b_has_h264_idr(&raw_out);
                        raw_out
                    }
                }
            }
        } else if self.codec == VideoFrameCodec::Av1 && !raw_out.is_empty() {
            match crate::h264_vt::normalize_mf_av1_with_clean_point(
                &raw_out,
                &mut self.cached_av1_seq_header,
                is_keyframe,
            ) {
                Some((norm, norm_kf)) => {
                    is_keyframe = norm_kf;
                    norm
                }
                None => raw_out,
            }
        } else {
            raw_out
        };
        self.frame_idx = self.frame_idx.wrapping_add(1);
        if !out.is_empty() {
            self.has_emitted_any_frame = true;
            // Frame 0 succeeded cleanly: disarm the persistent in-flight crash sentinel.
            self.first_frame_inflight_guard = None;
        }
        Ok((out, is_keyframe, self.width, self.height))
    }

    pub(crate) fn encode_nv12(
        &mut self,
        nv12: &[u8],
        w: u32,
        h: u32,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool, u32, u32), String> {
        self.check_device_healthy()?;
        if w < 16 || h < 16 || (w & 1) != 0 || (h & 1) != 0 || w > 4096 || h > 4096 {
            return Err(format!("invalid even NV12 dimensions {w}x{h}"));
        }
        let needed = (w as usize)
            .checked_mul(h as usize)
            .and_then(|y| y.checked_add(y / 2))
            .ok_or_else(|| "NV12 size overflow".to_owned())?;
        if nv12.len() < needed {
            return Err("NV12 frame shorter than expected dimensions".into());
        }
        if w != self.width || h != self.height {
            self.reconfigure_dimensions(w, h)?;
        }

        let op_lock = Arc::clone(&self.d3d11_op_lock);
        let _op_guard = op_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.check_device_healthy()?;

        let slot_idx = self.slot_cursor % self.slots.len();
        self.slot_cursor = self.slot_cursor.wrapping_add(1);
        let dw = self.width as usize;
        let dh = self.height as usize;

        {
            let staging_tex = &self.slots[slot_idx].staging_tex;
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                self.d3d11_context
                    .Map(staging_tex, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped))
                    .map_err(|e| format!("ID3D11DeviceContext::Map(NV12) failed: {e}"))?;
            }
            let _map_guard = StagingMapGuard {
                ctx: &self.d3d11_context,
                tex: staging_tex,
                mapped: true,
            };
            let pitch = mapped.RowPitch as usize;
            if pitch < dw || mapped.pData.is_null() {
                return Err(format!("invalid D3D11 NV12 RowPitch={pitch} for width={dw}"));
            }
            let total_rows = dh + dh / 2;
            let dst = unsafe {
                std::slice::from_raw_parts_mut(mapped.pData.cast::<u8>(), pitch * total_rows)
            };
            let y_bytes = dw * dh;
            for row in 0..dh {
                let d_off = row * pitch;
                let s_off = row * dw;
                dst[d_off..d_off + dw].copy_from_slice(&nv12[s_off..s_off + dw]);
                if pitch > dw {
                    dst[d_off + dw..d_off + pitch].fill(0x10);
                }
            }
            for row in 0..(dh / 2) {
                let d_off = (dh + row) * pitch;
                let s_off = y_bytes + row * dw;
                dst[d_off..d_off + dw].copy_from_slice(&nv12[s_off..s_off + dw]);
                if pitch > dw {
                    dst[d_off + dw..d_off + pitch].fill(0x80);
                }
            }
        }
        self.encode_current_slot_locked(slot_idx, force_keyframe)
    }

    pub(crate) fn encode_rgba_scaled(
        &mut self,
        rgba: &[u8],
        src_w: u32,
        src_h: u32,
        max_short_edge_px: u32,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool, u32, u32), String> {
        self.check_device_healthy()?;
        let (even_w, even_h) =
            crate::h264_vt::compute_scaled_even_dims(src_w, src_h, max_short_edge_px);
        if even_w != self.width || even_h != self.height {
            self.reconfigure_dimensions(even_w, even_h)?;
        }

        let op_lock = Arc::clone(&self.d3d11_op_lock);
        let _op_guard = op_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.check_device_healthy()?;

        let slot_idx = self.slot_cursor % self.slots.len();
        self.slot_cursor = self.slot_cursor.wrapping_add(1);
        let dw = self.width as usize;
        let dh = self.height as usize;

        {
            let staging_tex = &self.slots[slot_idx].staging_tex;
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                self.d3d11_context
                    .Map(staging_tex, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped))
                    .map_err(|e| format!("ID3D11DeviceContext::Map(RGBA) failed: {e}"))?;
            }
            let _map_guard = StagingMapGuard {
                ctx: &self.d3d11_context,
                tex: staging_tex,
                mapped: true,
            };
            let pitch = mapped.RowPitch as usize;
            if pitch < dw || mapped.pData.is_null() {
                return Err(format!("invalid D3D11 NV12 RowPitch={pitch} for width={dw}"));
            }
            let total_rows = dh + dh / 2;
            let dst = unsafe {
                std::slice::from_raw_parts_mut(mapped.pData.cast::<u8>(), pitch * total_rows)
            };
            crate::h264_vt::rgba_to_nv12_scaled_strided_into_slice(
                rgba,
                (src_w, src_h),
                (self.width, self.height),
                pitch,
                dst,
                &mut self.nv12_scratch,
            )?;
        }
        self.encode_current_slot_locked(slot_idx, force_keyframe)
    }

    fn ensure_video_csc(&mut self, src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Result<(), String> {
        if !self.gpu_tex_supports_video_out {
            return Err("D3D11 NV12 gpu_tex does not support VideoProcessor output".into());
        }
        if let Some(ref csc) = self.video_csc
            && csc.src_dims == (src_w, src_h)
            && csc.dst_dims == (dst_w, dst_h)
            && csc.out_views.len() == self.slots.len()
        {
            return Ok(());
        }
        self.video_csc = None;
        let video_device: ID3D11VideoDevice = self
            .d3d11_device
            .cast()
            .map_err(|e| format!("ID3D11VideoDevice unavailable: {e}"))?;
        let video_context: ID3D11VideoContext = self
            .d3d11_context
            .cast()
            .map_err(|e| format!("ID3D11VideoContext unavailable: {e}"))?;
        let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL {
                Numerator: 60,
                Denominator: 1,
            },
            InputWidth: src_w,
            InputHeight: src_h,
            OutputFrameRate: DXGI_RATIONAL {
                Numerator: 60,
                Denominator: 1,
            },
            OutputWidth: dst_w,
            OutputHeight: dst_h,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        let enumerator = unsafe { video_device.CreateVideoProcessorEnumerator(&content_desc) }
            .map_err(|e| format!("CreateVideoProcessorEnumerator failed: {e}"))?;
        let in_support = unsafe { enumerator.CheckVideoProcessorFormat(DXGI_FORMAT_B8G8R8A8_UNORM) }
            .map_err(|e| format!("CheckVideoProcessorFormat(BGRA) failed: {e}"))?;
        if (in_support & (D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT.0 as u32)) == 0 {
            return Err(format!(
                "D3D11 VideoProcessor does not support BGRA input (flags=0x{in_support:x})"
            ));
        }
        let out_support = unsafe { enumerator.CheckVideoProcessorFormat(DXGI_FORMAT_NV12) }
            .map_err(|e| format!("CheckVideoProcessorFormat(NV12) failed: {e}"))?;
        if (out_support & (D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT.0 as u32)) == 0 {
            return Err(format!(
                "D3D11 VideoProcessor does not support NV12 output (flags=0x{out_support:x})"
            ));
        }
        let processor = unsafe { video_device.CreateVideoProcessor(&enumerator, 0) }
            .map_err(|e| format!("CreateVideoProcessor failed: {e}"))?;

        let mut out_views = Vec::with_capacity(self.slots.len());
        let vp_out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        for slot in &self.slots {
            let mut out_opt: Option<ID3D11VideoProcessorOutputView> = None;
            unsafe {
                video_device
                    .CreateVideoProcessorOutputView(
                        &slot.gpu_tex,
                        &enumerator,
                        &vp_out_desc,
                        Some(&mut out_opt),
                    )
                    .map_err(|e| format!("CreateVideoProcessorOutputView failed: {e}"))?;
            }
            out_views.push(
                out_opt.ok_or_else(|| "CreateVideoProcessorOutputView returned null".to_owned())?,
            );
        }

        // Full-range RGB input -> BT.709 studio-swing YCbCr output (`YCbCr_Matrix=1 | Nominal_Range=1`).
        unsafe {
            video_context.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            let in_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
            let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: (1 << 2) | (1 << 4),
            };
            video_context.VideoProcessorSetStreamColorSpace(&processor, 0, &in_cs);
            video_context.VideoProcessorSetOutputColorSpace(&processor, &out_cs);
        }

        self.video_csc = Some(D3d11VideoCscState {
            video_device,
            video_context,
            enumerator,
            processor,
            out_views,
            in_views: Vec::with_capacity(4),
            src_dims: (src_w, src_h),
            dst_dims: (dst_w, dst_h),
        });
        Ok(())
    }

    /// Zero-copy same-GPU encode path (`docs/37` W3.3): converts a BGRA `ID3D11Texture2D` on the
    /// exact same `ID3D11Device` directly into the registered NV12 `gpu_tex` via hardware
    /// `ID3D11VideoProcessor::VideoProcessorBlt` (zero CPU readback / upload).
    pub(crate) fn encode_d3d11_bgra_texture(
        &mut self,
        src_tex: &ID3D11Texture2D,
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool, u32, u32), String> {
        self.check_device_healthy()?;
        let src_dev = unsafe { src_tex.GetDevice() }
            .map_err(|e| format!("src_tex GetDevice failed: {e}"))?;
        if src_dev.as_raw() != self.d3d11_device.as_raw() {
            return Err("src_tex belongs to a different ID3D11Device".into());
        }
        let even_w = (dst_w & !1).max(16);
        let even_h = (dst_h & !1).max(16);
        if even_w != self.width || even_h != self.height {
            self.reconfigure_dimensions(even_w, even_h)?;
        }

        let op_lock = Arc::clone(&self.d3d11_op_lock);
        let _op_guard = op_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.check_device_healthy()?;

        self.ensure_video_csc(src_w, src_h, even_w, even_h)?;
        let slot_idx = self.slot_cursor % self.slots.len();
        self.slot_cursor = self.slot_cursor.wrapping_add(1);

        {
            let csc = self
                .video_csc
                .as_mut()
                .ok_or_else(|| "video_csc unavailable".to_owned())?;
            let tex_ptr = src_tex.as_raw() as usize;
            let in_view = if let Some((_, cached)) =
                csc.in_views.iter().find(|(ptr, _)| *ptr == tex_ptr)
            {
                cached.clone()
            } else {
                let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV {
                            MipSlice: 0,
                            ArraySlice: 0,
                        },
                    },
                };
                let mut in_view_opt = None;
                unsafe {
                    csc.video_device
                        .CreateVideoProcessorInputView(
                            src_tex,
                            &csc.enumerator,
                            &in_desc,
                            Some(&mut in_view_opt),
                        )
                        .map_err(|e| format!("CreateVideoProcessorInputView failed: {e}"))?;
                }
                let created = in_view_opt
                    .ok_or_else(|| "CreateVideoProcessorInputView returned null".to_owned())?;
                if csc.in_views.len() >= 4 {
                    csc.in_views.remove(0);
                }
                csc.in_views.push((tex_ptr, created.clone()));
                created
            };
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                OutputIndex: 0,
                InputFrameOrField: 0,
                PastFrames: 0,
                FutureFrames: 0,
                ppPastSurfaces: ptr::null_mut(),
                pInputSurface: ManuallyDrop::new(Some(in_view)),
                ppFutureSurfaces: ptr::null_mut(),
                ppPastSurfacesRight: ptr::null_mut(),
                pInputSurfaceRight: ManuallyDrop::new(None),
                ppFutureSurfacesRight: ptr::null_mut(),
            };
            let blt_res = unsafe {
                csc.video_context.VideoProcessorBlt(
                    &csc.processor,
                    &csc.out_views[slot_idx],
                    0,
                    std::slice::from_ref(&stream),
                )
            };
            unsafe {
                ManuallyDrop::drop(&mut stream.pInputSurface);
            }
            blt_res.map_err(|e| format!("VideoProcessorBlt(BGRA->NV12) failed: {e}"))?;
        }
        unsafe {
            self.d3d11_context.Flush();
        }
        self.encode_current_slot_gpu_ready_locked(slot_idx, force_keyframe)
    }
}
