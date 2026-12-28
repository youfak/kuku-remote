//! Windows Native Video Encoder Subsystem (`docs/37`).
//!
//! Provides cross-platform encoder preference types, stable GPU [`AdapterFingerprint`]
//! identification (immune to Windows `AdapterLuid` reassignment across reboots), pure
//! adapter selection & 300s per-`(codec, adapter_luid)` demotion cooldown logic, and on
//! Windows hosts:
//! - [`dxgi_adapters`]: DXGI hardware GPU enumeration & LUID lookup
//! - [`nvenc_d3d11`]: Runtime `LoadLibraryExW("nvEncodeAPI64.dll")` Direct3D 11 NVENC
//!   H.264/HEVC encoder (zero SDK build dependency, zero Win7 missing-DLL dialogs,
//!   zero-restart bitrate/FPS/QP reconfig, 1-frame instant IDR, 2-slot NV12 texture ring)

#[cfg(target_os = "windows")]
pub(crate) mod dxgi_adapters;
#[cfg(target_os = "windows")]
pub mod nvenc_d3d11;

#[cfg(target_os = "windows")]
pub use nvenc_d3d11::{
    SharedD3d11BgraTexture, acquire_shared_d3d11_device_for_luid,
    evict_shared_d3d11_device_for_luid, preferred_nvenc_adapter_luid,
};

use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

/// Hardware GPU vendor PCI IDs.
pub const VENDOR_ID_NVIDIA: u32 = 0x10DE;
pub const VENDOR_ID_INTEL: u32 = 0x8086;
pub const VENDOR_ID_AMD: u32 = 0x1002;

/// Cooldown applied to a `(codec, adapter_luid)` slot after a permanent NVENC initialization or
/// runtime encoding failure. Session-limit errors (`NV_ENC_ERR_OUT_OF_MEMORY` /
/// `INCOMPATIBLE_CLIENT_KEY`) intentionally do NOT poison this cooldown.
pub const WIN_NVENC_DEMOTION_COOLDOWN: Duration = Duration::from_secs(300);

fn default_true() -> bool {
    true
}

/// Stable GPU identity persisted across Windows reboots and driver updates (unlike raw `LUID`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterFingerprint {
    pub vendor_id: u32,
    pub device_id: u32,
    pub subsys_id: u32,
    pub adapter_name: String,
    /// Zero-based index among identical `(vendor_id, device_id, subsys_id)` cards in DXGI order.
    pub ordinal_within_model: u32,
}

impl AdapterFingerprint {
    /// Canonical persisted key: `"{vendor_id:04x}:{device_id:04x}:{subsys_id:08x}#{ordinal}"`.
    pub fn adapter_key(&self) -> String {
        format!(
            "{:04x}:{:04x}:{:08x}#{}",
            self.vendor_id, self.device_id, self.subsys_id, self.ordinal_within_model
        )
    }

    /// Parses a canonical key produced by [`Self::adapter_key`].
    pub fn parse_adapter_key(key: &str) -> Option<(u32, u32, u32, u32)> {
        let trimmed = key.trim();
        let (ids, ord_str) = trimmed.split_once('#')?;
        let mut parts = ids.split(':');
        let vendor_hex = parts.next()?;
        let device_hex = parts.next()?;
        let subsys_hex = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        let vendor_id = u32::from_str_radix(vendor_hex, 16).ok()?;
        let device_id = u32::from_str_radix(device_hex, 16).ok()?;
        let subsys_id = u32::from_str_radix(subsys_hex, 16).ok()?;
        let ordinal = ord_str.parse::<u32>().ok()?;
        Some((vendor_id, device_id, subsys_id, ordinal))
    }
}

/// Preferred Windows host video encoder backend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostVideoEncoderBackendPref {
    #[default]
    Auto,
    Nvenc,
    Mft,
    Software,
}

impl HostVideoEncoderBackendPref {
    pub fn from_env_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "nvenc" | "d3d11_nvenc" => Some(Self::Nvenc),
            "mft" | "mf" | "media_foundation" => Some(Self::Mft),
            "software" | "sw" | "cpu" => Some(Self::Software),
            _ => None,
        }
    }
}

/// Persisted Windows host video encoder selection preference (`docs/37` §4.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostVideoEncoderPreference {
    #[serde(default)]
    pub backend: HostVideoEncoderBackendPref,
    /// Optional canonical `adapter_key` (or case-insensitive adapter name substring via env).
    #[serde(default)]
    pub adapter_key: Option<String>,
    /// When `true` (default), silently falls back if the pinned backend or GPU fails/disappears.
    #[serde(default = "default_true")]
    pub fallback_on_failure: bool,
}

impl Default for HostVideoEncoderPreference {
    fn default() -> Self {
        Self {
            backend: HostVideoEncoderBackendPref::Auto,
            adapter_key: None,
            fallback_on_failure: true,
        }
    }
}

/// Host GPU adapter info returned to Settings UI (`docs/37` §4.3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostVideoAdapterInfo {
    pub adapter_key: String,
    pub friendly_name: String,
    pub vendor_id: u32,
    pub dedicated_vram_mb: u64,
    pub has_display_output: bool,
    pub nvenc_codecs: Vec<String>,
    pub mft_codecs: Vec<String>,
    pub active_now: bool,
}

/// Snapshot of the currently active Windows encoder backend & GPU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveWinEncoderMeta {
    pub backend: &'static str,
    pub adapter_key: String,
    pub adapter_name: String,
    pub codec: u8,
}

/// Runtime adapter candidate pairing volatile DXGI `LUID` with stable [`AdapterFingerprint`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WinAdapterCandidate {
    pub luid: u64,
    pub fingerprint: AdapterFingerprint,
    pub dedicated_vram_mb: u64,
    pub has_display_output: bool,
}

fn pref_store() -> &'static RwLock<HostVideoEncoderPreference> {
    static STORE: OnceLock<RwLock<HostVideoEncoderPreference>> = OnceLock::new();
    STORE.get_or_init(|| RwLock::new(HostVideoEncoderPreference::default()))
}

fn active_encoder_store() -> &'static RwLock<Option<ActiveWinEncoderMeta>> {
    static STORE: OnceLock<RwLock<Option<ActiveWinEncoderMeta>>> = OnceLock::new();
    STORE.get_or_init(|| RwLock::new(None))
}

static WIN_ENCODER_PREF_EPOCH: AtomicU64 = AtomicU64::new(1);

/// Monotonically incremented whenever [`set_active_win_encoder_preference`] updates the active
/// host encoder preference so live encoders hot-rebuild cleanly on the next frame.
pub fn active_win_encoder_pref_epoch() -> u64 {
    WIN_ENCODER_PREF_EPOCH.load(Ordering::Acquire)
}

/// Replaces the in-memory host video encoder preference (called by backend settings persistence),
/// clears stale NVENC demotions, and bumps [`active_win_encoder_pref_epoch`] for live hot-rebuild.
pub fn set_active_win_encoder_preference(pref: HostVideoEncoderPreference) {
    if let Ok(mut guard) = pref_store().write() {
        *guard = pref;
    }
    clear_win_nvenc_demotions();
    WIN_ENCODER_PREF_EPOCH.fetch_add(1, Ordering::Release);
}

/// Returns the effective Windows host encoder preference, applying `KUKU_WIN_ENCODER_BACKEND` and
/// `KUKU_WIN_ENCODER_ADAPTER` environment variable overrides when set and non-empty.
pub fn active_win_encoder_preference() -> HostVideoEncoderPreference {
    let mut pref = pref_store()
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();
    if let Ok(raw_backend) = std::env::var("KUKU_WIN_ENCODER_BACKEND")
        && let Some(parsed) = HostVideoEncoderBackendPref::from_env_str(&raw_backend)
    {
        pref.backend = parsed;
    }
    if let Ok(raw_adapter) = std::env::var("KUKU_WIN_ENCODER_ADAPTER") {
        let trimmed = raw_adapter.trim();
        if !trimmed.is_empty() {
            pref.adapter_key = Some(trimmed.to_owned());
        }
    }
    pref
}

/// Records the active Windows video encoder backend & GPU metadata for UI/diagnostics.
pub fn record_active_win_encoder(
    backend: &'static str,
    adapter_key: String,
    adapter_name: String,
    codec: kuku_proto::VideoFrameCodec,
) {
    if let Ok(mut guard) = active_encoder_store().write() {
        *guard = Some(ActiveWinEncoderMeta {
            backend,
            adapter_key,
            adapter_name,
            codec: codec as u8,
        });
    }
}

/// Returns the last active Windows video encoder metadata, if any encoder has initialized.
pub fn active_win_encoder() -> Option<ActiveWinEncoderMeta> {
    active_encoder_store().read().ok().and_then(|g| g.clone())
}

/// Matches a user-pinned `adapter_key` (canonical key first, then case-insensitive model substring)
/// against enumerated DXGI hardware adapters.
pub fn find_adapter_index_by_key_or_name(
    adapters: &[WinAdapterCandidate],
    selector: &str,
) -> Option<usize> {
    let needle = selector.trim();
    if needle.is_empty() {
        return None;
    }
    if let Some((vid, did, subsys, ord)) = AdapterFingerprint::parse_adapter_key(needle)
        && let Some(idx) = adapters.iter().position(|a| {
            a.fingerprint.vendor_id == vid
                && a.fingerprint.device_id == did
                && a.fingerprint.subsys_id == subsys
                && a.fingerprint.ordinal_within_model == ord
        })
    {
        return Some(idx);
    }
    let needle_lc = needle.to_ascii_lowercase();
    adapters
        .iter()
        .position(|a| a.fingerprint.adapter_key().eq_ignore_ascii_case(needle))
        .or_else(|| {
            adapters
                .iter()
                .position(|a| a.fingerprint.adapter_name.to_ascii_lowercase().contains(&needle_lc))
        })
}

/// Resolves the DXGI `LUID` for an optional user-pinned `adapter_key`/name selector.
pub fn resolve_preferred_adapter_luid(
    adapters: &[WinAdapterCandidate],
    adapter_key: Option<&str>,
) -> Option<u64> {
    let key = adapter_key?.trim();
    if key.is_empty() {
        return None;
    }
    find_adapter_index_by_key_or_name(adapters, key).map(|idx| adapters[idx].luid)
}

/// Computes the ordered list of NVIDIA adapter indices to attempt for Windows D3D11 NVENC.
///
/// Priority:
/// 1. User-pinned NVIDIA adapter (matching exact canonical `adapter_key` or name substring).
///    If `fallback_on_failure` is `false`, returns only that pinned adapter (or empty if absent).
/// 2. Display/VDD-attached NVIDIA GPUs (`has_display_output == true`), then highest VRAM.
/// 3. Headless NVIDIA GPUs (e.g. `Tesla P4`), ordered by highest dedicated VRAM.
pub fn select_win_nvenc_adapter_order(
    adapters: &[WinAdapterCandidate],
    pref: &HostVideoEncoderPreference,
) -> Vec<usize> {
    let mut nv_indices: Vec<usize> = adapters
        .iter()
        .enumerate()
        .filter(|(_, a)| a.fingerprint.vendor_id == VENDOR_ID_NVIDIA)
        .map(|(i, _)| i)
        .collect();
    nv_indices.sort_by_key(|&i| {
        let a = &adapters[i];
        (!a.has_display_output, Reverse(a.dedicated_vram_mb), i)
    });

    let Some(raw_key) = pref.adapter_key.as_deref().map(str::trim).filter(|s| !s.is_empty())
    else {
        return nv_indices;
    };

    let pinned_nv = find_adapter_index_by_key_or_name(adapters, raw_key)
        .filter(|&i| adapters[i].fingerprint.vendor_id == VENDOR_ID_NVIDIA);

    match pinned_nv {
        Some(idx) => {
            if !pref.fallback_on_failure {
                return vec![idx];
            }
            let mut order = Vec::with_capacity(nv_indices.len());
            order.push(idx);
            for other in nv_indices {
                if other != idx {
                    order.push(other);
                }
            }
            order
        }
        None => {
            if pref.fallback_on_failure {
                nv_indices
            } else {
                Vec::new()
            }
        }
    }
}

/// Per-`(codec_u8, adapter_luid)` cooldown tracker for permanent Windows NVENC failures.
#[derive(Default)]
pub struct WinNvencDemotions {
    entries: Vec<(u8, u64, Instant)>,
}

impl WinNvencDemotions {
    fn prune(&mut self, now: Instant) {
        self.entries
            .retain(|(_, _, ts)| now.saturating_duration_since(*ts) < WIN_NVENC_DEMOTION_COOLDOWN);
    }

    pub fn record(&mut self, codec: u8, adapter_luid: u64, now: Instant) {
        self.prune(now);
        if let Some((_, _, ts)) = self
            .entries
            .iter_mut()
            .find(|(c, l, _)| *c == codec && *l == adapter_luid)
        {
            *ts = now;
        } else {
            self.entries.push((codec, adapter_luid, now));
        }
    }

    pub fn is_demoted(&mut self, codec: u8, adapter_luid: u64, now: Instant) -> bool {
        self.prune(now);
        self.entries
            .iter()
            .any(|(c, l, _)| *c == codec && *l == adapter_luid)
    }

    pub fn clear_all(&mut self) {
        self.entries.clear();
    }
}

fn demotion_store() -> &'static Mutex<WinNvencDemotions> {
    static STORE: OnceLock<Mutex<WinNvencDemotions>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(WinNvencDemotions::default()))
}

pub fn is_win_nvenc_demoted(codec: kuku_proto::VideoFrameCodec, adapter_luid: u64) -> bool {
    demotion_store()
        .lock()
        .map(|mut g| g.is_demoted(codec as u8, adapter_luid, Instant::now()))
        .unwrap_or(false)
}

pub fn demote_win_nvenc(codec: kuku_proto::VideoFrameCodec, adapter_luid: u64, reason: &str) {
    if let Ok(mut g) = demotion_store().lock() {
        g.record(codec as u8, adapter_luid, Instant::now());
    }
    #[cfg(target_os = "windows")]
    let adapter_desc = dxgi_adapters::enumerate_hardware_adapters()
        .into_iter()
        .find(|a| a.luid == adapter_luid)
        .map(|a| {
            format!(
                " adapter=\"{}\" key={} vram_mb={} display_out={}",
                a.fingerprint.adapter_name,
                a.fingerprint.adapter_key(),
                a.dedicated_vram_mb,
                a.has_display_output
            )
        })
        .unwrap_or_default();
    #[cfg(not(target_os = "windows"))]
    let adapter_desc = "";
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Warn,
        "video.encoder",
        &format!(
            "windows NVENC demoted (codec={codec:?} luid=0x{adapter_luid:x}{adapter_desc} cooldown={}s): {reason}",
            WIN_NVENC_DEMOTION_COOLDOWN.as_secs()
        ),
    );
}

pub fn clear_win_nvenc_demotions() {
    if let Ok(mut g) = demotion_store().lock() {
        g.clear_all();
    }
}

/// Enumerates hardware GPU adapters on Windows with cached NVENC/MFT codec capabilities.
/// Returns an empty list on non-Windows platforms.
pub fn list_host_video_adapters() -> Vec<HostVideoAdapterInfo> {
    #[cfg(target_os = "windows")]
    {
        let active = active_win_encoder();
        let mft_codecs = crate::h264_vt::VideoToolboxH264Encoder::probe_mft_codec_labels_for_ui();
        dxgi_adapters::enumerate_hardware_adapters()
            .into_iter()
            .map(|ad| {
                let key = ad.fingerprint.adapter_key();
                let nvenc_codecs = if ad.fingerprint.vendor_id == VENDOR_ID_NVIDIA {
                    nvenc_d3d11::probe_nvenc_codec_labels_for_adapter(ad.luid)
                } else {
                    Vec::new()
                };
                let active_now = active
                    .as_ref()
                    .is_some_and(|m| m.adapter_key.eq_ignore_ascii_case(&key));
                HostVideoAdapterInfo {
                    adapter_key: key,
                    friendly_name: ad.fingerprint.adapter_name,
                    vendor_id: ad.fingerprint.vendor_id,
                    dedicated_vram_mb: ad.dedicated_vram_mb,
                    has_display_output: ad.has_display_output,
                    nvenc_codecs,
                    mft_codecs: mft_codecs.clone(),
                    active_now,
                }
            })
            .collect()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn mk_adapter(
        luid: u64,
        vendor_id: u32,
        device_id: u32,
        subsys_id: u32,
        name: &str,
        ordinal: u32,
        vram_mb: u64,
        has_display: bool,
    ) -> WinAdapterCandidate {
        WinAdapterCandidate {
            luid,
            fingerprint: AdapterFingerprint {
                vendor_id,
                device_id,
                subsys_id,
                adapter_name: name.to_owned(),
                ordinal_within_model: ordinal,
            },
            dedicated_vram_mb: vram_mb,
            has_display_output: has_display,
        }
    }

    #[test]
    fn adapter_fingerprint_roundtrip_and_invalid_keys() {
        let fp = AdapterFingerprint {
            vendor_id: VENDOR_ID_NVIDIA,
            device_id: 0x1BB3,
            subsys_id: 0x11D8_10DE,
            adapter_name: "NVIDIA Tesla P4".to_owned(),
            ordinal_within_model: 1,
        };
        let key = fp.adapter_key();
        assert_eq!(key, "10de:1bb3:11d810de#1");
        assert_eq!(
            AdapterFingerprint::parse_adapter_key(&key),
            Some((0x10DE, 0x1BB3, 0x11D8_10DE, 1))
        );
        assert_eq!(AdapterFingerprint::parse_adapter_key("invalid"), None);
        assert_eq!(AdapterFingerprint::parse_adapter_key("10de:1bb3#0"), None);
        assert_eq!(
            AdapterFingerprint::parse_adapter_key("10de:1bb3:11d810de:extra#0"),
            None
        );
    }

    #[test]
    fn issue92_and_dual_nvidia_adapter_selection() {
        // Issue #92 topology: VDD display on Tesla P4 + headless Intel UHD 630.
        let issue92 = vec![
            mk_adapter(0x1001, VENDOR_ID_NVIDIA, 0x1BB3, 0x11D8_10DE, "NVIDIA Tesla P4", 0, 8192, true),
            mk_adapter(0x2002, VENDOR_ID_INTEL, 0x3E92, 0, "Intel(R) UHD Graphics 630", 0, 128, false),
        ];
        assert_eq!(
            select_win_nvenc_adapter_order(&issue92, &HostVideoEncoderPreference::default()),
            vec![0]
        );

        // Headless Tesla P4 + display-attached Intel UHD 630 -> still selects Tesla P4 for NVENC.
        let headless_p4 = vec![
            mk_adapter(0x2002, VENDOR_ID_INTEL, 0x3E92, 0, "Intel(R) UHD Graphics 630", 0, 128, true),
            mk_adapter(0x1001, VENDOR_ID_NVIDIA, 0x1BB3, 0x11D8_10DE, "NVIDIA Tesla P4", 0, 8192, false),
        ];
        assert_eq!(
            select_win_nvenc_adapter_order(&headless_p4, &HostVideoEncoderPreference::default()),
            vec![1]
        );

        // Identical dual NVIDIA cards: ordinal distinguishes cards, fallback preserves order.
        let dual_nv = vec![
            mk_adapter(0x10, VENDOR_ID_NVIDIA, 0x1BB3, 0x11D8_10DE, "NVIDIA Tesla P4", 0, 8192, false),
            mk_adapter(0x20, VENDOR_ID_NVIDIA, 0x1BB3, 0x11D8_10DE, "NVIDIA Tesla P4", 1, 8192, true),
            mk_adapter(0x30, VENDOR_ID_NVIDIA, 0x2684, 0, "NVIDIA GeForce RTX 4090", 0, 24576, false),
        ];
        // Auto prefers display-attached (#1), then largest VRAM headless (#2), then #0.
        assert_eq!(
            select_win_nvenc_adapter_order(&dual_nv, &HostVideoEncoderPreference::default()),
            vec![1, 2, 0]
        );
        // Pin card #0 by exact canonical key with fallback=true.
        let pin_fb = HostVideoEncoderPreference {
            backend: HostVideoEncoderBackendPref::Nvenc,
            adapter_key: Some("10de:1bb3:11d810de#0".to_owned()),
            fallback_on_failure: true,
        };
        assert_eq!(select_win_nvenc_adapter_order(&dual_nv, &pin_fb), vec![0, 1, 2]);
        // Pin card #0 with fallback=false.
        let pin_strict = HostVideoEncoderPreference {
            backend: HostVideoEncoderBackendPref::Nvenc,
            adapter_key: Some("10de:1bb3:11d810de#0".to_owned()),
            fallback_on_failure: false,
        };
        assert_eq!(select_win_nvenc_adapter_order(&dual_nv, &pin_strict), vec![0]);
        // Pin by name substring.
        let pin_name = HostVideoEncoderPreference {
            backend: HostVideoEncoderBackendPref::Nvenc,
            adapter_key: Some("4090".to_owned()),
            fallback_on_failure: false,
        };
        assert_eq!(select_win_nvenc_adapter_order(&dual_nv, &pin_name), vec![2]);
        // Missing pinned card with fallback=false returns empty; fallback=true uses auto order.
        let missing_strict = HostVideoEncoderPreference {
            backend: HostVideoEncoderBackendPref::Nvenc,
            adapter_key: Some("10de:ffff:00000000#0".to_owned()),
            fallback_on_failure: false,
        };
        assert!(select_win_nvenc_adapter_order(&dual_nv, &missing_strict).is_empty());
        let missing_fb = HostVideoEncoderPreference {
            fallback_on_failure: true,
            ..missing_strict
        };
        assert_eq!(select_win_nvenc_adapter_order(&dual_nv, &missing_fb), vec![1, 2, 0]);
        // Pinned non-NVIDIA card for NVENC is not returned as an NVENC candidate.
        let pin_intel = HostVideoEncoderPreference {
            backend: HostVideoEncoderBackendPref::Nvenc,
            adapter_key: Some("uhd graphics 630".to_owned()),
            fallback_on_failure: false,
        };
        assert!(select_win_nvenc_adapter_order(&issue92, &pin_intel).is_empty());
        // Preferred MFT LUID lookup still finds Intel.
        assert_eq!(
            resolve_preferred_adapter_luid(&issue92, Some("uhd graphics 630")),
            Some(0x2002)
        );
    }

    #[test]
    fn nvenc_backend_pref_env_parsing_and_demotion_expiry() {
        assert_eq!(
            HostVideoEncoderBackendPref::from_env_str("NVENC"),
            Some(HostVideoEncoderBackendPref::Nvenc)
        );
        assert_eq!(
            HostVideoEncoderBackendPref::from_env_str("media_foundation"),
            Some(HostVideoEncoderBackendPref::Mft)
        );
        assert_eq!(
            HostVideoEncoderBackendPref::from_env_str("cpu"),
            Some(HostVideoEncoderBackendPref::Software)
        );
        assert_eq!(HostVideoEncoderBackendPref::from_env_str("bogus"), None);

        let mut store = WinNvencDemotions::default();
        let t0 = Instant::now();
        store.record(1, 0x1001, t0);
        assert!(store.is_demoted(1, 0x1001, t0 + Duration::from_secs(60)));
        assert!(!store.is_demoted(2, 0x1001, t0 + Duration::from_secs(60)));
        assert!(!store.is_demoted(1, 0x2002, t0 + Duration::from_secs(60)));
        assert!(!store.is_demoted(1, 0x1001, t0 + WIN_NVENC_DEMOTION_COOLDOWN));
        store.record(1, 0x1001, t0);
        store.clear_all();
        assert!(!store.is_demoted(1, 0x1001, t0));
    }

    #[test]
    fn set_preference_bumps_epoch_and_clears_demotions() {
        let before = active_win_encoder_pref_epoch();
        demote_win_nvenc(kuku_proto::VideoFrameCodec::H264AnnexB, 0xBEEF, "test");
        assert!(is_win_nvenc_demoted(
            kuku_proto::VideoFrameCodec::H264AnnexB,
            0xBEEF
        ));
        set_active_win_encoder_preference(HostVideoEncoderPreference::default());
        assert!(active_win_encoder_pref_epoch() > before);
        assert!(!is_win_nvenc_demoted(
            kuku_proto::VideoFrameCodec::H264AnnexB,
            0xBEEF
        ));
    }
}
