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
    acquire_shared_d3d11_device_with_lock_for_luid, evict_shared_d3d11_device_for_luid,
    preferred_nvenc_adapter_luid,
};

use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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

// ============================================================================
// Persistent Crash-Driven GPU Encoder Circuit Breaker (`BUG-CR-04/05/06`)
// ============================================================================

/// Persisted circuit-breaker state under `<data_dir>/crash_guard/nvenc_breaker.json`.
pub const NVENC_BREAKER_FILE: &str = "nvenc_breaker.json";
/// Pre-call in-flight sentinel under `<data_dir>/crash_guard/nvenc_inflight.json`.
pub const NVENC_INFLIGHT_FILE: &str = "nvenc_inflight.json";

#[cfg(target_pointer_width = "64")]
pub const NVENC_DRIVER_DLL_NAME: &str = "nvencodeapi64.dll";
#[cfg(target_pointer_width = "32")]
pub const NVENC_DRIVER_DLL_NAME: &str = "nvencodeapi.dll";

const NVENC_BREAKER_SCHEMA_VERSION: u32 = 1;
const MAX_CRASH_SCAN_FILE_BYTES: u64 = 256 * 1024;

/// Binary fingerprint of a GPU driver DLL (`(dll_name, file_size_bytes, mtime_secs)`).
///
/// Keying the persistent circuit breaker on `(file_size_bytes, mtime_secs)` guarantees automatic
/// self-healing as soon as the user updates or reinstalls their NVIDIA/AMD/Intel graphics driver.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuDriverFingerprint {
    pub dll_name: String,
    pub file_size_bytes: u64,
    pub mtime_secs: u64,
}

impl GpuDriverFingerprint {
    pub fn new(dll_name: &str, file_size_bytes: u64, mtime_secs: u64) -> Self {
        Self {
            dll_name: dll_name.trim().to_ascii_lowercase(),
            file_size_bytes,
            mtime_secs,
        }
    }

    pub fn from_path(dll_name: &str, path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        let size = meta.len();
        let mtime_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Some(Self::new(dll_name, size, mtime_secs))
    }

    #[inline]
    pub fn matches_entry(&self, entry: &GpuEncoderBreakerEntry) -> bool {
        entry.dll_name.eq_ignore_ascii_case(&self.dll_name)
            && entry.file_size_bytes == self.file_size_bytes
            && entry.mtime_secs == self.mtime_secs
    }
}

/// Single persisted circuit-breaker trip entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuEncoderBreakerEntry {
    pub dll_name: String,
    pub file_size_bytes: u64,
    pub mtime_secs: u64,
    /// Canonical `AdapterFingerprint::adapter_key()` or `"*"` for driver-wide SEH protection.
    pub adapter_key: String,
    pub reason: String,
    pub tripped_at_ms: u64,
    #[serde(default)]
    pub exit_code: Option<u32>,
}

/// Persisted JSON document stored at `<data_dir>/crash_guard/nvenc_breaker.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuEncoderBreakerState {
    #[serde(default = "default_breaker_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub entries: Vec<GpuEncoderBreakerEntry>,
}

fn default_breaker_schema_version() -> u32 {
    NVENC_BREAKER_SCHEMA_VERSION
}

impl Default for GpuEncoderBreakerState {
    fn default() -> Self {
        Self {
            schema_version: NVENC_BREAKER_SCHEMA_VERSION,
            entries: Vec::new(),
        }
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn write_json_atomic_best_effort(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    if fs::write(&tmp, bytes).is_ok() {
        if fs::rename(&tmp, path).is_ok() {
            return;
        }
        let _ = fs::remove_file(&tmp);
    }
    let _ = fs::write(path, bytes);
}

impl GpuEncoderBreakerState {
    pub fn load_from_dir(crash_guard_dir: &Path) -> Self {
        let path = crash_guard_dir.join(NVENC_BREAKER_FILE);
        let Ok(bytes) = fs::read(&path) else {
            return Self::default();
        };
        serde_json::from_slice::<Self>(&bytes).unwrap_or_default()
    }

    pub fn save_to_dir(&self, crash_guard_dir: &Path) {
        let path = crash_guard_dir.join(NVENC_BREAKER_FILE);
        if let Ok(bytes) = serde_json::to_vec_pretty(self) {
            write_json_atomic_best_effort(&path, &bytes);
        }
    }

    /// Removes stale entries for `fp.dll_name` whose `(file_size_bytes, mtime_secs)` no longer
    /// match `fp` (auto-recovery after the user updates their graphics driver).
    /// Returns `true` if at least one stale entry was invalidated.
    pub fn prune_stale_for_fingerprint(&mut self, fp: &GpuDriverFingerprint) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| {
            if !e.dll_name.eq_ignore_ascii_case(&fp.dll_name) {
                return true;
            }
            e.file_size_bytes == fp.file_size_bytes && e.mtime_secs == fp.mtime_secs
        });
        self.entries.len() != before
    }

    /// Returns `(is_tripped, pruned_stale_entries)`.
    pub fn check_and_prune(
        &mut self,
        fp: &GpuDriverFingerprint,
        adapter_key: Option<&str>,
    ) -> (bool, bool) {
        let pruned = self.prune_stale_for_fingerprint(fp);
        let tripped = self.entries.iter().any(|e| {
            fp.matches_entry(e)
                && (e.adapter_key == "*"
                    || adapter_key
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .is_some_and(|k| e.adapter_key.eq_ignore_ascii_case(k)))
        });
        (tripped, pruned)
    }

    /// Inserts or refreshes a tripped breaker entry for `(fp, adapter_key)`.
    pub fn trip(
        &mut self,
        fp: &GpuDriverFingerprint,
        adapter_key: Option<&str>,
        exit_code: Option<u32>,
        reason: &str,
    ) {
        self.prune_stale_for_fingerprint(fp);
        let norm_adapter = adapter_key
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("*")
            .to_owned();
        let now = now_unix_ms();
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|e| fp.matches_entry(e) && e.adapter_key.eq_ignore_ascii_case(&norm_adapter))
        {
            existing.reason = reason.to_owned();
            existing.tripped_at_ms = now;
            if exit_code.is_some() {
                existing.exit_code = exit_code;
            }
            return;
        }
        self.entries.push(GpuEncoderBreakerEntry {
            dll_name: fp.dll_name.to_ascii_lowercase(),
            file_size_bytes: fp.file_size_bytes,
            mtime_secs: fp.mtime_secs,
            adapter_key: norm_adapter,
            reason: reason.to_owned(),
            tripped_at_ms: now,
            exit_code,
        });
    }
}

/// Pre-call sentinel written to `<data_dir>/crash_guard/nvenc_inflight.json` before invoking
/// in-process NVENC init/first-frame encode. If the process terminates via SEH `0xC0000005`,
/// `Drop` never runs and the next startup detects the orphaned dead-PID sentinel and trips
/// `nvenc_breaker.json` persistently.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NvencInflightSentinel {
    pub pid: u32,
    pub dll_name: String,
    pub file_size_bytes: u64,
    pub mtime_secs: u64,
    pub adapter_key: String,
    pub stage: String,
    pub armed_at_ms: u64,
}

/// RAII guard for `<crash_guard_dir>/nvenc_inflight.json` (zero-panic `Drop`).
pub struct NvencInflightGuard {
    path: PathBuf,
    armed: bool,
}

impl NvencInflightGuard {
    pub fn arm_in_dir(
        crash_guard_dir: &Path,
        fp: &GpuDriverFingerprint,
        adapter_key: Option<&str>,
        stage: &str,
    ) -> Self {
        let path = crash_guard_dir.join(NVENC_INFLIGHT_FILE);
        let sentinel = NvencInflightSentinel {
            pid: std::process::id(),
            dll_name: fp.dll_name.to_ascii_lowercase(),
            file_size_bytes: fp.file_size_bytes,
            mtime_secs: fp.mtime_secs,
            adapter_key: adapter_key
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("*")
                .to_owned(),
            stage: stage.to_owned(),
            armed_at_ms: now_unix_ms(),
        };
        if let Ok(bytes) = serde_json::to_vec(&sentinel) {
            write_json_atomic_best_effort(&path, &bytes);
        }
        Self { path, armed: true }
    }

    pub fn disarm(mut self) {
        self.disarm_inner();
    }

    fn disarm_inner(&mut self) {
        if self.armed {
            self.armed = false;
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl Drop for NvencInflightGuard {
    fn drop(&mut self) {
        self.disarm_inner();
    }
}

/// Process-wide reference-counted RAII wrapper around `nvenc_inflight.json` so concurrent
/// encoder sessions in the same PID (e.g. DualYuv444 or multi-display) never prematurely unlink
/// another session's active pre-call sentinel.
pub(crate) struct GlobalNvencInflightGuard {
    path: PathBuf,
    active: bool,
}

static NVENC_INFLIGHT_REFCOUNT: AtomicUsize = AtomicUsize::new(0);

impl GlobalNvencInflightGuard {
    fn disarm_inner(&mut self) {
        if self.active {
            self.active = false;
            let prev = NVENC_INFLIGHT_REFCOUNT.fetch_sub(1, Ordering::AcqRel);
            if prev <= 1 {
                let _ = fs::remove_file(&self.path);
            }
        }
    }
}

impl Drop for GlobalNvencInflightGuard {
    fn drop(&mut self) {
        self.disarm_inner();
    }
}

/// Outcome of scanning `<data_dir>/crash_guard/` for recent GPU encoder crash records.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GpuCrashScanReport {
    pub nvenc_tripped: bool,
    pub orphaned_inflight: bool,
    pub amd_mft_detected: bool,
    pub intel_qsv_detected: bool,
    pub matched_files: Vec<String>,
}

fn is_gpu_crash_log_filename(fname: &str) -> bool {
    (fname.starts_with("pending_") && fname.ends_with(".json"))
        || (fname.starts_with("crash_") && fname.ends_with(".json"))
        || (fname.starts_with("signal_") && fname.ends_with(".txt"))
        || (fname.starts_with("veh_") && fname.ends_with(".txt"))
}

fn extract_crash_record_timestamp_secs(path: &Path, content: &str) -> u64 {
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(content)
        && let Some(ms) = val.get("occurred_at_ms").and_then(|v| v.as_u64())
        && ms > 0
    {
        return ms / 1000;
    }
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Pure, cross-platform crash-guard directory scanner (`BUG-CR-04`, `BUG-CR-05`, `BUG-CR-06`).
///
/// Inspects:
/// 1. Orphaned `nvenc_inflight.json` whose `pid != current_pid && !is_pid_alive(pid)` -> trips
///    `nvenc_breaker.json` for that driver fingerprint and removes the stale sentinel.
/// 2. `pending_*.json`, `crash_*.json`, `signal_*.txt`, `veh_*.txt` for case-insensitive
///    references to `nvEncodeAPI64.dll` / `nvEncodeAPI.dll` (`BUG-CR-04`),
///    `amdh264enc64.dll` / `amdihk64.dll` / `amfrt64.dll` (`BUG-CR-05`), and
///    `IntelControlLib.dll` / `mfx_mft_h264ve_64.dll` / `mfx_mft_h265ve_64.dll` (`BUG-CR-06`).
///
/// When `current_nvenc_fp` has `mtime_secs > 0`, crash records strictly older than
/// `current_nvenc_fp.mtime_secs` are ignored for NVENC tripping so updating the NVIDIA driver
/// cleanly auto-recovers even if older unsubmitted crash files remain in `crash_guard/`.
pub fn scan_crash_guard_dir_for_gpu_crashes(
    crash_guard_dir: &Path,
    current_pid: u32,
    is_pid_alive: impl Fn(u32) -> bool,
    current_nvenc_fp: Option<&GpuDriverFingerprint>,
) -> GpuCrashScanReport {
    let mut report = GpuCrashScanReport::default();
    let mut state = GpuEncoderBreakerState::load_from_dir(crash_guard_dir);
    let mut state_dirty = false;

    if let Some(fp) = current_nvenc_fp
        && state.prune_stale_for_fingerprint(fp)
    {
        state_dirty = true;
    }

    // 1. Check orphaned pre-call in-flight NVENC sentinel (`nvenc_inflight.json`).
    let inflight_path = crash_guard_dir.join(NVENC_INFLIGHT_FILE);
    if let Ok(bytes) = fs::read(&inflight_path)
        && let Ok(sentinel) = serde_json::from_slice::<NvencInflightSentinel>(&bytes)
        && sentinel.pid != current_pid
        && !is_pid_alive(sentinel.pid)
    {
        let sentinel_fp = GpuDriverFingerprint::new(
            &sentinel.dll_name,
            sentinel.file_size_bytes,
            sentinel.mtime_secs,
        );
        // Only trip if the installed driver matches the crashed sentinel (or no current fp to compare).
        let driver_still_matches = current_nvenc_fp.is_none_or(|cur| {
            cur.dll_name.eq_ignore_ascii_case(&sentinel_fp.dll_name)
                && cur.file_size_bytes == sentinel_fp.file_size_bytes
                && cur.mtime_secs == sentinel_fp.mtime_secs
        });
        let _ = fs::remove_file(&inflight_path);
        report.orphaned_inflight = true;
        report.matched_files.push(NVENC_INFLIGHT_FILE.to_owned());
        if driver_still_matches {
            let reason = format!(
                "orphaned NVENC in-flight sentinel from dead pid={} stage={}",
                sentinel.pid, sentinel.stage
            );
            state.trip(&sentinel_fp, Some(&sentinel.adapter_key), None, &reason);
            state_dirty = true;
            report.nvenc_tripped = true;
        }
    }

    // 2. Scan recent crash records in `crash_guard/`.
    if let Ok(entries) = fs::read_dir(crash_guard_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !is_gpu_crash_log_filename(fname) {
                continue;
            }
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_CRASH_SCAN_FILE_BYTES {
                continue;
            }
            let Ok(raw) = fs::read(&path) else {
                continue;
            };
            let text = String::from_utf8_lossy(&raw);
            let lc = text.to_ascii_lowercase();

            let mut matched_any = false;
            if lc.contains("nvencodeapi64.dll") || lc.contains("nvencodeapi.dll") {
                let record_ts = extract_crash_record_timestamp_secs(&path, &text);
                let predates_driver_update = current_nvenc_fp.is_some_and(|fp| {
                    fp.mtime_secs > 0 && record_ts > 0 && record_ts < fp.mtime_secs
                });
                if !predates_driver_update {
                    let fp = current_nvenc_fp.cloned().unwrap_or_else(|| {
                        GpuDriverFingerprint::new(NVENC_DRIVER_DLL_NAME, 0, 0)
                    });
                    let reason = format!("crash record {fname} references nvEncodeAPI64.dll");
                    state.trip(&fp, Some("*"), None, &reason);
                    state_dirty = true;
                    report.nvenc_tripped = true;
                    matched_any = true;
                }
            }
            if lc.contains("amdh264enc64.dll")
                || lc.contains("amdihk64.dll")
                || lc.contains("amfrt64.dll")
            {
                report.amd_mft_detected = true;
                matched_any = true;
            }
            if lc.contains("intelcontrollib.dll")
                || lc.contains("mfx_mft_h264ve_64.dll")
                || lc.contains("mfx_mft_h265ve_64.dll")
            {
                report.intel_qsv_detected = true;
                matched_any = true;
            }
            if matched_any {
                report.matched_files.push(fname.to_owned());
            }
        }
    }

    if state_dirty {
        state.save_to_dir(crash_guard_dir);
    }
    report
}

/// Pure directory-parameterized check for whether the persistent NVENC circuit breaker is tripped
/// for `fp` (and optional `adapter_key`). Automatically prunes and persists cleared state when
/// the driver binary `(file_size_bytes, mtime_secs)` has changed.
pub fn is_nvenc_breaker_tripped_in_dir(
    crash_guard_dir: &Path,
    fp: &GpuDriverFingerprint,
    adapter_key: Option<&str>,
) -> bool {
    let mut state = GpuEncoderBreakerState::load_from_dir(crash_guard_dir);
    let (tripped, pruned) = state.check_and_prune(fp, adapter_key);
    if pruned {
        state.save_to_dir(crash_guard_dir);
    }
    tripped
}

/// Pure directory-parameterized helper that persistently trips the NVENC circuit breaker.
pub fn trip_nvenc_breaker_in_dir(
    crash_guard_dir: &Path,
    fp: &GpuDriverFingerprint,
    adapter_key: Option<&str>,
    exit_code: Option<u32>,
    reason: &str,
) {
    let mut state = GpuEncoderBreakerState::load_from_dir(crash_guard_dir);
    state.trip(fp, adapter_key, exit_code, reason);
    state.save_to_dir(crash_guard_dir);
}

/// Returns `true` only when a live `nvEncReconfigureEncoder` call is safe before encoding the
/// current frame (`BUG-CR-04`: never reconfigure before Frame 0 has been encoded, and never
/// touch a poisoned encoder).
#[inline]
pub const fn should_apply_live_nvenc_reconfig(
    pending_reconfig: bool,
    has_emitted_any_frame: bool,
    frame_idx: u64,
    poisoned: bool,
) -> bool {
    pending_reconfig && has_emitted_any_frame && frame_idx > 0 && !poisoned
}

/// Returns `true` if a zero-copy `encode_d3d11_bgra_texture` error reflects an NVENC encoder /
/// D3D11 device failure (rather than a VideoProcessor CSC-only mismatch) so `h264_vt.rs`
/// immediately recovers/demotes the NVENC encoder instead of falling into a broken RGBA path.
pub fn is_nvenc_session_fatal_error(err: &str) -> bool {
    let lc = err.to_ascii_lowercase();
    let is_csc_only = lc.contains("different id3d11device")
        || lc.contains("videoprocessor")
        || lc.contains("id3d11videodevice")
        || lc.contains("id3d11videocontext")
        || lc.contains("src_tex getdevice");
    !is_csc_only
}

/// JSON payload printed to stdout by `--probe-nvenc <luid_hex>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NvencProbeOutput {
    pub ok: bool,
    #[serde(default)]
    pub h264: bool,
    #[serde(default)]
    pub hevc: bool,
    #[serde(default)]
    pub av1: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Classification of the isolated `--probe-nvenc` subprocess exit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NvencProbeExitDecision {
    /// Child completed cleanly with verified codec caps (`ok == true`).
    Supported(Vec<kuku_proto::VideoFrameCodec>),
    /// Child completed cleanly without crashing, reporting NVENC unavailable (`ok == false`).
    CleanUnavailable(String),
    /// Child binary appears to be a `cargo test` harness that does not implement `--probe-nvenc`.
    IgnoreTestHarness,
    /// Child terminated abnormally (e.g. `0xC0000005` SEH) or timed out -> MUST trip crash breaker!
    CrashTrip { exit_code: Option<u32>, reason: String },
}

/// Heuristic detecting `cargo test` harness binaries (e.g. `...\deps\kuku_remote-a1b2c3d4.exe`)
/// so unit tests spawning `current_exe()` never trip the user's persistent NVENC crash breaker.
pub fn looks_like_cargo_test_binary(exe: &Path) -> bool {
    if cfg!(test) {
        return true;
    }
    let is_in_deps = exe
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("deps"));
    let stem = exe
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let has_cargo_hash = stem
        .rsplit_once('-')
        .is_some_and(|(_, hash)| hash.len() >= 12 && hash.chars().all(|c| c.is_ascii_hexdigit()));
    is_in_deps && has_cargo_hash
}

/// Pure, cross-platform classifier for `--probe-nvenc` child process exit codes & stdout.
pub fn classify_nvenc_probe_exit(
    status_code: Option<i32>,
    stdout: &str,
    is_test_harness_exe: bool,
) -> NvencProbeExitDecision {
    let parsed_json = stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| line.starts_with('{') && line.ends_with('}'))
        .and_then(|line| serde_json::from_str::<NvencProbeOutput>(line).ok());

    match status_code {
        Some(0) => {
            if let Some(out) = parsed_json {
                if out.ok {
                    let mut codecs = Vec::with_capacity(3);
                    if out.av1 {
                        codecs.push(kuku_proto::VideoFrameCodec::Av1);
                    }
                    if out.hevc {
                        codecs.push(kuku_proto::VideoFrameCodec::HevcAnnexB);
                    }
                    if out.h264 {
                        codecs.push(kuku_proto::VideoFrameCodec::H264AnnexB);
                    }
                    NvencProbeExitDecision::Supported(codecs)
                } else {
                    NvencProbeExitDecision::CleanUnavailable(
                        out.error.unwrap_or_else(|| "probe reported ok=false".into()),
                    )
                }
            } else if is_test_harness_exe {
                NvencProbeExitDecision::IgnoreTestHarness
            } else {
                NvencProbeExitDecision::CleanUnavailable(
                    "probe exited 0 without JSON payload".into(),
                )
            }
        }
        Some(code) => {
            let code_u32 = code as u32;
            if is_test_harness_exe && parsed_json.is_none() && code_u32 < 0x8000_0000 {
                return NvencProbeExitDecision::IgnoreTestHarness;
            }
            NvencProbeExitDecision::CrashTrip {
                exit_code: Some(code_u32),
                reason: format!(
                    "isolated --probe-nvenc child exited abnormally with status 0x{code_u32:08X} ({code})"
                ),
            }
        }
        None => NvencProbeExitDecision::CrashTrip {
            exit_code: None,
            reason: "isolated --probe-nvenc child terminated by signal/unknown status".into(),
        },
    }
}

fn gpu_crash_guard_dir_store() -> &'static RwLock<Option<PathBuf>> {
    static STORE: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();
    STORE.get_or_init(|| RwLock::new(None))
}

fn gpu_crash_guard_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

static AMD_MFT_CRASH_DETECTED: AtomicBool = AtomicBool::new(false);
static INTEL_QSV_CRASH_DETECTED: AtomicBool = AtomicBool::new(false);

pub fn is_amd_mft_crash_detected() -> bool {
    AMD_MFT_CRASH_DETECTED.load(Ordering::Acquire)
}

pub fn is_intel_qsv_crash_detected() -> bool {
    INTEL_QSV_CRASH_DETECTED.load(Ordering::Acquire)
}

/// Returns the configured `<data_dir>/crash_guard` directory, if [`configure_gpu_encoder_crash_guard_dir`]
/// has been called.
pub fn gpu_encoder_crash_guard_dir() -> Option<PathBuf> {
    gpu_crash_guard_dir_store()
        .read()
        .ok()
        .and_then(|g| g.clone())
}

fn effective_crash_guard_dir() -> Option<PathBuf> {
    if let Some(dir) = gpu_encoder_crash_guard_dir() {
        return Some(dir);
    }
    #[cfg(target_os = "windows")]
    {
        Some(crate::vault::resolve_remote_data_dir().join("crash_guard"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Resolves the current OS driver DLL fingerprint (`<System32>\nvEncodeAPI64.dll` on Windows).
/// Returns `None` on non-Windows or if the DLL is not installed.
pub fn current_windows_nvenc_driver_fingerprint() -> Option<GpuDriverFingerprint> {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
        let mut sys_dir = vec![0u16; 260];
        let len = unsafe { GetSystemDirectoryW(Some(&mut sys_dir)) } as usize;
        if len == 0 || len >= sys_dir.len() {
            return None;
        }
        sys_dir.truncate(len);
        let dir_str = String::from_utf16_lossy(&sys_dir);
        #[cfg(target_pointer_width = "64")]
        let dll_path = PathBuf::from(dir_str).join("nvEncodeAPI64.dll");
        #[cfg(target_pointer_width = "32")]
        let dll_path = PathBuf::from(dir_str).join("nvEncodeAPI.dll");
        GpuDriverFingerprint::from_path(NVENC_DRIVER_DLL_NAME, &dll_path)
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    #[cfg(unix)]
    {
        // SAFETY: `kill(pid, 0)` performs an existence check without sending a signal.
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(target_os = "windows")]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(
                desired_access: u32,
                inherit_handle: i32,
                process_id: u32,
            ) -> *mut core::ffi::c_void;
            fn GetExitCodeProcess(
                handle: *mut core::ffi::c_void,
                exit_code: *mut u32,
            ) -> i32;
            fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
        }
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const STILL_ACTIVE: u32 = 259;
        // SAFETY: Standard Win32 handle lifecycle (`OpenProcess` -> `GetExitCodeProcess` -> `CloseHandle`).
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return std::io::Error::last_os_error().raw_os_error() == Some(5);
            }
            let mut code: u32 = 0;
            let ok = GetExitCodeProcess(h, &mut code);
            let _ = CloseHandle(h);
            ok != 0 && code == STILL_ACTIVE
        }
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        false
    }
}

/// Configures `<data_dir>/crash_guard/` for the persistent GPU encoder crash circuit breaker
/// and immediately runs the startup crash-log & orphaned-sentinel scan.
pub fn configure_gpu_encoder_crash_guard_dir(data_dir: &Path) {
    let crash_dir = data_dir.join("crash_guard");
    if let Ok(mut g) = gpu_crash_guard_dir_store().write() {
        *g = Some(crash_dir.clone());
    }
    let _guard = gpu_crash_guard_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let cur_fp = current_windows_nvenc_driver_fingerprint();
    let report = scan_crash_guard_dir_for_gpu_crashes(
        &crash_dir,
        std::process::id(),
        is_process_alive,
        cur_fp.as_ref(),
    );
    if report.amd_mft_detected {
        AMD_MFT_CRASH_DETECTED.store(true, Ordering::Release);
    }
    if report.intel_qsv_detected {
        INTEL_QSV_CRASH_DETECTED.store(true, Ordering::Release);
    }
    if report.nvenc_tripped || report.amd_mft_detected || report.intel_qsv_detected {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "video.encoder",
            &format!(
                "startup GPU crash-guard scan detected crash artifacts (nvenc_tripped={} orphaned_inflight={} amd={} intel={} files={:?})",
                report.nvenc_tripped,
                report.orphaned_inflight,
                report.amd_mft_detected,
                report.intel_qsv_detected,
                report.matched_files
            ),
        );
    }
}

/// Returns `true` if the persistent NVENC crash circuit breaker is currently tripped for the
/// installed driver binary (and optional `adapter_key`). Automatically self-recovers if the
/// NVIDIA driver DLL `(file_size_bytes, mtime_secs)` has changed since the crash.
pub fn is_nvenc_crash_breaker_tripped(adapter_key: Option<&str>) -> bool {
    if std::env::var("KUKU_IGNORE_NVENC_CRASH_BREAKER")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        return false;
    }
    let Some(crash_dir) = effective_crash_guard_dir() else {
        return false;
    };
    let _guard = gpu_crash_guard_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let fp = current_windows_nvenc_driver_fingerprint()
        .unwrap_or_else(|| GpuDriverFingerprint::new(NVENC_DRIVER_DLL_NAME, 0, 0));
    let mut state = GpuEncoderBreakerState::load_from_dir(&crash_dir);
    let (tripped, pruned) = state.check_and_prune(&fp, adapter_key);
    if pruned {
        state.save_to_dir(&crash_dir);
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "video.encoder",
            &format!(
                "NVIDIA driver binary changed (size={} mtime={}); auto-cleared stale NVENC crash circuit breaker",
                fp.file_size_bytes, fp.mtime_secs
            ),
        );
    }
    tripped
}

/// Persistently trips the NVENC crash circuit breaker for the installed driver binary.
pub fn trip_nvenc_crash_breaker(adapter_key: Option<&str>, exit_code: Option<u32>, reason: &str) {
    let Some(crash_dir) = effective_crash_guard_dir() else {
        return;
    };
    let _guard = gpu_crash_guard_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let fp = current_windows_nvenc_driver_fingerprint()
        .unwrap_or_else(|| GpuDriverFingerprint::new(NVENC_DRIVER_DLL_NAME, 0, 0));
    trip_nvenc_breaker_in_dir(&crash_dir, &fp, adapter_key, exit_code, reason);
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Warn,
        "video.encoder",
        &format!(
            "persistent NVENC crash circuit breaker TRIPPED (dll={} size={} mtime={} adapter={} exit_code={:?}): {reason}",
            fp.dll_name,
            fp.file_size_bytes,
            fp.mtime_secs,
            adapter_key.unwrap_or("*"),
            exit_code.map(|c| format!("0x{c:08X}")),
        ),
    );
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn arm_global_nvenc_inflight_guard(
    adapter_key: &str,
    stage: &str,
) -> Option<GlobalNvencInflightGuard> {
    let crash_dir = effective_crash_guard_dir()?;
    let fp = current_windows_nvenc_driver_fingerprint()
        .unwrap_or_else(|| GpuDriverFingerprint::new(NVENC_DRIVER_DLL_NAME, 0, 0));
    let path = crash_dir.join(NVENC_INFLIGHT_FILE);
    let prev = NVENC_INFLIGHT_REFCOUNT.fetch_add(1, Ordering::AcqRel);
    if prev == 0 {
        let sentinel = NvencInflightSentinel {
            pid: std::process::id(),
            dll_name: fp.dll_name,
            file_size_bytes: fp.file_size_bytes,
            mtime_secs: fp.mtime_secs,
            adapter_key: if adapter_key.trim().is_empty() {
                "*".to_owned()
            } else {
                adapter_key.trim().to_owned()
            },
            stage: stage.to_owned(),
            armed_at_ms: now_unix_ms(),
        };
        if let Ok(bytes) = serde_json::to_vec(&sentinel) {
            write_json_atomic_best_effort(&path, &bytes);
        }
    }
    Some(GlobalNvencInflightGuard { path, active: true })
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
