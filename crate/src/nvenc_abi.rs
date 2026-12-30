//! Cross-platform pure-Rust, zero-header-dependency `#[repr(C)]` ABI definitions for NVIDIA NVENC
//! (`libnvidia-encode.so.1` on Linux, `nvEncodeAPI64.dll` on Windows; v11.1 + v12.0 dual-baseline)
//! and CUDA Driver API (`libcuda.so.1`).
//!
//! All function pointer types use `extern "system"` so Linux LP64 matches C ABI and Windows LLP64
//! matches `NVENCAPI` (`__stdcall` on x86, standard Microsoft x64 ABI on x86_64). Struct sizes,
//! alignments, field offsets, bitfield positions, and GUIDs are verified against the public MIT
//! `nv-codec-headers` (`nvEncodeAPI.h` n11.1.5.3 / n12.0.16.1 and `dynlink_cuda.h`).

#![allow(dead_code)]

use std::ffi::{c_char, c_int, c_uint, c_void};

// ============================================================================
// NVENC Core Types, GUIDs & Version Negotiation
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

pub(crate) const NV_ENC_CODEC_H264_GUID: Guid = Guid {
    data1: 0x6bc8_2762,
    data2: 0x4e63,
    data3: 0x4ca4,
    data4: [0xaa, 0x85, 0x1e, 0x50, 0xf3, 0x21, 0xf6, 0xbf],
};

pub(crate) const NV_ENC_CODEC_HEVC_GUID: Guid = Guid {
    data1: 0x790c_dc88,
    data2: 0x4522,
    data3: 0x4d7b,
    data4: [0x94, 0x25, 0xbd, 0xa9, 0x97, 0x5f, 0x76, 0x03],
};

pub(crate) const NV_ENC_CODEC_AV1_GUID: Guid = Guid {
    data1: 0x0a35_2289,
    data2: 0x0aa7,
    data3: 0x4759,
    data4: [0x86, 0x2d, 0x5d, 0x15, 0xcd, 0x16, 0xd2, 0x54],
};

pub(crate) const NV_ENC_PRESET_P1_GUID: Guid = Guid {
    data1: 0xfc0a_8d3e,
    data2: 0x45f8,
    data3: 0x4cf8,
    data4: [0x80, 0xc7, 0x29, 0x88, 0x71, 0x59, 0x0e, 0xbf],
};

pub(crate) const NV_ENC_PRESET_P3_GUID: Guid = Guid {
    data1: 0x3685_0110,
    data2: 0x3a07,
    data3: 0x441f,
    data4: [0x94, 0xd5, 0x36, 0x70, 0x63, 0x1f, 0x91, 0xf6],
};

pub(crate) const NV_ENC_PRESET_P4_GUID: Guid = Guid {
    data1: 0x90a7_b826,
    data2: 0xdf06,
    data3: 0x4862,
    data4: [0xb9, 0xd2, 0xcd, 0x6d, 0x73, 0xa0, 0x86, 0x81],
};

/// Selects the optimal NVENC preset GUID for real-time low-latency desktop streaming:
/// - When `high_compression == false` (abundant network): `P1` (lowest latency / lowest GPU load).
/// - When `high_compression == true` (default / constrained): `P4` for `<= 2560x1600` @ `<= 60 FPS`,
///   or `P3` for `> 2K` (4K+) or `> 60 Hz` high-refresh streams.
#[inline]
pub(crate) fn select_nvenc_realtime_preset_for_effort(
    width: u32,
    height: u32,
    fps: u32,
    high_compression: bool,
) -> Guid {
    if !high_compression {
        return NV_ENC_PRESET_P1_GUID;
    }
    if u64::from(width) * u64::from(height) <= 2560 * 1600 && fps <= 60 {
        NV_ENC_PRESET_P4_GUID
    } else {
        NV_ENC_PRESET_P3_GUID
    }
}

/// Selects the high-compression NVENC preset GUID for real-time low-latency desktop streaming.
#[inline]
pub(crate) fn select_nvenc_realtime_preset(width: u32, height: u32, fps: u32) -> Guid {
    select_nvenc_realtime_preset_for_effort(width, height, fps, true)
}

pub(crate) const NV_ENC_PRESET_LOW_LATENCY_HP_GUID: Guid = Guid {
    data1: 0x6708_2a44,
    data2: 0x4bad,
    data3: 0x48fa,
    data4: [0x98, 0xea, 0x93, 0x05, 0x6d, 0x15, 0x0a, 0x58],
};

pub(crate) const NV_ENC_H264_PROFILE_HIGH_GUID: Guid = Guid {
    data1: 0xe7cb_c309,
    data2: 0x4f7a,
    data3: 0x4b89,
    data4: [0xaf, 0x2a, 0xd5, 0x37, 0xc9, 0x2b, 0xe3, 0x10],
};

pub(crate) const NV_ENC_HEVC_PROFILE_MAIN_GUID: Guid = Guid {
    data1: 0xb514_c39a,
    data2: 0xb55b,
    data3: 0x40fa,
    data4: [0x87, 0x8f, 0xf1, 0x25, 0x3b, 0x4d, 0xfd, 0xec],
};

pub(crate) const NV_ENC_AV1_PROFILE_MAIN_GUID: Guid = Guid {
    data1: 0x5f2a_39f5,
    data2: 0xf14e,
    data3: 0x4f95,
    data4: [0x9a, 0x9e, 0xb7, 0x6d, 0x56, 0x8f, 0xcf, 0x97],
};

pub(crate) type NvEncStatus = c_int;

pub(crate) const NV_ENC_SUCCESS: NvEncStatus = 0;
pub(crate) const NV_ENC_ERR_NO_ENCODE_DEVICE: NvEncStatus = 1;
pub(crate) const NV_ENC_ERR_UNSUPPORTED_DEVICE: NvEncStatus = 2;
pub(crate) const NV_ENC_ERR_INVALID_ENCODERDEVICE: NvEncStatus = 3;
pub(crate) const NV_ENC_ERR_INVALID_DEVICE: NvEncStatus = 4;
pub(crate) const NV_ENC_ERR_DEVICE_NOT_EXIST: NvEncStatus = 5;
pub(crate) const NV_ENC_ERR_INVALID_PTR: NvEncStatus = 6;
pub(crate) const NV_ENC_ERR_INVALID_EVENT: NvEncStatus = 7;
pub(crate) const NV_ENC_ERR_INVALID_PARAM: NvEncStatus = 8;
pub(crate) const NV_ENC_ERR_INVALID_CALL: NvEncStatus = 9;
pub(crate) const NV_ENC_ERR_OUT_OF_MEMORY: NvEncStatus = 10;
pub(crate) const NV_ENC_ERR_ENCODER_NOT_INITIALIZED: NvEncStatus = 11;
pub(crate) const NV_ENC_ERR_UNSUPPORTED_PARAM: NvEncStatus = 12;
pub(crate) const NV_ENC_ERR_LOCK_BUSY: NvEncStatus = 13;
pub(crate) const NV_ENC_ERR_NOT_ENOUGH_BUFFER: NvEncStatus = 14;
pub(crate) const NV_ENC_ERR_INVALID_VERSION: NvEncStatus = 15;
pub(crate) const NV_ENC_ERR_MAP_FAILED: NvEncStatus = 16;
pub(crate) const NV_ENC_ERR_NEED_MORE_INPUT: NvEncStatus = 17;
pub(crate) const NV_ENC_ERR_ENCODER_BUSY: NvEncStatus = 18;
pub(crate) const NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY: NvEncStatus = 21;
pub(crate) const NV_ENC_ERR_RESOURCE_NOT_REGISTERED: NvEncStatus = 24;

/// Returns `true` when NVENC failure indicates concurrent session limit / resource exhaustion
/// (common on unpatched consumer GeForce cards with Dual-YUV444 two-session mode) rather than
/// a broken driver installation.
#[inline]
pub(crate) fn is_session_limit_error(status: NvEncStatus) -> bool {
    matches!(
        status,
        NV_ENC_ERR_OUT_OF_MEMORY | NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY
    )
}

pub(crate) fn nvenc_status_name(status: NvEncStatus) -> &'static str {
    match status {
        NV_ENC_SUCCESS => "NV_ENC_SUCCESS",
        NV_ENC_ERR_NO_ENCODE_DEVICE => "NV_ENC_ERR_NO_ENCODE_DEVICE",
        NV_ENC_ERR_UNSUPPORTED_DEVICE => "NV_ENC_ERR_UNSUPPORTED_DEVICE",
        NV_ENC_ERR_INVALID_ENCODERDEVICE => "NV_ENC_ERR_INVALID_ENCODERDEVICE",
        NV_ENC_ERR_INVALID_DEVICE => "NV_ENC_ERR_INVALID_DEVICE",
        NV_ENC_ERR_DEVICE_NOT_EXIST => "NV_ENC_ERR_DEVICE_NOT_EXIST",
        NV_ENC_ERR_INVALID_PTR => "NV_ENC_ERR_INVALID_PTR",
        NV_ENC_ERR_INVALID_EVENT => "NV_ENC_ERR_INVALID_EVENT",
        NV_ENC_ERR_INVALID_PARAM => "NV_ENC_ERR_INVALID_PARAM",
        NV_ENC_ERR_INVALID_CALL => "NV_ENC_ERR_INVALID_CALL",
        NV_ENC_ERR_OUT_OF_MEMORY => "NV_ENC_ERR_OUT_OF_MEMORY",
        NV_ENC_ERR_ENCODER_NOT_INITIALIZED => "NV_ENC_ERR_ENCODER_NOT_INITIALIZED",
        NV_ENC_ERR_UNSUPPORTED_PARAM => "NV_ENC_ERR_UNSUPPORTED_PARAM",
        NV_ENC_ERR_LOCK_BUSY => "NV_ENC_ERR_LOCK_BUSY",
        NV_ENC_ERR_NOT_ENOUGH_BUFFER => "NV_ENC_ERR_NOT_ENOUGH_BUFFER",
        NV_ENC_ERR_INVALID_VERSION => "NV_ENC_ERR_INVALID_VERSION",
        NV_ENC_ERR_MAP_FAILED => "NV_ENC_ERR_MAP_FAILED",
        NV_ENC_ERR_NEED_MORE_INPUT => "NV_ENC_ERR_NEED_MORE_INPUT",
        NV_ENC_ERR_ENCODER_BUSY => "NV_ENC_ERR_ENCODER_BUSY",
        NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY => "NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY",
        NV_ENC_ERR_RESOURCE_NOT_REGISTERED => "NV_ENC_ERR_RESOURCE_NOT_REGISTERED",
        _ => "NV_ENC_ERR_UNKNOWN",
    }
}

/// Supported NVENC API baseline profiles negotiated at runtime against the installed driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NvencApiProfile {
    /// Video Codec SDK 11.1 (NVIDIA driver >= 470.xx).
    V11_1,
    /// Video Codec SDK 12.0 (NVIDIA driver >= 525.xx).
    V12_0,
}

impl NvencApiProfile {
    /// Decodes `NvEncodeAPIGetMaxSupportedVersion` output (`minor = raw & 0xf`, `major = raw >> 4`)
    /// and selects the highest supported baseline (`V12_0` or `V11_1`).
    pub(crate) const fn negotiate(max_supported_raw: u32) -> Option<Self> {
        let major = max_supported_raw >> 4;
        let minor = max_supported_raw & 0x0f;
        if major >= 12 {
            Some(Self::V12_0)
        } else if major == 11 && minor >= 1 {
            Some(Self::V11_1)
        } else {
            None
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::V11_1 => "11.1",
            Self::V12_0 => "12.0",
        }
    }

    #[inline]
    pub(crate) const fn api_version(self) -> u32 {
        match self {
            Self::V11_1 => 11 | (1 << 24), // 0x0100_000b
            Self::V12_0 => 12,            // 0x0000_000c
        }
    }

    #[inline]
    const fn struct_ver(self, ver: u32) -> u32 {
        self.api_version() | (ver << 16) | (0x7 << 28)
    }

    #[inline]
    const fn struct_ver_ext(self, ver: u32) -> u32 {
        self.struct_ver(ver) | (1u32 << 31)
    }

    pub(crate) const fn function_list_ver(self) -> u32 {
        self.struct_ver(2)
    }

    pub(crate) const fn open_session_ex_ver(self) -> u32 {
        self.struct_ver(1)
    }

    pub(crate) const fn caps_param_ver(self) -> u32 {
        self.struct_ver(1)
    }

    pub(crate) const fn rc_params_ver(self) -> u32 {
        self.struct_ver(1)
    }

    pub(crate) const fn config_ver(self) -> u32 {
        match self {
            Self::V11_1 => self.struct_ver_ext(7),
            Self::V12_0 => self.struct_ver_ext(8),
        }
    }

    pub(crate) const fn preset_config_ver(self) -> u32 {
        self.struct_ver_ext(4)
    }

    pub(crate) const fn init_params_ver(self) -> u32 {
        self.struct_ver_ext(5)
    }

    pub(crate) const fn reconfig_params_ver(self) -> u32 {
        self.struct_ver_ext(1)
    }

    pub(crate) const fn register_resource_ver(self) -> u32 {
        match self {
            Self::V11_1 => self.struct_ver(3),
            Self::V12_0 => self.struct_ver(4),
        }
    }

    pub(crate) const fn map_input_resource_ver(self) -> u32 {
        self.struct_ver(4)
    }

    pub(crate) const fn create_bitstream_buffer_ver(self) -> u32 {
        self.struct_ver(1)
    }

    pub(crate) const fn lock_bitstream_ver(self) -> u32 {
        match self {
            Self::V11_1 => self.struct_ver(1),
            Self::V12_0 => self.struct_ver(2),
        }
    }

    pub(crate) const fn pic_params_ver(self) -> u32 {
        match self {
            Self::V11_1 => self.struct_ver_ext(4),
            Self::V12_0 => self.struct_ver_ext(6),
        }
    }
}

// ============================================================================
// NVENC Enum & Flag Constants
// ============================================================================

pub(crate) const NV_ENC_DEVICE_TYPE_DIRECTX: u32 = 0x0;
pub(crate) const NV_ENC_DEVICE_TYPE_CUDA: u32 = 0x1;
pub(crate) const NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX: u32 = 0x0;
pub(crate) const NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR: u32 = 0x1;
pub(crate) const NV_ENC_INPUT_IMAGE: u32 = 0x0;
pub(crate) const NV_ENC_BUFFER_FORMAT_UNDEFINED: u32 = 0x0000_0000;
pub(crate) const NV_ENC_BUFFER_FORMAT_NV12: u32 = 0x0000_0001;
pub(crate) const NV_ENC_BUFFER_FORMAT_ARGB: u32 = 0x0100_0000;
pub(crate) const NV_ENC_BUFFER_FORMAT_ABGR: u32 = 0x1000_0000;
pub(crate) const NV_ENC_TUNING_INFO_UNDEFINED: u32 = 0;
pub(crate) const NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY: u32 = 3;

pub(crate) const NV_ENC_PARAMS_RC_CBR: u32 = 0x2;
pub(crate) const NV_ENC_MULTI_PASS_DISABLED: u32 = 0x0;
pub(crate) const NV_ENC_TWO_PASS_QUARTER_RESOLUTION: u32 = 0x1;

pub(crate) const NV_ENC_PIC_STRUCT_FRAME: u32 = 0x01;
pub(crate) const NV_ENC_PIC_TYPE_I: u32 = 0x02;
pub(crate) const NV_ENC_PIC_TYPE_IDR: u32 = 0x03;

pub(crate) const NV_ENC_PIC_FLAG_FORCEIDR: u32 = 0x2;
pub(crate) const NV_ENC_PIC_FLAG_OUTPUT_SPSPPS: u32 = 0x4;

pub(crate) const NV_ENC_CAPS_WIDTH_MAX: u32 = 16;
pub(crate) const NV_ENC_CAPS_HEIGHT_MAX: u32 = 17;
pub(crate) const NV_ENC_CAPS_SUPPORT_DYN_RES_CHANGE: u32 = 19;
pub(crate) const NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE: u32 = 20;

pub(crate) const NV_ENC_RC_FLAG_ENABLE_MIN_QP: u32 = 1 << 0;
pub(crate) const NV_ENC_RC_FLAG_ENABLE_MAX_QP: u32 = 1 << 1;
pub(crate) const NV_ENC_RC_FLAG_ENABLE_AQ: u32 = 1 << 3;
pub(crate) const NV_ENC_RC_FLAG_ZERO_REORDER_DELAY: u32 = 1 << 9;
pub(crate) const NV_ENC_RC_AQ_STRENGTH_SHIFT: u32 = 12;
pub(crate) const NV_ENC_RC_AQ_STRENGTH_MASK: u32 = 0xF << NV_ENC_RC_AQ_STRENGTH_SHIFT;

pub(crate) const NV_ENC_RECONFIG_FLAG_RESET_ENCODER: u32 = 1 << 0;
pub(crate) const NV_ENC_RECONFIG_FLAG_FORCE_IDR: u32 = 1 << 1;

pub(crate) const NV_ENC_LEVEL_AUTOSELECT: u32 = 0;
pub(crate) const NV_ENC_LEVEL_H264_41: u32 = 41;
pub(crate) const NV_ENC_LEVEL_H264_42: u32 = 42;
pub(crate) const NV_ENC_LEVEL_H264_50: u32 = 50;
pub(crate) const NV_ENC_LEVEL_H264_51: u32 = 51;
pub(crate) const NV_ENC_LEVEL_H264_52: u32 = 52;

/// Returns a pinned H.264 `NV_ENC_LEVEL` for `NV_ENC_CONFIG_H264.level` (`words[1]`) so NVENC
/// never leaves `level = NV_ENC_LEVEL_AUTOSELECT (0)` and churns SPS `level_idc`
/// (`0x33 <-> 0x2a <-> 0x28`) across dynamic bitrate/FPS QoS changes (`fb_7b04c0e6` / `#127`,
/// which triggers Safari / iOS 16.4 WebKit `VideoDecoder` `Decoder failure`).
#[inline]
pub fn nvenc_pinned_h264_level(width: u32, height: u32, max_fps: u32) -> u32 {
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if pixels <= 1920 * 1080 {
        if max_fps <= 64 {
            NV_ENC_LEVEL_H264_42
        } else {
            NV_ENC_LEVEL_H264_51
        }
    } else if pixels <= 3840 * 2160 && max_fps <= 60 {
        NV_ENC_LEVEL_H264_51
    } else {
        NV_ENC_LEVEL_H264_52
    }
}

/// Preserves an existing pinned H.264 `NV_ENC_LEVEL` across live `set_fps`/`set_bitrate`
/// reconfigures: never drops down (e.g. L4.2 -> L4.0 or L5.1 -> L4.2), and only raises when
/// `fps` or dimensions exceed what `current_pinned` allows.
#[inline]
pub fn nvenc_effective_pinned_h264_level(
    current_pinned: u32,
    width: u32,
    height: u32,
    fps: u32,
) -> u32 {
    let needed = nvenc_pinned_h264_level(width, height, fps);
    if current_pinned == NV_ENC_LEVEL_AUTOSELECT {
        needed
    } else {
        current_pinned.max(needed)
    }
}

/// Computes `NV_ENC_RECONFIGURE_PARAMS.flags` for live NVENC reconfiguration:
/// - Dimension / encoder reset: `NV_ENC_RECONFIG_FLAG_RESET_ENCODER | NV_ENC_RECONFIG_FLAG_FORCE_IDR`.
/// - Live FPS change (alters SPS VUI timing / HRD parameters): `NV_ENC_RECONFIG_FLAG_FORCE_IDR`
///   (`1 << 1`) so decoders never observe a mid-GOP VUI/HRD change without an IDR + SPS/PPS.
/// - Pure bitrate / QP update (`fps_changed == false`): `0` (seamless, zero extra IDR spike).
#[inline]
pub(crate) const fn nvenc_reconfig_flags(force_reset_with_idr: bool, fps_changed: bool) -> u32 {
    if force_reset_with_idr {
        NV_ENC_RECONFIG_FLAG_RESET_ENCODER | NV_ENC_RECONFIG_FLAG_FORCE_IDR
    } else if fps_changed {
        NV_ENC_RECONFIG_FLAG_FORCE_IDR
    } else {
        0
    }
}

/// Canonical low-latency CBR/VBV/60s-GOP/zero-reorder-delay rate-control and BT.709/sRGB VUI
/// configurator shared by Linux CUDA NVENC and Windows Direct3D 11 NVENC.
pub(crate) fn apply_nvenc_rc_and_codec_params(
    profile: NvencApiProfile,
    is_hevc: bool,
    fps: u32,
    bitrate_bps: u32,
    qp_bounds: Option<(u8, u8)>,
    cfg: &mut NvEncConfig,
) {
    let codec = if is_hevc {
        kuku_proto::VideoFrameCodec::HevcAnnexB
    } else {
        kuku_proto::VideoFrameCodec::H264AnnexB
    };
    apply_nvenc_rc_and_codec_params_for_codec(profile, codec, fps, bitrate_bps, qp_bounds, cfg);
}

/// Multi-codec variant supporting `H264AnnexB`, `HevcAnnexB`, and `Av1` (automatically scaling
/// H.264-style `0..=51` QP bounds to AV1 `0..=255` `qindex`) with enhanced RC enabled.
pub(crate) fn apply_nvenc_rc_and_codec_params_for_codec(
    profile: NvencApiProfile,
    codec: kuku_proto::VideoFrameCodec,
    fps: u32,
    bitrate_bps: u32,
    qp_bounds: Option<(u8, u8)>,
    cfg: &mut NvEncConfig,
) {
    apply_nvenc_rc_and_codec_params_ex(profile, codec, fps, bitrate_bps, qp_bounds, true, cfg);
}

/// Extended multi-codec NVENC RC configurator. Keeps single-pass (`NV_ENC_MULTI_PASS_DISABLED`)
/// under `NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY` to avoid driver-side 2-pass ULL SEH crashes
/// (`BUG-CR-04`, `nvEncodeAPI64.dll`), while engaging Spatial AQ (`enableAQ=1`, `aqStrength=8`
/// for H.264/HEVC, auto `0` for AV1) when `enhanced_rc` is `true`. Set `enhanced_rc = false`
/// when falling back on older Maxwell/Pascal GPUs that reject AQ flags.
pub(crate) fn apply_nvenc_rc_and_codec_params_ex(
    profile: NvencApiProfile,
    codec: kuku_proto::VideoFrameCodec,
    fps: u32,
    bitrate_bps: u32,
    qp_bounds: Option<(u8, u8)>,
    enhanced_rc: bool,
    cfg: &mut NvEncConfig,
) {
    use kuku_proto::VideoFrameCodec;

    // 60s GOP eliminates periodic IDR spikes on 3M–5M relays; recovery uses instant force-IDR (`docs/33` §3).
    let gop_len = fps.saturating_mul(60).clamp(300, 3600);
    let bps = bitrate_bps.clamp(150_000, 100_000_000);
    let vbv = if bps <= 4_000_000 {
        (bps / 4).max(150_000)
    } else if bps <= 12_000_000 {
        (bps / 3).max(200_000)
    } else {
        (bps / 2).max(150_000)
    };

    let is_av1 = codec == VideoFrameCodec::Av1;
    let is_hevc = codec == VideoFrameCodec::HevcAnnexB;

    cfg.version = profile.config_ver();
    cfg.profile_guid = if is_av1 {
        NV_ENC_AV1_PROFILE_MAIN_GUID
    } else if is_hevc {
        NV_ENC_HEVC_PROFILE_MAIN_GUID
    } else {
        NV_ENC_H264_PROFILE_HIGH_GUID
    };
    cfg.gop_length = gop_len;
    cfg.frame_interval_p = 1; // 0 B-frames (IPPP)

    cfg.rc_params.version = profile.rc_params_ver();
    cfg.rc_params.rate_control_mode = NV_ENC_PARAMS_RC_CBR;
    cfg.rc_params.average_bit_rate = bps;
    cfg.rc_params.max_bit_rate = bps;
    cfg.rc_params.vbv_buffer_size = vbv;
    cfg.rc_params.vbv_initial_delay = vbv;
    // Keep single-pass under Ultra-Low-Latency tuning: forcing `NV_ENC_TWO_PASS_QUARTER_RESOLUTION`
    // on top of ULL causes WDDM `nvEncodeAPI64.dll` 0xC0000005 crashes on affected NVIDIA drivers.
    cfg.rc_params.multi_pass = NV_ENC_MULTI_PASS_DISABLED;
    cfg.rc_params.low_delay_key_frame_scale = 2;

    let mut rc_flags = (cfg.rc_params.flags
        & !(NV_ENC_RC_FLAG_ENABLE_MIN_QP
            | NV_ENC_RC_FLAG_ENABLE_MAX_QP
            | NV_ENC_RC_FLAG_ENABLE_AQ
            | NV_ENC_RC_AQ_STRENGTH_MASK))
        | NV_ENC_RC_FLAG_ZERO_REORDER_DELAY;
    if enhanced_rc {
        rc_flags |= NV_ENC_RC_FLAG_ENABLE_AQ;
        if !is_av1 {
            rc_flags |= 8 << NV_ENC_RC_AQ_STRENGTH_SHIFT;
        }
    }
    if let Some((qmin, qmax)) = qp_bounds {
        let (lo, hi) = if is_av1 {
            // Map H.264/HEVC QP `[0..=51]` linearly onto AV1 `qindex` `[0..=255]`.
            let map_q = |q: u8| ((u32::from(q.min(51)) * 255) / 51).min(255);
            let lo = map_q(qmin);
            let hi = map_q(qmax.max(qmin));
            (lo, hi)
        } else {
            let lo = u32::from(qmin.min(51));
            let hi = u32::from(qmax.max(qmin).min(51));
            (lo, hi)
        };
        rc_flags |= NV_ENC_RC_FLAG_ENABLE_MIN_QP | NV_ENC_RC_FLAG_ENABLE_MAX_QP;
        cfg.rc_params.min_qp.qp_intra = lo;
        cfg.rc_params.min_qp.qp_inter_p = lo;
        cfg.rc_params.min_qp.qp_inter_b = lo;
        cfg.rc_params.max_qp.qp_intra = hi;
        cfg.rc_params.max_qp.qp_inter_p = hi;
        cfg.rc_params.max_qp.qp_inter_b = hi;
    }
    cfg.rc_params.flags = rc_flags;

    if is_av1 {
        cfg.encode_codec_config.configure_av1_low_latency(gop_len);
    } else if is_hevc {
        cfg.encode_codec_config.configure_hevc_low_latency(gop_len);
    } else {
        cfg.encode_codec_config.configure_h264_low_latency(gop_len);
    }
}

/// Variant of [`apply_nvenc_rc_and_codec_params_ex`] that also pins `NV_ENC_CONFIG_H264.level`
/// (`words[1]`) when encoding `VideoFrameCodec::H264AnnexB` (leaving HEVC/AV1 `words[1]` tier
/// fields untouched).
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_nvenc_rc_and_codec_params_with_h264_level(
    profile: NvencApiProfile,
    codec: kuku_proto::VideoFrameCodec,
    fps: u32,
    bitrate_bps: u32,
    qp_bounds: Option<(u8, u8)>,
    enhanced_rc: bool,
    h264_level: u32,
    cfg: &mut NvEncConfig,
) {
    apply_nvenc_rc_and_codec_params_ex(
        profile,
        codec,
        fps,
        bitrate_bps,
        qp_bounds,
        enhanced_rc,
        cfg,
    );
    if codec == kuku_proto::VideoFrameCodec::H264AnnexB && h264_level != NV_ENC_LEVEL_AUTOSELECT {
        cfg.encode_codec_config.set_h264_level(h264_level);
    }
}

/// Builds an initialized `NvEncConfig` for H.264 encoding with a pinned `NV_ENC_CONFIG_H264.level`
/// (`words[1]`) computed via [`nvenc_pinned_h264_level`] instead of `NV_ENC_LEVEL_AUTOSELECT (0)`.
pub(crate) fn build_h264_init_config(
    profile: NvencApiProfile,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
    qp_bounds: Option<(u8, u8)>,
    enhanced_rc: bool,
) -> NvEncConfig {
    let mut cfg = NvEncConfig::default();
    let pinned_level = nvenc_pinned_h264_level(width, height, fps);
    apply_nvenc_rc_and_codec_params_with_h264_level(
        profile,
        kuku_proto::VideoFrameCodec::H264AnnexB,
        fps,
        bitrate_bps,
        qp_bounds,
        enhanced_rc,
        pinned_level,
        &mut cfg,
    );
    cfg
}

// ============================================================================
// NVENC C ABI Structs (LP64 Verified)
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct NvEncOpenEncodeSessionExParams {
    pub version: u32,
    pub device_type: u32,
    pub device: *mut c_void,
    pub reserved: *mut c_void,
    pub api_version: u32,
    pub reserved1: [u32; 253],
    pub reserved2: [*mut c_void; 64],
}

impl Default for NvEncOpenEncodeSessionExParams {
    fn default() -> Self {
        // SAFETY: All-zero representation is valid for this POD C struct.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct NvEncCapsParam {
    pub version: u32,
    pub caps_to_query: u32,
    pub reserved: [u32; 62],
}

impl Default for NvEncCapsParam {
    fn default() -> Self {
        // SAFETY: All-zero representation is valid for this POD C struct.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct NvEncQp {
    pub qp_inter_p: u32,
    pub qp_inter_b: u32,
    pub qp_intra: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct NvEncRcParams {
    pub version: u32,
    pub rate_control_mode: u32,
    pub const_qp: NvEncQp,
    pub average_bit_rate: u32,
    pub max_bit_rate: u32,
    pub vbv_buffer_size: u32,
    pub vbv_initial_delay: u32,
    pub flags: u32,
    pub min_qp: NvEncQp,
    pub max_qp: NvEncQp,
    pub initial_rc_qp: NvEncQp,
    pub temporallayer_idx_mask: u32,
    pub temporal_layer_qp: [u8; 8],
    pub target_quality: u8,
    pub target_quality_lsb: u8,
    pub lookahead_depth: u16,
    pub low_delay_key_frame_scale: u8,
    pub y_dc_qp_index_offset: i8,
    pub u_dc_qp_index_offset: i8,
    pub v_dc_qp_index_offset: i8,
    pub qp_map_mode: u32,
    pub multi_pass: u32,
    pub alpha_layer_bitrate_ratio: u32,
    pub cb_qp_index_offset: i8,
    pub cr_qp_index_offset: i8,
    pub reserved2: u16,
    pub reserved: [u32; 4],
}

impl Default for NvEncRcParams {
    fn default() -> Self {
        // SAFETY: All-zero representation is valid for this POD C struct.
        unsafe { std::mem::zeroed() }
    }
}

/// Raw 1792-byte `NV_ENC_CODEC_CONFIG` union (`align(8)`), configured via verified 32-bit word offsets.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub(crate) struct NvEncCodecConfigRaw {
    pub words: [u32; 448],
}

impl Default for NvEncCodecConfigRaw {
    fn default() -> Self {
        Self { words: [0u32; 448] }
    }
}

impl NvEncCodecConfigRaw {
    /// Sets `NV_ENC_CONFIG_H264.level` (`words[1]` @ byte offset 4) to a pinned `NV_ENC_LEVEL_H264_*`
    /// constant so NVENC does not dynamically churn `level_idc` across QoS bitrate/FPS changes.
    #[inline]
    pub(crate) fn set_h264_level(&mut self, level: u32) {
        self.words[1] = level; // level @ offset 4
    }

    /// Applies low-latency H.264 parameters (`outputAUD=1`, `repeatSPSPPS=1`, `disableSPSPPS=0`,
    /// `idrPeriod=gop_len`, `maxNumRefFrames=2`, `chromaFormatIDC=1`, BT.709 Video-Range VUI).
    pub(crate) fn configure_h264_low_latency(&mut self, gop_len: u32) {
        const H264_FLAG_OUTPUT_AUD: u32 = 0x0000_0040;
        const H264_FLAG_DISABLE_SPSPPS: u32 = 0x0000_0080;
        const H264_FLAG_REPEAT_SPSPPS: u32 = 0x0000_1000;

        self.words[0] = (self.words[0] & !H264_FLAG_DISABLE_SPSPPS)
            | H264_FLAG_OUTPUT_AUD
            | H264_FLAG_REPEAT_SPSPPS;
        self.words[2] = gop_len; // idrPeriod @ offset 8
        self.words[15] = 2; // maxNumRefFrames @ offset 60
        self.words[48] = 1; // chromaFormatIDC = 1 (4:2:0) @ offset 192
        // h264VUIParameters @ offset 72 (words 20..=26)
        self.words[20] = 1; // videoSignalTypePresentFlag @ 80
        self.words[21] = 5; // videoFormat = Unspecified @ 84
        self.words[22] = 0; // videoFullRangeFlag = 0 (Video Range) @ 88
        self.words[23] = 1; // colourDescriptionPresentFlag @ 92
        self.words[24] = 1; // colourPrimaries = BT.709 @ 96
        self.words[25] = 13; // transferCharacteristics = IEC 61966-2-1 (sRGB) @ 100
        self.words[26] = 1; // colourMatrix = BT.709 @ 104
    }

    /// Applies low-latency H.264 parameters and pins `NV_ENC_CONFIG_H264.level` (`words[1]`).
    pub(crate) fn configure_h264_low_latency_with_level(&mut self, gop_len: u32, level: u32) {
        self.configure_h264_low_latency(gop_len);
        self.set_h264_level(level);
    }

    /// Applies low-latency HEVC parameters (`outputAUD=1`, `repeatSPSPPS=1`, `disableSPSPPS=0`,
    /// `idrPeriod=gop_len`, `maxNumRefFramesInDPB=2`, `chromaFormatIDC=1`, BT.709 Video-Range VUI).
    pub(crate) fn configure_hevc_low_latency(&mut self, gop_len: u32) {
        const HEVC_FLAG_OUTPUT_AUD: u32 = 0x0000_0010;
        const HEVC_FLAG_DISABLE_SPSPPS: u32 = 0x0000_0040;
        const HEVC_FLAG_REPEAT_SPSPPS: u32 = 0x0000_0080;
        const HEVC_CHROMA_IDC_MASK: u32 = 0x0000_0600;
        const HEVC_CHROMA_IDC_420: u32 = 0x0000_0200;

        self.words[4] = (self.words[4] & !(HEVC_FLAG_DISABLE_SPSPPS | HEVC_CHROMA_IDC_MASK))
            | HEVC_FLAG_OUTPUT_AUD
            | HEVC_FLAG_REPEAT_SPSPPS
            | HEVC_CHROMA_IDC_420;
        self.words[5] = gop_len; // idrPeriod @ offset 20
        self.words[8] = 2; // maxNumRefFramesInDPB @ offset 32
        // hevcVUIParameters @ offset 64 (words 18..=24)
        self.words[18] = 1; // videoSignalTypePresentFlag @ 72
        self.words[19] = 5; // videoFormat = Unspecified @ 76
        self.words[20] = 0; // videoFullRangeFlag = 0 (Video Range) @ 80
        self.words[21] = 1; // colourDescriptionPresentFlag @ 84
        self.words[22] = 1; // colourPrimaries = BT.709 @ 88
        self.words[23] = 13; // transferCharacteristics = IEC 61966-2-1 (sRGB) @ 92
        self.words[24] = 1; // colourMatrix = BT.709 @ 96
    }

    /// Applies low-latency AV1 parameters verified against `nv-codec-headers n12.0.16.1`
    /// (`outputAnnexBFormat=0` OBU stream, `disableSeqHdr=0`, `repeatSeqHdr=1`, `chromaFormatIDC=1`
    /// 4:2:0, 8-bit input/output, `idrPeriod=gop_len`, `maxNumRefFramesInDPB=2`, `numFwdRefs=2`,
    /// `numBwdRefs=0`, BT.709 / sRGB IEC 61966-2-1 Video-Range colorimetry).
    pub(crate) fn configure_av1_low_latency(&mut self, gop_len: u32) {
        const AV1_FLAG_OUTPUT_ANNEX_B: u32 = 1 << 0;
        const AV1_FLAG_DISABLE_SEQ_HDR: u32 = 1 << 4;
        const AV1_FLAG_REPEAT_SEQ_HDR: u32 = 1 << 5;
        const AV1_CHROMA_IDC_MASK: u32 = 0x3 << 7;
        const AV1_CHROMA_IDC_420: u32 = 1 << 7;
        const AV1_IN_BITDEPTH_MINUS8_MASK: u32 = 0x7 << 12;
        const AV1_OUT_BITDEPTH_MINUS8_MASK: u32 = 0x7 << 15;

        self.words[4] = (self.words[4]
            & !(AV1_FLAG_OUTPUT_ANNEX_B
                | AV1_FLAG_DISABLE_SEQ_HDR
                | AV1_CHROMA_IDC_MASK
                | AV1_IN_BITDEPTH_MINUS8_MASK
                | AV1_OUT_BITDEPTH_MINUS8_MASK))
            | AV1_FLAG_REPEAT_SEQ_HDR
            | AV1_CHROMA_IDC_420;
        self.words[5] = gop_len; // idrPeriod @ offset 20
        self.words[8] = 2; // maxNumRefFramesInDPB @ offset 32
        self.words[17] = 1; // colorPrimaries = BT.709 @ offset 68
        self.words[18] = 13; // transferCharacteristics = IEC 61966-2-1 (sRGB) @ offset 72
        self.words[19] = 1; // matrixCoefficients = BT.709 @ offset 76
        self.words[20] = 0; // colorRange = studio swing (0) @ offset 80
        self.words[26] = 2; // numFwdRefs = 2 @ offset 104
        self.words[27] = 0; // numBwdRefs = 0 @ offset 108
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct NvEncConfig {
    pub version: u32,
    pub profile_guid: Guid,
    pub gop_length: u32,
    pub frame_interval_p: i32,
    pub mono_chrome_encoding: u32,
    pub frame_field_mode: u32,
    pub mv_precision: u32,
    pub rc_params: NvEncRcParams,
    pub encode_codec_config: NvEncCodecConfigRaw,
    pub reserved: [u32; 278],
    pub reserved2: [*mut c_void; 64],
}

impl Default for NvEncConfig {
    fn default() -> Self {
        // SAFETY: All-zero representation is valid for this POD C struct.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct NvEncPresetConfig {
    pub version: u32,
    pub _pad0: u32,
    pub preset_cfg: NvEncConfig,
    pub reserved1: [u32; 255],
    pub reserved2: [*mut c_void; 64],
}

impl Default for NvEncPresetConfig {
    fn default() -> Self {
        // SAFETY: All-zero representation is valid for this POD C struct.
        unsafe { std::mem::zeroed() }
    }
}

impl NvEncPresetConfig {
    /// Initializes both the outer `NV_ENC_PRESET_CONFIG.version` and the nested
    /// `preset_cfg.version` (`NV_ENC_CONFIG_VER`) required by `nvEncGetEncodePresetConfigEx`.
    pub(crate) fn new_for_profile(profile: NvencApiProfile) -> Self {
        Self {
            version: profile.preset_config_ver(),
            preset_cfg: NvEncConfig {
                version: profile.config_ver(),
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct NvEncInitializeParams {
    pub version: u32,
    pub encode_guid: Guid,
    pub preset_guid: Guid,
    pub encode_width: u32,
    pub encode_height: u32,
    pub dar_width: u32,
    pub dar_height: u32,
    pub frame_rate_num: u32,
    pub frame_rate_den: u32,
    pub enable_encode_async: u32,
    pub enable_ptd: u32,
    pub bitfields: u32,
    pub priv_data_size: u32,
    pub _pad0: u32,
    pub priv_data: *mut c_void,
    pub encode_config: *mut NvEncConfig,
    pub max_encode_width: u32,
    pub max_encode_height: u32,
    pub max_me_hint_counts_per_block: [u32; 8],
    pub tuning_info: u32,
    pub buffer_format: u32,
    pub reserved: [u32; 287],
    pub reserved2: [*mut c_void; 64],
}

impl Default for NvEncInitializeParams {
    fn default() -> Self {
        // SAFETY: All-zero representation is valid for this POD C struct.
        unsafe { std::mem::zeroed() }
    }
}

impl NvEncInitializeParams {
    /// Builds `NV_ENC_INITIALIZE_PARAMS` for CUDA input sessions.
    ///
    /// Per `nvEncodeAPI.h`, `bufferFormat` on `NV_ENC_INITIALIZE_PARAMS` is DX12-only (and
    /// `reserved[0]` in v11.1), so CUDA sessions keep `buffer_format = NV_ENC_BUFFER_FORMAT_UNDEFINED`
    /// while declaring `NV_ENC_BUFFER_FORMAT_NV12` on `NvEncRegisterResource`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_cuda(
        profile: NvencApiProfile,
        encode_guid: Guid,
        preset_guid: Guid,
        tuning_info: u32,
        width: u32,
        height: u32,
        fps: u32,
        max_encode_width: u32,
        max_encode_height: u32,
        encode_config: *mut NvEncConfig,
    ) -> Self {
        Self {
            version: profile.init_params_ver(),
            encode_guid,
            preset_guid,
            encode_width: width,
            encode_height: height,
            dar_width: width,
            dar_height: height,
            frame_rate_num: fps,
            frame_rate_den: 1,
            enable_encode_async: 0,
            enable_ptd: 1,
            encode_config,
            max_encode_width,
            max_encode_height,
            tuning_info,
            buffer_format: NV_ENC_BUFFER_FORMAT_UNDEFINED,
            ..Default::default()
        }
    }

    /// Builds `NV_ENC_INITIALIZE_PARAMS` for Direct3D 11 input sessions.
    ///
    /// Per `nvEncodeAPI.h`, `bufferFormat` on `NV_ENC_INITIALIZE_PARAMS` is DX12-only (and
    /// `reserved[0]` in v11.1), so DX11 sessions keep `buffer_format = NV_ENC_BUFFER_FORMAT_UNDEFINED`
    /// while declaring `NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX` + `NV_ENC_BUFFER_FORMAT_NV12` on
    /// `NvEncRegisterResource`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_directx(
        profile: NvencApiProfile,
        encode_guid: Guid,
        preset_guid: Guid,
        tuning_info: u32,
        width: u32,
        height: u32,
        fps: u32,
        max_encode_width: u32,
        max_encode_height: u32,
        encode_config: *mut NvEncConfig,
    ) -> Self {
        Self::new_cuda(
            profile,
            encode_guid,
            preset_guid,
            tuning_info,
            width,
            height,
            fps,
            max_encode_width,
            max_encode_height,
            encode_config,
        )
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct NvEncReconfigureParams {
    pub version: u32,
    pub _pad0: u32,
    pub re_init_encode_params: NvEncInitializeParams,
    pub flags: u32,
    pub _pad1: u32,
}

impl Default for NvEncReconfigureParams {
    fn default() -> Self {
        // SAFETY: All-zero representation is valid for this POD C struct.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct NvEncRegisterResource {
    pub version: u32,
    pub resource_type: u32,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub sub_resource_index: u32,
    pub resource_to_register: *mut c_void,
    pub registered_resource: *mut c_void,
    pub buffer_format: u32,
    pub buffer_usage: u32,
    pub p_input_fence_point: *mut c_void,
    pub p_output_fence_point: *mut c_void,
    pub reserved1: [u32; 247],
    pub reserved2: [*mut c_void; 60],
}

impl Default for NvEncRegisterResource {
    fn default() -> Self {
        // SAFETY: All-zero representation is valid for this POD C struct.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct NvEncMapInputResource {
    pub version: u32,
    pub sub_resource_index: u32,
    pub input_resource: *mut c_void,
    pub registered_resource: *mut c_void,
    pub mapped_resource: *mut c_void,
    pub mapped_buffer_fmt: u32,
    pub reserved1: [u32; 251],
    pub reserved2: [*mut c_void; 63],
}

impl Default for NvEncMapInputResource {
    fn default() -> Self {
        // SAFETY: All-zero representation is valid for this POD C struct.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct NvEncCreateBitstreamBuffer {
    pub version: u32,
    pub size: u32,
    pub memory_heap: u32,
    pub _pad0: u32,
    pub bitstream_buffer: *mut c_void,
    pub bitstream_buffer_ptr: *mut c_void,
    pub reserved1: [u32; 58],
    pub reserved2: [*mut c_void; 64],
}

impl Default for NvEncCreateBitstreamBuffer {
    fn default() -> Self {
        // SAFETY: All-zero representation is valid for this POD C struct.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct NvEncLockBitstream {
    pub version: u32,
    pub bitfields: u32,
    pub output_bitstream: *mut c_void,
    pub slice_offsets: *mut u32,
    pub frame_idx: u32,
    pub hw_encode_status: u32,
    pub num_slices: u32,
    pub bitstream_size_in_bytes: u32,
    pub output_time_stamp: u64,
    pub output_duration: u64,
    pub bitstream_buffer_ptr: *mut c_void,
    pub picture_type: u32,
    pub picture_struct: u32,
    pub frame_avg_qp: u32,
    pub frame_satd: u32,
    pub ltr_frame_idx: u32,
    pub ltr_frame_bitmap: u32,
    pub temporal_id: u32,
    pub reserved: [u32; 12],
    pub intra_mb_count: u32,
    pub inter_mb_count: u32,
    pub average_mv_x: i32,
    pub average_mv_y: i32,
    pub alpha_layer_size_in_bytes: u32,
    pub reserved1: [u32; 218],
    pub reserved2: [*mut c_void; 64],
}

impl Default for NvEncLockBitstream {
    fn default() -> Self {
        // SAFETY: All-zero representation is valid for this POD C struct.
        unsafe { std::mem::zeroed() }
    }
}

/// 3360-byte `NV_ENC_PIC_PARAMS` (`v12.0` size; `v11.1` prefix up to 3344B is identical at offsets `0..=80`).
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub(crate) struct NvEncPicParams {
    pub version: u32,
    pub input_width: u32,
    pub input_height: u32,
    pub input_pitch: u32,
    pub encode_pic_flags: u32,
    pub frame_idx: u32,
    pub input_time_stamp: u64,
    pub input_duration: u64,
    pub input_buffer: *mut c_void,
    pub output_bitstream: *mut c_void,
    pub completion_event: *mut c_void,
    pub buffer_fmt: u32,
    pub picture_struct: u32,
    pub picture_type: u32,
    pub _pad0: u32,
    pub codec_pic_params_and_tail: [u64; (3360 - 80) / 8],
}

impl Default for NvEncPicParams {
    fn default() -> Self {
        // SAFETY: All-zero representation is valid for this POD C struct.
        unsafe { std::mem::zeroed() }
    }
}

pub(crate) type FnNvEncOpenSession =
    unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> NvEncStatus;
pub(crate) type FnNvEncGetEncodeGuidCount =
    unsafe extern "system" fn(*mut c_void, *mut u32) -> NvEncStatus;
pub(crate) type FnNvEncGetEncodeGuids =
    unsafe extern "system" fn(*mut c_void, *mut Guid, u32, *mut u32) -> NvEncStatus;
pub(crate) type FnNvEncGetEncodeCaps =
    unsafe extern "system" fn(*mut c_void, Guid, *mut NvEncCapsParam, *mut c_int) -> NvEncStatus;
pub(crate) type FnNvEncGetEncodePresetConfig =
    unsafe extern "system" fn(*mut c_void, Guid, Guid, *mut NvEncPresetConfig) -> NvEncStatus;
pub(crate) type FnNvEncGetEncodePresetConfigEx =
    unsafe extern "system" fn(*mut c_void, Guid, Guid, u32, *mut NvEncPresetConfig) -> NvEncStatus;
pub(crate) type FnNvEncInitializeEncoder =
    unsafe extern "system" fn(*mut c_void, *mut NvEncInitializeParams) -> NvEncStatus;
pub(crate) type FnNvEncCreateBitstreamBuffer =
    unsafe extern "system" fn(*mut c_void, *mut NvEncCreateBitstreamBuffer) -> NvEncStatus;
pub(crate) type FnNvEncDestroyBitstreamBuffer =
    unsafe extern "system" fn(*mut c_void, *mut c_void) -> NvEncStatus;
pub(crate) type FnNvEncEncodePicture =
    unsafe extern "system" fn(*mut c_void, *mut NvEncPicParams) -> NvEncStatus;
pub(crate) type FnNvEncLockBitstream =
    unsafe extern "system" fn(*mut c_void, *mut NvEncLockBitstream) -> NvEncStatus;
pub(crate) type FnNvEncUnlockBitstream =
    unsafe extern "system" fn(*mut c_void, *mut c_void) -> NvEncStatus;
pub(crate) type FnNvEncMapInputResource =
    unsafe extern "system" fn(*mut c_void, *mut NvEncMapInputResource) -> NvEncStatus;
pub(crate) type FnNvEncUnmapInputResource =
    unsafe extern "system" fn(*mut c_void, *mut c_void) -> NvEncStatus;
pub(crate) type FnNvEncDestroyEncoder = unsafe extern "system" fn(*mut c_void) -> NvEncStatus;
pub(crate) type FnNvEncOpenEncodeSessionEx =
    unsafe extern "system" fn(*mut NvEncOpenEncodeSessionExParams, *mut *mut c_void) -> NvEncStatus;
pub(crate) type FnNvEncRegisterResource =
    unsafe extern "system" fn(*mut c_void, *mut NvEncRegisterResource) -> NvEncStatus;
pub(crate) type FnNvEncUnregisterResource =
    unsafe extern "system" fn(*mut c_void, *mut c_void) -> NvEncStatus;
pub(crate) type FnNvEncReconfigureEncoder =
    unsafe extern "system" fn(*mut c_void, *mut NvEncReconfigureParams) -> NvEncStatus;
pub(crate) type FnNvEncGetLastErrorString = unsafe extern "system" fn(*mut c_void) -> *const c_char;
pub(crate) type FnNvEncSetIoCudaStreams =
    unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> NvEncStatus;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct NvEncodeApiFunctionList {
    pub version: u32,
    pub reserved: u32,
    pub nv_enc_open_encode_session: Option<FnNvEncOpenSession>,
    pub nv_enc_get_encode_guid_count: Option<FnNvEncGetEncodeGuidCount>,
    pub nv_enc_get_encode_profile_guid_count: *mut c_void,
    pub nv_enc_get_encode_profile_guids: *mut c_void,
    pub nv_enc_get_encode_guids: Option<FnNvEncGetEncodeGuids>,
    pub nv_enc_get_input_format_count: *mut c_void,
    pub nv_enc_get_input_formats: *mut c_void,
    pub nv_enc_get_encode_caps: Option<FnNvEncGetEncodeCaps>,
    pub nv_enc_get_encode_preset_count: *mut c_void,
    pub nv_enc_get_encode_preset_guids: *mut c_void,
    pub nv_enc_get_encode_preset_config: Option<FnNvEncGetEncodePresetConfig>,
    pub nv_enc_initialize_encoder: Option<FnNvEncInitializeEncoder>,
    pub nv_enc_create_input_buffer: *mut c_void,
    pub nv_enc_destroy_input_buffer: *mut c_void,
    pub nv_enc_create_bitstream_buffer: Option<FnNvEncCreateBitstreamBuffer>,
    pub nv_enc_destroy_bitstream_buffer: Option<FnNvEncDestroyBitstreamBuffer>,
    pub nv_enc_encode_picture: Option<FnNvEncEncodePicture>,
    pub nv_enc_lock_bitstream: Option<FnNvEncLockBitstream>,
    pub nv_enc_unlock_bitstream: Option<FnNvEncUnlockBitstream>,
    pub nv_enc_lock_input_buffer: *mut c_void,
    pub nv_enc_unlock_input_buffer: *mut c_void,
    pub nv_enc_get_encode_stats: *mut c_void,
    pub nv_enc_get_sequence_params: *mut c_void,
    pub nv_enc_register_async_event: *mut c_void,
    pub nv_enc_unregister_async_event: *mut c_void,
    pub nv_enc_map_input_resource: Option<FnNvEncMapInputResource>,
    pub nv_enc_unmap_input_resource: Option<FnNvEncUnmapInputResource>,
    pub nv_enc_destroy_encoder: Option<FnNvEncDestroyEncoder>,
    pub nv_enc_invalidate_ref_frames: *mut c_void,
    pub nv_enc_open_encode_session_ex: Option<FnNvEncOpenEncodeSessionEx>,
    pub nv_enc_register_resource: Option<FnNvEncRegisterResource>,
    pub nv_enc_unregister_resource: Option<FnNvEncUnregisterResource>,
    pub nv_enc_reconfigure_encoder: Option<FnNvEncReconfigureEncoder>,
    pub reserved1: *mut c_void,
    pub nv_enc_create_mv_buffer: *mut c_void,
    pub nv_enc_destroy_mv_buffer: *mut c_void,
    pub nv_enc_run_motion_estimation_only: *mut c_void,
    pub nv_enc_get_last_error_string: Option<FnNvEncGetLastErrorString>,
    pub nv_enc_set_io_cuda_streams: Option<FnNvEncSetIoCudaStreams>,
    pub nv_enc_get_encode_preset_config_ex: Option<FnNvEncGetEncodePresetConfigEx>,
    pub nv_enc_get_sequence_param_ex: *mut c_void,
    pub reserved2: [*mut c_void; 277],
}

impl Default for NvEncodeApiFunctionList {
    fn default() -> Self {
        // SAFETY: All-zero representation is valid for this POD C function-pointer table.
        unsafe { std::mem::zeroed() }
    }
}

pub(crate) type FnNvEncodeApiGetMaxSupportedVersion =
    unsafe extern "system" fn(*mut u32) -> NvEncStatus;
pub(crate) type FnNvEncodeApiCreateInstance =
    unsafe extern "system" fn(*mut NvEncodeApiFunctionList) -> NvEncStatus;

// ============================================================================
// CUDA Driver API Minimal Types (`libcuda.so.1`)
// ============================================================================

pub(crate) type CuResult = c_int;
pub(crate) type CuDevice = c_int;
pub(crate) type CuContext = *mut c_void;
pub(crate) type CuStream = *mut c_void;
pub(crate) type CuDevicePtr = u64;

pub(crate) const CUDA_SUCCESS: CuResult = 0;
pub(crate) const CU_STREAM_NON_BLOCKING: c_uint = 1;
pub(crate) const CU_MEMORYTYPE_HOST: c_uint = 1;
pub(crate) const CU_MEMORYTYPE_DEVICE: c_uint = 2;
pub(crate) const CU_MEMHOSTALLOC_WRITECOMBINED: c_uint = 0x04;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct CudaMemcpy2D {
    pub src_x_in_bytes: usize,
    pub src_y: usize,
    pub src_memory_type: c_uint,
    pub _pad0: u32,
    pub src_host: *const c_void,
    pub src_device: CuDevicePtr,
    pub src_array: *mut c_void,
    pub src_pitch: usize,
    pub dst_x_in_bytes: usize,
    pub dst_y: usize,
    pub dst_memory_type: c_uint,
    pub _pad1: u32,
    pub dst_host: *mut c_void,
    pub dst_device: CuDevicePtr,
    pub dst_array: *mut c_void,
    pub dst_pitch: usize,
    pub width_in_bytes: usize,
    pub height: usize,
}

impl Default for CudaMemcpy2D {
    fn default() -> Self {
        // SAFETY: All-zero representation is valid for this POD C struct.
        unsafe { std::mem::zeroed() }
    }
}

pub(crate) type FnCuInit = unsafe extern "system" fn(c_uint) -> CuResult;
pub(crate) type FnCuDeviceGetCount = unsafe extern "system" fn(*mut c_int) -> CuResult;
pub(crate) type FnCuDeviceGet = unsafe extern "system" fn(*mut CuDevice, c_int) -> CuResult;
pub(crate) type FnCuDevicePrimaryCtxRetain =
    unsafe extern "system" fn(*mut CuContext, CuDevice) -> CuResult;
pub(crate) type FnCuDevicePrimaryCtxRelease = unsafe extern "system" fn(CuDevice) -> CuResult;
pub(crate) type FnCuCtxPushCurrent = unsafe extern "system" fn(CuContext) -> CuResult;
pub(crate) type FnCuCtxPopCurrent = unsafe extern "system" fn(*mut CuContext) -> CuResult;
pub(crate) type FnCuMemAllocPitch =
    unsafe extern "system" fn(*mut CuDevicePtr, *mut usize, usize, usize, c_uint) -> CuResult;
pub(crate) type FnCuMemFree = unsafe extern "system" fn(CuDevicePtr) -> CuResult;
pub(crate) type FnCuMemHostAlloc =
    unsafe extern "system" fn(*mut *mut c_void, usize, c_uint) -> CuResult;
pub(crate) type FnCuMemFreeHost = unsafe extern "system" fn(*mut c_void) -> CuResult;
pub(crate) type FnCuMemcpy2DAsync =
    unsafe extern "system" fn(*const CudaMemcpy2D, CuStream) -> CuResult;
pub(crate) type FnCuStreamCreate = unsafe extern "system" fn(*mut CuStream, c_uint) -> CuResult;
pub(crate) type FnCuStreamSynchronize = unsafe extern "system" fn(CuStream) -> CuResult;
pub(crate) type FnCuStreamDestroy = unsafe extern "system" fn(CuStream) -> CuResult;

// ============================================================================
// Compile-Time 64-bit LP64 / LLP64 ABI Layout Assertions (Verified vs clang + nvEncodeAPI.h)
// ============================================================================

#[cfg(target_pointer_width = "64")]
const _: () = {
    use core::mem::{align_of, offset_of, size_of};

    assert!(size_of::<Guid>() == 16 && align_of::<Guid>() == 4);
    assert!(size_of::<NvEncodeApiFunctionList>() == 2552);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_get_encode_guid_count) == 16);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_get_encode_guids) == 40);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_get_encode_caps) == 64);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_get_encode_preset_config) == 88);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_initialize_encoder) == 96);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_create_bitstream_buffer) == 120);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_destroy_bitstream_buffer) == 128);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_encode_picture) == 136);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_lock_bitstream) == 144);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_unlock_bitstream) == 152);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_map_input_resource) == 208);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_unmap_input_resource) == 216);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_destroy_encoder) == 224);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_open_encode_session_ex) == 240);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_register_resource) == 248);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_unregister_resource) == 256);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_reconfigure_encoder) == 264);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_get_last_error_string) == 304);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_set_io_cuda_streams) == 312);
    assert!(offset_of!(NvEncodeApiFunctionList, nv_enc_get_encode_preset_config_ex) == 320);
    assert!(offset_of!(NvEncodeApiFunctionList, reserved2) == 336);

    assert!(size_of::<NvEncOpenEncodeSessionExParams>() == 1552);
    assert!(offset_of!(NvEncOpenEncodeSessionExParams, device_type) == 4);
    assert!(offset_of!(NvEncOpenEncodeSessionExParams, device) == 8);
    assert!(offset_of!(NvEncOpenEncodeSessionExParams, api_version) == 24);

    assert!(size_of::<NvEncCapsParam>() == 256);
    assert!(offset_of!(NvEncCapsParam, caps_to_query) == 4);

    assert!(size_of::<NvEncQp>() == 12);
    assert!(size_of::<NvEncRcParams>() == 128);
    assert!(offset_of!(NvEncRcParams, average_bit_rate) == 20);
    assert!(offset_of!(NvEncRcParams, max_bit_rate) == 24);
    assert!(offset_of!(NvEncRcParams, vbv_buffer_size) == 28);
    assert!(offset_of!(NvEncRcParams, vbv_initial_delay) == 32);
    assert!(offset_of!(NvEncRcParams, flags) == 36);
    assert!(offset_of!(NvEncRcParams, min_qp) == 40);
    assert!(offset_of!(NvEncRcParams, max_qp) == 52);
    assert!(offset_of!(NvEncRcParams, low_delay_key_frame_scale) == 92);
    assert!(offset_of!(NvEncRcParams, multi_pass) == 100);

    assert!(size_of::<NvEncCodecConfigRaw>() == 1792 && align_of::<NvEncCodecConfigRaw>() == 8);
    assert!(size_of::<NvEncConfig>() == 3584);
    assert!(offset_of!(NvEncConfig, profile_guid) == 4);
    assert!(offset_of!(NvEncConfig, gop_length) == 20);
    assert!(offset_of!(NvEncConfig, frame_interval_p) == 24);
    assert!(offset_of!(NvEncConfig, rc_params) == 40);
    assert!(offset_of!(NvEncConfig, encode_codec_config) == 168);

    assert!(size_of::<NvEncPresetConfig>() == 5128);
    assert!(offset_of!(NvEncPresetConfig, preset_cfg) == 8);

    assert!(size_of::<NvEncInitializeParams>() == 1808);
    assert!(offset_of!(NvEncInitializeParams, encode_guid) == 4);
    assert!(offset_of!(NvEncInitializeParams, preset_guid) == 20);
    assert!(offset_of!(NvEncInitializeParams, encode_width) == 36);
    assert!(offset_of!(NvEncInitializeParams, encode_height) == 40);
    assert!(offset_of!(NvEncInitializeParams, frame_rate_num) == 52);
    assert!(offset_of!(NvEncInitializeParams, enable_ptd) == 64);
    assert!(offset_of!(NvEncInitializeParams, encode_config) == 88);
    assert!(offset_of!(NvEncInitializeParams, max_encode_width) == 96);
    assert!(offset_of!(NvEncInitializeParams, max_encode_height) == 100);
    assert!(offset_of!(NvEncInitializeParams, tuning_info) == 136);
    assert!(offset_of!(NvEncInitializeParams, buffer_format) == 140);

    assert!(size_of::<NvEncReconfigureParams>() == 1824);
    assert!(offset_of!(NvEncReconfigureParams, re_init_encode_params) == 8);
    assert!(offset_of!(NvEncReconfigureParams, flags) == 1816);

    assert!(size_of::<NvEncRegisterResource>() == 1536);
    assert!(offset_of!(NvEncRegisterResource, resource_type) == 4);
    assert!(offset_of!(NvEncRegisterResource, width) == 8);
    assert!(offset_of!(NvEncRegisterResource, height) == 12);
    assert!(offset_of!(NvEncRegisterResource, pitch) == 16);
    assert!(offset_of!(NvEncRegisterResource, resource_to_register) == 24);
    assert!(offset_of!(NvEncRegisterResource, registered_resource) == 32);
    assert!(offset_of!(NvEncRegisterResource, buffer_format) == 40);
    assert!(offset_of!(NvEncRegisterResource, buffer_usage) == 44);

    assert!(size_of::<NvEncMapInputResource>() == 1544);
    assert!(offset_of!(NvEncMapInputResource, registered_resource) == 16);
    assert!(offset_of!(NvEncMapInputResource, mapped_resource) == 24);
    assert!(offset_of!(NvEncMapInputResource, mapped_buffer_fmt) == 32);

    assert!(size_of::<NvEncCreateBitstreamBuffer>() == 776);
    assert!(offset_of!(NvEncCreateBitstreamBuffer, bitstream_buffer) == 16);

    assert!(size_of::<NvEncLockBitstream>() == 1544);
    assert!(offset_of!(NvEncLockBitstream, output_bitstream) == 8);
    assert!(offset_of!(NvEncLockBitstream, bitstream_size_in_bytes) == 36);
    assert!(offset_of!(NvEncLockBitstream, bitstream_buffer_ptr) == 56);
    assert!(offset_of!(NvEncLockBitstream, picture_type) == 64);

    assert!(size_of::<NvEncPicParams>() == 3360 && align_of::<NvEncPicParams>() == 8);
    assert!(offset_of!(NvEncPicParams, input_width) == 4);
    assert!(offset_of!(NvEncPicParams, input_height) == 8);
    assert!(offset_of!(NvEncPicParams, input_pitch) == 12);
    assert!(offset_of!(NvEncPicParams, encode_pic_flags) == 16);
    assert!(offset_of!(NvEncPicParams, frame_idx) == 20);
    assert!(offset_of!(NvEncPicParams, input_time_stamp) == 24);
    assert!(offset_of!(NvEncPicParams, input_duration) == 32);
    assert!(offset_of!(NvEncPicParams, input_buffer) == 40);
    assert!(offset_of!(NvEncPicParams, output_bitstream) == 48);
    assert!(offset_of!(NvEncPicParams, buffer_fmt) == 64);
    assert!(offset_of!(NvEncPicParams, picture_struct) == 68);
    assert!(offset_of!(NvEncPicParams, picture_type) == 72);

    assert!(size_of::<CudaMemcpy2D>() == 128 && align_of::<CudaMemcpy2D>() == 8);
    assert!(offset_of!(CudaMemcpy2D, src_memory_type) == 16);
    assert!(offset_of!(CudaMemcpy2D, src_host) == 24);
    assert!(offset_of!(CudaMemcpy2D, src_pitch) == 48);
    assert!(offset_of!(CudaMemcpy2D, dst_memory_type) == 72);
    assert!(offset_of!(CudaMemcpy2D, dst_device) == 88);
    assert!(offset_of!(CudaMemcpy2D, dst_pitch) == 104);
    assert!(offset_of!(CudaMemcpy2D, width_in_bytes) == 112);
    assert!(offset_of!(CudaMemcpy2D, height) == 120);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvenc_version_negotiation_and_struct_macros_match_official_sdk() {
        assert_eq!(NvencApiProfile::negotiate(10 << 4), None);
        assert_eq!(NvencApiProfile::negotiate(11 << 4), None);
        assert_eq!(
            NvencApiProfile::negotiate((11 << 4) | 1),
            Some(NvencApiProfile::V11_1)
        );
        assert_eq!(
            NvencApiProfile::negotiate((11 << 4) | 2),
            Some(NvencApiProfile::V11_1)
        );
        assert_eq!(
            NvencApiProfile::negotiate(12 << 4),
            Some(NvencApiProfile::V12_0)
        );
        assert_eq!(
            NvencApiProfile::negotiate((13 << 4) | 1),
            Some(NvencApiProfile::V12_0)
        );

        let v11 = NvencApiProfile::V11_1;
        assert_eq!(v11.api_version(), 0x0100_000b);
        assert_eq!(v11.function_list_ver(), 0x7102_000b);
        assert_eq!(v11.open_session_ex_ver(), 0x7101_000b);
        assert_eq!(v11.preset_config_ver(), 0xf104_000b);
        assert_eq!(v11.init_params_ver(), 0xf105_000b);
        assert_eq!(v11.config_ver(), 0xf107_000b);
        assert_eq!(v11.reconfig_params_ver(), 0xf101_000b);
        assert_eq!(v11.register_resource_ver(), 0x7103_000b);
        assert_eq!(v11.map_input_resource_ver(), 0x7104_000b);
        assert_eq!(v11.create_bitstream_buffer_ver(), 0x7101_000b);
        assert_eq!(v11.lock_bitstream_ver(), 0x7101_000b);
        assert_eq!(v11.pic_params_ver(), 0xf104_000b);
        assert_eq!(v11.caps_param_ver(), 0x7101_000b);
        assert_eq!(v11.rc_params_ver(), 0x7101_000b);

        let v12 = NvencApiProfile::V12_0;
        assert_eq!(v12.api_version(), 0x0000_000c);
        assert_eq!(v12.function_list_ver(), 0x7002_000c);
        assert_eq!(v12.open_session_ex_ver(), 0x7001_000c);
        assert_eq!(v12.preset_config_ver(), 0xf004_000c);
        assert_eq!(v12.init_params_ver(), 0xf005_000c);
        assert_eq!(v12.config_ver(), 0xf008_000c);
        assert_eq!(v12.reconfig_params_ver(), 0xf001_000c);
        assert_eq!(v12.register_resource_ver(), 0x7004_000c);
        assert_eq!(v12.map_input_resource_ver(), 0x7004_000c);
        assert_eq!(v12.create_bitstream_buffer_ver(), 0x7001_000c);
        assert_eq!(v12.lock_bitstream_ver(), 0x7002_000c);
        assert_eq!(v12.pic_params_ver(), 0xf006_000c);
        assert_eq!(v12.caps_param_ver(), 0x7001_000c);
        assert_eq!(v12.rc_params_ver(), 0x7001_000c);
    }

    #[test]
    fn nvenc_codec_config_bitfields_and_session_limit_classification() {
        let mut h264 = NvEncCodecConfigRaw::default();
        h264.words[0] = 0x0000_0080; // pre-set disableSPSPPS
        h264.configure_h264_low_latency(240);
        assert_eq!(h264.words[0] & 0x0000_0080, 0);
        assert_eq!(h264.words[0] & 0x0000_1040, 0x0000_1040);
        assert_eq!(h264.words[2], 240);
        assert_eq!(h264.words[15], 2);
        assert_eq!(h264.words[48], 1);
        assert_eq!(&h264.words[20..=26], &[1, 5, 0, 1, 1, 13, 1]);

        let mut hevc = NvEncCodecConfigRaw::default();
        hevc.words[4] = 0x0000_0640; // pre-set disableSPSPPS + chromaFormatIDC=3
        hevc.configure_hevc_low_latency(300);
        assert_eq!(hevc.words[4] & 0x0000_0040, 0);
        assert_eq!(hevc.words[4] & 0x0000_0090, 0x0000_0090);
        assert_eq!(hevc.words[4] & 0x0000_0600, 0x0000_0200);
        assert_eq!(hevc.words[5], 300);
        assert_eq!(hevc.words[8], 2);
        assert_eq!(&hevc.words[18..=24], &[1, 5, 0, 1, 1, 13, 1]);

        assert!(is_session_limit_error(NV_ENC_ERR_OUT_OF_MEMORY));
        assert!(is_session_limit_error(NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY));
        assert!(!is_session_limit_error(NV_ENC_ERR_NO_ENCODE_DEVICE));
        assert!(!is_session_limit_error(NV_ENC_ERR_INVALID_VERSION));
    }

    #[test]
    fn nvenc_preset_config_and_cuda_init_params_populate_nested_versions() {
        for profile in [NvencApiProfile::V11_1, NvencApiProfile::V12_0] {
            let mut preset = NvEncPresetConfig::new_for_profile(profile);
            assert_eq!(preset.version, profile.preset_config_ver());
            assert_eq!(
                preset.preset_cfg.version,
                profile.config_ver(),
                "nested preset_cfg.version must be NV_ENC_CONFIG_VER, never 0"
            );

            let init = NvEncInitializeParams::new_cuda(
                profile,
                NV_ENC_CODEC_H264_GUID,
                NV_ENC_PRESET_P1_GUID,
                NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
                1920,
                1080,
                60,
                2560,
                1440,
                &raw mut preset.preset_cfg,
            );
            assert_eq!(init.version, profile.init_params_ver());
            assert_eq!(init.preset_guid, NV_ENC_PRESET_P1_GUID);
            assert_eq!(init.tuning_info, NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY);
            assert_eq!(init.buffer_format, NV_ENC_BUFFER_FORMAT_UNDEFINED);
            assert_eq!(init.encode_width, 1920);
            assert_eq!(init.encode_height, 1080);
            assert_eq!(init.frame_rate_num, 60);
            assert_eq!(init.frame_rate_den, 1);
            assert_eq!(init.enable_ptd, 1);
        }
    }

    #[test]
    fn nvenc_directx_constants_av1_guid_and_shared_rc_helper() {
        assert_eq!(NV_ENC_DEVICE_TYPE_DIRECTX, 0x0);
        assert_eq!(NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX, 0x0);
        assert_eq!(NV_ENC_DEVICE_TYPE_CUDA, 0x1);
        assert_eq!(NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR, 0x1);
        assert_eq!(NV_ENC_BUFFER_FORMAT_NV12, 0x0000_0001);
        assert_eq!(NV_ENC_CODEC_AV1_GUID.data1, 0x0a35_2289);
        assert_ne!(NV_ENC_CODEC_AV1_GUID, NV_ENC_CODEC_H264_GUID);
        assert_ne!(NV_ENC_CODEC_AV1_GUID, NV_ENC_CODEC_HEVC_GUID);

        let mut cfg = NvEncConfig::default();
        apply_nvenc_rc_and_codec_params(
            NvencApiProfile::V12_0,
            true,
            60,
            12_000_000,
            Some((14, 34)),
            &mut cfg,
        );
        assert_eq!(cfg.version, NvencApiProfile::V12_0.config_ver());
        assert_eq!(cfg.profile_guid, NV_ENC_HEVC_PROFILE_MAIN_GUID);
        assert_eq!(cfg.gop_length, 3600);
        assert_eq!(cfg.frame_interval_p, 1);
        assert_eq!(cfg.rc_params.rate_control_mode, NV_ENC_PARAMS_RC_CBR);
        assert_eq!(cfg.rc_params.average_bit_rate, 12_000_000);
        assert_eq!(cfg.rc_params.vbv_buffer_size, 4_000_000);
        assert_eq!(cfg.rc_params.multi_pass, NV_ENC_MULTI_PASS_DISABLED);
        assert_ne!(cfg.rc_params.flags & NV_ENC_RC_FLAG_ENABLE_AQ, 0);
        assert_eq!(
            (cfg.rc_params.flags & NV_ENC_RC_AQ_STRENGTH_MASK) >> NV_ENC_RC_AQ_STRENGTH_SHIFT,
            8
        );
        assert_eq!(cfg.rc_params.min_qp.qp_intra, 14);
        assert_eq!(cfg.rc_params.max_qp.qp_intra, 34);
        assert_ne!(cfg.rc_params.flags & NV_ENC_RC_FLAG_ZERO_REORDER_DELAY, 0);

        let init = NvEncInitializeParams::new_directx(
            NvencApiProfile::V12_0,
            NV_ENC_CODEC_HEVC_GUID,
            NV_ENC_PRESET_P1_GUID,
            NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
            3840,
            2160,
            60,
            3840,
            2160,
            &raw mut cfg,
        );
        assert_eq!(init.encode_width, 3840);
        assert_eq!(init.encode_height, 2160);
        assert_eq!(init.buffer_format, NV_ENC_BUFFER_FORMAT_UNDEFINED);
        assert_eq!(init.enable_ptd, 1);
    }

    #[test]
    fn nvenc_av1_codec_config_bitfields_and_qindex_scaling() {
        let mut cfg = NvEncConfig::default();
        // Pre-set bits that configure_av1_low_latency must clear.
        cfg.encode_codec_config.words[4] = 0x0003_ff91;
        apply_nvenc_rc_and_codec_params_for_codec(
            NvencApiProfile::V12_0,
            kuku_proto::VideoFrameCodec::Av1,
            60,
            8_000_000,
            Some((17, 34)),
            &mut cfg,
        );
        assert_eq!(cfg.profile_guid, NV_ENC_AV1_PROFILE_MAIN_GUID);
        assert_eq!(cfg.rc_params.min_qp.qp_intra, 85); // 17 * 255 / 51 = 85
        assert_eq!(cfg.rc_params.max_qp.qp_intra, 170); // 34 * 255 / 51 = 170
        let w = &cfg.encode_codec_config.words;
        assert_eq!(w[4] & 0x01, 0, "outputAnnexBFormat must be 0 (OBU)");
        assert_eq!(w[4] & (1 << 4), 0, "disableSeqHdr must be 0");
        assert_ne!(w[4] & (1 << 5), 0, "repeatSeqHdr must be 1");
        assert_eq!((w[4] >> 7) & 0x3, 1, "chromaFormatIDC must be 1 (4:2:0)");
        assert_eq!((w[4] >> 12) & 0x7, 0, "inputPixelBitDepthMinus8 must be 0 (8-bit)");
        assert_eq!((w[4] >> 15) & 0x7, 0, "pixelBitDepthMinus8 must be 0 (8-bit)");
        assert_eq!(w[5], 3600);
        assert_eq!(w[8], 2);
        assert_eq!(w[17], 1);
        assert_eq!(w[18], 13);
        assert_eq!(w[19], 1);
        assert_eq!(w[20], 0);
        assert_eq!(w[26], 2);
        assert_eq!(w[27], 0);
        assert_eq!(cfg.rc_params.multi_pass, NV_ENC_MULTI_PASS_DISABLED);
        assert_ne!(cfg.rc_params.flags & NV_ENC_RC_FLAG_ENABLE_AQ, 0);
        assert_eq!(
            (cfg.rc_params.flags & NV_ENC_RC_AQ_STRENGTH_MASK) >> NV_ENC_RC_AQ_STRENGTH_SHIFT,
            0,
            "AV1 keeps aqStrength auto (0)"
        );
    }

    #[test]
    fn nvenc_preset_selection_and_enhanced_rc_fallback() {
        assert_eq!(select_nvenc_realtime_preset(1920, 1080, 60), NV_ENC_PRESET_P4_GUID);
        assert_eq!(select_nvenc_realtime_preset(2560, 1440, 60), NV_ENC_PRESET_P4_GUID);
        assert_eq!(select_nvenc_realtime_preset(3840, 2160, 60), NV_ENC_PRESET_P3_GUID);
        assert_eq!(select_nvenc_realtime_preset(2560, 1440, 120), NV_ENC_PRESET_P3_GUID);
        assert_eq!(
            select_nvenc_realtime_preset_for_effort(1920, 1080, 60, false),
            NV_ENC_PRESET_P1_GUID
        );
        assert_eq!(
            select_nvenc_realtime_preset_for_effort(2560, 1440, 60, false),
            NV_ENC_PRESET_P1_GUID
        );
        assert_eq!(
            select_nvenc_realtime_preset_for_effort(3840, 2160, 60, false),
            NV_ENC_PRESET_P1_GUID
        );
        assert_eq!(
            select_nvenc_realtime_preset_for_effort(2560, 1440, 120, false),
            NV_ENC_PRESET_P1_GUID
        );
        assert_eq!(
            select_nvenc_realtime_preset_for_effort(2560, 1440, 60, true),
            NV_ENC_PRESET_P4_GUID
        );
        assert_eq!(
            select_nvenc_realtime_preset_for_effort(3840, 2160, 60, true),
            NV_ENC_PRESET_P3_GUID
        );

        let mut cfg = NvEncConfig::default();
        // Pre-seed two-pass to verify ULL RC configurator always enforces single-pass,
        // and verify enhanced_rc=false clears Spatial AQ flags cleanly.
        cfg.rc_params.multi_pass = NV_ENC_TWO_PASS_QUARTER_RESOLUTION;
        apply_nvenc_rc_and_codec_params_ex(
            NvencApiProfile::V12_0,
            kuku_proto::VideoFrameCodec::H264AnnexB,
            60,
            8_000_000,
            Some((14, 34)),
            true,
            &mut cfg,
        );
        assert_eq!(cfg.rc_params.multi_pass, NV_ENC_MULTI_PASS_DISABLED);
        assert_ne!(cfg.rc_params.flags & NV_ENC_RC_FLAG_ENABLE_AQ, 0);
        assert_eq!(
            (cfg.rc_params.flags & NV_ENC_RC_AQ_STRENGTH_MASK) >> NV_ENC_RC_AQ_STRENGTH_SHIFT,
            8
        );
        assert_eq!(cfg.rc_params.vbv_buffer_size, 8_000_000 / 3);

        // Compile-time check for 3-parameter `NvEncOpenEncodeSession(device, deviceType, encoder)`.
        unsafe extern "system" fn _open_session_sig(
            _dev: *mut c_void,
            _dev_type: u32,
            _enc: *mut *mut c_void,
        ) -> NvEncStatus {
            NV_ENC_SUCCESS
        }
        let _fn_ptr: FnNvEncOpenSession = _open_session_sig;

        apply_nvenc_rc_and_codec_params_ex(
            NvencApiProfile::V12_0,
            kuku_proto::VideoFrameCodec::H264AnnexB,
            60,
            8_000_000,
            Some((14, 34)),
            false,
            &mut cfg,
        );
        assert_eq!(cfg.rc_params.multi_pass, NV_ENC_MULTI_PASS_DISABLED);
        assert_eq!(cfg.rc_params.flags & NV_ENC_RC_FLAG_ENABLE_AQ, 0);
        assert_eq!(cfg.rc_params.flags & NV_ENC_RC_AQ_STRENGTH_MASK, 0);
        assert_ne!(cfg.rc_params.flags & NV_ENC_RC_FLAG_ZERO_REORDER_DELAY, 0);
    }

    #[test]
    fn fb_7b04c0e6_nvenc_pinned_h264_level_and_reconfig_force_idr_flags() {
        // 1. Pinned H.264 level matrix (`NV_ENC_CONFIG_H264.level` @ words[1]):
        assert_eq!(nvenc_pinned_h264_level(1280, 720, 30), NV_ENC_LEVEL_H264_42);
        assert_eq!(nvenc_pinned_h264_level(1920, 1080, 30), NV_ENC_LEVEL_H264_42);
        assert_eq!(nvenc_pinned_h264_level(1920, 1080, 60), NV_ENC_LEVEL_H264_42);
        assert_eq!(nvenc_pinned_h264_level(1920, 1080, 64), NV_ENC_LEVEL_H264_42);
        assert_eq!(nvenc_pinned_h264_level(1920, 1080, 120), NV_ENC_LEVEL_H264_51);
        assert_eq!(nvenc_pinned_h264_level(1920, 1080, 144), NV_ENC_LEVEL_H264_51);
        assert_eq!(nvenc_pinned_h264_level(2560, 1440, 60), NV_ENC_LEVEL_H264_51);
        assert_eq!(nvenc_pinned_h264_level(3840, 2160, 60), NV_ENC_LEVEL_H264_51);
        assert_eq!(nvenc_pinned_h264_level(3840, 2160, 120), NV_ENC_LEVEL_H264_52);
        assert_eq!(nvenc_pinned_h264_level(5120, 2880, 60), NV_ENC_LEVEL_H264_52);

        // 2. Monotonic pinned level across live FPS/bitrate changes: never drops down (e.g. L5.1 -> L4.2
        //    or L4.2 -> L4.0), and raises only if FPS/resolution exceeds the current pinned ceiling.
        assert_eq!(
            nvenc_effective_pinned_h264_level(NV_ENC_LEVEL_H264_42, 1920, 1080, 15),
            NV_ENC_LEVEL_H264_42
        );
        assert_eq!(
            nvenc_effective_pinned_h264_level(NV_ENC_LEVEL_H264_51, 1920, 1080, 30),
            NV_ENC_LEVEL_H264_51
        );
        assert_eq!(
            nvenc_effective_pinned_h264_level(NV_ENC_LEVEL_H264_42, 1920, 1080, 120),
            NV_ENC_LEVEL_H264_51
        );
        assert_eq!(
            nvenc_effective_pinned_h264_level(NV_ENC_LEVEL_AUTOSELECT, 1920, 1080, 60),
            NV_ENC_LEVEL_H264_42
        );

        // 3. `build_h264_init_config` populates `words[1]` with the pinned level (never AUTOSELECT 0)
        //    while keeping all other NV_ENC_CONFIG_H264 word offsets intact.
        let cfg_1080p60 = build_h264_init_config(
            NvencApiProfile::V12_0,
            1920,
            1080,
            60,
            6_000_000,
            Some((14, 34)),
            true,
        );
        assert_eq!(cfg_1080p60.encode_codec_config.words[1], NV_ENC_LEVEL_H264_42);
        assert_ne!(
            cfg_1080p60.encode_codec_config.words[1],
            NV_ENC_LEVEL_AUTOSELECT
        );
        assert_eq!(cfg_1080p60.encode_codec_config.words[2], 3600);
        assert_eq!(cfg_1080p60.encode_codec_config.words[15], 2);
        assert_eq!(cfg_1080p60.encode_codec_config.words[48], 1);

        let cfg_4k120 = build_h264_init_config(
            NvencApiProfile::V12_0,
            3840,
            2160,
            120,
            20_000_000,
            None,
            true,
        );
        assert_eq!(cfg_4k120.encode_codec_config.words[1], NV_ENC_LEVEL_H264_52);

        // 4. HEVC/AV1 `words[1]` (tier field) must NOT be clobbered by H.264 level pinning.
        let mut hevc_cfg = NvEncConfig::default();
        hevc_cfg.encode_codec_config.words[1] = 0;
        apply_nvenc_rc_and_codec_params_with_h264_level(
            NvencApiProfile::V12_0,
            kuku_proto::VideoFrameCodec::HevcAnnexB,
            60,
            8_000_000,
            None,
            true,
            NV_ENC_LEVEL_H264_42,
            &mut hevc_cfg,
        );
        assert_eq!(hevc_cfg.encode_codec_config.words[1], 0);

        // 5. NVENC reconfigure flags: FPS change forces IDR (`1 << 1`), pure bitrate/QP stays `0`,
        //    dimension reset sets `RESET_ENCODER | FORCE_IDR`.
        assert_eq!(nvenc_reconfig_flags(false, false), 0);
        assert_eq!(
            nvenc_reconfig_flags(false, true),
            NV_ENC_RECONFIG_FLAG_FORCE_IDR
        );
        assert_eq!(NV_ENC_RECONFIG_FLAG_RESET_ENCODER, 1 << 0);
        assert_eq!(NV_ENC_RECONFIG_FLAG_FORCE_IDR, 1 << 1);
        assert_eq!(
            nvenc_reconfig_flags(true, false),
            NV_ENC_RECONFIG_FLAG_RESET_ENCODER | NV_ENC_RECONFIG_FLAG_FORCE_IDR
        );
        assert_eq!(
            nvenc_reconfig_flags(true, true),
            NV_ENC_RECONFIG_FLAG_RESET_ENCODER | NV_ENC_RECONFIG_FLAG_FORCE_IDR
        );
    }
}
