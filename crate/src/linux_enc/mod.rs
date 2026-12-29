//! Modular Linux Video Encoder Subsystem (`docs/26`).
//!
//! Provides a unified [`LinuxVideoEncoderBackend`] abstraction and 4-tier fallback ladder:
//! - Tier 1 (`M1`): In-process `dlopen` NVIDIA NVENC + CUDA (`libcuda.so.1` + `libnvidia-encode.so.1`)
//! - Tier 2 (`M3`): In-process `dlopen` native VA-API (`libva.so.2` + `libva-drm.so.2`)
//! - Tier 3 (`M2`): In-process `dlopen` `libavcodec.so.*` + `libavutil.so.*`
//! - Tier 4 (`M0`): External `ffmpeg` CLI pipe fallback (also used on static `musl` builds)

pub(crate) mod dl_loader;
pub(crate) mod ffmpeg_cli;
pub(crate) mod lavc;
pub(crate) mod lavc_abi;
pub(crate) mod nvenc;
#[cfg(not(target_env = "musl"))]
pub(crate) use crate::nvenc_abi;
pub(crate) mod vaapi;
pub(crate) mod vaapi_abi;

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinuxBackendKind {
    #[cfg(not(target_env = "musl"))]
    InProcessNvenc,
    #[cfg(not(target_env = "musl"))]
    InProcessVaapi,
    #[cfg(not(target_env = "musl"))]
    InProcessLibavcodec,
    ExternalFfmpegCli,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug)]
pub(crate) struct LinuxEncodeParams {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_bps: u32,
    #[cfg(not(target_env = "musl"))]
    pub qp_bounds: Option<(u8, u8)>,
    pub prefer_hevc: bool,
    pub target_codec: kuku_proto::VideoFrameCodec,
    pub stream_tag: &'static str,
    pub high_compression: bool,
}

#[cfg(target_os = "linux")]
pub(crate) type EncodedAccessUnit = (Vec<u8>, bool, u32, u32);

#[cfg(target_os = "linux")]
#[allow(dead_code)]
pub(crate) trait LinuxVideoEncoderBackend: Send {
    fn backend_kind(&self) -> LinuxBackendKind;
    fn is_hevc(&self) -> bool;
    fn wire_codec(&self) -> kuku_proto::VideoFrameCodec {
        if self.is_hevc() {
            kuku_proto::VideoFrameCodec::HevcAnnexB
        } else {
            kuku_proto::VideoFrameCodec::H264AnnexB
        }
    }
    fn is_hardware_accelerated(&self) -> bool;
    fn supports_zero_restart_reconfig(&self) -> bool;

    /// Returns a writable `NV12` staging slice (pinned CUDA host buffer for NVENC, scratch buffer
    /// for VA-API / libavcodec / CLI fallback) so callers can convert RGBA directly without an
    /// intermediate heap copy.
    fn acquire_nv12_write_slot(&mut self, w: u32, h: u32) -> Option<&mut [u8]>;

    /// Encodes one `NV12` frame. When `nv12` is `None`, reads from the buffer previously exposed
    /// by `acquire_nv12_write_slot`.
    fn encode_nv12_slot(
        &mut self,
        nv12: Option<&[u8]>,
        w: u32,
        h: u32,
        force_keyframe: bool,
    ) -> Result<EncodedAccessUnit, String>;

    fn set_bitrate_live(&mut self, bitrate_bps: u32) -> Result<(), String>;
    fn set_fps_live(&mut self, fps: u32) -> Result<(), String>;
    fn set_qp_bounds_live(&mut self, qp_min: u8, qp_max: u8) -> Result<(), String>;
    fn reconfigure_dimensions(&mut self, width: u32, height: u32) -> Result<(), String>;

    fn is_warming_up(&self) -> bool {
        false
    }

    fn take_pending_output(&mut self) -> Option<EncodedAccessUnit> {
        None
    }

    fn poll_pending_outputs(&mut self) -> Result<Option<EncodedAccessUnit>, String> {
        Ok(self.take_pending_output())
    }
}

#[cfg(any(all(target_os = "linux", not(target_env = "musl")), test))]
const IN_PROCESS_DEMOTION_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(300);

#[cfg(any(all(target_os = "linux", not(target_env = "musl")), test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DemotedBackendSlot {
    tag: u8,
    is_hevc: bool,
    demoted_at: std::time::Instant,
}

#[cfg(any(all(target_os = "linux", not(target_env = "musl")), test))]
#[derive(Default)]
struct InProcessBackendDemotions {
    entries: Vec<DemotedBackendSlot>,
}

#[cfg(any(all(target_os = "linux", not(target_env = "musl")), test))]
impl InProcessBackendDemotions {
    fn prune(&mut self, now: std::time::Instant) {
        self.entries.retain(|e| {
            now.saturating_duration_since(e.demoted_at) < IN_PROCESS_DEMOTION_COOLDOWN
        });
    }

    fn record(&mut self, tag: u8, is_hevc: bool, now: std::time::Instant) {
        self.prune(now);
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|e| e.tag == tag && e.is_hevc == is_hevc)
        {
            existing.demoted_at = now;
        } else {
            self.entries.push(DemotedBackendSlot {
                tag,
                is_hevc,
                demoted_at: now,
            });
        }
    }

    fn is_demoted(&mut self, tag: u8, is_hevc: bool, now: std::time::Instant) -> bool {
        self.prune(now);
        self.entries
            .iter()
            .any(|e| e.tag == tag && e.is_hevc == is_hevc)
    }
}

#[cfg(all(target_os = "linux", not(target_env = "musl")))]
const fn backend_demotion_tag(kind: LinuxBackendKind) -> u8 {
    match kind {
        LinuxBackendKind::InProcessNvenc => 1,
        LinuxBackendKind::InProcessVaapi => 2,
        LinuxBackendKind::InProcessLibavcodec => 3,
        LinuxBackendKind::ExternalFfmpegCli => 4,
    }
}

#[cfg(all(target_os = "linux", not(target_env = "musl")))]
fn backend_demotion_store() -> &'static std::sync::Mutex<InProcessBackendDemotions> {
    static STORE: std::sync::OnceLock<std::sync::Mutex<InProcessBackendDemotions>> =
        std::sync::OnceLock::new();
    STORE.get_or_init(|| std::sync::Mutex::new(InProcessBackendDemotions::default()))
}

#[cfg(all(target_os = "linux", not(target_env = "musl")))]
pub(crate) fn is_backend_demoted(kind: LinuxBackendKind, is_hevc: bool) -> bool {
    backend_demotion_store()
        .lock()
        .map(|mut g| g.is_demoted(backend_demotion_tag(kind), is_hevc, std::time::Instant::now()))
        .unwrap_or(false)
}

#[cfg(all(target_os = "linux", not(target_env = "musl")))]
pub(crate) fn demote_backend(kind: LinuxBackendKind, is_hevc: bool, reason: &str) {
    if let Ok(mut g) = backend_demotion_store().lock() {
        g.record(backend_demotion_tag(kind), is_hevc, std::time::Instant::now());
    }
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Warn,
        "video.encoder",
        &format!(
            "Linux in-process backend {kind:?} (hevc={is_hevc}) demoted for {}s: {reason}",
            IN_PROCESS_DEMOTION_COOLDOWN.as_secs()
        ),
    );
}

#[cfg(all(target_os = "linux", not(target_env = "musl")))]
fn try_create_in_process_nvenc(
    params: &LinuxEncodeParams,
    allow_h264_fallback: bool,
) -> Result<Option<Box<dyn LinuxVideoEncoderBackend>>, String> {
    let (h264_sup, hevc_sup) = nvenc::imp::probe_codec_support();
    let try_hevc = params.prefer_hevc
        && hevc_sup
        && !is_backend_demoted(LinuxBackendKind::InProcessNvenc, true);
    let try_h264 =
        h264_sup && !is_backend_demoted(LinuxBackendKind::InProcessNvenc, false);

    if try_hevc {
        match nvenc::imp::NvEncEncoder::new(params) {
            Ok(enc) => return Ok(Some(Box::new(enc))),
            Err(nvenc::imp::NvencInitError::Permanent(msg)) => {
                demote_backend(LinuxBackendKind::InProcessNvenc, true, &msg);
                if !allow_h264_fallback {
                    return Err(msg);
                }
            }
            Err(nvenc::imp::NvencInitError::SessionLimit(msg)) => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "video.encoder",
                    &format!("Linux in-process NVENC HEVC hit session limit: {msg}"),
                );
                if !allow_h264_fallback {
                    return Err(msg);
                }
            }
        }
    }

    if try_h264 && (!params.prefer_hevc || allow_h264_fallback) {
        let mut h264_params = params.clone();
        h264_params.prefer_hevc = false;
        match nvenc::imp::NvEncEncoder::new(&h264_params) {
            Ok(enc) => return Ok(Some(Box::new(enc))),
            Err(nvenc::imp::NvencInitError::Permanent(msg)) => {
                demote_backend(LinuxBackendKind::InProcessNvenc, false, &msg);
                return Err(msg);
            }
            Err(nvenc::imp::NvencInitError::SessionLimit(msg)) => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "video.encoder",
                    &format!("Linux in-process NVENC H.264 hit session limit: {msg}"),
                );
                return Err(msg);
            }
        }
    }

    Ok(None)
}

#[cfg(target_os = "linux")]
fn select_and_create_linux_encoder(
    params: &LinuxEncodeParams,
) -> Result<Box<dyn LinuxVideoEncoderBackend>, String> {
    use dl_loader::{LinuxBackendPreference, active_backend_preference};
    use kuku_proto::VideoFrameCodec;

    let pref = active_backend_preference();

    // Multi-codec AV1 / VP9 path: try in-process libavcodec, then ffmpeg CLI (IVF),
    // and fall back cleanly to H.264 Annex-B if neither provides a working encoder.
    if matches!(params.target_codec, VideoFrameCodec::Av1 | VideoFrameCodec::Vp9) {
        #[cfg(not(target_env = "musl"))]
        if matches!(pref, LinuxBackendPreference::Auto | LinuxBackendPreference::Lavc)
            && let Ok(enc) = lavc::imp::LavcEncoder::new_for_wire_codec(params)
        {
            return Ok(Box::new(enc));
        }
        if matches!(
            pref,
            LinuxBackendPreference::Auto | LinuxBackendPreference::Ffmpeg
        ) && let Ok(cli) = ffmpeg_cli::imp::FfmpegCliEncoder::new_for_wire_codec(params)
        {
            return Ok(Box::new(cli));
        }
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "video.encoder",
            &format!(
                "Linux {:?} encoder unavailable (pref={pref:?}), falling back to H.264",
                params.target_codec
            ),
        );
        let mut h264_params = params.clone();
        h264_params.prefer_hevc = false;
        h264_params.target_codec = VideoFrameCodec::H264AnnexB;
        return select_and_create_linux_encoder(&h264_params);
    }

    #[cfg(not(target_env = "musl"))]
    match pref {
        LinuxBackendPreference::Nvenc => {
            if let Some(enc) = try_create_in_process_nvenc(params, true)? {
                return Ok(enc);
            }
            return Err("KUKU_LINUX_ENCODER_BACKEND=nvenc forced, but NVENC is unavailable".into());
        }
        LinuxBackendPreference::Vaapi => {
            if is_backend_demoted(LinuxBackendKind::InProcessVaapi, false) {
                return Err("KUKU_LINUX_ENCODER_BACKEND=vaapi forced, but VA-API is demoted".into());
            }
            let mut h264_params = params.clone();
            h264_params.prefer_hevc = false;
            return vaapi::imp::VaapiEncoder::new(&h264_params)
                .map(|enc| Box::new(enc) as Box<dyn LinuxVideoEncoderBackend>);
        }
        LinuxBackendPreference::Lavc => {
            return lavc::imp::LavcEncoder::new(params)
                .map(|enc| Box::new(enc) as Box<dyn LinuxVideoEncoderBackend>);
        }
        LinuxBackendPreference::Ffmpeg => {}
        LinuxBackendPreference::Auto => {
            // Tier 1: In-process NVENC (try requested codec first; if prefer_hevc falls back to H.264 only after checking HEVC lavc)
            if let Ok(Some(enc)) = try_create_in_process_nvenc(params, false) {
                return Ok(enc);
            }
            if params.prefer_hevc
                && !is_backend_demoted(LinuxBackendKind::InProcessLibavcodec, true)
                && let Ok(enc) = lavc::imp::LavcEncoder::new_hevc_only(params)
            {
                return Ok(Box::new(enc));
            }
            if let Ok(Some(enc)) = try_create_in_process_nvenc(params, true) {
                return Ok(enc);
            }

            // Tier 2: In-process native VA-API (AMD/Intel H.264, zero FFmpeg dependency)
            if !is_backend_demoted(LinuxBackendKind::InProcessVaapi, false)
                && vaapi::imp::probe_h264_support()
            {
                let mut h264_params = params.clone();
                h264_params.prefer_hevc = false;
                match vaapi::imp::VaapiEncoder::new(&h264_params) {
                    Ok(enc) => return Ok(Box::new(enc)),
                    Err(msg) => demote_backend(LinuxBackendKind::InProcessVaapi, false, &msg),
                }
            }

            // Tier 3: In-process libavcodec (NVENC / QSV / libx264, zero child process / pipe)
            match lavc::imp::LavcEncoder::new(params) {
                Ok(enc) => return Ok(Box::new(enc)),
                Err(msg) => {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "video.encoder",
                        &format!("Linux in-process libavcodec unavailable ({msg}), falling back to ffmpeg CLI"),
                    );
                }
            }
        }
    }

    #[cfg(target_env = "musl")]
    if !matches!(
        pref,
        LinuxBackendPreference::Auto | LinuxBackendPreference::Ffmpeg
    ) {
        return Err("In-process dlopen encoders are disabled on static musl builds".into());
    }

    // Tier 4: External ffmpeg CLI pipe fallback
    let cli = ffmpeg_cli::imp::FfmpegCliEncoder::new(params)?;
    Ok(Box::new(cli))
}

#[cfg(target_os = "linux")]
pub struct LinuxVideoEncoder {
    backend: Box<dyn LinuxVideoEncoderBackend>,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
    compression_effort: crate::h264_vt::VideoCompressionEffort,
    scratch_nv12: Vec<u8>,
    frames_emitted: u64,
}

#[cfg(target_os = "linux")]
impl LinuxVideoEncoder {
    pub fn new(width: u32, height: u32, fps: u32, bitrate_bps: u32) -> Result<Self, String> {
        Self::new_with_codec_and_qp(width, height, fps, bitrate_bps, false, None)
    }

    pub fn new_with_codec(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        prefer_hevc: bool,
    ) -> Result<Self, String> {
        Self::new_with_codec_and_qp(width, height, fps, bitrate_bps, prefer_hevc, None)
    }

    pub fn new_with_codec_and_qp(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        prefer_hevc: bool,
        explicit_qp: Option<(u8, u8)>,
    ) -> Result<Self, String> {
        Self::new_with_codec_qp_and_tag(
            width,
            height,
            fps,
            bitrate_bps,
            prefer_hevc,
            explicit_qp,
            "single",
        )
    }

    pub fn new_with_wire_codec_and_qp(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        target_codec: kuku_proto::VideoFrameCodec,
        explicit_qp: Option<(u8, u8)>,
    ) -> Result<Self, String> {
        Self::new_with_wire_codec_qp_and_effort(
            width,
            height,
            fps,
            bitrate_bps,
            target_codec,
            explicit_qp,
            crate::h264_vt::VideoCompressionEffort::HighCompression,
        )
    }

    pub(crate) fn new_with_wire_codec_qp_and_effort(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        target_codec: kuku_proto::VideoFrameCodec,
        explicit_qp: Option<(u8, u8)>,
        effort: crate::h264_vt::VideoCompressionEffort,
    ) -> Result<Self, String> {
        use kuku_proto::VideoFrameCodec;
        let normalized_target = match target_codec {
            VideoFrameCodec::HevcAnnexB | VideoFrameCodec::Av1 | VideoFrameCodec::Vp9 => {
                target_codec
            }
            _ => VideoFrameCodec::H264AnnexB,
        };
        let even_w = (width & !1).clamp(16, 4096);
        let even_h = (height & !1).clamp(16, 4096);
        let eff_fps = fps.clamp(5, 144);
        let eff_bps = bitrate_bps.clamp(150_000, 100_000_000);
        #[cfg(target_env = "musl")]
        let _ = explicit_qp;
        let params = LinuxEncodeParams {
            width: even_w,
            height: even_h,
            fps: eff_fps,
            bitrate_bps: eff_bps,
            #[cfg(not(target_env = "musl"))]
            qp_bounds: explicit_qp,
            prefer_hevc: normalized_target == VideoFrameCodec::HevcAnnexB,
            target_codec: normalized_target,
            stream_tag: "single",
            high_compression: effort == crate::h264_vt::VideoCompressionEffort::HighCompression,
        };
        let backend = select_and_create_linux_encoder(&params)?;
        Ok(Self {
            backend,
            width: even_w,
            height: even_h,
            fps: eff_fps,
            bitrate_bps: eff_bps,
            compression_effort: effort,
            scratch_nv12: Vec::new(),
            frames_emitted: 0,
        })
    }

    pub(crate) fn set_compression_effort(
        &mut self,
        effort: crate::h264_vt::VideoCompressionEffort,
    ) -> bool {
        self.compression_effort == effort
    }

    pub(crate) fn new_with_codec_qp_and_tag(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        prefer_hevc: bool,
        explicit_qp: Option<(u8, u8)>,
        stream_tag: &'static str,
    ) -> Result<Self, String> {
        let even_w = (width & !1).clamp(16, 4096);
        let even_h = (height & !1).clamp(16, 4096);
        let eff_fps = fps.clamp(5, 144);
        let eff_bps = bitrate_bps.clamp(150_000, 100_000_000);
        #[cfg(target_env = "musl")]
        let _ = explicit_qp;
        let params = LinuxEncodeParams {
            width: even_w,
            height: even_h,
            fps: eff_fps,
            bitrate_bps: eff_bps,
            #[cfg(not(target_env = "musl"))]
            qp_bounds: explicit_qp,
            prefer_hevc,
            target_codec: if prefer_hevc {
                kuku_proto::VideoFrameCodec::HevcAnnexB
            } else {
                kuku_proto::VideoFrameCodec::H264AnnexB
            },
            stream_tag,
            high_compression: true,
        };
        let backend = select_and_create_linux_encoder(&params)?;
        Ok(Self {
            backend,
            width: even_w,
            height: even_h,
            fps: eff_fps,
            bitrate_bps: eff_bps,
            compression_effort: crate::h264_vt::VideoCompressionEffort::HighCompression,
            scratch_nv12: Vec::new(),
            frames_emitted: 0,
        })
    }

    pub fn probe_supported_wire_codecs() -> Vec<kuku_proto::VideoFrameCodec> {
        static CACHE: std::sync::OnceLock<Vec<kuku_proto::VideoFrameCodec>> =
            std::sync::OnceLock::new();
        CACHE
            .get_or_init(|| {
                use kuku_proto::VideoFrameCodec;
                let mut found: Vec<VideoFrameCodec> = Vec::with_capacity(4);
                fn push_unique(found: &mut Vec<VideoFrameCodec>, c: VideoFrameCodec) {
                    if !found.contains(&c) {
                        found.push(c);
                    }
                }

                #[cfg(not(target_env = "musl"))]
                {
                    let (h264_nv, hevc_nv) = nvenc::imp::probe_codec_support();
                    if hevc_nv && !is_backend_demoted(LinuxBackendKind::InProcessNvenc, true) {
                        push_unique(&mut found, VideoFrameCodec::HevcAnnexB);
                    }
                    if h264_nv && !is_backend_demoted(LinuxBackendKind::InProcessNvenc, false) {
                        push_unique(&mut found, VideoFrameCodec::H264AnnexB);
                    }
                    for c in lavc::imp::probe_available_wire_codecs() {
                        push_unique(&mut found, c);
                    }
                }
                for c in ffmpeg_cli::imp::probe_available_codecs_excluding(&found) {
                    push_unique(&mut found, c);
                }

                // Preferred advertisement order: AV1, HEVC, VP9, H.264 (H.264 baseline always included).
                let mut ordered = Vec::with_capacity(4);
                for c in [
                    VideoFrameCodec::Av1,
                    VideoFrameCodec::HevcAnnexB,
                    VideoFrameCodec::Vp9,
                ] {
                    if found.contains(&c) {
                        ordered.push(c);
                    }
                }
                ordered.push(VideoFrameCodec::H264AnnexB);
                ordered
            })
            .clone()
    }

    pub fn wire_codec(&self) -> kuku_proto::VideoFrameCodec {
        self.backend.wire_codec()
    }

    pub fn supports_hevc() -> bool {
        #[cfg(not(target_env = "musl"))]
        use dl_loader::LinuxBackendPreference;
        use dl_loader::active_backend_preference;
        let pref = active_backend_preference();
        #[cfg(not(target_env = "musl"))]
        match pref {
            LinuxBackendPreference::Nvenc => {
                let (_, hevc_sup) = nvenc::imp::probe_codec_support();
                return hevc_sup && !is_backend_demoted(LinuxBackendKind::InProcessNvenc, true);
            }
            LinuxBackendPreference::Vaapi => return false,
            LinuxBackendPreference::Lavc => {
                return lavc::imp::select_lavc_codec(true, true).is_some();
            }
            LinuxBackendPreference::Ffmpeg => {}
            LinuxBackendPreference::Auto => {
                let (_, hevc_sup) = nvenc::imp::probe_codec_support();
                if hevc_sup && !is_backend_demoted(LinuxBackendKind::InProcessNvenc, true) {
                    return true;
                }
                if lavc::imp::select_lavc_codec(true, true).is_some() {
                    return true;
                }
            }
        }
        let _ = pref;
        ffmpeg_cli::imp::select_linux_ffmpeg_encoder(true, true).is_some()
    }

    pub fn is_hevc(&self) -> bool {
        self.backend.is_hevc()
    }

    pub fn is_hardware_accelerated(&self) -> bool {
        self.backend.is_hardware_accelerated()
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn bitrate_bps(&self) -> u32 {
        self.bitrate_bps
    }

    pub fn set_bitrate(&mut self, bitrate_bps: u32) {
        let clamped = bitrate_bps.clamp(150_000, 100_000_000);
        self.bitrate_bps = clamped;
        let _ = self.backend.set_bitrate_live(clamped);
    }

    pub fn set_fps(&mut self, fps: u32) {
        let clamped = fps.clamp(5, 144);
        self.fps = clamped;
        let _ = self.backend.set_fps_live(clamped);
    }

    pub fn set_quality_bounds(&mut self, qp_min: u8, qp_max: u8) {
        let _ = self.backend.set_qp_bounds_live(qp_min, qp_max);
    }

    pub fn set_quality_bounds_for_step(
        &mut self,
        qp_min: u8,
        qp_max: u8,
        _is_static_refinement: bool,
    ) {
        self.set_quality_bounds(qp_min, qp_max);
    }

    pub(crate) fn is_warming_up(&self) -> bool {
        self.backend.is_warming_up()
    }

    pub(crate) fn acquire_nv12_write_slot(&mut self, w: u32, h: u32) -> Option<&mut [u8]> {
        self.backend.acquire_nv12_write_slot(w, h)
    }

    pub(crate) fn encode_acquired_nv12(
        &mut self,
        w: u32,
        h: u32,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool, u32, u32), String> {
        let res = self.backend.encode_nv12_slot(None, w, h, force_keyframe);
        self.handle_encode_result(res)
    }

    pub fn encode_iosurface(
        &mut self,
        _surface_id: u32,
        _force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool, u32, u32), String> {
        Err("IOSurface zero-copy encode is macOS-only".into())
    }

    pub fn encode_iosurface_scaled(
        &mut self,
        _surface_id: u32,
        _max_short_edge_px: u32,
        _force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool, u32, u32), String> {
        Err("IOSurface zero-copy encode is macOS-only".into())
    }

    pub fn take_pending_output(&mut self) -> Option<(Vec<u8>, bool, u32, u32)> {
        let out = self.backend.take_pending_output();
        if let Some(ref au) = out
            && !au.0.is_empty()
        {
            self.frames_emitted = self.frames_emitted.saturating_add(1);
        }
        out
    }

    #[allow(clippy::type_complexity)]
    pub fn poll_pending_outputs(&mut self) -> Result<Option<(Vec<u8>, bool, u32, u32)>, String> {
        let out = self.backend.poll_pending_outputs()?;
        if let Some(ref au) = out
            && !au.0.is_empty()
        {
            self.frames_emitted = self.frames_emitted.saturating_add(1);
        }
        Ok(out)
    }

    pub fn encode_nv12(
        &mut self,
        nv12: &[u8],
        w: u32,
        h: u32,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool, u32, u32), String> {
        if w < 16 || h < 16 || (w & 1) != 0 || (h & 1) != 0 || w > 4096 || h > 4096 {
            return Err(format!("invalid even NV12 dimensions {w}x{h}"));
        }
        let nv12_len = (w as usize)
            .checked_mul(h as usize)
            .and_then(|y| y.checked_add(y / 2))
            .ok_or_else(|| "NV12 size overflow".to_owned())?;
        if nv12.len() < nv12_len {
            return Err("NV12 frame shorter than expected dimensions".into());
        }
        let res = self
            .backend
            .encode_nv12_slot(Some(&nv12[..nv12_len]), w, h, force_keyframe);
        self.handle_encode_result(res)
    }

    pub fn encode_rgba(
        &mut self,
        rgba: &[u8],
        src_w: u32,
        src_h: u32,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool, u32, u32), String> {
        self.encode_rgba_scaled(rgba, src_w, src_h, 0, force_keyframe)
    }

    pub fn encode_rgba_scaled(
        &mut self,
        rgba: &[u8],
        src_w: u32,
        src_h: u32,
        max_short_edge_px: u32,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool, u32, u32), String> {
        let sw = src_w as usize;
        let sh = src_h as usize;
        if !(2..=32_768).contains(&sw) || !(2..=32_768).contains(&sh) {
            return Err("RGBA source dimensions out of supported 2..=32768 range".into());
        }
        let needed = sw
            .checked_mul(4)
            .and_then(|st| st.checked_mul(sh))
            .ok_or_else(|| "RGBA source buffer size overflow".to_owned())?;
        if rgba.len() < needed {
            return Err("RGBA frame shorter than expected dimensions".into());
        }

        let (dst_w, dst_h) =
            crate::h264_vt::compute_scaled_even_dims(src_w, src_h, max_short_edge_px);
        if let Some(slot) = self.backend.acquire_nv12_write_slot(dst_w, dst_h) {
            crate::h264_vt::rgba_to_nv12_scaled_into_slice(
                rgba, src_w, src_h, dst_w, dst_h, slot,
            )?;
            let res = self
                .backend
                .encode_nv12_slot(None, dst_w, dst_h, force_keyframe);
            return self.handle_encode_result(res);
        }

        let nv12_len = (dst_w as usize) * (dst_h as usize) * 3 / 2;
        if self.scratch_nv12.len() != nv12_len {
            self.scratch_nv12.resize(nv12_len, 0);
        }
        crate::h264_vt::rgba_to_nv12_scaled_into_slice(
            rgba,
            src_w,
            src_h,
            dst_w,
            dst_h,
            &mut self.scratch_nv12,
        )?;
        let res = self.backend.encode_nv12_slot(
            Some(&self.scratch_nv12),
            dst_w,
            dst_h,
            force_keyframe,
        );
        self.handle_encode_result(res)
    }

    fn handle_encode_result(
        &mut self,
        res: Result<(Vec<u8>, bool, u32, u32), String>,
    ) -> Result<(Vec<u8>, bool, u32, u32), String> {
        match res {
            Ok((au, is_key, out_w, out_h)) => {
                if !au.is_empty() {
                    self.width = out_w;
                    self.height = out_h;
                    self.frames_emitted = self.frames_emitted.saturating_add(1);
                }
                Ok((au, is_key, out_w, out_h))
            }
            Err(err) => {
                let kind = self.backend.backend_kind();
                #[cfg(target_env = "musl")]
                let _ = kind == LinuxBackendKind::ExternalFfmpegCli;
                #[cfg(not(target_env = "musl"))]
                if matches!(
                    kind,
                    LinuxBackendKind::InProcessNvenc
                        | LinuxBackendKind::InProcessVaapi
                        | LinuxBackendKind::InProcessLibavcodec
                ) && self.frames_emitted == 0
                    && matches!(
                        self.backend.wire_codec(),
                        kuku_proto::VideoFrameCodec::H264AnnexB
                            | kuku_proto::VideoFrameCodec::HevcAnnexB
                    )
                {
                    demote_backend(
                        kind,
                        self.backend.is_hevc(),
                        &err,
                    );
                }
                Err(err)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_process_backend_demotion_respects_cooldown_and_isolates_tiers_and_codecs() {
        let mut demotions = InProcessBackendDemotions::default();
        let t0 = std::time::Instant::now();
        assert!(!demotions.is_demoted(1, false, t0));
        assert!(!demotions.is_demoted(1, true, t0));
        assert!(!demotions.is_demoted(2, false, t0));

        demotions.record(1, true, t0);
        assert!(demotions.is_demoted(1, true, t0 + std::time::Duration::from_secs(10)));
        assert!(!demotions.is_demoted(1, false, t0 + std::time::Duration::from_secs(10)));
        assert!(!demotions.is_demoted(2, false, t0 + std::time::Duration::from_secs(10)));

        assert!(!demotions.is_demoted(1, true, t0 + IN_PROCESS_DEMOTION_COOLDOWN));
    }

    #[test]
    fn bug_d02_03_linux_ffmpeg_reconfig_debounce_and_probe_safety_invariants() {
        use super::ffmpeg_cli::{
            LinuxChildAction, decide_linux_child_action, linux_bitrate_changed_significantly,
        };

        // 1. Small bitrate jitter (<20%) across 10 consecutive QoS updates MUST NEVER trigger
        //    FFmpeg child restart (prevents 0.5s ping-pong kill loop).
        let base_bps = 6_000_000u32;
        for delta_pct in [-18i32, -10, -5, 0, 5, 12, 19] {
            let next_bps = ((base_bps as i64) * (100 + delta_pct as i64) / 100) as u32;
            assert!(
                !linux_bitrate_changed_significantly(base_bps, next_bps),
                "BUG-D02-03 regression: small bitrate jitter {delta_pct}% must not trigger ffmpeg restart"
            );
            let action = decide_linux_child_action(
                1920,
                1080,
                1920,
                1080,
                false,
                true,
                10,
                linux_bitrate_changed_significantly(base_bps, next_bps),
                true,
                false,
            );
            assert_eq!(action, LinuxChildAction::Keep);
        }

        // 2. Before frame-0 is emitted (emitted_from_child == 0), force_keyframe MUST NOT kill
        //    and restart the child process prematurely (prevents 0-frame death spiral).
        let pre_frame0 = decide_linux_child_action(
            1920, 1080, 1920, 1080, true, true, 0, true, true, false,
        );
        assert_eq!(
            pre_frame0,
            LinuxChildAction::Keep,
            "BUG-D02-03 regression: force_keyframe before first emitted frame must not kill child"
        );

        // 3. EOF with 0 emitted frames returns FailEofBeforeOutput so caller falls back cleanly.
        let eof_zero = decide_linux_child_action(
            1920, 1080, 1920, 1080, false, false, 0, false, true, true,
        );
        assert_eq!(eof_zero, LinuxChildAction::FailEofBeforeOutput);

        // 4. Static source check: ffmpeg_cli.rs probe uses >= 256x256 and avoids rawvideo `-fflags nobuffer`.
        let ffmpeg_src = include_str!("ffmpeg_cli.rs");
        assert!(
            ffmpeg_src.contains("const PROBE_WIDTH: u32 = 256;"),
            "BUG-D02-03 regression: NVENC/VAAPI probe width must be >= 256"
        );
        assert!(
            ffmpeg_src.contains("Do NOT pass `-fflags nobuffer` before rawvideo stdin"),
            "BUG-D02-03 regression: rawvideo stdin must not pass `-fflags nobuffer`"
        );
    }
}
